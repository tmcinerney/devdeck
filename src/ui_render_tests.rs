//! Render tests: drive the dashboard with keys and compare whole frames with reviewed
//! snapshots (`cargo insta review` after a deliberate change). Frames come from made-up
//! stacks, never this machine's, and the config is always the defaults.

use super::*;
use crate::protocol::{Phase, PortBinding};
use ratatui::backend::TestBackend;
use ratatui::style::Color;

const W: u16 = 120;
const H: u16 = 32;

fn app() -> App {
    let (tx, _rx) = mpsc::sync_channel(QUEUE);
    App::new(Mode::Dashboard, tx)
}

/// The `snapshot --demo` dashboard.
fn demo() -> App {
    let mut app = app();
    load_demo(&mut app);
    app
}

fn proc_(name: &str, phase: Phase, ports: &[(&str, u16)]) -> ProcessInfo {
    ProcessInfo {
        name: name.into(),
        phase,
        restart_count: 0,
        ports: ports
            .iter()
            .map(|(n, p)| PortBinding {
                name: (*n).into(),
                port: *p,
            })
            .collect(),
    }
}

/// One stack with required processes ready, one optional process never started and one
/// stopped, and logs at every level, some as JSON.
fn app_stack() -> App {
    let mut app = app();
    app.host = "dev@laptop".into();
    app.http_running = true;
    let stack = Stack {
        root: PathBuf::from("/home/dev/src/app"),
        runtime: Some(PathBuf::from("/tmp/devenv-test-app")),
        pid: Some(1),
        worktree: Some(PathBuf::from("/home/dev/src/app")),
        branch: Some("main".into()),
        pinned: false,
        live: true,
        unresponsive: false,
        orphan: false,
        dormant: false,
        profile: None,
        tag: None,
        processes: vec![
            proc_("api", Phase::Ready, &[("http", 8000)]),
            proc_("worker", Phase::Ready, &[]),
            proc_("docs", Phase::NotStarted, &[("http", 4000)]),
            proc_("storybook", Phase::Stopped, &[("http", 6006)]),
        ],
        error: None,
        binding: None,
        owner: None,
    };
    let key = stack.key();
    app.attached.insert(key.clone(), 0);
    app.logs_live.insert(key.clone());
    let lines = [
        (
            "api",
            LogStream::Stderr,
            "[2026-01-02 10:00:00] [INFO] Booting worker with pid 42",
        ),
        ("api", LogStream::Stdout, "DEBUG cache warmed in 12ms"),
        (
            "api",
            LogStream::Stderr,
            "[WARNING] Reloader is on. Use in development only!",
        ),
        (
            "api",
            LogStream::Stdout,
            r#"{"level":"info","msg":"GET /health","status":200,"ts":"2026-01-02T10:00:01Z"}"#,
        ),
        (
            "api",
            LogStream::Stdout,
            r#"{"levelname":"error","message":"payment failed","order":1042}"#,
        ),
        (
            "api",
            LogStream::Stderr,
            "ERROR could not reach the queue: connection refused",
        ),
        (
            "worker",
            LogStream::Stdout,
            "INFO  listening on queues: emails",
        ),
    ];
    for (p, stream, text) in lines {
        app.push_log((key.clone(), p.into()), stream, text.into());
    }
    app.handle_msg(Msg::Stacks(vec![stack]));
    app.status = None;
    app
}

fn keys(app: &mut App, keys: &str) {
    for c in keys.chars() {
        let code = match c {
            '\t' => KeyCode::Tab,
            '\n' => KeyCode::Enter,
            '\x1b' => KeyCode::Esc,
            c => KeyCode::Char(c),
        };
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }
}

fn draw(app: &App, w: u16, h: u16) -> ratatui::buffer::Buffer {
    let mut term = ratatui::Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    term.backend().buffer().clone()
}

/// The frame as text, trailing spaces trimmed.
fn frame(app: &App, w: u16, h: u16) -> String {
    let buf = draw(app, w, h);
    let mut out = String::new();
    for y in 0..h {
        let line: String = (0..w).map(|x| buf[(x, y)].symbol()).collect();
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// The colour of the first cell of the row showing `needle`.
fn colour_of(app: &App, needle: &str) -> Color {
    let buf = draw(app, W, H);
    for y in 0..H {
        let line: String = (0..W).map(|x| buf[(x, y)].symbol()).collect();
        if let Some(byte) = line.find(needle) {
            let x = line[..byte].chars().count() as u16;
            return buf[(x, y)].fg;
        }
    }
    panic!("{needle:?} is not on screen:\n{}", frame(app, W, H));
}

#[test]
fn demo_dashboard() {
    insta::assert_snapshot!(frame(&demo(), W, H));
}

#[test]
fn demo_dashboard_fits_80x24() {
    insta::assert_snapshot!(frame(&demo(), 80, 24));
}

#[test]
fn demo_worktrees_show_disk_at_wide_and_80_columns() {
    let mut app = demo();
    app.demo = true;
    let before = frame(&app, W, H);
    keys(&mut app, "B");
    insta::assert_snapshot!("demo_worktrees_wide", frame(&app, W, H));
    keys(&mut app, "\x1b");
    assert_eq!(frame(&app, W, H), before);
    keys(&mut app, "mB");
    assert!(!app.mouse);
    app.status = None; // The transient mouse hint has cleared.
    let narrow = frame(&app, 80, 24);
    let failing = narrow
        .lines()
        .find(|l| l.contains("2/3 failing"))
        .expect(&narrow);
    assert!(
        failing.contains("✕ shop-check…") && failing.contains("2.3 GiB"),
        "{failing}"
    );
    assert!(
        narrow.contains("r refresh") && narrow.contains("esc close"),
        "{narrow}"
    );
    insta::assert_snapshot!("demo_worktrees_80x24", narrow);
}

#[test]
fn service_urls_keyboard_keeps_log_state_and_uses_only_the_selected_stack() {
    let scrub_path = |text: &str| {
        let header = text.lines().nth(2).unwrap();
        let (title, _) = header.split_once(" · /").unwrap();
        text.replacen(header, &format!("{title} · <stack folder>"), 1)
    };
    let mut app = app_stack();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("app");
    let other = temp.path().join("other");
    let empty = temp.path().join("empty");
    for folder in [&root, &other, &empty] {
        std::fs::create_dir(folder).unwrap();
    }
    let name = crate::service_urls::FILE;
    std::fs::write(
        root.join(name),
        format!(
            "[[targets]]\nlabel = 'Backend'\nurl = 'http://localhost:8000/api'\n\
             [[targets]]\nlabel = 'Sign-in {}'\nurl = 'https://login.example.test/sign-in'\n\
             [[targets]]\nlabel = 'hidden-label'\nurl = 'https://example.test/?token=hidden-value'\n",
            "長い名前".repeat(25)
        ),
    )
    .unwrap();
    std::fs::write(
        other.join(name),
        "[[targets]]\nlabel = 'Other backend'\nurl = 'http://localhost:8100/'\n",
    )
    .unwrap();
    app.stacks[0].root = root;
    for root in [other, empty] {
        app.stacks.push(Stack {
            root,
            ..Stack::default()
        });
    }
    keys(&mut app, "1l/warning\nkm");
    assert!(!app.mouse);
    app.status = None;
    let before = frame(&app, 80, 24);
    assert!(
        before.contains("u URLs") && before.contains("filter: /warning"),
        "{before}"
    );
    keys(&mut app, "uj");
    let narrow = frame(&app, 80, 24);
    assert!(
        narrow.contains("▸ Sign-in") && narrow.contains('…'),
        "{narrow}"
    );
    assert!(
        narrow.contains("https://login.example.test/sign-in"),
        "{narrow}"
    );
    assert!(!narrow.contains("hidden-"), "{narrow}");
    assert!(
        narrow.contains("o open URL") && narrow.contains("esc close"),
        "{narrow}"
    );
    insta::assert_snapshot!("service_urls_narrow", scrub_path(&narrow));

    keys(&mut app, "\x1b");
    assert_eq!(frame(&app, 80, 24), before);
    keys(&mut app, "2u");
    let wide = frame(&app, W, H);
    assert!(
        wide.contains("Service URLs · other") && wide.contains("http://localhost:8100/"),
        "{wide}"
    );
    assert!(!wide.contains("login.example.test"), "{wide}");

    keys(&mut app, "\x1b3uo");
    let empty = frame(&app, 80, 24);
    assert!(!empty.contains("o open URL"), "{empty}");
    insta::assert_snapshot!("service_urls_missing", scrub_path(&empty));

    let path = app.stack().unwrap().root.join(name);
    std::fs::write(path, "[[targets]]\nlabel = 'private-invalid-value").unwrap();
    keys(&mut app, "\x1buo");
    let broken = frame(&app, 80, 24);
    assert!(
        broken.contains("Expected TOML with [[targets]] entries."),
        "{broken}"
    );
    assert!(
        !broken.contains("private-invalid-value") && !broken.contains("o open URL"),
        "{broken}"
    );
}

#[test]
fn service_urls_mouse_selects_and_opens_separately() {
    fn mouse(app: &mut App, needle: &str, kind: MouseEventKind) -> String {
        let text = frame(app, W, H);
        let (row, line) = text
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains(needle))
            .expect(&text);
        let column = line[..line.find(needle).unwrap()].width() as u16;
        app.handle_mouse(MouseEvent {
            kind,
            row: row as u16,
            column,
            modifiers: KeyModifiers::NONE,
        });
        frame(app, W, H)
    }
    let mut app = demo();
    app.demo = true;
    keys(&mut app, "5");
    let click = MouseEventKind::Down(MouseButton::Left);
    let opened = mouse(&mut app, "u URLs", click);
    assert!(
        opened.contains("Service URLs · billing") && opened.contains("▸ Backend"),
        "{opened}"
    );
    let selected = mouse(&mut app, "https://login.example.test/sign-in", click);
    assert!(
        selected.contains("▸ Sign-in") && !selected.contains("URL not opened"),
        "{selected}"
    );
    let scrolled = mouse(&mut app, "▸ Sign-in", MouseEventKind::ScrollUp);
    assert!(scrolled.contains("▸ Backend"), "{scrolled}");
    insta::assert_snapshot!("service_urls_wide", scrolled);
    let attempted = mouse(&mut app, "o open URL", click);
    assert!(attempted.contains("preview: URL not opened"), "{attempted}");
    let closed = mouse(&mut app, "esc close", click);
    assert!(
        closed.contains("q quit") && !closed.contains("Service URLs · billing"),
        "{closed}"
    );
}

#[test]
fn service_urls_scrolls_past_one_screen() {
    let mut app = app_stack();
    let temp = tempfile::tempdir().unwrap();
    let text = (1..=40)
        .map(|i| format!("[[targets]]\nlabel = 'Service {i}'\nurl = 'https://example.test/{i}'\n"))
        .collect::<String>();
    std::fs::write(temp.path().join(crate::service_urls::FILE), text).unwrap();
    app.stacks[0].root = temp.path().to_path_buf();
    keys(&mut app, "u");
    assert!(frame(&app, 80, 24).contains("▸ Service 1"));
    keys(&mut app, &"j".repeat(45));
    let last = frame(&app, 80, 24);
    assert!(
        last.contains("▸ Service 40") && last.contains("40 of 40 URLs"),
        "{last}"
    );
    assert!(
        last.contains("o open URL") && last.contains("esc close"),
        "{last}"
    );
}

#[test]
fn optional_processes_never_started_and_stopped() {
    // Required processes are ready; one optional process never started and one was
    // stopped. Neither counts against the stack, which reads 2/2 and ready.
    insta::assert_snapshot!(frame(&app_stack(), W, H));
}

#[test]
fn help_overlay() {
    let mut app = demo();
    keys(&mut app, "?");
    insta::assert_snapshot!(frame(&app, W, 50));
}

#[test]
fn help_fits_80x24_by_scrolling_and_any_other_key_closes_it() {
    let mut app = demo();
    keys(&mut app, "?");
    let first = frame(&app, 80, 24);
    assert!(first.contains("j/k scroll · esc close"), "{first}");
    assert!(!first.contains("quit (stacks keep running)"));
    for _ in 0..60 {
        keys(&mut app, "j");
        frame(&app, 80, 24);
    }
    let last = frame(&app, 80, 24);
    assert!(last.contains("quit (stacks keep running)"), "{last}");
    assert!(
        last.contains("stack URLs: j/k select, o open, Esc close"),
        "{last}"
    );
    // Scrolling past the end costs nothing: one k moves up at once.
    keys(&mut app, "k");
    assert_ne!(frame(&app, 80, 24), last);
    keys(&mut app, "x");
    assert!(!app.help, "any other key closes help");
    assert!(app.confirm.is_none(), "and doesn't act");
}

#[test]
fn help_uses_two_columns_when_wide() {
    let mut app = demo();
    keys(&mut app, "?");
    let text = frame(&app, 160, 40);
    let row = text.lines().find(|l| l.contains("Move")).unwrap();
    assert!(row.contains("Logs"), "{row}");
    assert!(text.contains("esc close") && !text.contains("j/k scroll ·"));
}

fn footer(app: &App, w: u16) -> String {
    frame(app, w, H)
        .lines()
        .nth(H as usize - 1)
        .unwrap()
        .to_string()
}

#[test]
fn footer_follows_the_focused_pane_and_always_ends_with_help_and_quit() {
    let mut app = app_stack();
    for w in [80, 120, 200] {
        for focus in [Focus::Stacks, Focus::Processes, Focus::Logs] {
            app.focus = focus;
            let f = footer(&app, w);
            assert!(
                f.trim_end().ends_with("? help  q quit"),
                "{w} cols, {focus:?}: {f}"
            );
        }
    }
    app.focus = Focus::Processes;
    let f = footer(&app, 120);
    assert!(f.contains("r restart") && f.contains("o open"), "{f}");
    app.focus = Focus::Logs;
    let f = footer(&app, 120);
    for hint in ["y copy screen", "Y copy all 6", "/ filter", "E level"] {
        assert!(f.contains(hint), "logs footer lacks {hint:?}: {f}");
    }
}

#[test]
fn keys_that_cannot_act_are_left_out_and_say_why_when_pressed() {
    let mut app = app_stack();
    app.focus = Focus::Processes;
    // api is ready: S has nothing to start.
    let f = footer(&app, 200);
    assert!(!f.contains("S start") && f.contains("s stop"), "{f}");
    keys(&mut app, "S");
    assert!(footer(&app, 200).contains("api is already running. r restarts it."));

    // docs has a port but was never started: no open, no stop, S starts it.
    keys(&mut app, "jj");
    let f = footer(&app, 200);
    assert!(f.contains("S start"), "{f}");
    assert!(!f.contains("o open") && !f.contains("s stop"), "{f}");
    keys(&mut app, "o");
    assert!(footer(&app, 200).contains("docs isn't running. S starts it."));
    keys(&mut app, "s");
    assert!(footer(&app, 200).contains("docs is already stopped."));

    // worker has no port at all.
    keys(&mut app, "k");
    keys(&mut app, "y");
    assert!(footer(&app, 200).contains("worker has no port to open."));

    // A stopped stack: S starts it, the rest wait.
    app.stacks[0].live = false;
    let f = footer(&app, 200);
    assert!(
        f.contains("S start stack") && !f.contains("r restart"),
        "{f}"
    );
    keys(&mut app, "r");
    assert!(footer(&app, 200).contains("app is stopped. S starts it."));
}

#[test]
fn y_copies_the_line_the_selection_or_the_screen_and_says_how_many() {
    let mut app = app_stack();
    app.focus = Focus::Logs;
    let copied = || {
        crate::actions::COPIED
            .with(|c| c.borrow().clone())
            .unwrap_or_default()
    };
    // Nothing highlighted: the screen.
    footer(&app, 200);
    keys(&mut app, "y");
    assert_eq!(copied().lines().count(), 6);
    assert!(footer(&app, 200).contains("copied 6 lines: the lines on screen"));
    // A highlighted line: just that one.
    keys(&mut app, "k");
    assert!(footer(&app, 200).contains("y copy line"));
    keys(&mut app, "y");
    assert_eq!(copied().lines().count(), 1);
    assert!(footer(&app, 200).contains("copied 1 line"));
    // A V selection: the selection.
    keys(&mut app, "Vkk");
    assert!(
        footer(&app, 200).contains("y copy 3 lines"),
        "{}",
        footer(&app, 200)
    );
    keys(&mut app, "y");
    assert_eq!(copied().lines().count(), 3);
    // Y: everything that passes the filter.
    keys(&mut app, "EY");
    assert!(footer(&app, 200).contains("copied 3 lines: every line that passes the filter"));
}

#[test]
fn level_filter_cycles_through_warnings_and_errors() {
    let mut app = app_stack();
    keys(&mut app, "E");
    insta::assert_snapshot!("level_warn", frame(&app, W, H));
    keys(&mut app, "E");
    insta::assert_snapshot!("level_error", frame(&app, W, H));
    keys(&mut app, "E");
    assert!(
        !frame(&app, W, H).contains("· errors"),
        "a third E shows everything"
    );
}

#[test]
fn log_lines_are_coloured_by_their_level_not_their_stream() {
    let app = app_stack();
    let t = &app.theme;
    // stderr at INFO is normal text; only WARN and ERROR stand out.
    assert_eq!(colour_of(&app, "Booting worker"), t.text);
    assert_eq!(colour_of(&app, "[WARNING] Reloader"), t.attention);
    assert_eq!(colour_of(&app, "ERROR could not reach"), t.error);
    assert_eq!(colour_of(&app, "ERROR payment failed"), t.error);
}

#[test]
fn json_lines_are_compacted() {
    let text = frame(&app_stack(), W, H);
    assert!(text.contains("INFO GET /health  status=200"), "{text}");
    assert!(text.contains("ERROR payment failed  order=1042"), "{text}");
    assert!(!text.contains("\"ts\""), "timestamps are dropped: {text}");
}

#[test]
fn c_clears_the_process_pane_and_capital_c_clears_everything() {
    let mut app = app_stack();
    // Select the api process (logs follow the selection).
    keys(&mut app, "l");
    assert_eq!(app.proc().unwrap().name, "api");
    keys(&mut app, "c");
    let text = frame(&app, W, H);
    assert!(
        !text.contains("Booting worker"),
        "api's pane is empty:\n{text}"
    );
    insta::assert_snapshot!("after_c", text);

    keys(&mut app, "A");
    assert!(
        frame(&app, W, H).contains("listening on queues"),
        "worker's lines stay"
    );
    keys(&mut app, "C");
    assert!(
        !frame(&app, W, H).contains("listening on queues"),
        "C clears every process"
    );
}

#[test]
fn restart_seam_marks_a_restarted_stack() {
    let mut app = app_stack();
    let key = app.stacks[0].key();
    app.mark_seam(&key, "── stack restarted ──");
    keys(&mut app, "l");
    let text = frame(&app, W, H);
    assert!(text.contains("── stack restarted ──"), "{text}");
    assert!(!text.contains("may repeat"), "{text}");
}

#[test]
fn a_asks_to_attach_to_the_selected_stack() {
    // The dashboard hands the terminal to `devenv processes attach` and is started
    // again when that returns (main.rs; the e2e test covers the round trip).
    let mut app = app_stack();
    let exit = app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
    assert!(matches!(exit, Some(Exit::Attach(root)) if root == app.stacks[0].root));
}

/// The logs pane text of a frame, borders and the left column removed.
fn logs_text(app: &App) -> String {
    frame(app, W, H)
        .lines()
        .skip(9)
        .map(|l| l.chars().skip(37).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn empty_log_panes_say_why_and_what_to_press() {
    // Every line hidden by the level filter.
    let mut app = app_stack();
    app.focus = Focus::Processes;
    keys(&mut app, "j"); // worker: one INFO line
    assert_eq!(app.proc().unwrap().name, "worker");
    keys(&mut app, "EE");
    let text = logs_text(&app);
    assert!(
        text.contains("No lines match; 1 line hidden. E shows every level."),
        "{text}"
    );

    // An optional process that was never started, and one that was stopped.
    keys(&mut app, "Ej");
    assert_eq!(app.proc().unwrap().name, "docs");
    assert!(logs_text(&app).contains("docs has not been started. S starts it."));
    keys(&mut app, "j");
    assert!(logs_text(&app).contains("storybook is stopped. S starts it."));

    // A running process with nothing yet.
    let mut app = app_stack();
    app.logs.clear();
    assert!(logs_text(&app).contains("No output yet."));

    // A stopped stack.
    let mut app = app_stack();
    app.stacks[0].live = false;
    app.logs.clear();
    let text = logs_text(&app);
    assert!(text.contains("app is stopped. S starts it."), "{text}");
}

/// A manager on a Unix socket that speaks enough of devenv's protocol: `list`, `logs`
/// (the last `lines` of each stream) and `attach` (a snapshot, then a short replay).
fn fake_manager(dir: &Path, stdout: Vec<String>, replay: Vec<&'static str>) -> PathBuf {
    fake_manager_logging(dir, stdout, replay, None)
}

/// As `fake_manager`, and after the replay logs a live line every `tick`, if given.
fn fake_manager_logging(
    dir: &Path,
    stdout: Vec<String>,
    replay: Vec<&'static str>,
    tick: Option<Duration>,
) -> PathBuf {
    use std::io::{BufRead, BufReader, Write};
    let sock = dir.join("native.sock");
    let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { return };
            let mut req = String::new();
            BufReader::new(&conn).read_line(&mut req).unwrap();
            let req: serde_json::Value = serde_json::from_str(&req).unwrap();
            let proc_ = r#"{"name":"api","phase":"ready","restart_count":0,"ports":[]}"#;
            match req["command"].as_str().unwrap() {
                "list" => {
                    writeln!(conn, r#"{{"status":"process_list","processes":[{proc_}]}}"#).unwrap();
                }
                "logs" => {
                    let n = req["lines"].as_u64().unwrap() as usize;
                    let tail = &stdout[stdout.len().saturating_sub(n)..];
                    let reply = serde_json::json!({
                        "status": "process_logs",
                        "stdout": tail.join("\n"),
                        "stderr": "",
                    });
                    writeln!(conn, "{reply}").unwrap();
                }
                "attach" => {
                    // devenv's order: the snapshot, then its replay in one burst.
                    writeln!(conn, r#"{{"event":"snapshot","processes":[{proc_}]}}"#).unwrap();
                    for line in &replay {
                        let ev = serde_json::json!({
                            "event": "log", "name": "api", "stream": "stdout", "line": line,
                        });
                        writeln!(conn, "{ev}").unwrap();
                    }
                    match tick {
                        Some(tick) => {
                            for i in 0..600 {
                                let ev = serde_json::json!({
                                    "event": "log", "name": "api", "stream": "stdout",
                                    "line": format!("live {i}"),
                                });
                                if writeln!(conn, "{ev}").is_err() {
                                    break;
                                }
                                thread::sleep(tick);
                            }
                        }
                        // Hold the stream open like a live manager.
                        None => thread::sleep(Duration::from_secs(30)),
                    }
                }
                other => panic!("unexpected {other}"),
            }
        }
    });
    sock
}

#[test]
fn opening_a_stack_loads_its_history_not_just_devenvs_replay() {
    let dir = tempfile::tempdir().unwrap();
    let history: Vec<String> = (1..=500).map(|i| format!("line {i}")).collect();
    // devenv replays its last lines (here 3), one newer than the read saw.
    let sock = fake_manager(
        dir.path(),
        history,
        vec!["line 499", "line 500", "line 501"],
    );
    let (tx, rx) = mpsc::sync_channel(QUEUE);
    let key = PathBuf::from("/fake");
    spawn_attach(tx, key.clone(), 1, sock, 400);

    let mut app = app_stack();
    let stack_key = app.stacks[0].key();
    app.attached.insert(stack_key.clone(), 1);
    app.logs_live.remove(&stack_key);
    let until = Instant::now() + Duration::from_secs(10);
    while !app.logs_live.contains(&stack_key) && Instant::now() < until {
        if let Ok(msg) = rx.recv_timeout(Duration::from_millis(100)) {
            // Route the fake stack's events to the test stack.
            let msg = match msg {
                Msg::Backlog(_, g, l) => Msg::Backlog(stack_key.clone(), g, l),
                Msg::Attach(_, g, e) => Msg::Attach(stack_key.clone(), g, e),
                other => other,
            };
            app.handle_msg(msg);
        }
    }
    let texts: Vec<&str> = app.logs[&(stack_key.clone(), "api".to_string())]
        .iter()
        .map(|l| l.text.as_str())
        .collect();
    // app_stack's own 6 api lines come first; then 101..=500 read, then 501 replayed.
    let loaded = &texts[6..];
    assert_eq!(loaded.len(), 401, "400 read + 1 newer, nothing twice");
    assert_eq!(loaded[0], "line 101");
    assert_eq!(loaded[400], "line 501");
    assert!(
        frame(&app, W, H).contains("407 lines"),
        "{}",
        frame(&app, W, H)
    );
}

#[test]
fn page_keys_and_the_wheel_reach_the_oldest_line() {
    let mut app = app_stack();
    let key = (app.stacks[0].key(), "api".to_string());
    for i in 0..300 {
        app.push_log(key.clone(), LogStream::Stdout, format!("old {i}"));
    }
    app.focus = Focus::Logs;
    frame(&app, W, H);
    for _ in 0..50 {
        app.handle_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE));
        frame(&app, W, H);
    }
    let text = frame(&app, W, H);
    assert!(
        text.contains("Booting worker"),
        "PgUp reaches the oldest line"
    );
    // Paging past the top costs nothing: one PgDn leaves the top.
    app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
    assert!(!frame(&app, W, H).contains("Booting worker"));
    app.handle_key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::NONE));
    assert!(frame(&app, W, H).contains("old 299"));
}

#[test]
fn logs_title_counts_lines_and_what_a_filter_hides() {
    let mut app = app_stack();
    assert!(frame(&app, W, H).contains("· 6 lines ·"));
    keys(&mut app, "E");
    assert!(frame(&app, W, H).contains("· 3 of 6 lines ·"));
    assert_eq!(thousands(1834), "1,834");
    assert_eq!(thousands(1_000_000), "1,000,000");
    assert_eq!(thousands(12), "12");
}

#[test]
fn processes_that_are_off_are_dimmed_named_in_words_and_counted_on_the_stack() {
    let app = app_stack();
    let text = frame(&app, W, H);
    assert!(text.contains("2 off · main"), "{text}");
    assert!(text.contains("○ not started") && !text.contains("not_started"));
    let t = &app.theme;
    assert_eq!(colour_of(&app, "storybook"), t.muted().fg.unwrap());
    assert_ne!(colour_of(&app, "worker"), t.muted().fg.unwrap());
}

#[test]
fn no_color_draws_without_colour_and_selection_still_shows() {
    let mut app = app_stack();
    app.theme = crate::theme::MONO;
    let buf = draw(&app, W, H);
    for y in 0..H {
        for x in 0..W {
            let c = &buf[(x, y)];
            assert_eq!(
                (c.fg, c.bg),
                (Color::Reset, Color::Reset),
                "colour at {x},{y}"
            );
        }
    }
    // The selected process row in the focused pane is reverse video.
    let text = frame(&app, W, H);
    let y = text.lines().position(|l| l.contains("▸api")).unwrap() as u16;
    let x = text.lines().nth(y as usize).unwrap().find("api").unwrap() as u16;
    let x = text.lines().nth(y as usize).unwrap()[..x as usize]
        .chars()
        .count() as u16;
    assert!(
        buf[(x, y)]
            .modifier
            .contains(ratatui::style::Modifier::REVERSED)
    );
}

#[test]
fn text_uses_the_terminals_own_foreground() {
    let app = app_stack();
    assert_eq!(colour_of(&app, "worker"), Color::Reset);
}

#[test]
fn wrapped_lines_break_between_words_and_mark_their_continuation() {
    let mut app = app_stack();
    let key = (app.stacks[0].key(), "api".to_string());
    let long = "ERROR the payment provider rejected the card for order 1042 because the billing address did not match";
    app.push_log(key, LogStream::Stdout, long.into());
    let text = logs_text(&app);
    assert!(text.contains("↳ "), "{text}");
    for word in ["provider", "rejected", "billing", "address"] {
        assert!(text.contains(word), "{word} was split:\n{text}");
    }
}

#[test]
fn cut_lines_scroll_sideways_with_the_arrows() {
    let mut app = app_stack();
    let key = (app.stacks[0].key(), "api".to_string());
    let long = format!("start {} END-OF-LINE", "x".repeat(150));
    app.push_log(key, LogStream::Stdout, long);
    app.focus = Focus::Logs;
    keys(&mut app, "w");
    assert!(!logs_text(&app).contains("END-OF-LINE"));
    assert!(footer(&app, 200).contains("←/→ scroll sideways"));
    for _ in 0..12 {
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    }
    let text = frame(&app, W, H);
    assert!(
        text.contains("END-OF-LINE") && text.contains("from column 97"),
        "{text}"
    );
    for _ in 0..12 {
        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    }
    assert_eq!(
        app.focus,
        Focus::Logs,
        "← scrolls back before it leaves the pane"
    );
    app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    assert_eq!(app.focus, Focus::Processes);
}

#[test]
fn times_are_blank_for_history_and_replay_and_set_for_live_lines() {
    for history in [0, 400] {
        let dir = tempfile::tempdir().unwrap();
        let read: Vec<String> = (1..=10).map(|i| format!("line {i}")).collect();
        let sock = fake_manager(dir.path(), read, vec!["line 9", "line 10"]);
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        spawn_attach(tx, PathBuf::from("/fake"), 1, sock, history);
        let mut app = app_stack();
        app.logs.clear();
        let key = app.stacks[0].key();
        app.attached.insert(key.clone(), 1);
        app.logs_live.remove(&key);
        let until = Instant::now() + Duration::from_secs(10);
        while !app.logs_live.contains(&key) && Instant::now() < until {
            if let Ok(msg) = rx.recv_timeout(Duration::from_millis(100)) {
                app.handle_msg(match msg {
                    Msg::Backlog(_, g, l) => Msg::Backlog(key.clone(), g, l),
                    Msg::Attach(_, g, e) => Msg::Attach(key.clone(), g, e),
                    other => other,
                });
            }
        }
        // A line that arrives now is live.
        app.handle_msg(Msg::Attach(
            key.clone(),
            1,
            AttachEvent::Log {
                name: "api".into(),
                stream: LogStream::Stdout,
                line: "fresh".into(),
            },
        ));
        let buf = &app.logs[&(key.clone(), "api".to_string())];
        let (old, new): (Vec<_>, Vec<_>) = buf.iter().partition(|l| l.text != "fresh");
        assert!(!old.is_empty(), "history {history}: nothing loaded");
        assert!(
            old.iter().all(|l| l.at.is_none()),
            "history {history}: stamped"
        );
        assert!(new[0].at.is_some(), "live line has a time");
        let expect = if history == 0 { 2 } else { 10 };
        assert_eq!(old.len(), expect, "history {history}");
    }
}

#[test]
fn every_phase_shows_how_long_it_has_lasted_when_wide() {
    let mut app = app_stack();
    let key = app.stacks[0].key();
    let procs = app.stacks[0].processes.clone();
    app.note_phases(&key, &procs);
    let text = frame(&app, W, H);
    // "≥": the phase began before devdeck was watching.
    assert!(text.contains("● ready ≥0s"), "{text}");
    assert!(text.contains("○ stopped ≥0s"), "{text}");
    assert!(
        !text.contains("not started ≥"),
        "never started has no age:\n{text}"
    );
}

#[test]
fn narrow_strip_keeps_the_selected_stacks_glyph_and_count() {
    let app = demo();
    let text = frame(&app, 80, 24);
    let strip = text.lines().nth(1).unwrap();
    assert!(strip.contains("● shop 3/3"), "{strip}");
}

#[test]
fn esc_never_quits_and_only_enter_confirms() {
    let mut app = app_stack();
    assert!(
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .is_none()
    );
    assert!(footer(&app, 200).contains("q quits"));
    // R asks first; y no longer confirms.
    keys(&mut app, "R");
    assert!(app.confirm.is_some());
    keys(&mut app, "y");
    assert!(app.confirm.is_none());
    assert!(footer(&app, 200).contains("cancelled"));
    keys(&mut app, "R");
    assert!(frame(&app, W, H).contains("enter  confirm"));
}

#[test]
fn header_names_the_filters_that_hide_log_lines() {
    let mut app = app_stack();
    let header = |app: &App| frame(app, 160, H).lines().next().unwrap().to_string();
    assert!(!header(&app).contains("filter:"));
    app.focus = Focus::Logs;
    keys(&mut app, "EL");
    app.search = Some("timeout".into());
    let h = header(&app);
    assert!(
        h.contains("filter: /timeout, warnings and errors, stdout only"),
        "{h}"
    );
}

#[test]
fn a_failed_action_shows_its_cause_not_just_what_was_tried() {
    let (tx, rx) = mpsc::sync_channel(QUEUE);
    let mut app = App::new(Mode::Dashboard, tx);
    let dir = tempfile::tempdir().unwrap();
    // A launch prefix that doesn't exist: the spawn fails with an OS error.
    let target = crate::actions::Target {
        root: dir.path().to_path_buf(),
        socket: None,
        prefix: vec!["/nonexistent/devenv-wrapper".into()],
        shared_folder: false,
    };
    app.run_action(target, crate::actions::Action::Up);
    let msg = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    app.handle_msg(msg);
    let status = footer(&app, 200);
    assert!(status.contains("No such file or directory"), "{status}");
}

#[test]
fn a_failed_attach_says_why_once_not_on_every_retry() {
    let mut app = app_stack();
    let key = app.stacks[0].key();
    app.attached.insert(key.clone(), 1);
    let why = Some("connect to native.sock: Connection refused".to_string());
    app.handle_msg(Msg::AttachClosed(key.clone(), 1, why.clone()));
    assert!(
        footer(&app, 200)
            .contains("live logs stopped (connect to native.sock: Connection refused); retrying"),
        "{}",
        footer(&app, 200)
    );
    app.status = None;
    app.attached.insert(key.clone(), 2);
    app.handle_msg(Msg::AttachClosed(key, 2, why));
    assert!(!footer(&app, 200).contains("live logs stopped"));
}

#[test]
fn keys_follow_the_layout_of_the_frame_drawn_not_the_terminal() {
    // Narrow: the stack list is a tab strip, so Tab never focuses it.
    let mut app = demo();
    frame(&app, 80, 24);
    for _ in 0..4 {
        keys(&mut app, "\t");
        assert_ne!(app.focus, Focus::Stacks);
    }
    // Wide: Tab reaches the stack list.
    let mut app = demo();
    frame(&app, 160, 40);
    let mut seen = false;
    for _ in 0..4 {
        keys(&mut app, "\t");
        seen |= app.focus == Focus::Stacks;
    }
    assert!(seen);
}

#[test]
fn demo_dashboard_fits_a_phone_width() {
    // Below NARROW the panes stack; the header and footer still fit.
    insta::assert_snapshot!(frame(&demo(), 56, 20));
}

#[test]
fn confirm_overlay() {
    let mut app = demo();
    keys(&mut app, "R");
    insta::assert_snapshot!(frame(&app, W, H));
}

#[test]
fn a_process_that_logs_every_50ms_still_shows_its_logs() {
    // devenv's replay ends at a pause; a process that never pauses used to hold the
    // attach thread in the replay forever, so the stack showed no lines at all.
    let dir = tempfile::tempdir().unwrap();
    let sock = fake_manager_logging(
        dir.path(),
        vec![],
        vec!["replayed"],
        Some(Duration::from_millis(50)),
    );
    let (tx, rx) = mpsc::sync_channel(QUEUE);
    spawn_attach(tx, PathBuf::from("/fake"), 1, sock, 0);
    let start = Instant::now();
    let (mut backlog, mut snapshot, mut live) = (false, false, false);
    // Without a bound on the replay nothing arrives at all; 10 s is only a guard.
    while !(backlog && snapshot && live) && start.elapsed() < Duration::from_secs(10) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Msg::Backlog(..)) => backlog = true,
            Ok(Msg::Attach(_, _, AttachEvent::Snapshot { .. })) => snapshot = true,
            Ok(Msg::Attach(_, _, AttachEvent::Log { .. })) => live = true,
            _ => {}
        }
    }
    assert!(
        backlog && snapshot && live,
        "backlog {backlog} snapshot {snapshot} live {live}"
    );
}

/// `devdeck demo`: keys that would act on a stack, read this machine or run devenv only
/// say so, and nothing is queued; moving around still works.
#[test]
fn demo_keys_that_would_act_only_say_so() {
    let mut app = demo();
    app.demo = true;
    frame(&app, W, H);
    for c in DEMO_INERT.chars() {
        keys(&mut app, &c.to_string());
        assert!(app.confirm.is_none(), "{c} opened a confirm in the demo");
        assert_eq!(app.pending, 0, "{c} queued an action in the demo");
        assert!(app.panel.is_none(), "{c} opened a panel in the demo");
        // Either the demo note, or the usual reason the key can't act here.
        assert!(app.status.is_some(), "{c} said nothing in the demo");
    }
    keys(&mut app, "r");
    let (_, text, _) = app.status.clone().expect("a status line");
    assert!(text.starts_with("demo:"), "{text}");
    keys(&mut app, "]");
    let shown = frame(&app, W, H);
    assert!(shown.contains("shop-checkout"), "{shown}");
    insta::assert_snapshot!(frame(&app, W, H));
}

#[test]
fn nothing_running_says_when_devenv_is_missing_and_where_it_looked() {
    let mut app = demo();
    app.stacks.clear();
    app.handle_msg(Msg::Devenv(Err(
        "devenv isn't installed or isn't on PATH (install devenv from devenv.sh, or set `devenv` in devdeck's config to its full path)".into(),
    )));
    let text = frame(&app, 80, 24);
    assert!(text.contains("✕ devenv isn't installed"), "{text}");
    assert!(text.contains("Looked for running stacks in"), "{text}");
}

#[test]
fn messages_keep_flowing_while_a_child_has_the_terminal() {
    // A producer sends more than the queue holds while the "child" runs: it must not
    // block until the child is done.
    let (tx, rx) = mpsc::sync_channel(QUEUE);
    let mut app = app_stack();
    let (done_tx, done_rx) = mpsc::channel();
    let producer = thread::spawn(move || {
        for _ in 0..QUEUE * 2 {
            tx.send(Msg::Http(Vec::new())).unwrap();
        }
        done_tx.send(()).unwrap();
    });
    let finished_first = while_lent(&mut app, &rx, move || {
        done_rx.recv_timeout(Duration::from_secs(10)).is_ok()
    });
    producer.join().unwrap();
    assert!(
        finished_first,
        "the producer stalled while the terminal was lent"
    );
}

#[test]
fn a_stack_sharing_its_folder_with_another_profile_refuses_attach_and_down() {
    let mut app = app_stack();
    app.stacks[0].profile = Some("devenv-0a1b2c".into());
    assert!(
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE))
            .is_none()
    );
    let status = footer(&app, 200);
    assert!(
        status.contains("more than one devenv profile runs in"),
        "{status}"
    );
    let target = crate::actions::Target::of(&app.stacks[0]);
    let err = crate::actions::run(&target, &crate::actions::Action::Down).unwrap_err();
    assert!(err.to_string().contains("devenv -P <profile>"), "{err}");
}

/// The cells of row `y` inside `pane` (borders excluded), as (reversed, fg, bg, bold).
fn row_cells(
    buf: &ratatui::buffer::Buffer,
    pane: ratatui::layout::Rect,
    y: u16,
) -> Vec<(bool, Color, Color, bool)> {
    use ratatui::style::Modifier;
    (pane.x + 1..pane.x + pane.width - 1)
        .map(|x| {
            let c = &buf[(x, y)];
            (
                c.modifier.contains(Modifier::REVERSED),
                c.fg,
                c.bg,
                c.modifier.contains(Modifier::BOLD),
            )
        })
        .collect()
}

/// The rows of `pane` whose text contains `needle`.
fn rows_with(buf: &ratatui::buffer::Buffer, pane: ratatui::layout::Rect, needle: &str) -> Vec<u16> {
    (pane.y..pane.y + pane.height)
        .filter(|&y| {
            let line: String = (pane.x..pane.x + pane.width)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect();
            line.contains(needle)
        })
        .collect()
}

#[test]
fn the_selected_stack_and_process_are_one_even_bar_when_focused() {
    for (w, h) in [(W, H), (80, 24), (200, 50)] {
        for focus in [Focus::Stacks, Focus::Processes] {
            let mut app = demo();
            app.focus = focus;
            let buf = draw(&app, w, h);
            let hits = app.hits.borrow();
            // The stack list is hidden at narrow widths (tabs stand in for it).
            let mut panes = vec![(Focus::Processes, hits.procs_pane.unwrap(), "▸api")];
            if let Some(p) = hits.stacks_pane {
                panes.push((Focus::Stacks, p, "▸● shop"));
            }
            for (pane_focus, pane, needle) in panes {
                let mut ys = rows_with(&buf, pane, needle);
                assert_eq!(ys.len(), 1, "{w}x{h} {needle}");
                // The selected stack's second line ("main · …") belongs to the bar too.
                if pane_focus == Focus::Stacks {
                    ys.push(ys[0] + 1);
                }
                for y in ys {
                    let cells = row_cells(&buf, pane, y);
                    // Without the stack list, the processes stand in for it.
                    let focused = pane_focus == focus
                        || pane_focus == Focus::Processes && hits.stacks_pane.is_none();
                    if focused {
                        assert!(
                            cells
                                .iter()
                                .all(|&c| c == (true, Color::Reset, Color::Reset, true)),
                            "{w}x{h} focused {needle}: row {y} is not one even bar: {cells:?}"
                        );
                    } else {
                        // Unfocused: no bar, the row stays in its colours, bold.
                        assert!(cells.iter().all(|c| !c.0), "{w}x{h} unfocused {needle}");
                        assert!(
                            cells.iter().any(|c| c.3),
                            "{w}x{h} unfocused {needle} row {y}: {cells:?}"
                        );
                    }
                }
            }
        }
    }
}
