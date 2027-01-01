//! End-to-end tests: run the real binary in a real terminal (tmux), press keys and read
//! the screen back. They cover what render tests can't: handing the terminal to a child
//! and taking it back, Ctrl-C, and leaving the terminal as it was found.
//!
//! No real stacks are touched: devdeck sees one pinned folder in a temp directory, and
//! `devenv` is a script that records how it was called. Skipped when tmux is missing.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

struct Tmux {
    socket: String,
    dir: tempfile::TempDir,
}

impl Tmux {
    fn cmd(&self, args: &[&str]) -> Output {
        Command::new("tmux")
            .args(["-L", &self.socket, "-f", "/dev/null"])
            .args(args)
            .output()
            .expect("run tmux")
    }

    fn screen(&self) -> String {
        String::from_utf8_lossy(&self.cmd(&["capture-pane", "-p", "-t", "e2e"]).stdout).into_owned()
    }

    fn keys(&self, keys: &[&str]) {
        let mut args = vec!["send-keys", "-t", "e2e"];
        args.extend_from_slice(keys);
        self.cmd(&args);
    }

    fn flag(&self, name: &str) -> String {
        let f = format!("#{{{name}}}");
        String::from_utf8_lossy(&self.cmd(&["display", "-p", "-t", "e2e", &f]).stdout)
            .trim()
            .to_string()
    }

    /// Wait until the screen shows `text`, or fail with what it shows instead.
    fn wait_for(&self, text: &str) -> String {
        self.wait_until(text, || {
            let screen = self.screen();
            screen.contains(text).then_some(screen)
        })
    }

    fn wait_for_flag(&self, name: &str, value: &str) {
        self.wait_until(&format!("{name}={value}"), || {
            (self.flag(name) == value).then_some(())
        });
    }

    fn wait_until<T>(&self, label: &str, mut observe: impl FnMut() -> Option<T>) -> T {
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(value) = observe() {
                return value;
            }
            if Instant::now() > until {
                panic!(
                    "timed out waiting for {label:?}; the screen shows:\n{}",
                    self.screen()
                );
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The devenv commands devdeck ran, leaving out the `devenv version` check made at
    /// start: it reads, and these tests are about what acts on stacks.
    fn calls(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .filter(|l| *l != "version")
            .map(|l| format!("{l}\n"))
            .collect()
    }

    fn version_checked(&self) -> bool {
        std::fs::read_to_string(self.dir.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .any(|l| l == "version")
    }
}

impl Drop for Tmux {
    fn drop(&mut self) {
        self.cmd(&["kill-server"]);
    }
}

fn have_tmux() -> bool {
    Command::new("tmux")
        .arg("-V")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A fake devenv manager for one process, `web`: a runtime folder whose socket this
/// test process serves, with this process's pid, so discovery sees a live stack.
fn fake_manager(runtime: &Path) {
    use std::io::{BufRead, BufReader, Write};
    // Unix socket paths are limited to about 100 bytes, so keep the names short.
    let procs = runtime.join("devenv-e/processes");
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
                let reply = if req.contains("\"list\"") {
                    format!(r#"{{"status":"process_list","processes":[{web}]}}"#)
                } else if req.contains("\"logs\"") {
                    r#"{"status":"process_logs","stdout":"hello from web","stderr":""}"#.into()
                } else if req.contains("\"attach\"") {
                    let _ = writeln!(conn, r#"{{"event":"snapshot","processes":[{web}]}}"#);
                    std::thread::sleep(Duration::from_secs(120));
                    return;
                } else {
                    r#"{"status":"ok"}"#.into()
                };
                let _ = writeln!(conn, "{reply}");
            });
        }
    });
}

/// Start devdeck in a 120x32 tmux pane, with a pinned stopped stack named `shop`, a live
/// one served by `fake_manager`, and a fake devenv. The pane stays open after devdeck
/// exits and prints its exit status.
fn start(name: &str) -> Tmux {
    start_with(name, "")
}

/// `start`, running `devdeck ARGS`.
fn start_with(name: &str, args: &str) -> Tmux {
    start_fixture(name, args, |root, _| fake_manager(&root.join("r")))
}

fn start_fixture(name: &str, args: &str, prepare: impl FnOnce(&Path, &Path)) -> Tmux {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let stack = root.join("shop");
    std::fs::create_dir_all(&stack).unwrap();
    std::fs::create_dir_all(root.join("r")).unwrap();
    prepare(root, &stack);
    let devenv = root.join("devenv");
    let calls = root.join("calls");
    std::fs::write(
        &devenv,
        format!(
            "#!/bin/sh\n\
             echo \"$*\" >> '{calls}'\n\
             if [ \"$1\" = version ]; then\n\
               echo 'devenv {version}'; exit 0\n\
             fi\n\
             if [ \"$1 $2\" = 'processes attach' ]; then\n\
               echo FAKE-ATTACH-OPEN\n\
               trap 'echo FAKE-ATTACH-CLOSED; exit 130' INT\n\
               while :; do sleep 0.1; done\n\
             fi\n\
             if [ \"$1 $2 $3\" = 'tasks list --json' ]; then\n\
               echo '[{{\"name\":\"app:build\",\"description\":\"Build the app\",\"type\":\"oneshot\",\"hasExec\":true}},{{\"name\":\"devenv:enterShell\",\"type\":\"oneshot\"}}]'\n\
             fi\n\
             if [ \"$1 $2\" = 'tasks run' ]; then\n\
               echo FAKE-TASK-OUTPUT; echo FAKE-TASK-STDERR >&2; exit 0\n\
             fi\n\
             if [ \"$1\" = shell ]; then\n\
               echo \"FAKE-SHELL-OPEN in $(basename \"$PWD\")\"\n\
               trap 'echo FAKE-SHELL-INT' INT\n\
               while :; do read line || continue; [ \"$line\" = exit ] && exit 0; done\n\
             fi\n",
            calls = calls.display(),
            version = devdeck::protocol::SUPPORTED_DEVENV,
        ),
    )
    .unwrap();
    make_executable(&devenv);
    let editor = root.join("editor");
    std::fs::write(
        &editor,
        "#!/bin/sh\necho \"FAKE-EDITOR on $(basename \"$1\")\"\nread line\n",
    )
    .unwrap();
    make_executable(&editor);

    let bin = env!("CARGO_BIN_EXE_devdeck");
    let env = [
        ("DEVDECK_CONFIG", root.join("none.toml")),
        ("DEVDECK_PIN", stack.clone()),
        ("DEVDECK_RUNTIME_DIRS", root.join("r")),
        ("DEVDECK_DEVENV", devenv.clone()),
        ("DEVDECK_WORKTREES", PathBuf::from("0")),
        ("DEVDECK_HTTP", PathBuf::from("0")),
        ("DEVDECK_NOTIFY", PathBuf::from("0")),
        ("DEVDECK_AVAILABLE", PathBuf::from("0")),
        ("DEVENV_HOME", root.join("devenv-home")),
        ("XDG_CACHE_HOME", root.join("cache")),
        ("VISUAL", editor.clone()),
        ("TERM", PathBuf::from("xterm-256color")),
    ];
    let env: Vec<String> = env
        .iter()
        .map(|(k, v)| format!("{k}='{}'", v.display()))
        .collect();
    let script = format!(
        // The wrapper shell is in the pane's foreground group, so it gets Ctrl-C too;
        // dash (Ubuntu's sh) exits on it, closing the pane. A trap keeps it waiting,
        // and handlers are reset on exec, so devdeck still starts with default SIGINT.
        "trap : INT; env -u SSH_CONNECTION PATH='{}':\"$PATH\" {} '{bin}' {args}; echo DEVDECK-EXIT=$?; sleep 60",
        root.display(),
        env.join(" ")
    );
    let t = Tmux {
        socket: format!("devdeck-e2e-{}-{name}", std::process::id()),
        dir,
    };
    let out = t.cmd(&[
        "new-session",
        "-d",
        "-s",
        "e2e",
        "-x",
        "120",
        "-y",
        "32",
        "-c",
        t.dir.path().to_str().unwrap(),
        // E2E_SH picks the wrapper shell, e.g. /bin/dash to match Ubuntu locally.
        &std::env::var("E2E_SH").unwrap_or_else(|_| "sh".into()),
        "-c",
        &script,
    ]);
    assert!(
        out.status.success(),
        "tmux: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    t
}

fn make_executable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

macro_rules! need_tmux {
    () => {
        if !have_tmux() {
            eprintln!("skipping: tmux is not installed (it comes with the devenv shell)");
            return;
        }
    };
}

#[test]
fn service_urls_only_handoff_on_explicit_keyboard_or_mouse_open() {
    need_tmux!();
    let t = start_fixture("service-urls", "", |root, stack| {
        std::fs::write(
            stack.join("devdeck.targets.toml"),
            "[[targets]]\nlabel = 'Backend'\nurl = 'http://localhost:8000/api'\n\
             [[targets]]\nlabel = 'Sign-in'\nurl = 'https://login.example.test/sign-in'\n\
             [[targets]]\nlabel = 'Invalid target'\nurl = 'file:///tmp/do-not-open'\n",
        )
        .unwrap();
        let opener = root.join(if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        });
        std::fs::write(
            &opener,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$#\" \"$@\" >> '{}'\n",
                root.join("opened").display()
            ),
        )
        .unwrap();
        make_executable(&opener);
    });
    let calls = t.dir.path().join("opened");
    let expect_calls = |expected: &str| {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let got = std::fs::read_to_string(&calls).unwrap_or_default();
            if got == expected {
                break;
            }
            assert!(
                Instant::now() < until,
                "opener calls: {got:?}, expected {expected:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let click = |text: &str| {
        let screen = t.wait_for(text);
        let (y, line) = screen
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains(text))
            .unwrap();
        let prefix = &line[..line.find(text).unwrap()];
        let x = unicode_width::UnicodeWidthStr::width(prefix);
        let sgr = format!("\x1b[<0;{};{}M\x1b[<0;{};{}m", x + 1, y + 1, x + 1, y + 1);
        assert!(
            t.cmd(&["send-keys", "-t", "e2e", "-l", &sgr])
                .status
                .success()
        );
    };

    assert!(
        t.cmd(&["resize-window", "-t", "e2e", "-x", "80", "-y", "24"])
            .status
            .success()
    );
    t.wait_for("○ shop stopped");
    t.wait_for("u URLs");
    assert!(!calls.exists(), "discovery opened a URL");
    // Startup status can replace the short-lived toggle message before we capture it.
    t.wait_for_flag("mouse_any_flag", "1");
    t.keys(&["m"]);
    t.wait_for_flag("mouse_any_flag", "0");
    t.keys(&["u", "Down", "Enter"]);
    let screen = t.wait_for("▸ Sign-in");
    assert!(
        screen.contains("https://login.example.test/sign-in")
            && screen.contains("1 invalid entry skipped"),
        "{screen}"
    );
    assert!(
        !screen.contains("file:///") && !calls.exists(),
        "a non-open action sent a URL:\n{screen}"
    );
    t.keys(&["o"]);
    t.wait_for("URL sent");
    let first = "1\nhttps://login.example.test/sign-in\n";
    expect_calls(first);
    t.keys(&["Escape"]);
    t.wait_for("q quit");
    t.keys(&["m"]);
    t.wait_for_flag("mouse_any_flag", "1");

    assert!(
        t.cmd(&["resize-window", "-t", "e2e", "-x", "120", "-y", "32"])
            .status
            .success()
    );
    t.wait_for("┌ Stacks");
    click("u URLs");
    click("https://login.example.test/sign-in");
    t.wait_for("▸ Sign-in");
    click("http://localhost:8000/api");
    t.wait_for("▸ Backend");
    assert_eq!(
        std::fs::read_to_string(&calls).unwrap(),
        first,
        "row click opened a URL"
    );
    click("o open URL");
    expect_calls(&format!("{first}1\nhttp://localhost:8000/api\n"));
    click("esc close");
    t.wait_for("q quit");
    t.keys(&["q"]);
    t.wait_for("DEVDECK-EXIT=0");
    assert_eq!(t.flag("alternate_on"), "0");
    assert_eq!(t.flag("mouse_any_flag"), "0");
    assert_eq!(t.calls(), "", "URL actions invoked devenv");
}

#[test]
fn worktrees_show_and_remeasure_disk_for_a_stopped_stack() {
    need_tmux!();
    let state = ".devenv/state/db";
    let t = start_fixture("worktree-disk", "", |_, stack| {
        let git = Command::new("git")
            .args(["init", "-q"])
            .current_dir(stack)
            .output()
            .unwrap();
        assert!(
            git.status.success(),
            "git init: {}",
            String::from_utf8_lossy(&git.stderr)
        );
        std::fs::create_dir_all(stack.join(".devenv/state")).unwrap();
        std::fs::write(stack.join(state), vec![1; 1024 * 1024]).unwrap();
    });
    t.wait_for("shop");
    t.keys(&["B"]);
    t.wait_for("1.0 MiB");
    let first = t.wait_for("r refresh");
    assert!(
        first.contains("Worktrees") && first.contains("shop stopped"),
        "{first}"
    );
    t.keys(&["B"]);
    t.wait_for("q quit");
    t.keys(&["m"]);
    t.wait_for("mouse off");
    t.keys(&["B"]);
    t.wait_for("1.0 MiB");
    std::fs::write(
        t.dir.path().join("shop").join(state),
        vec![1; 2 * 1024 * 1024],
    )
    .unwrap();
    t.keys(&["r"]);
    t.wait_for("2.0 MiB");
    t.keys(&["B"]);
    t.wait_for("q quit");
    t.keys(&["q"]);
    t.wait_for("DEVDECK-EXIT=0");
    assert_eq!(t.flag("alternate_on"), "0");
    assert_eq!(t.calls(), "");
}

#[test]
fn worktrees_keeps_failures_visible_in_an_80x24_terminal() {
    need_tmux!();
    let t = start_fixture("worktrees-narrow", "demo", |_, _| {});
    let resized = t.cmd(&["resize-window", "-t", "e2e", "-x", "80", "-y", "24"]);
    assert!(
        resized.status.success(),
        "{}",
        String::from_utf8_lossy(&resized.stderr)
    );
    t.wait_for("5 stacks");
    t.keys(&["B"]);
    let text = t.wait_for("2/3 failing");
    let failing = text
        .lines()
        .find(|l| l.contains("2/3 failing"))
        .expect(&text);
    assert!(
        failing.contains("✕ shop-check…") && failing.contains("2.3 GiB"),
        "{failing}"
    );
    t.keys(&["B", "q"]);
    t.wait_for("DEVDECK-EXIT=0");
    assert_eq!(t.flag("alternate_on"), "0");
}

#[test]
fn attach_then_ctrl_c_returns_to_the_dashboard_and_q_restores_the_terminal() {
    need_tmux!();
    let t = start("attach");
    t.wait_for("Stacks");
    t.wait_for("shop");
    // The live stack sorts first and its one process is selected.
    t.wait_for("hello from web");
    assert_eq!(
        t.flag("alternate_on"),
        "1",
        "the dashboard uses the alternate screen"
    );

    // Some state that must survive the trip: a level filter.
    t.keys(&["E"]);
    t.wait_for("warnings and errors");

    t.keys(&["a"]);
    let screen = t.wait_for("FAKE-ATTACH-OPEN");
    assert!(
        screen.contains("Ctrl-C returns to devdeck"),
        "attach says how to get back:\n{screen}"
    );
    assert_eq!(t.flag("alternate_on"), "0", "attach gets the normal screen");

    t.keys(&["C-c"]);
    // Wait for the status line, the last thing drawn on the way back: "Stacks" alone can
    // match a frame that is still being painted.
    let screen = t.wait_for("back from attach");
    assert!(screen.contains("shop"), "back on the dashboard:\n{screen}");
    assert!(
        screen.contains("warnings and errors") && screen.contains("back from attach"),
        "the dashboard comes back as it was:\n{screen}"
    );
    assert_eq!(t.flag("alternate_on"), "1");
    assert!(
        !t.screen().contains("DEVDECK-EXIT"),
        "Ctrl-C in attach must not quit devdeck"
    );

    t.keys(&["q"]);
    let screen = t.wait_for("DEVDECK-EXIT=0");
    assert!(
        screen.contains("FAKE-ATTACH-CLOSED"),
        "the child got Ctrl-C:\n{screen}"
    );
    assert_eq!(t.flag("alternate_on"), "0", "alternate screen left");
    assert_eq!(t.flag("cursor_flag"), "1", "cursor shown again");
    assert_eq!(t.flag("mouse_any_flag"), "0", "mouse capture released");

    let calls = t.calls();
    assert_eq!(calls.trim(), "processes attach", "devenv calls: {calls}");
    assert!(
        t.version_checked(),
        "devdeck checks devenv's version at start"
    );
}

#[test]
fn ctrl_c_on_the_dashboard_quits_without_stopping_anything() {
    need_tmux!();
    let t = start("ctrlc");
    t.wait_for("shop");
    t.keys(&["C-c"]);
    t.wait_for("DEVDECK-EXIT=0");
    assert_eq!(t.flag("alternate_on"), "0");
    assert_eq!(t.flag("cursor_flag"), "1");
    assert_eq!(t.calls(), "", "Ctrl-C ran devenv: {}", t.calls());
}

#[test]
fn sigterm_and_sighup_restore_the_terminal() {
    need_tmux!();
    for (sig, code) in [("TERM", 143), ("HUP", 129)] {
        let t = start(&format!("sig{sig}"));
        t.wait_for("shop");
        assert_eq!(t.flag("alternate_on"), "1");
        let shell = t.flag("pane_pid");
        let out = Command::new("pkill")
            .args([&format!("-{sig}"), "-P", &shell])
            .output()
            .unwrap();
        assert!(out.status.success(), "pkill found no devdeck under {shell}");
        t.wait_for(&format!("DEVDECK-EXIT={code}"));
        assert_eq!(
            t.flag("alternate_on"),
            "0",
            "SIG{sig}: alternate screen left"
        );
        assert_eq!(t.flag("cursor_flag"), "1", "SIG{sig}: cursor shown again");
        assert_eq!(t.flag("mouse_any_flag"), "0", "SIG{sig}: mouse released");
        assert_eq!(t.calls(), "", "SIG{sig} ran devenv: {}", t.calls());
    }
}

#[test]
fn tasks_list_lazily_run_in_the_overlay_and_esc_returns() {
    need_tmux!();
    let t = start("tasks");
    t.wait_for("shop");
    assert_eq!(t.calls(), "", "nothing asks devenv before b");

    t.keys(&["b"]);
    let screen = t.wait_for("Build the app");
    assert!(
        !screen.contains("devenv:enterShell"),
        "devenv's own tasks are hidden:\n{screen}"
    );
    // One Enter picks the task; the second runs it.
    t.keys(&["Enter"]);
    t.wait_for("enter again runs app:build");
    assert_eq!(
        t.calls().trim(),
        "tasks list --json",
        "one Enter ran a task"
    );
    t.keys(&["Enter"]);
    let screen = t.wait_for("app:build done in");
    assert!(screen.contains("FAKE-TASK-OUTPUT"), "{screen}");
    assert!(screen.contains("FAKE-TASK-STDERR"), "{screen}");

    t.keys(&["Escape"]);
    t.wait_for("Stacks");
    assert!(!t.screen().contains("Tasks · shop"), "the overlay closed");

    // A second b reads the cached list: devenv is asked once.
    t.keys(&["b"]);
    t.wait_for("Build the app");
    t.keys(&["Escape"]);
    t.keys(&["C-c"]);
    t.wait_for("DEVDECK-EXIT=0");
    assert_eq!(
        t.calls().trim(),
        "tasks list --json\ntasks run app:build",
        "devenv calls"
    );
}

#[test]
fn shell_and_editor_borrow_the_terminal_and_give_it_back() {
    need_tmux!();
    let t = start("shell");
    t.wait_for("hello from web");
    // State that must survive: a level filter, and the stopped stack selected.
    t.keys(&["E"]);
    t.wait_for("warnings and errors");
    t.keys(&["]"]);
    t.wait_for("Stopped. Press S");

    t.keys(&["!"]);
    let screen = t.wait_for("FAKE-SHELL-OPEN in shop");
    assert!(screen.contains("exit (or Ctrl-D) returns"), "{screen}");
    assert_eq!(
        t.flag("alternate_on"),
        "0",
        "the shell gets the normal screen"
    );
    // Ctrl-C belongs to the shell; devdeck stays.
    t.keys(&["C-c"]);
    t.wait_for("FAKE-SHELL-INT");
    t.keys(&["exit", "Enter"]);
    let screen = t.wait_for("back from devenv shell in shop");
    assert!(screen.contains("warnings and errors"), "{screen}");
    assert!(screen.contains("Stopped. Press S"), "{screen}");
    assert!(!t.screen().contains("DEVDECK-EXIT"));

    // No editor configured: $VISUAL in the terminal, on the stack's folder.
    t.keys(&["i"]);
    t.wait_for("FAKE-EDITOR on shop");
    t.keys(&["Enter"]);
    t.wait_for("back from");
    t.keys(&["q"]);
    t.wait_for("DEVDECK-EXIT=0");
    assert_eq!(t.flag("alternate_on"), "0");
    assert_eq!(t.calls().trim(), "shell", "devenv calls");
}

#[test]
fn demo_runs_without_devenv_and_never_calls_it() {
    need_tmux!();
    let t = start_with("demo", "demo");
    t.wait_for("shop-checkout");
    for key in ["S", "D", "x", "a", "r"] {
        t.keys(&[key]);
        std::thread::sleep(Duration::from_millis(150));
    }
    t.wait_for("demo: r acts on real stacks");
    t.keys(&["q"]);
    t.wait_for("DEVDECK-EXIT=0");
    assert_eq!(t.flag("alternate_on"), "0", "alternate screen left");
    assert_eq!(t.flag("mouse_any_flag"), "0", "mouse capture released");
    assert_eq!(t.calls(), "", "the demo ran devenv: {}", t.calls());
}
