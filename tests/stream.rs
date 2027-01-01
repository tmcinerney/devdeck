//! The real CLI against isolated directories and Unix sockets. The pid files name
//! fixture processes; no real stacks or service ports are involved.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new() -> Self {
        let fixture = Self(tempfile::Builder::new().prefix("ds").tempdir().unwrap());
        fs::write(
            fixture.0.path().join("config.toml"),
            "[http]\nenabled = true\n",
        )
        .unwrap();
        fixture
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let root = self.0.path();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_devdeck"));
        cmd.args(args)
            .current_dir(root)
            .env("DEVDECK_CONFIG", root.join("config.toml"))
            .env("DEVDECK_RUNTIME_DIRS", root.join("r"))
            .env("DEVDECK_WORKTREES", "0")
            .env("DEVDECK_AVAILABLE", "1")
            .env("DEVENV_HOME", root)
            .env_remove("DEVDECK_PIN");
        cmd
    }

    fn stream(&self) -> Feed {
        let mut child = self
            .cmd(&["stream", "--json"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Feed {
            stdout: child.stdout.take().unwrap(),
            child: Reap(child),
        }
    }

    fn ls(&self) -> Value {
        let out = self.cmd(&["ls", "--all", "--json"]).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn root(&self, name: &str) -> PathBuf {
        let root = self.0.path().join(name);
        fs::create_dir(&root).unwrap();
        root.canonicalize().unwrap()
    }
}

struct Reap(Child);

impl Reap {
    fn pid(&self) -> u32 {
        self.0.id()
    }

    fn within(&mut self, timeout: Duration) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "child did not exit within {timeout:?}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Reap {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn manager_pid(root: &Path) -> Reap {
    Reap(
        Command::new("sleep")
            .arg("60")
            .current_dir(root)
            .spawn()
            .unwrap(),
    )
}

struct Manager {
    socket: PathBuf,
    reply: Arc<Mutex<Option<Vec<u8>>>>,
    asked: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    server: Option<JoinHandle<()>>,
}

impl Manager {
    fn new(fixture: &Fixture, name: &str, pid: &Reap, processes: Value) -> Self {
        let dir = fixture
            .0
            .path()
            .join("r")
            .join(format!("devenv-{name}/processes"));
        fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("native.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let reply = Arc::new(Mutex::new(Some(list_reply(processes))));
        let asked = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let server = {
            let (reply, asked, stop) = (reply.clone(), asked.clone(), stop.clone());
            thread::spawn(move || {
                for conn in listener.incoming() {
                    let mut conn = conn.unwrap();
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    conn.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
                    let mut reader = BufReader::new(&mut conn);
                    let mut request = String::new();
                    if reader.read_line(&mut request).unwrap() == 0 {
                        continue;
                    }
                    assert_eq!(
                        serde_json::from_str::<Value>(&request).unwrap(),
                        json!({"command":"list"})
                    );
                    asked.fetch_add(1, Ordering::Relaxed);
                    let reply = reply.lock().unwrap().clone();
                    if let Some(reply) = reply {
                        let _ = reader.get_mut().write_all(&reply);
                    } else {
                        // Simulate a live manager that took the request but won't finish the reply.
                        let _ = reader.get_mut().write_all(b"{");
                        let _ = reader.read(&mut [0]);
                    }
                }
            })
        };
        let manager = Self {
            socket,
            reply,
            asked,
            stop,
            server: Some(server),
        };
        manager.use_pid(pid);
        manager
    }

    fn use_pid(&self, pid: &Reap) {
        let next = self.socket.with_file_name("next-pid");
        fs::write(&next, pid.pid().to_string()).unwrap();
        fs::rename(next, self.socket.with_file_name("native-manager.pid")).unwrap();
    }

    fn respond(&self, processes: Option<Value>) {
        *self.reply.lock().unwrap() = processes.map(list_reply);
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = UnixStream::connect(&self.socket);
        let joined = self.server.take().unwrap().join();
        if !thread::panicking() {
            joined.unwrap();
        }
    }
}

fn list_reply(processes: Value) -> Vec<u8> {
    format!(
        "{}\n",
        json!({"status":"process_list", "processes": processes})
    )
    .into_bytes()
}

fn web(phase: &str, restarts: usize, port: u16) -> Value {
    json!({"name":"web", "phase":phase, "restart_count":restarts,
           "ports":[{"name":"http", "port":port}]})
}

struct Feed {
    stdout: ChildStdout,
    child: Reap,
}

impl Feed {
    fn snapshot(&mut self) -> Value {
        self.snapshot_within(Duration::from_secs(6))
    }

    fn snapshot_within(&mut self, timeout: Duration) -> Value {
        let mut line = Vec::new();
        let deadline = Instant::now() + timeout;
        loop {
            assert!(
                readable(
                    self.stdout.as_raw_fd(),
                    deadline.saturating_duration_since(Instant::now())
                ),
                "no flushed snapshot"
            );
            let mut buf = [0; 4096];
            let n = self.stdout.read(&mut buf).unwrap();
            assert!(n != 0, "feed closed before a complete snapshot");
            line.extend_from_slice(&buf[..n]);
            assert!(
                line.len() < 64 * 1024,
                "fixture snapshot is unexpectedly large"
            );
            if line.ends_with(b"\n") {
                assert_eq!(
                    line.iter().filter(|&&c| c == b'\n').count(),
                    1,
                    "one JSON object per line"
                );
                let snapshot: Value = serde_json::from_slice(&line).unwrap();
                assert_eq!(snapshot["version"], 1);
                assert_eq!(snapshot["type"], "snapshot");
                assert_eq!(snapshot.as_object().unwrap().len(), 3);
                return snapshot["stacks"].clone();
            }
        }
    }
}

fn readable(fd: RawFd, timeout: Duration) -> bool {
    let mut p = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: p is one live pollfd for this call.
    let ready = unsafe { libc::poll(&mut p, 1, timeout.as_millis().try_into().unwrap()) };
    assert!(ready >= 0, "{}", std::io::Error::last_os_error());
    ready > 0
}

#[test]
fn stream_tracks_discovery_phase_restarts_ports_and_manager_replacement() {
    let fixture = Fixture::new();
    let mut feed = fixture.stream();
    assert_eq!(feed.snapshot_within(Duration::from_millis(1500)), json!([]));

    let shop = fixture.root("shop");
    let allowed = fixture.0.path().join("allowed");
    fs::write(&allowed, format!("{}\n", shop.display())).unwrap();
    let dormant = feed.snapshot();
    assert_eq!(dormant, fixture.ls());
    assert_eq!(dormant[0]["dormant"], true);
    assert_eq!(dormant[0]["live"], false);
    assert_eq!(dormant[0]["state"], "stopped");

    let pid = manager_pid(&shop);
    let manager = Manager::new(&fixture, "shop", &pid, json!([web("ready", 0, 8000)]));
    let mut live = feed.snapshot();
    assert_eq!(live, fixture.ls());
    assert_eq!(live[0]["pid"], pid.pid());
    assert_eq!(live[0]["state"], "1/1 ready");
    assert!(live[0].get("disk_bytes").is_none());

    for (phase, restarts, port) in [
        ("gave_up", 0, 8000),
        ("gave_up", 1, 8000),
        ("gave_up", 1, 8001),
    ] {
        let process = web(phase, restarts, port);
        manager.respond(Some(json!([process])));
        live = feed.snapshot();
        assert_eq!(live[0]["processes"], json!([process]));
    }

    let replacement = manager_pid(&shop);
    manager.use_pid(&replacement);
    drop(pid);
    live[0]["pid"] = json!(replacement.pid());
    assert_eq!(
        feed.snapshot(),
        live,
        "new manager with identical process data"
    );

    drop(replacement);
    assert_eq!(
        feed.snapshot(),
        dormant,
        "stale runtime does not keep the stack live"
    );
    fs::remove_file(allowed).unwrap();
    assert_eq!(feed.snapshot(), json!([]));
}

#[test]
fn stream_reports_hung_and_recovered_managers_without_losing_other_stacks() {
    let fixture = Fixture::new();
    let shop = manager_pid(&fixture.root("shop"));
    let list = json!([web("ready", 0, 8000)]);
    let hung = Manager::new(&fixture, "shop", &shop, list.clone());
    let docs = manager_pid(&fixture.root("docs"));
    let _healthy = Manager::new(&fixture, "docs", &docs, list.clone());
    let mut feed = fixture.stream();
    let ready = feed.snapshot();
    assert_eq!(ready, fixture.ls());

    hung.respond(None);
    let blocked = feed.snapshot();
    assert_eq!(blocked.as_array().unwrap().len(), 2);
    assert_eq!(blocked[0]["id"], "shop");
    assert_eq!(blocked[0]["pid"], shop.pid());
    assert_eq!(blocked[0]["state"], "hung");
    assert_eq!(blocked[0]["unresponsive"], true);
    assert_eq!(blocked[0]["processes"], json!([]));
    assert_eq!(blocked[1], ready[0]);

    hung.respond(Some(list));
    assert_eq!(feed.snapshot(), ready);
    assert_eq!(
        fixture.stream().snapshot(),
        ready,
        "a fresh client needs no history"
    );
}

#[test]
fn idle_stream_is_quiet_and_exits_when_its_reader_closes() {
    let fixture = Fixture::new();
    let shop = manager_pid(&fixture.root("shop"));
    let mut api = web("ready", 0, 8000);
    api["name"] = json!("api");
    api["ports"] = json!([{"name":"http", "port":8000}, {"name":"metrics", "port":9000}]);
    let web = web("ready", 0, 8001);
    let manager = Manager::new(&fixture, "shop", &shop, json!([api, web]));
    let mut feed = fixture.stream();
    assert_eq!(feed.snapshot(), fixture.ls());
    api["ports"].as_array_mut().unwrap().reverse();
    let before = manager.asked.load(Ordering::Relaxed);
    manager.respond(Some(json!([web, api])));
    assert!(
        !readable(feed.stdout.as_raw_fd(), Duration::from_millis(2500)),
        "an idle feed emitted output or exited"
    );
    assert!(
        manager.asked.load(Ordering::Relaxed) > before,
        "the stream polled the reordered list"
    );

    let Feed { stdout, mut child } = feed;
    drop(stdout);
    assert_eq!(child.within(Duration::from_secs(1)).code(), Some(141));
    let mut err = String::new();
    child
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    assert!(err.is_empty(), "{err}");
    assert_eq!(fixture.ls()[0]["pid"], shop.pid());
}

#[test]
fn interrupting_a_stream_does_not_touch_a_stack() {
    let fixture = Fixture::new();
    let shop = manager_pid(&fixture.root("shop"));
    let _manager = Manager::new(&fixture, "shop", &shop, json!([web("ready", 0, 8000)]));
    let mut feed = fixture.stream();
    let ready = feed.snapshot();
    // SAFETY: this signals only the just-spawned CLI process, not its process group.
    assert_eq!(
        unsafe { libc::kill(feed.child.pid() as i32, libc::SIGINT) },
        0
    );
    assert_eq!(
        feed.child.within(Duration::from_secs(1)).signal(),
        Some(libc::SIGINT)
    );
    assert_eq!(fixture.ls(), ready);
}

#[test]
fn stream_requires_the_json_flag() {
    let fixture = Fixture::new();
    let out = fixture.cmd(&["stream"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--json"));
}

#[test]
fn shell_completes_the_stream_command_and_json_flag() {
    let fixture = Fixture::new();
    for (request, candidate) in [
        (b"devdeck\0str\0".as_slice(), "stream"),
        (b"devdeck\0stream\0--j\0".as_slice(), "--json"),
    ] {
        let mut child = fixture
            .cmd(&[])
            .env("DEVDECK_COMPLETE", "fish")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(request).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert!(
            String::from_utf8(out.stdout)
                .unwrap()
                .lines()
                .any(|line| line.split('\t').next() == Some(candidate)),
            "missing completion for {candidate}"
        );
    }
}
