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
fn footer_lists_clear_and_errors() {
    let app = app_stack();
    let text = frame(&app, 200, H);
    let footer = text.lines().nth(H as usize - 1).unwrap();
    for hint in ["c clear", "E errors", "a attach", "q quit"] {
        assert!(footer.contains(hint), "footer lacks {hint:?}: {footer}");
    }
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
