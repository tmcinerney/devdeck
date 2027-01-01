//! The command line against a fake devenv manager: output and exit statuses, as a script
//! sees them. Nothing here touches a real stack, the clipboard or the network.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Output};

/// Serve devenv's native manager protocol for one stack with one process, `web`, from
/// `<runtime>/devenv-c/processes/native.sock`.
fn fake_manager(runtime: &Path) {
    let procs = runtime.join("devenv-c/processes");
    std::fs::create_dir_all(&procs).unwrap();
    std::fs::write(
        procs.join("native-manager.pid"),
        std::process::id().to_string(),
    )
    .unwrap();
    let listener = std::os::unix::net::UnixListener::bind(procs.join("native.sock")).unwrap();
    let web = r#"{"name":"web","phase":"ready","restart_count":0,"ports":[]}"#;
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut conn = conn;
                let mut req = String::new();
                let _ = BufReader::new(&conn).read_line(&mut req);
                if req.is_empty() {
                    return;
                }
                let reply = if req.contains("\"list\"") {
                    format!(r#"{{"status":"process_list","processes":[{web}]}}"#)
                } else if req.contains("\"logs\"") && req.contains("\"lines\":100000") {
                    // Far more than a pipe holds, for the closed-pipe test.
                    let lines = vec!["GET / 200"; 100_000].join("\n");
                    serde_json::json!({"status":"process_logs","stdout":lines,"stderr":""})
                        .to_string()
                } else if req.contains("\"logs\"") {
                    r#"{"status":"process_logs","stdout":"listening on 8000\nGET / 200","stderr":"ERROR db timeout"}"#
                        .into()
                } else if req.contains("\"stop\"") || req.contains("\"wait\"") {
                    r#"{"status":"ok"}"#.into()
                } else {
                    r#"{"status":"error","message":"not in this fake"}"#.into()
                };
                let _ = writeln!(conn, "{reply}");
            });
        }
    });
}

struct Env {
    _dir: tempfile::TempDir,
    runtime: std::path::PathBuf,
    config: std::path::PathBuf,
}

/// A temp folder with a runtime dir served by the fake manager and an empty config.
fn env() -> Env {
    let env = empty_env();
    fake_manager(&env.runtime);
    env
}

fn empty_env() -> Env {
    // Short names: Unix socket paths are limited to about 100 bytes.
    let dir = tempfile::Builder::new().prefix("dc").tempdir().unwrap();
    let runtime = dir.path().join("r");
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "").unwrap();
    Env {
        _dir: dir,
        runtime,
        config,
    }
}

fn devdeck(env: &Env, args: &[&str]) -> Output {
    command(env, args).output().unwrap()
}

fn command(env: &Env, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_devdeck"));
    c.args(args)
        .env("DEVDECK_RUNTIME_DIRS", &env.runtime)
        .env("DEVDECK_CONFIG", &env.config)
        // Only the fake stack: no stopped worktrees or devenv-allowed folders from this
        // machine.
        .env("DEVDECK_WORKTREES", "0")
        .env("DEVDECK_AVAILABLE", "0")
        .env_remove("NO_COLOR")
        .current_dir(env.runtime.parent().unwrap());
    c
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn exact_stack_actions_refuse_changed_targets_or_socket_peers() {
    use std::os::unix::process::CommandExt;

    let e = env();
    let listed = devdeck(&e, &["ls", "--all", "--json"]);
    let listed: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    let runtime = listed[0]["runtime"].as_str().unwrap();
    let root = listed[0]["root"].as_str().unwrap();
    let pid = listed[0]["pid"].as_i64().unwrap().to_string();
    let invoke = |op, root, runtime, pid, name: &[&str]| {
        let mut args = vec![
            "stack-action",
            op,
            "--root",
            root,
            "--runtime",
            runtime,
            "--pid",
            pid,
        ];
        args.extend(name);
        devdeck(&e, &args)
    };

    let good = invoke("stop", root, runtime, &pid, &["--", "web"]);
    assert!(good.status.success(), "{}", text(&good.stderr));
    let wait = invoke("wait", root, runtime, &pid, &[]);
    assert!(wait.status.success(), "{}", text(&wait.stderr));
    assert!(text(&wait.stdout).contains("ready"));
    let wrong_root = e.runtime.canonicalize().unwrap();
    let stale_root = invoke(
        "stop",
        wrong_root.to_str().unwrap(),
        runtime,
        &pid,
        &["web"],
    );
    assert!(text(&stale_root.stderr).contains("stack or manager changed"));
    let wrong_runtime = invoke("stop", root, wrong_root.to_str().unwrap(), &pid, &["web"]);
    assert!(text(&wrong_runtime.stderr).contains("stack or manager changed"));
    let already_running = devdeck(&e, &["stack-action", "up", "--root", root]);
    assert!(text(&already_running.stderr).contains("stack or manager changed"));
    let missing_pid = devdeck(
        &e,
        &["stack-action", "down", "--root", root, "--runtime", runtime],
    );
    assert!(!missing_pid.status.success());
    let responsive = invoke("terminate", root, runtime, &pid, &[]);
    assert!(text(&responsive.stderr).contains("terminate requires a hung manager"));
    let not_devenv = invoke("down", root, runtime, &pid, &[]);
    assert!(text(&not_devenv.stderr).contains("wasn't signalled"));

    // Discovery reads the replacement PID in the file, but the kernel still knows
    // the socket is owned by this test process. No control bytes may go to that peer.
    let mut child = Command::new("sleep")
        .arg("30")
        .current_dir(root)
        .process_group(0)
        .spawn()
        .unwrap();
    let replacement = child.id().to_string();
    std::fs::write(
        Path::new(runtime).join("processes/native-manager.pid"),
        &replacement,
    )
    .unwrap();
    let stale_pid = invoke("stop", root, runtime, &pid, &["web"]);
    let wrong_peer = invoke("stop", root, runtime, &replacement, &["web"]);
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(text(&stale_pid.stderr).contains("stack or manager changed"));
    assert!(
        text(&wrong_peer.stderr).contains("expected socket peer PID"),
        "{}",
        text(&wrong_peer.stderr)
    );
}

#[test]
fn hung_manager_subprocess() {
    let Some(runtime) = std::env::var_os("DEVDECK_TEST_HUNG_MANAGER") else {
        return;
    };
    let procs = Path::new(&runtime).join("processes");
    let listener = std::os::unix::net::UnixListener::bind(procs.join("native.sock")).unwrap();
    std::fs::write(
        procs.join("native-manager.pid"),
        std::process::id().to_string(),
    )
    .unwrap();
    for conn in listener.incoming().flatten() {
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(&conn).read_line(&mut line);
            if !line.is_empty() {
                // Keep the connection open without answering discovery's list request.
                let _ = BufReader::new(conn).read_line(&mut line);
            }
        });
    }
}

#[test]
fn exact_recovery_signals_only_the_verified_hung_fixture() {
    use std::os::unix::process::ExitStatusExt;
    use std::time::{Duration, Instant};

    let e = empty_env();
    let root = e.runtime.parent().unwrap().canonicalize().unwrap();
    let runtime = root.join("r/devenv-h");
    let procs = runtime.join("processes");
    std::fs::create_dir_all(&procs).unwrap();
    // The dashboard's verifier requires an executable named devenv on macOS and
    // the runtime path in its command line on Linux.
    let bin = runtime.join("devenv-fixture");
    std::fs::copy(std::env::current_exe().unwrap(), &bin).unwrap();
    let mut child = Command::new(bin)
        .args(["--exact", "hung_manager_subprocess"])
        .env("DEVDECK_TEST_HUNG_MANAGER", &runtime)
        .current_dir(&root)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(3);
    let pid_file = procs.join("native-manager.pid");
    let pid = child.id().to_string();
    while std::fs::read_to_string(&pid_file).as_deref().ok() != Some(pid.as_str())
        && Instant::now() < until
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    let out = devdeck(
        &e,
        &[
            "stack-action",
            "terminate",
            "--root",
            root.to_str().unwrap(),
            "--runtime",
            runtime.to_str().unwrap(),
            "--pid",
            &pid,
        ],
    );
    let until = Instant::now() + Duration::from_secs(2);
    let signal = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status.signal();
        }
        if Instant::now() >= until {
            child.kill().unwrap();
            child.wait().unwrap();
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(signal, Some(libc::SIGTERM));
}

#[test]
fn ps_lists_the_live_stack() {
    let e = env();
    let out = devdeck(&e, &["ps", "--json"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("\"web\""),
        "{}",
        text(&out.stdout)
    );
}

#[test]
fn disk_ranks_stopped_worktrees_and_ls_all_json_opts_in_to_totals() {
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let e = Env {
        runtime: root.join("r"),
        config: root.join("config.toml"),
        _dir: dir,
    };
    let shop = root.join("shop");
    let api = shop.join("api");
    let worker = shop.join("worker");
    let archive = root.join("archive");
    fs::create_dir_all(api.join(".devenv/state")).unwrap();
    fs::create_dir_all(worker.join("node_modules")).unwrap();
    fs::create_dir_all(archive.join(".venv")).unwrap();
    let init = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&shop)
        .output()
        .unwrap();
    assert!(init.status.success(), "{}", text(&init.stderr));
    fs::write(api.join(".devenv/state/db"), vec![1; 128 * 1024]).unwrap();
    fs::write(worker.join("node_modules/pkg"), [1; 8192]).unwrap();
    fs::write(archive.join(".venv/lib"), [1; 4096]).unwrap();
    fs::write(
        root.join("allowed"),
        format!(
            "{}\n{}\n{}\n",
            api.display(),
            worker.display(),
            archive.display()
        ),
    )
    .unwrap();
    let output = |args: &[&str]| {
        command(&e, args)
            .env("DEVDECK_AVAILABLE", "1")
            .env("DEVENV_HOME", &root)
            .env("DEVDECK_PIN", &api)
            .output()
            .unwrap()
    };
    let run = |args: &[&str]| {
        let output = output(args);
        assert!(output.status.success(), "{}", text(&output.stderr));
        output.stdout
    };
    let json =
        |args: &[&str]| serde_json::from_slice::<Vec<serde_json::Value>>(&run(args)).unwrap();
    let du = json(&["du", "--json"]);
    assert_eq!(du.len(), 2, "{du:?}");
    assert_eq!(du[0]["path"], shop.to_str().unwrap());
    assert_eq!(du[1]["path"], archive.to_str().unwrap());
    let blocks = |p: &Path, paths: &[&str]| -> u64 {
        paths
            .iter()
            .map(|part| fs::metadata(p.join(part)).unwrap().blocks() * 512)
            .sum()
    };
    let shop_bytes = blocks(
        &shop,
        &[
            "api/.devenv",
            "api/.devenv/state",
            "api/.devenv/state/db",
            "worker/node_modules",
            "worker/node_modules/pkg",
        ],
    );
    let archive_bytes = blocks(&archive, &[".venv", ".venv/lib"]);
    assert_eq!(du[0]["disk_bytes"], shop_bytes);
    assert_eq!(du[1]["disk_bytes"], archive_bytes);
    let mut listed = json(&["ls", "--all", "--json", "--disk"]);
    assert_eq!(listed.len(), 3, "{listed:?}");
    for (p, bytes) in [
        (&api, shop_bytes),
        (&worker, shop_bytes),
        (&archive, archive_bytes),
    ] {
        let row = listed
            .iter()
            .find(|r| r["root"] == p.to_str().unwrap())
            .unwrap();
        assert_eq!(row["disk_bytes"], bytes);
        assert_eq!(row["live"], false);
        assert!(
            du.iter().any(|d| d["disk_bytes"] == bytes
                && d["stacks"].as_array().unwrap().contains(&row["id"]))
        );
    }
    for row in &mut listed {
        row.as_object_mut().unwrap().remove("disk_bytes");
    }
    assert_eq!(json(&["ls", "--all", "--json"]), listed);
    let default = json(&["ls", "--json"]);
    assert_eq!(default.len(), 1);
    assert!(default[0].get("disk_bytes").is_none());
    for (args, missing) in [
        (["ls", "--all", "--disk"], "--json"),
        (["ls", "--json", "--disk"], "--all"),
    ] {
        let rejected = output(&args);
        let error = text(&rejected.stderr);
        assert_eq!(rejected.status.code(), Some(2), "{error}");
        assert!(
            error.contains("required") && error.contains(missing),
            "{error}"
        );
    }
    let du_text = run(&["du"]);
    let du_text = text(&du_text);
    assert!(
        du_text.find(shop.to_str().unwrap()).unwrap()
            < du_text.find(archive.to_str().unwrap()).unwrap()
    );
    let ls_text = run(&["ls", "--all"]);
    let ls_text = text(&ls_text);
    assert!(ls_text.lines().next().unwrap().contains("DISK"));
    for (checkout, stack_path) in [(&shop, &api), (&shop, &worker), (&archive, &archive)] {
        let du_line = du_text
            .lines()
            .find(|l| l.ends_with(checkout.to_str().unwrap()))
            .unwrap();
        let disk = du_line.trim_start().split_once("  ").unwrap().0;
        assert!(
            ls_text.contains(&format!("{disk}  {}", stack_path.display())),
            "{ls_text}"
        );
    }
}

#[test]
fn grep_exits_0_on_a_match_1_on_none_and_2_on_an_error() {
    let e = env();
    let hit = devdeck(&e, &["logs", "web", "--grep", "timeout"]);
    assert_eq!(hit.status.code(), Some(0), "{}", text(&hit.stderr));
    assert!(text(&hit.stdout).contains("ERROR db timeout"));

    let none = devdeck(&e, &["logs", "web", "--grep", "nothing-like-this"]);
    assert_eq!(none.status.code(), Some(1));
    assert!(
        text(&none.stderr).is_empty(),
        "no match is quiet: {}",
        text(&none.stderr)
    );

    let err = devdeck(&e, &["logs", "no-such-process", "--grep", "x"]);
    assert_eq!(err.status.code(), Some(2));
    assert!(
        text(&err.stderr).starts_with("devdeck: "),
        "{}",
        text(&err.stderr)
    );
}

#[test]
fn config_check_exits_1_on_a_broken_file() {
    let e = env();
    std::fs::write(&e.config, "not_a_setting = 1\n").unwrap();
    let out = devdeck(&e, &["config", "--check"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    std::fs::write(&e.config, "").unwrap();
    let out = devdeck(&e, &["config", "--check"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
}

#[test]
fn output_into_a_closed_pipe_exits_quietly() {
    use std::io::Read;
    use std::process::Stdio;
    let env = env();
    let mut child = command(&env, &["logs", "web", "--tail", "100000"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Read one byte, then close the pipe like `head -c1`.
    let mut out = child.stdout.take().unwrap();
    out.read_exact(&mut [0u8; 1]).unwrap();
    drop(out);
    let mut err = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    let status = child.wait().unwrap();
    assert_eq!(err, "", "nothing on stderr");
    assert_eq!(
        status.code(),
        Some(141),
        "128 + SIGPIPE, as a shell tool exits"
    );
}

#[test]
fn snapshot_keys_never_copy_to_the_clipboard() {
    let e = env();
    // Over SSH devdeck copies with OSC 52 on stdout rather than pbcopy, so a copy would
    // show up in the output here instead of reaching this machine's clipboard.
    let out = command(&e, &["snapshot", "--demo", "--keys", "Y", "80x24"])
        .env("SSH_CONNECTION", "test")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.contains("\x1b]52"), "snapshot copied: {text:?}");
    assert!(text.contains("devdeck"), "{text}");
}
