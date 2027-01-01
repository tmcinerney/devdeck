//! Exercise the installed-script interface in real shells, using only local fixtures.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;

struct Manager {
    child: Child,
    _offline: Option<UnixListener>,
}

impl Manager {
    fn new(root: &Path, runtime: &Path, names: Option<&[&str]>) -> Self {
        std::fs::create_dir_all(runtime).unwrap();
        let child = Command::new("sleep")
            .arg("60")
            .current_dir(root)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        std::fs::write(runtime.join("native-manager.pid"), child.id().to_string()).unwrap();
        let listener = UnixListener::bind(runtime.join("native.sock")).unwrap();
        let offline = if let Some(names) = names {
            let processes: Vec<_> = names
                .iter()
                .map(|name| json!({"name": name, "phase": "ready"}))
                .collect();
            let reply = json!({"status": "process_list", "processes": processes}).to_string();
            std::thread::spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    let mut request = String::new();
                    if BufReader::new(&stream).read_line(&mut request).is_ok() {
                        assert_eq!(request.trim(), r#"{"command":"list"}"#);
                        let _ = writeln!(stream, "{reply}");
                    }
                }
            });
            None
        } else {
            Some(listener)
        };
        Self {
            child,
            _offline: offline,
        }
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    managers: Vec<Manager>,
}

impl Fixture {
    fn new() -> Self {
        // macOS has a short Unix socket path limit.
        let dir = tempfile::Builder::new()
            .prefix("dct")
            .tempdir_in("/tmp")
            .unwrap();
        symlink(env!("CARGO_BIN_EXE_devdeck"), dir.path().join("devdeck")).unwrap();
        std::fs::create_dir_all(dir.path().join("shop-login/.git")).unwrap();
        let mut fixture = Self {
            dir,
            managers: Vec::new(),
        };
        fixture.managers.push(fixture.manager(
            "shop-login/api",
            "a",
            Some(&[
                "worker-api",
                "web-api",
                "shared",
                "api",
                "literal $cash;[ok] it's \"quoted\"!",
                "--all",
                "line\nbreak",
            ]),
        ));
        fixture.managers.push(fixture.manager(
            "ops team",
            "b",
            Some(&["worker-ops", "web-ops", "shared"]),
        ));
        fixture
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn manager(&self, folder: &str, id: &str, names: Option<&[&str]>) -> Manager {
        let root = self.path().join(folder);
        std::fs::create_dir_all(&root).unwrap();
        Manager::new(
            &root,
            &self.path().join(format!("r/devenv-{id}/processes")),
            names,
        )
    }

    fn command(&self, executable: &str) -> Command {
        let path = std::env::var_os("PATH").unwrap();
        let path = std::env::join_paths(
            std::iter::once(PathBuf::from(self.path())).chain(std::env::split_paths(&path)),
        )
        .unwrap();
        let mut cmd = Command::new(executable);
        cmd.env_clear()
            .env("TERM", "xterm-256color")
            .env(
                "LC_ALL",
                if cfg!(target_os = "macos") {
                    "en_US.UTF-8"
                } else {
                    "C.UTF-8"
                },
            )
            .env("FIXTURE_DEVDECK", env!("CARGO_BIN_EXE_devdeck"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", path)
            .env("HOME", self.path())
            .env("XDG_CONFIG_HOME", self.path().join("config"))
            .env("DEVDECK_CONFIG", self.path().join("none.toml"))
            .env("DEVDECK_RUNTIME_DIRS", self.path().join("r"))
            .env("DEVDECK_WORKTREES", "0")
            .env("DEVDECK_AVAILABLE", "0")
            .current_dir(self.path());
        cmd
    }

    fn record_shell_calls(&self) {
        let wrapper = self.path().join("devdeck");
        std::fs::remove_file(&wrapper).unwrap();
        std::fs::write(
            &wrapper,
            r#"#!/bin/sh
if [ -n "$DEVDECK_COMPLETE" ]; then
    printf '%s' "$#" > "$HOME/callback-argc"
elif [ "$1" != completions ]; then
    printf '%s\0' "$@" > "$HOME/submitted.tmp"
    mv "$HOME/submitted.tmp" "$HOME/submitted"
    exit
fi
exec "$FIXTURE_DEVDECK" "$@"
"#,
        )
        .unwrap();
        std::fs::set_permissions(wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn git(&self, path: &str, args: &[&str]) {
        let out = self
            .command("git")
            .current_dir(self.path().join(path))
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn stopped_folders(&self) -> Manager {
        let live = self.path().join("live/sibling");
        let dormant = self.path().join("stopped/sibling");
        std::fs::create_dir_all(&live).unwrap();
        self.git("live/sibling", &["init", "-b", "main"]);
        std::fs::write(live.join("devenv.nix"), "{}").unwrap();
        self.git("live/sibling", &["add", "devenv.nix"]);
        self.git(
            "live/sibling",
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-m",
                "fixture",
            ],
        );
        self.git(
            "live/sibling",
            &["worktree", "add", "-b", "topic", dormant.to_str().unwrap()],
        );

        let trusted = self.path().join("trusted");
        let devenv_home = self.path().join("devenv-home");
        std::fs::create_dir_all(&trusted).unwrap();
        std::fs::create_dir_all(&devenv_home).unwrap();
        std::fs::write(
            devenv_home.join("allowed"),
            format!("{}\n", trusted.display()),
        )
        .unwrap();
        self.manager("live/sibling", "d", Some(&["sibling-worker"]))
    }

    fn fish_request(&self, args: &[&str]) -> String {
        self.request(self.command("devdeck"), args)
    }

    fn request(&self, mut cmd: Command, args: &[&str]) -> String {
        let mut child = cmd
            .env("DEVDECK_COMPLETE", "fish")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        {
            let mut stdin = child.stdin.take().unwrap();
            for arg in args {
                write!(stdin, "{arg}\0").unwrap();
            }
        }
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert!(
            output.stderr.is_empty(),
            "{:?}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }
}

#[test]
fn completion_does_not_wait_for_an_offline_manager_or_use_another_stack_in_its_place() {
    let fixture = Fixture::new();
    let _offline = fixture.manager("offline", "c", None);
    let started = Instant::now();
    assert_eq!(
        fixture.fish_request(&["devdeck", "logs", "-s", "offline", "worker"]),
        ""
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "completion waited for an offline socket"
    );
    let available = fixture.fish_request(&["devdeck", "logs", "worker"]);
    assert_eq!(available, "worker-api\nworker-ops\n");
    assert_eq!(fixture.fish_request(&["devdeck", "logs", "shared"]), "");
    assert_eq!(
        fixture.fish_request(&["devdeck", "logs", "-s", "missing", "worker"]),
        ""
    );
    let for_action = fixture.fish_request(&["devdeck", "restart", "-s", "shop-login/api", ""]);
    assert!(for_action.starts_with("worker-api\nweb-api\nshared\n"));
    assert!(
        !for_action
            .lines()
            .any(|line| line == "--all" || line == "break")
    );

    // No runtime directories at all. Flags still come from clap.
    std::fs::rename(fixture.path().join("r"), fixture.path().join("disabled")).unwrap();
    assert_eq!(fixture.fish_request(&["devdeck", "ps", "--stack", ""]), "");
    assert!(
        fixture
            .fish_request(&["devdeck", "logs", "--tai"])
            .starts_with("--tail\t")
    );
}

#[test]
fn incomplete_worktree_discovery_does_not_publish_wrong_stack_ids() {
    let fixture = Fixture::new();
    let _sibling = fixture.stopped_folders();
    let git = fixture.path().join("git");
    std::fs::write(&git, "#!/bin/sh\nexec sleep 10\n").unwrap();
    std::fs::set_permissions(git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cmd = fixture.command("devdeck");
    cmd.env("DEVDECK_WORKTREES", "1");
    let start = Instant::now();
    assert_eq!(
        fixture.request(cmd, &["devdeck", "ps", "--stack", "sib"]),
        ""
    );
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "completion waited for git"
    );
}

struct Terminal<'a> {
    fixture: &'a Fixture,
    server: String,
}

impl Terminal<'_> {
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = self.fixture.command("tmux");
        cmd.args(["-L", &self.server, "-f", "/dev/null"]).args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> String {
        let out = self.command(args).output().unwrap();
        assert!(
            out.status.success(),
            "tmux {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn wait_for(&self, text: &str) {
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            let screen = self.run(&["capture-pane", "-p"]);
            if screen.contains(text) {
                return;
            }
            assert!(Instant::now() < until, "expected {text:?} in:\n{screen}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn tab(&self, typed: &str, completed: &str) {
        self.run(&["send-keys", "-l", typed]);
        self.run(&["send-keys", "Tab"]);
        self.wait_for(completed);
        self.run(&["send-keys", "C-u"]);
    }

    fn submit_completion(&self, typed: &str, expected: &[&str]) {
        let submitted = self.fixture.path().join("submitted");
        let argc = self.fixture.path().join("callback-argc");
        for path in [&submitted, &argc] {
            if path.exists() {
                std::fs::remove_file(path).unwrap();
            }
        }
        self.run(&["send-keys", "-l", typed]);
        self.run(&["send-keys", "Tab", "Enter"]);
        let until = Instant::now() + Duration::from_secs(3);
        let actual = loop {
            if let Ok(bytes) = std::fs::read(&submitted) {
                break bytes;
            }
            assert!(
                Instant::now() < until,
                "no submitted argv:\n{}",
                self.run(&["capture-pane", "-p"])
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        let expected = expected
            .iter()
            .map(|arg| format!("{arg}\0"))
            .collect::<String>();
        assert_eq!(actual, expected.as_bytes());
        assert_eq!(
            std::fs::read_to_string(argc).unwrap(),
            "0",
            "completion should take stdin, not argv"
        );
    }
}

impl Drop for Terminal<'_> {
    fn drop(&mut self) {
        let _ = self.command(&["kill-server"]).output();
    }
}

fn shell(name: &str, args: &[&str], setup: &str) {
    let fixture = Fixture::new();
    let _offline = fixture.manager("db:backup", "c", None);
    let _sibling = fixture.stopped_folders();
    let _unicode = fixture.manager("café", "e", Some(&["unicode-worker"]));
    fixture.record_shell_calls();
    let executable = if name == "bash" {
        std::env::var("DEVDECK_TEST_BASH").unwrap_or_else(|_| name.into())
    } else {
        name.into()
    };
    let available = |bin: &str| {
        fixture
            .command("sh")
            .args(["-c", "command -v -- \"$1\"", "sh", bin])
            .output()
            .is_ok_and(|o| o.status.success())
    };
    if !available("tmux") || !available(&executable) {
        assert!(
            std::env::var_os("DEVDECK_TEST_SHELLS").is_none(),
            "need {executable} and tmux"
        );
        eprintln!("skipping: {executable} or tmux is not installed (use devenv shell)");
        return;
    }
    let terminal = Terminal {
        fixture: &fixture,
        server: format!("devdeck-completion-{}-{name}", std::process::id()),
    };
    let mut start = vec!["new-session", "-d", "-x", "160", "-y", "24", &executable];
    start.extend_from_slice(args);
    terminal.run(&start);
    let config = if name == "fish" {
        "set -gx DEVDECK_WORKTREES 1; set -gx DEVDECK_AVAILABLE 1; set -gx DEVENV_HOME $HOME/devenv-home"
    } else {
        "export DEVDECK_WORKTREES=1 DEVDECK_AVAILABLE=1 DEVENV_HOME=$HOME/devenv-home"
    };
    terminal.run(&["send-keys", "-l", &format!("{config}; {setup}")]);
    terminal.run(&["send-keys", "Enter"]);
    terminal.wait_for("\ntest>");
    terminal.tab("devdeck log", "test> devdeck logs");
    terminal.tab("devdeck logs --tai", "test> devdeck logs --tail");
    terminal.tab(
        "devdeck ps --stack shop-l",
        "test> devdeck ps --stack shop-login/api",
    );
    terminal.tab(
        "devdeck ps --stack=shop-l",
        "test> devdeck ps --stack=shop-login/api",
    );
    terminal.tab(
        "devdeck ps --stack db:ba",
        "test> devdeck ps --stack db:backup",
    );
    terminal.tab(
        "devdeck logs --stack=shop-login/api worker-",
        "test> devdeck logs --stack=shop-login/api worker-api",
    );
    terminal.tab(
        "devdeck restart -s 'ops team' worker-",
        "test> devdeck restart -s 'ops team' worker-ops",
    );
    terminal.tab(
        "devdeck logs worker-api web-",
        "test> devdeck logs worker-api web-api",
    );
    terminal.tab(
        "devdeck port -sshop-login/api web-",
        "test> devdeck port -sshop-login/api web-api",
    );
    // Fish supplies only the portion of the buffer before the cursor to completers.
    if name != "fish" {
        let suffix = " --stack shop-login/api";
        terminal.run(&["send-keys", "-l", &format!("devdeck logs worker-{suffix}")]);
        let mut left = vec!["send-keys"];
        left.extend(std::iter::repeat_n("Left", suffix.len()));
        terminal.run(&left);
        terminal.run(&["send-keys", "Tab"]);
        terminal.wait_for("test> devdeck logs worker-api");
        terminal.run(&["send-keys", "C-e", "C-u"]);
    }
    terminal.run(&["send-keys", "-l", "cd shop-login/api"]);
    terminal.run(&["send-keys", "Enter"]);
    terminal.tab("devdeck logs worker-", "test> devdeck logs worker-api");
    terminal.tab(
        "devdeck logs -s café unicode-",
        "test> devdeck logs -s café unicode-worker",
    );
    terminal.tab("devdeck ps --stack caf", "test> devdeck ps --stack café");
    if name == "bash" {
        let suffix = " --json";
        terminal.run(&[
            "send-keys",
            "-l",
            &format!("devdeck logs -s café unicode-{suffix}"),
        ]);
        let mut left = vec!["send-keys"];
        left.extend(std::iter::repeat_n("Left", suffix.len()));
        terminal.run(&left);
        terminal.run(&["send-keys", "Tab"]);
        terminal.wait_for("test> devdeck logs -s café unicode-worker");
        terminal.run(&["send-keys", "C-e", "C-u"]);
    }
    terminal.tab(
        "devdeck logs -s sibling:main sibling-",
        "test> devdeck logs -s sibling:main sibling-worker",
    );
    terminal.tab(
        "devdeck ps --stack sibl",
        "test> devdeck ps --stack sibling:main",
    );
    terminal.tab(
        "devdeck up --stack sibl",
        "test> devdeck up --stack sibling:topic",
    );
    terminal.tab("devdeck up sib", "test> devdeck up sibling:topic");
    terminal.tab(
        "devdeck tasks --stack tru",
        "test> devdeck tasks --stack trusted",
    );
    terminal.tab(
        "devdeck tasks --stack sibling:to",
        "test> devdeck tasks --stack sibling:topic",
    );

    // Check the final argv, not just the displayed line: the process must not gain a
    // directory slash or expand shell syntax, and the callback must not expose the line.
    terminal.run(&["send-keys", "-l", "cd .."]);
    terminal.run(&["send-keys", "Enter"]);
    terminal.submit_completion("devdeck logs ap", &["logs", "api"]);
    let literal = ["logs", "literal $cash;[ok] it's \"quoted\"!"];
    terminal.submit_completion("devdeck logs lite", &literal);
    if name == "bash" {
        terminal.submit_completion("devdeck logs \"lite", &literal);
        terminal.submit_completion("devdeck logs 'lite", &literal);
    }
}

#[test]
fn bash_completes_on_tab() {
    shell(
        "bash",
        &["--norc", "--noprofile"],
        "eval \"$(devdeck completions bash)\"; PS1='test> '",
    );
}

#[test]
fn zsh_completes_on_the_first_tab_after_autoload() {
    shell(
        "zsh",
        &["-f"],
        "devdeck completions zsh > _devdeck; fpath=($PWD $fpath); autoload -Uz compinit; compinit -D -u; bindkey -e; PS1='test> '",
    );
}

#[test]
fn fish_completes_on_tab() {
    shell(
        "fish",
        &["--no-config"],
        "devdeck completions fish | source; set -g fish_autosuggestion_enabled 0; function fish_prompt; printf 'test> '; end",
    );
}
