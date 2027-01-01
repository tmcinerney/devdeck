//! The dashboard and the picker.
//!
//! Layout follows lazydocker: stacks on the left, the selected stack's processes top
//! right, and a log pane that follows the selected process. Below 100 columns the stacks
//! become a tab strip; below 60 one pane shows at a time.
//!
//! Background threads: one refresher re-runs discovery every two seconds, one attach
//! stream per live stack feeds status changes and log lines, and each action runs the
//! devenv CLI on its own thread. All of them report back over one channel.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

use anyhow::Result;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Clear, Paragraph, Row, Table, TableState, Wrap};

use crate::actions::{self, Action, Target};
use crate::discovery::{self, Stack};
use crate::health::{self, Http};
use crate::protocol::{self, AttachEvent, LogStream, Phase, ProcessInfo};
use crate::theme::Theme;

/// Longest log line kept; longer lines are cut so one runaway line can't eat memory.
const LINE_CAP: usize = 2000;
/// Messages queued from background threads before producers wait (backpressure).
const QUEUE: usize = 8192;
/// Messages handled per frame, so a flood of log lines can't starve key handling.
const DRAIN_PER_FRAME: usize = 4000;
const REFRESH: Duration = Duration::from_secs(2);
const WIDE: u16 = 100;
const NARROW: u16 = 60;

/// The help overlay (`?`), by section. Append new keys to the section they belong in;
/// README's key table says the same.
const HELP: &[(&str, &[(&str, &str)])] = &[
    (
        "Move",
        &[
            ("j k ↑ ↓", "move in the focused pane"),
            ("h l ← → Tab", "previous / next pane"),
            ("1-9  [ ]", "jump to a stack / previous, next stack"),
            ("enter", "drill in: stack, process, logs, full screen"),
            ("/", "logs: filter · stacks: find (n/N next)"),
            ("z", "sort stacks: problems, name, most running"),
            ("t", "show stopped stacks you can start"),
        ],
    ),
    (
        "Processes and stacks",
        &[
            ("r s S", "restart / stop / start the process"),
            ("S", "on a stopped stack: devenv up -d"),
            ("R", "restart every started process in the stack"),
            ("x", "stop all other stacks (pinned keep running)"),
            ("D", "devenv processes down (SIGTERM if hung)"),
            ("o  O", "open the process's URL / each port in turn"),
            ("y", "copy the process's URL"),
            ("W", "wait until every process settles"),
            ("a", "devenv processes attach (Ctrl-C returns)"),
            ("!", "a shell in the stack's environment (exit returns)"),
            ("i", "open the stack's folder in the editor"),
            ("b", "the stack's tasks: list and run them"),
            ("B", "worktrees: branch, disk, flags; r to refresh"),
            ("P", "every port of every stack, with clashes"),
            ("U", "CPU and memory per process and stack, live"),
        ],
    ),
    (
        "Logs",
        &[
            ("j k", "highlight a line; stops following until G"),
            ("gg  G", "oldest line / newest, following again"),
            ("ctrl-d ctrl-u", "half a screen down / up"),
            ("PgUp PgDn", "a screen up / down"),
            ("E", "every level, warnings and errors, errors"),
            ("L", "stdout, stderr or both"),
            ("A", "every process in the stack, interleaved"),
            ("f", "full-screen logs"),
            ("w", "wrap long lines on or off"),
            ("← →", "scroll sideways when lines are cut"),
            ("T", "when devdeck received each line"),
            ("c  C", "clear this pane / every stack's (devenv keeps it)"),
        ],
    ),
    (
        "Copy",
        &[
            ("V", "start or end a selection at the highlight"),
            ("y", "copy the selection, the line, or the screen"),
            ("Y", "copy every line that passes the filter"),
            ("drag", "select whole log lines and copy them"),
            ("Esc", "drop the selection, then the highlight"),
        ],
    ),
    (
        "devdeck",
        &[
            ("m", "mouse on or off (off: drag selects text)"),
            ("e", "edit settings (config.toml) in $EDITOR"),
            ("?", "this help"),
            ("q", "quit (stacks keep running)"),
            ("Esc", "back out: search, full screen, selection"),
            ("u", "stack URLs: j/k select, o open, Esc close"),
        ],
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Dashboard,
    Picker,
}

pub enum Exit {
    Quit,
    Attach(PathBuf),
    /// Lend the terminal to a command (a shell in the stack's env, an editor).
    Run(crate::jump::Handover),
}

enum Msg {
    Stacks(Vec<Stack>),
    /// Events from an attach stream: the stack key and the stream's generation.
    Attach(PathBuf, u64, AttachEvent),
    /// The attach stream ended, with why when it was an error rather than the manager
    /// going away.
    AttachClosed(PathBuf, u64, Option<String>),
    /// A stack's history, read when its attach stream opened, oldest first.
    Backlog(PathBuf, u64, Vec<crate::backlog::Entry>),
    /// HTTP check results: (stack key, process, port) and what came back.
    Http(Vec<(HttpKey, Http)>),
    /// An action finished: its in-flight id, description and result.
    ActionDone(String, String, Result<String, String>),
    /// For the open overlay (see `panels`).
    Panel(panels::PanelMsg),
    /// Whether devenv is installed and new enough (see `actions::devenv_check`).
    Devenv(Result<String, String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Stacks,
    Processes,
    Logs,
}

/// How the stack list is ordered (`z` cycles).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sort {
    /// Pinned first, then problems, then name: the discovery order.
    Problems,
    Name,
    /// Most processes running first.
    Busy,
}

impl Sort {
    fn next(self) -> Self {
        match self {
            Sort::Problems => Sort::Name,
            Sort::Name => Sort::Busy,
            Sort::Busy => Sort::Problems,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Sort::Problems => "problems first",
            Sort::Name => "name",
            Sort::Busy => "most running",
        }
    }
    fn apply(self, stacks: &mut [Stack]) {
        match self {
            // Discovery already sends stacks in the default order.
            Sort::Problems => {}
            Sort::Name => stacks.sort_by_key(|s| s.id().to_lowercase()),
            Sort::Busy => stacks.sort_by_key(|s| std::cmp::Reverse(s.ready_count().0)),
        }
    }
}

/// Does a stack match a search: its id, branch or any process name, ignoring case.
fn stack_matches(s: &Stack, q: &str) -> bool {
    let q = q.to_lowercase();
    s.id().to_lowercase().contains(&q)
        || s.branch
            .as_deref()
            .is_some_and(|b| b.to_lowercase().contains(&q))
        || s.processes
            .iter()
            .any(|p| p.name.to_lowercase().contains(&q))
}

use crate::protocol::Streams;

struct Confirm {
    title: String,
    lines: Vec<String>,
    jobs: Vec<(Target, Action)>,
}

type LogKey = (PathBuf, String);

/// One log line as devdeck keeps it. devenv sends neither timestamps nor line numbers,
/// so `seq` (arrival order across every process) lets the whole-stack view interleave
/// lines, and `at` is when devdeck received a live line (None for replayed backlog).
#[derive(Debug, Clone)]
struct LogLine {
    seq: u64,
    at: Option<i64>,
    stream: LogStream,
    text: String,
    /// The line's level, read once when it arrives: the level filter checks every
    /// buffered line on every frame.
    level: crate::loglevel::Level,
}
type HttpKey = (PathBuf, String, u16);

/// Where things were drawn in the last frame, so a click can be mapped back to them.
#[derive(Default)]
struct Hits {
    stacks_pane: Option<Rect>,
    /// Screen row of each stack in the stacks pane (two rows when it has a subtitle).
    stack_rows: Vec<(u16, usize)>,
    /// Column span of each stack in the narrow tab strip, on row `tabs_y`.
    tabs_y: Option<u16>,
    tab_spans: Vec<(u16, u16, usize)>,
    procs_pane: Option<Rect>,
    /// Screen row of the first visible process, and how far the table has scrolled.
    first_proc_y: u16,
    proc_offset: usize,
    logs_pane: Option<Rect>,
    /// URL panel rows (two lines each) and the index of the first visible URL.
    url_rows: Option<(Rect, usize)>,
    /// The clickable URL hint in the dashboard or the open button in the URL panel.
    url_action: Option<Rect>,
    url_close: Option<Rect>,
}

fn inside(r: Option<Rect>, x: u16, y: u16) -> bool {
    r.is_some_and(|r| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height)
}

struct App {
    mode: Mode,
    theme: Theme,
    stacks: Vec<Stack>,
    loaded: bool,
    /// devenv's version, or why it can't be used; None until checked.
    devenv: Option<Result<String, String>>,
    /// Selected stack, by key. When that stack goes away nothing is selected, so a
    /// keypress can't land on whichever stack slid into its place.
    sel_key: Option<PathBuf>,
    /// Selected process, by name, so a re-sort (failures float up) can't change it.
    sel_proc: Option<String>,
    focus: Focus,
    logs: HashMap<LogKey, VecDeque<LogLine>>,
    /// Next `LogLine::seq`.
    log_seq: u64,
    /// Stacks whose attach stream has sent its snapshot: lines after it are live.
    logs_live: HashSet<PathBuf>,
    /// The logs pane shows every process of the stack together (`A`), Compose style.
    all_logs: bool,
    /// Show when devdeck received each line (`T`).
    times: bool,
    /// Attach stream generation per stack; events from older generations are ignored.
    attached: HashMap<PathBuf, u64>,
    attach_gen: u64,
    /// The lowest log level shown (`E` cycles all, warnings and errors, errors).
    min_level: crate::loglevel::MinLevel,
    /// Log panes cleared with c or C that have had no line since.
    cleared: std::collections::HashSet<LogKey>,
    /// Lines kept per process (`logs.keep`).
    keep: usize,
    /// Rows the help overlay is scrolled by, and what the last frame showed.
    help_scroll: usize,
    /// The last reason each stack's attach stream failed, so a retry loop reports it once.
    attach_error: HashMap<PathBuf, String>,
    /// Columns the logs are scrolled right by, when lines are cut rather than wrapped.
    hscroll: usize,
    help_scroll_seen: std::cell::Cell<usize>,
    /// Stacks whose attach stream closed, with the manager pid they had, so the reattach
    /// can say whether the stack restarted (fresh lines) or only the stream dropped.
    detached: HashMap<PathBuf, Option<i32>>,
    /// When each process entered its current phase, and whether devdeck saw the change
    /// happen (otherwise the phase is at least that old).
    phase_since: HashMap<LogKey, (Phase, Instant, bool)>,
    /// Actions running now, by stack and action, so repeated keys don't pile up.
    inflight: HashSet<String>,
    /// Committed log filter (case-insensitive substring), and the one being typed.
    search: Option<String>,
    typing: Option<String>,
    /// Which port `O` opens next for the selected process.
    port_cursor: usize,
    /// Check only metadata during discovery; read the file when requested.
    has_target_file: bool,
    http: HashMap<HttpKey, Http>,
    http_checked: Option<Instant>,
    http_running: bool,
    /// Show stopped worktrees that could be started (`t`).
    show_dormant: bool,
    sort: Sort,
    /// Typing a stack search (`/` with the stack list focused); the last one, for n/N.
    typing_stack: bool,
    stack_query: Option<String>,
    /// Set by `e`: the event loop suspends the screen and opens the config in an editor.
    edit_config: bool,
    /// Wrap long log lines (`w`); off cuts them at the pane edge.
    wrap: bool,
    /// Mouse capture (`m`); off lets the terminal select text normally.
    mouse: bool,
    /// Set by `m`: the event loop turns mouse capture on or off.
    mouse_changed: bool,
    /// The log lines last drawn, for `y`.
    shown_logs: RefCell<Vec<String>>,
    /// Screen row of each drawn log row, and its index into `shown_logs`.
    shown_rows: RefCell<Vec<(u16, usize)>>,
    /// A mouse drag over the logs: (row it started on, row it is on now).
    drag: Option<(u16, u16)>,
    /// The highlighted log line (its `seq`), moved with j/k in the logs; None follows.
    cursor: Option<u64>,
    /// Where a `V` selection started (a `seq`); the selection runs to `cursor`.
    anchor: Option<u64>,
    /// First `g` of `gg`.
    pending_g: bool,
    /// The scroll position and log height the last frame used, so the cursor stays on
    /// screen and Ctrl-d moves by half of what is visible.
    scroll_seen: std::cell::Cell<usize>,
    log_height: std::cell::Cell<usize>,
    /// Width of the last frame drawn.
    frame_width: std::cell::Cell<u16>,
    dormant_count: usize,
    filter: Streams,
    logs_full: bool,
    /// Lines scrolled up from the bottom of the log; 0 follows new output.
    scroll: usize,
    confirm: Option<Confirm>,
    help: bool,
    status: Option<(Instant, String, bool)>,
    pending: usize,
    host: String,
    hits: RefCell<Hits>,
    tx: SyncSender<Msg>,
    /// An overlay such as the task runner, which takes every key while open.
    panel: Option<panels::Panel>,
    /// The last discovery pass, stopped stacks included even when hidden.
    all_stacks: Vec<Stack>,
    /// Notices processes that give up or crash-loop.
    alerts: crate::alerts::Watcher,
    /// `devdeck demo`: made-up stacks, so keys that would act on a real stack, read this
    /// machine or run devenv only say what they would do.
    demo: bool,
}

/// Keys that act on a stack, read this machine or run devenv: inert in `devdeck demo`.
const DEMO_INERT: &str = "rsSRxDoOWa!ibPUet";

pub fn run(mode: Mode) -> Result<Exit> {
    start(mode, false)
}

/// The dashboard over the made-up stacks `snapshot --demo` uses, to try devdeck without
/// devenv. Nothing is discovered, attached, probed or run.
pub fn run_demo() -> Result<()> {
    start(Mode::Dashboard, true).map(|_| ())
}

fn start(mode: Mode, demo: bool) -> Result<Exit> {
    use std::io::IsTerminal;
    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        anyhow::bail!(
            "the dashboard needs a terminal; for scripts use ls, ps or logs (devdeck --help)"
        );
    }
    let (tx, rx) = mpsc::sync_channel(QUEUE);
    let mut app = App::new(mode, tx.clone());
    if demo {
        app.demo = true;
        load_demo(&mut app);
        app.set_status(
            "demo: made-up stacks; keys that act on stacks are off",
            false,
        );
    } else {
        let check = tx.clone();
        thread::spawn(move || {
            let _ = check.send(Msg::Devenv(actions::devenv_check()));
        });
        spawn_refresher(tx);
    }
    catch_termination();
    let mut terminal = ratatui::init();
    // ratatui's panic hook restores the terminal; also release the mouse first.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = crossterm::execute!(std::io::stdout(), DisableMouseCapture);
        previous(info);
    }));
    // Mouse capture takes over the terminal's own text selection; hold Shift (Option in
    // some macOS terminals) to select text as usual.
    let _ = crossterm::execute!(std::io::stdout(), EnableMouseCapture);
    let result = event_loop(&mut terminal, &mut app, &rx);
    let _ = crossterm::execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    for what in panels::stop_running(|_| true) {
        eprintln!("devdeck: stopped task {what}: it was still running");
    }
    match TERMINATED.load(std::sync::atomic::Ordering::Relaxed) {
        0 => result,
        sig => Err(crate::cli::ExitStatus(128 + sig as u8).into()),
    }
}

/// The signal that asked devdeck to leave (SIGTERM, SIGHUP), or 0.
static TERMINATED: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// On SIGTERM or SIGHUP, leave the dashboard the normal way so the terminal is restored
/// (alternate screen, mouse, cursor), instead of dying with it taken over. The handler
/// only records the signal; the event loop sees it within one tick.
fn catch_termination() {
    extern "C" fn record(sig: libc::c_int) {
        TERMINATED.store(sig, std::sync::atomic::Ordering::Relaxed);
    }
    let handler: extern "C" fn(libc::c_int) = record;
    for sig in [libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
        unsafe {
            libc::signal(sig, handler as libc::sighandler_t);
        }
    }
}

/// Render one frame to text at a given size, after letting attach streams fill in for a
/// moment. For layout checks and docs; reads only.
pub fn snapshot(
    mode: Mode,
    width: u16,
    height: u16,
    keys: &str,
    demo: bool,
    html: bool,
) -> Result<String> {
    use ratatui::backend::TestBackend;
    crate::actions::READ_ONLY.store(true, std::sync::atomic::Ordering::Relaxed);
    let (tx, rx) = mpsc::sync_channel(QUEUE);
    let mut app = App::new(mode, tx);
    if demo {
        app.demo = true;
        load_demo(&mut app);
    } else {
        app.handle_msg(Msg::Stacks(discovery::discover()));
        let until = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < until {
            while let Ok(msg) = rx.try_recv() {
                app.handle_msg(msg);
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
    for c in keys.chars() {
        let code = match c {
            '\t' => KeyCode::Tab,
            '\n' => KeyCode::Enter,
            c => KeyCode::Char(c),
        };
        // Snapshot keys may navigate and open overlays, never run actions.
        if matches!(c, 'r' | 's' | 'S' | 'R' | 'D' | 'a' | 'o' | 'y' | 'q') {
            continue;
        }
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
        // A confirm dialog is previewed, never answered.
        if app.confirm.is_some() {
            break;
        }
    }
    if demo {
        app.status = None;
    }
    let mut term = ratatui::Terminal::new(TestBackend::new(width, height))?;
    term.draw(|f| app.draw(f))?;
    let buf = term.backend().buffer();
    if html {
        return Ok(buffer_html(buf, width, height));
    }
    let mut out = String::new();
    for y in 0..height {
        let mut line = String::new();
        for x in 0..width {
            line.push_str(buf[(x, y)].symbol());
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    Ok(out)
}

/// Fill an app with the made-up stacks and logs from `demo`: no sockets are attached and
/// no ports are probed. Used by `snapshot --demo` and the render tests.
fn load_demo(app: &mut App) {
    // Made-up stacks: no sockets are attached and no ports are probed.
    app.host = "dev@laptop".into();
    app.http_running = true;
    let stacks = crate::demo::stacks();
    for s in &stacks {
        app.attached.insert(s.key(), 0);
        app.logs_live.insert(s.key());
        for p in s.processes.iter().filter(|p| p.phase == Phase::Ready) {
            for b in p.ports.iter().filter(|b| b.name == "http") {
                app.http
                    .insert((s.key(), p.name.clone(), b.port), Http::Status(200));
            }
        }
    }
    for (wt, name, stream, text) in crate::demo::logs() {
        if let Some(s) = stacks.iter().find(|s| s.name() == wt) {
            app.push_log((s.key(), name.into()), stream, text.into());
        }
    }
    app.handle_msg(Msg::Stacks(stacks));
    // Show phases as minutes old rather than just seen.
    let then = Instant::now()
        .checked_sub(Duration::from_secs(4 * 60))
        .unwrap_or_else(Instant::now);
    for (_, since, seen) in app.phase_since.values_mut() {
        *since = then;
        *seen = true;
    }
}

/// The frame as HTML spans with inline colours, for rendering screenshots.
fn buffer_html(buf: &ratatui::buffer::Buffer, width: u16, height: u16) -> String {
    use ratatui::style::{Color, Modifier};
    fn css(c: Color, fallback: &str) -> String {
        match c {
            Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
            Color::Black => "#1e1e2e".into(),
            Color::Red => "#f38ba8".into(),
            Color::Green => "#a6e3a1".into(),
            Color::Yellow => "#f9e2af".into(),
            Color::Blue => "#89b4fa".into(),
            Color::Magenta => "#cba6f7".into(),
            Color::Cyan => "#89dceb".into(),
            Color::Gray => "#bac2de".into(),
            Color::DarkGray => "#585b70".into(),
            Color::LightRed => "#eba0ac".into(),
            Color::LightGreen => "#94e2d5".into(),
            Color::LightYellow => "#fab387".into(),
            Color::LightBlue => "#74c7ec".into(),
            Color::LightMagenta => "#f5c2e7".into(),
            Color::LightCyan => "#94e2d5".into(),
            Color::White => "#cdd6f4".into(),
            _ => fallback.into(),
        }
    }
    let mut out = String::new();
    for y in 0..height {
        let mut x = 0;
        while x < width {
            let cell = &buf[(x, y)];
            let style = (cell.fg, cell.bg, cell.modifier);
            let mut text = String::new();
            while x < width && {
                let c = &buf[(x, y)];
                (c.fg, c.bg, c.modifier) == style
            } {
                let sym = buf[(x, y)].symbol();
                for ch in sym.chars() {
                    match ch {
                        '<' => text.push_str("&lt;"),
                        '>' => text.push_str("&gt;"),
                        '&' => text.push_str("&amp;"),
                        c => text.push(c),
                    }
                }
                x += 1;
            }
            let bold = if style.2.contains(Modifier::BOLD) {
                "font-weight:700;"
            } else {
                ""
            };
            let dim = if style.2.contains(Modifier::DIM) {
                "opacity:0.6;"
            } else {
                ""
            };
            let (mut fg, mut bg) = (css(style.0, "inherit"), css(style.1, "transparent"));
            // Reverse video swaps the terminal's colours: the page's default text colour
            // becomes the background.
            if style.2.contains(Modifier::REVERSED) {
                let text_fg = if fg == "inherit" {
                    "#cdd6f4".to_string()
                } else {
                    fg
                };
                let back = if bg == "transparent" {
                    "#1e1e2e".to_string()
                } else {
                    bg
                };
                (fg, bg) = (back, text_fg);
            }
            out.push_str(&format!(
                "<span style=\"color:{fg};background:{bg};{bold}{dim}\">{text}</span>",
            ));
        }
        out.push('\n');
    }
    out
}

/// How often an idle dashboard redraws (see `event_loop`).
const IDLE_REDRAW: Duration = Duration::from_secs(1);

fn event_loop(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    rx: &Receiver<Msg>,
) -> Result<Exit> {
    // Draw when something changed (a message, a key, the mouse) and otherwise once a
    // second, for the clocks and spinners: an idle dashboard over a large log history
    // shouldn't redraw it every 150 ms.
    let mut dirty = true;
    let mut drawn = Instant::now();
    loop {
        if TERMINATED.load(std::sync::atomic::Ordering::Relaxed) != 0 {
            return Ok(Exit::Quit);
        }
        for _ in 0..DRAIN_PER_FRAME {
            let Ok(msg) = rx.try_recv() else { break };
            app.handle_msg(msg);
            dirty = true;
        }
        if app.mouse_changed {
            app.mouse_changed = false;
            let _ = if app.mouse {
                crossterm::execute!(std::io::stdout(), EnableMouseCapture)
            } else {
                crossterm::execute!(std::io::stdout(), DisableMouseCapture)
            };
        }
        if app.edit_config {
            app.edit_config = false;
            edit_config(terminal, app, rx);
        }
        if dirty || drawn.elapsed() >= IDLE_REDRAW {
            terminal.draw(|f| app.draw(f))?;
            // The frame may have scrolled to keep the log cursor visible.
            app.scroll = app.scroll_seen.get();
            dirty = false;
            drawn = Instant::now();
        }
        if event::poll(Duration::from_millis(150))? {
            dirty = true;
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => match app.handle_key(key) {
                    // Attach in place, so the selection, scroll and filters are where
                    // they were when devenv's view hands the terminal back.
                    Some(Exit::Attach(root)) if app.mode == Mode::Dashboard => {
                        attach_here(terminal, app, rx, &root);
                    }
                    Some(Exit::Run(h)) if app.mode == Mode::Dashboard => {
                        run_here(terminal, app, rx, &h);
                    }
                    Some(exit) => return Ok(exit),
                    None => {}
                },
                Event::Mouse(m) => {
                    if let Some(exit) = app.handle_mouse(m) {
                        return Ok(exit);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Hand the terminal to `devenv processes attach` for a stack, then take it back with
/// the dashboard as it was.
/// Run `f` (a child that has the terminal) on its own thread, and meanwhile keep
/// handling messages, without drawing: the attach streams and a running task's output
/// keep flowing, rather than filling the queue and blocking their readers until the
/// user comes back.
fn while_lent<T: Send + 'static>(
    app: &mut App,
    rx: &Receiver<Msg>,
    f: impl FnOnce() -> T + Send + 'static,
) -> T {
    let child = thread::spawn(f);
    while !child.is_finished() {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(msg) => app.handle_msg(msg),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => thread::sleep(Duration::from_millis(50)),
        }
    }
    child.join().expect("the lent-terminal thread panicked")
}

fn attach_here(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    rx: &Receiver<Msg>,
    root: &Path,
) {
    let _ = crossterm::execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    let root = root.to_path_buf();
    let result = while_lent(app, rx, move || crate::actions::attach_and_return(&root));
    *terminal = ratatui::init();
    if app.mouse {
        let _ = crossterm::execute!(std::io::stdout(), EnableMouseCapture);
    }
    let _ = terminal.clear();
    match result {
        Ok(()) => app.set_status("back from attach; the stack keeps running", false),
        Err(e) => app.set_status(format!("attach failed: {e}"), true),
    }
}

/// Lend the terminal to a command, then take it back with the dashboard as it was.
fn run_here(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    rx: &Receiver<Msg>,
    h: &crate::jump::Handover,
) {
    let _ = crossterm::execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    let handover = h.clone();
    let result = while_lent(app, rx, move || crate::jump::hand_over(&handover));
    *terminal = ratatui::init();
    if app.mouse {
        let _ = crossterm::execute!(std::io::stdout(), EnableMouseCapture);
    }
    let _ = terminal.clear();
    match result {
        Ok(_) => app.set_status(format!("back from {}", h.what), false),
        Err(e) => app.set_status(format!("{}: {e:#}", h.what), true),
    }
}

/// Hand the terminal to $VISUAL/$EDITOR on the config file, then take it back and
/// reload the settings.
fn edit_config(terminal: &mut ratatui::DefaultTerminal, app: &mut App, rx: &Receiver<Msg>) {
    let path = match crate::config::ensure_file() {
        Ok(p) => p,
        Err(e) => return app.set_status(format!("can't create config: {e}"), true),
    };
    // A file Home Manager (or anything else) manages is read-only; say where to edit.
    let read_only = std::fs::canonicalize(&path)
        .map(|p| p.starts_with("/nix/store"))
        .unwrap_or(false)
        || std::fs::metadata(&path).is_ok_and(|m| m.permissions().readonly());
    if read_only {
        return app.set_status(
            "settings are read-only here (managed by Nix): change programs.devdeck.settings",
            true,
        );
    }
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    let _ = crossterm::execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    // The editor may be a command with arguments, e.g. "code --wait".
    let (cmd, file) = (format!("{editor} \"$1\""), path.clone());
    let status = while_lent(app, rx, move || {
        std::process::Command::new("sh")
            .arg("-c")
            .arg(cmd)
            .arg("sh")
            .arg(file)
            .status()
    });
    *terminal = ratatui::init();
    if app.mouse {
        let _ = crossterm::execute!(std::io::stdout(), EnableMouseCapture);
    }
    let _ = terminal.clear();
    match (status, crate::config::reload()) {
        (Err(e), _) => app.set_status(format!("couldn't run {editor}: {e}"), true),
        (_, Some(err)) => app.set_status(format!("config has errors, using defaults: {err}"), true),
        (_, None) => app.set_status("settings reloaded", false),
    }
}

fn spawn_refresher(tx: SyncSender<Msg>) {
    thread::spawn(move || {
        loop {
            if tx.send(Msg::Stacks(discovery::discover())).is_err() {
                return;
            }
            thread::sleep(REFRESH);
        }
    });
}

/// How long a pause ends devenv's replay burst after the snapshot.
const REPLAY_QUIET: Duration = Duration::from_millis(250);
/// The longest the replay burst is collected for, however busy the stack.
const REPLAY_LONGEST: Duration = Duration::from_secs(1);

/// Follow a stack's attach stream on a thread. With `history` above zero, first read
/// that many lines per process and stream; then, since devenv's replay of its last 50
/// lines follows the snapshot in one burst, collect that burst, merge it with what was
/// read (see `backlog`) and send the result ahead of the snapshot, so every line before
/// the snapshot is history and nothing shows twice.
fn spawn_attach(
    tx: SyncSender<Msg>,
    key: PathBuf,
    generation: u64,
    socket: PathBuf,
    history: usize,
) {
    thread::spawn(move || {
        let read: Vec<crate::backlog::Read> = if history == 0 {
            Vec::new()
        } else {
            protocol::list(&socket)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|p| {
                    let (out, err) = protocol::logs(&socket, &p.name, history).ok()?;
                    Some(crate::backlog::Read {
                        name: p.name,
                        stdout: crate::backlog::lines(&out),
                        stderr: crate::backlog::lines(&err),
                    })
                })
                .collect()
        };
        let send = |ev| tx.send(Msg::Attach(key.clone(), generation, ev)).is_ok();
        let mut events = match protocol::attach(&socket) {
            Ok(events) => events,
            Err(e) => {
                let _ = tx.send(Msg::AttachClosed(key, generation, Some(format!("{e:#}"))));
                return;
            }
        };
        let mut why = None;
        {
            // Even without history, collect devenv's replay so its lines land before the
            // snapshot as history: `T` leaves them blank instead of stamping them with the
            // time devdeck reconnected.
            {
                let first = match events.next() {
                    Some(Ok(first)) => first,
                    other => {
                        let why = other.and_then(|r| r.err()).map(|e| format!("{e:#}"));
                        let _ = tx.send(Msg::AttachClosed(key, generation, why));
                        return;
                    }
                };
                // devenv replays at most 50 lines per process and stream; a process that
                // logs faster than REPLAY_QUIET would otherwise never let the burst end.
                let processes = match &first {
                    AttachEvent::Snapshot { processes } => processes.len().max(1),
                    _ => 1,
                };
                let (replay, held) = crate::backlog::collect_replay(
                    |quiet| events.next_within(Some(quiet)).and_then(Result::ok),
                    REPLAY_QUIET,
                    REPLAY_LONGEST,
                    100 * processes,
                );
                let lines = crate::backlog::merge(read, replay);
                if tx
                    .send(Msg::Backlog(key.clone(), generation, lines))
                    .is_err()
                {
                    return;
                }
                for ev in std::iter::once(first).chain(held) {
                    if !send(ev) {
                        return;
                    }
                }
            }
            for ev in events.by_ref() {
                match ev {
                    Ok(ev) => {
                        if !send(ev) {
                            return;
                        }
                    }
                    Err(e) => {
                        why = Some(format!("{e:#}"));
                        break;
                    }
                }
            }
        }
        let _ = tx.send(Msg::AttachClosed(key, generation, why));
    });
}

/// The footer: hints from the left, dropping whole hints from the end to fit, then
/// "? help  q quit", which always stay. A status message sits at the right edge instead
/// of over the hints, and takes room from them first.
fn footer_line<'a>(
    hints: &[(&'static str, String)],
    tail: bool,
    status: Option<(&'a str, bool)>,
    width: usize,
    t: &Theme,
) -> Line<'a> {
    let w = |k: &str, v: &str| k.chars().count() + 1 + v.chars().count() + 2;
    let tail: &[(&str, &str)] = if tail {
        &[("?", "help"), ("q", "quit")]
    } else {
        &[]
    };
    let tail_w: usize = tail.iter().map(|(k, v)| w(k, v)).sum();
    let status_w = status.map_or(0, |(s, _)| s.chars().count() + 1);
    let mut room = width.saturating_sub(1 + tail_w + status_w);
    let mut spans = vec![Span::raw(" ")];
    let push = |spans: &mut Vec<Span<'a>>, k: &str, v: &str| {
        spans.push(Span::styled(k.to_string(), t.bold(t.focus)));
        spans.push(Span::styled(format!(" {v}  "), t.muted()));
    };
    for (k, v) in hints {
        if w(k, v) > room {
            break;
        }
        room -= w(k, v);
        push(&mut spans, k, v);
    }
    for (k, v) in tail {
        push(&mut spans, k, v);
    }
    if let Some((text, err)) = status {
        let used: usize = spans.iter().map(|s| s.content.chars().count()).sum();
        let left = width.saturating_sub(used);
        let text: String = if text.chars().count() + 1 > left {
            let keep = left.saturating_sub(2);
            text.chars().take(keep).collect::<String>() + "…"
        } else {
            text.to_string()
        };
        let pad = width.saturating_sub(used + text.chars().count() + 1);
        spans.push(Span::raw(" ".repeat(pad)));
        let style = if err {
            t.fg(t.error)
        } else {
            t.fg(t.attention)
        };
        spans.push(Span::styled(text, style));
    }
    Line::from(spans)
}

/// "1 line", "12 lines", "1,834 lines".
fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{} {word}s", thousands(n))
    }
}

/// 1834 -> "1,834".
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn hostname() -> String {
    let user = std::env::var("USER").unwrap_or_default();
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes a NUL-terminated name into the buffer.
    let host = if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0 {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..end])
            .split('.')
            .next()
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };
    format!("{user}@{host}")
}

impl App {
    fn new(mode: Mode, tx: SyncSender<Msg>) -> Self {
        App {
            mode,
            theme: Theme::from_env(),
            stacks: Vec::new(),
            loaded: false,
            devenv: None,
            sel_key: None,
            sel_proc: None,
            focus: Focus::Processes,
            logs: HashMap::new(),
            log_seq: 0,
            logs_live: HashSet::new(),
            all_logs: false,
            times: false,
            attached: HashMap::new(),
            attach_gen: 0,
            min_level: Default::default(),
            cleared: Default::default(),
            keep: crate::config::get().logs.keep.max(1),
            help_scroll: 0,
            attach_error: HashMap::new(),
            hscroll: 0,
            help_scroll_seen: std::cell::Cell::new(0),
            detached: HashMap::new(),
            phase_since: HashMap::new(),
            inflight: HashSet::new(),
            search: None,
            typing: None,
            demo: false,
            port_cursor: 0,
            has_target_file: false,
            http: HashMap::new(),
            http_checked: None,
            http_running: false,
            show_dormant: false,
            sort: Sort::Problems,
            typing_stack: false,
            stack_query: None,
            edit_config: false,
            wrap: true,
            mouse: true,
            mouse_changed: false,
            shown_logs: RefCell::new(Vec::new()),
            shown_rows: RefCell::new(Vec::new()),
            drag: None,
            cursor: None,
            anchor: None,
            pending_g: false,
            scroll_seen: std::cell::Cell::new(0),
            log_height: std::cell::Cell::new(10),
            frame_width: std::cell::Cell::new(WIDE),
            dormant_count: 0,
            filter: Streams::Both,
            logs_full: false,
            scroll: 0,
            confirm: None,
            help: false,
            status: None,
            pending: 0,
            host: hostname(),
            hits: RefCell::new(Hits::default()),
            tx,
            panel: None,
            all_stacks: Vec::new(),
            alerts: Default::default(),
        }
    }

    // ---- state -------------------------------------------------------------------

    fn sel_index(&self) -> Option<usize> {
        let key = self.sel_key.as_ref()?;
        self.stacks.iter().position(|s| &s.key() == key)
    }

    fn stack(&self) -> Option<&Stack> {
        self.stacks.get(self.sel_index()?)
    }

    /// Processes of the selected stack, failed ones first so they are never hidden.
    fn procs(&self) -> Vec<&ProcessInfo> {
        let Some(s) = self.stack() else { return vec![] };
        let mut v: Vec<&ProcessInfo> = s.processes.iter().collect();
        v.sort_by_key(|p| !p.phase.is_failed());
        v
    }

    fn proc_index(&self) -> Option<usize> {
        let procs = self.procs();
        match &self.sel_proc {
            Some(name) => procs.iter().position(|p| &p.name == name),
            None => (!procs.is_empty()).then_some(0),
        }
    }

    /// The selected process. None when the selected name has gone from the stack.
    fn proc(&self) -> Option<&ProcessInfo> {
        let i = self.proc_index()?;
        self.procs().get(i).copied()
    }

    fn select_proc_at(&mut self, i: usize) {
        let name = self.procs().get(i).map(|p| p.name.clone());
        if name.is_some() && name != self.sel_proc {
            self.sel_proc = name;
            self.scroll = 0;
            self.cursor = None;
            self.anchor = None;
        }
    }

    fn select_stack(&mut self, idx: usize) {
        if let Some(s) = self.stacks.get(idx) {
            self.sel_key = Some(s.key());
            self.sel_proc = None;
            self.scroll = 0;
            self.cursor = None;
            self.anchor = None;
            self.refresh_target_hint();
        }
    }

    /// How long a process has been in its current phase, and whether that is exact.
    fn phase_age(&self, key: &std::path::Path, name: &str) -> Option<(Duration, bool)> {
        self.phase_since
            .get(&(key.to_path_buf(), name.to_string()))
            .map(|(_, at, seen)| (at.elapsed(), *seen))
    }

    fn note_phases(&mut self, key: &std::path::Path, procs: &[ProcessInfo]) {
        let stack = self
            .stacks
            .iter()
            .find(|s| s.key() == key)
            .map(|s| s.name())
            .unwrap_or_default();
        for a in self.alerts.observe(&stack, key, procs, Instant::now()) {
            if self.mode == Mode::Dashboard {
                actions::notify(&a.text);
                self.set_status(a.text, true);
            }
        }
        for p in procs {
            let k = (key.to_path_buf(), p.name.clone());
            match self.phase_since.get(&k) {
                Some((phase, _, _)) if *phase == p.phase => {}
                Some(_) => {
                    self.phase_since.insert(k, (p.phase, Instant::now(), true));
                }
                None => {
                    self.phase_since.insert(k, (p.phase, Instant::now(), false));
                }
            }
        }
    }

    fn push_log(&mut self, key: LogKey, stream: LogStream, mut line: String) {
        if line.len() > LINE_CAP {
            let mut cut = LINE_CAP;
            while !line.is_char_boundary(cut) {
                cut -= 1;
            }
            line.truncate(cut);
            line.push_str(" …");
        }
        let at = self.logs_live.contains(&key.0).then(unix_now);
        self.cleared.remove(&key);
        self.log_seq += 1;
        let seq = self.log_seq;
        let buf = self.logs.entry(key).or_default();
        while buf.len() >= self.keep {
            buf.pop_front();
        }
        let level = crate::loglevel::detect(&strip_ansi(&line));
        buf.push_back(LogLine {
            seq,
            at,
            stream,
            text: line,
            level,
        });
    }

    /// Attach to the selected stack, unless it shares its folder with another profile:
    /// `devenv processes attach` there would pick a profile itself.
    fn attach_exit(&mut self) -> Option<Exit> {
        let s = self.stack()?;
        if s.profile.is_some() {
            let why = crate::actions::shared_folder_error(&s.root);
            self.set_status(why, true);
            return None;
        }
        Some(Exit::Attach(s.root.clone()))
    }

    fn set_status(&mut self, text: impl Into<String>, error: bool) {
        self.status = Some((Instant::now(), text.into(), error));
    }

    fn handle_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Devenv(result) => {
                if let Err(why) = &result {
                    self.set_status(why, true);
                }
                self.devenv = Some(result);
            }
            Msg::Stacks(mut stacks) => {
                self.all_stacks = stacks.clone();
                let dormant = stacks.iter().filter(|s| s.dormant).count();
                self.dormant_count = dormant;
                // With nothing running, every startable stack is listed, so the
                // dashboard is a launcher rather than an empty screen.
                if !self.show_dormant && stacks.iter().any(|s| s.live) {
                    stacks.retain(|s| !s.dormant);
                }
                self.sort.apply(&mut stacks);
                let first_load = !self.loaded;
                self.loaded = true;
                for new in &mut stacks {
                    let key = new.key();
                    let Some(old) = self.stacks.iter().find(|s| s.key() == key) else {
                        continue;
                    };
                    if new.reachable() && self.attached.contains_key(&key) {
                        // The attach stream is newer than a poll that may have been
                        // sampled seconds ago; keep the streamed state.
                        new.processes = old.processes.clone();
                    } else if new.unresponsive && new.processes.is_empty() {
                        // Keep the last known processes of a hung manager, marked stale.
                        new.processes = old.processes.clone();
                    }
                }
                for s in &stacks {
                    let key = s.key();
                    self.note_phases(&key, &s.processes.clone());
                }
                let gone = self
                    .sel_key
                    .as_ref()
                    .filter(|k| !stacks.iter().any(|s| &s.key() == *k))
                    .map(|k| {
                        self.stacks
                            .iter()
                            .find(|s| &s.key() == k)
                            .map(|s| s.name())
                            .unwrap_or_default()
                    });
                self.stacks = stacks;
                if first_load || self.sel_key.is_none() {
                    // Start on a worktree stack rather than a pinned shared one.
                    let first = self
                        .stacks
                        .iter()
                        .position(|s| s.live && !s.pinned)
                        .or_else(|| self.stacks.iter().position(|s| s.live))
                        .unwrap_or(0);
                    if first_load {
                        self.select_stack(first);
                    }
                } else if let Some(name) = gone
                    && !name.is_empty()
                {
                    self.set_status(format!("{name} went away; pick another stack"), true);
                }
                if self.mode == Mode::Dashboard {
                    if !first_load {
                        self.refresh_target_hint();
                    }
                    self.maybe_check_http();
                }
                if self.mode == Mode::Dashboard {
                    let live: Vec<(PathBuf, PathBuf, Option<i32>)> = self
                        .stacks
                        .iter()
                        .filter(|s| s.reachable())
                        .filter_map(|s| Some((s.key(), s.socket()?, s.pid)))
                        .collect();
                    for (key, sock, pid) in live {
                        if !self.attached.contains_key(&key) {
                            // History is read once per manager; a reconnect to the same
                            // one only gets devenv's short replay.
                            let mut history = crate::config::get().logs.history;
                            if let Some(old) = self.detached.remove(&key) {
                                // Same manager: devenv replays its last lines, some already
                                // shown. A new manager: everything it replays is new.
                                let seam = if old == pid {
                                    history = 0;
                                    "── devdeck reconnected; the last lines above may repeat ──"
                                } else {
                                    "── stack restarted ──"
                                };
                                self.mark_seam(&key, seam);
                            }
                            self.attach_gen += 1;
                            self.attached.insert(key.clone(), self.attach_gen);
                            spawn_attach(self.tx.clone(), key, self.attach_gen, sock, history);
                        }
                    }
                }
            }
            Msg::Attach(key, generation, ev) => {
                if self.attached.get(&key) != Some(&generation) {
                    return;
                }
                match ev {
                    AttachEvent::Snapshot { processes } => {
                        // Lines before the snapshot are history; later ones are live.
                        self.logs_live.insert(key.clone());
                        self.note_phases(&key, &processes);
                        if let Some(s) = self.stacks.iter_mut().find(|s| s.key() == key) {
                            s.processes = processes;
                        }
                    }
                    AttachEvent::Status { info } => {
                        self.note_phases(&key, std::slice::from_ref(&info));
                        if let Some(s) = self.stacks.iter_mut().find(|s| s.key() == key) {
                            match s.processes.iter_mut().find(|p| p.name == info.name) {
                                Some(p) => *p = info,
                                None => s.processes.push(info),
                            }
                        }
                    }
                    AttachEvent::Log { name, stream, line } => {
                        self.push_log((key, name), stream, line);
                    }
                    AttachEvent::Other => {}
                }
            }
            Msg::Backlog(key, generation, lines) => {
                if self.attached.get(&key) != Some(&generation) {
                    return;
                }
                // The stream is up again: a later failure is news.
                self.attach_error.remove(&key);
                for (name, stream, line) in lines {
                    self.push_log((key.clone(), name), stream, line);
                }
            }
            Msg::AttachClosed(key, generation, why) => {
                if self.attached.get(&key) != Some(&generation) {
                    return;
                }
                // Say why once per cause, not on every retry two seconds apart.
                if let Some(why) = why
                    && self.attach_error.get(&key) != Some(&why)
                {
                    let name = self
                        .stacks
                        .iter()
                        .find(|s| s.key() == key)
                        .map(|s| s.name())
                        .unwrap_or_default();
                    self.set_status(format!("{name}: live logs stopped ({why}); retrying"), true);
                    self.attach_error.insert(key.clone(), why);
                }
                // Reattach on the next discovery pass if the stack is still live. Keep the
                // history; the seam is marked when the stream comes back.
                self.attached.remove(&key);
                self.logs_live.remove(&key);
                let pid = self
                    .stacks
                    .iter()
                    .find(|s| s.key() == key)
                    .and_then(|s| s.pid);
                self.detached.insert(key, pid);
            }
            Msg::Http(results) => {
                self.http_running = false;
                self.http = results.into_iter().collect();
            }
            Msg::Panel(m) => self.panel_msg(m),
            Msg::ActionDone(id, what, res) => {
                self.inflight.remove(&id);
                self.pending = self.pending.saturating_sub(1);
                match res {
                    Ok(out) if out.is_empty() => self.set_status(format!("{what}: done"), false),
                    Ok(out) => self.set_status(format!("{what}: {out}"), false),
                    Err(e) => self.set_status(e, true),
                }
            }
        }
    }

    /// Every `http.interval_secs`, check the web ports of ready processes on a background thread.
    fn maybe_check_http(&mut self) {
        let cfg = crate::config::get();
        if !cfg.http.enabled
            || self.http_running
            || self
                .http_checked
                .is_some_and(|t| t.elapsed() < cfg.http_every())
        {
            return;
        }
        let mut targets: Vec<HttpKey> = Vec::new();
        for s in self.stacks.iter().filter(|s| s.reachable()) {
            for p in s.processes.iter().filter(|p| p.phase == Phase::Ready) {
                for b in p.ports.iter().filter(|b| cfg.is_http_port(&b.name)) {
                    targets.push((s.key(), p.name.clone(), b.port));
                }
            }
        }
        self.http_checked = Some(Instant::now());
        if targets.is_empty() {
            self.http.clear();
            return;
        }
        self.http_running = true;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let results = targets
                .into_iter()
                .map(|k| {
                    let r = health::check(k.2, &cfg.http.path, cfg.http_timeout());
                    (k, r)
                })
                .collect();
            let _ = tx.send(Msg::Http(results));
        });
    }

    fn run_action(&mut self, target: Target, action: Action) {
        let what = action.describe();
        if action.needs_folder() && !target.root.is_dir() {
            return self.set_status(format!("{what}: the project folder is gone"), true);
        }
        let id = format!(
            "{}|{what}",
            target.socket.as_ref().unwrap_or(&target.root).display()
        );
        if !self.inflight.insert(id.clone()) {
            return self.set_status(format!("{what} is already running"), false);
        }
        let tx = self.tx.clone();
        self.pending += 1;
        self.set_status(format!("{what} ..."), false);
        thread::spawn(move || {
            // {:#} keeps the cause chain: "run devenv up -d in /x: No such file or directory".
            let res = actions::run(&target, &action).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::ActionDone(id, what, res));
        });
    }

    // ---- keys --------------------------------------------------------------------

    fn handle_key(&mut self, key: KeyEvent) -> Option<Exit> {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Some(Exit::Quit);
        }
        if let Some(confirm) = self.confirm.take() {
            // Enter only: y also copies a URL, so a quick double y could otherwise
            // confirm something by accident.
            if key.code == KeyCode::Enter {
                for (target, action) in confirm.jobs {
                    self.run_action(target, action);
                }
            } else {
                self.set_status("cancelled", false);
            }
            return None;
        }
        if self.help {
            let at = self.help_scroll_seen.get();
            match key.code {
                KeyCode::Char('j') | KeyCode::Down => self.help_scroll = at + 1,
                KeyCode::Char('k') | KeyCode::Up => self.help_scroll = at.saturating_sub(1),
                KeyCode::PageDown | KeyCode::Char(' ') => self.help_scroll = at + 10,
                KeyCode::PageUp => self.help_scroll = at.saturating_sub(10),
                _ => {
                    self.help = false;
                    self.help_scroll = 0;
                }
            }
            return None;
        }
        if self.panel.is_some() {
            return self.panel_key(key);
        }
        if self.mode == Mode::Picker {
            return self.picker_key(key);
        }
        if let Some(mut text) = self.typing.take() {
            if self.typing_stack {
                match key.code {
                    KeyCode::Enter | KeyCode::Esc => {
                        self.typing_stack = false;
                        self.stack_query = (!text.is_empty()).then_some(text);
                        return None;
                    }
                    KeyCode::Backspace => {
                        text.pop();
                    }
                    KeyCode::Char(c) => text.push(c),
                    _ => {}
                }
                // Jump as you type, from the top.
                if let Some(i) = self.stacks.iter().position(|s| stack_matches(s, &text)) {
                    self.select_stack(i);
                }
                self.typing = Some(text);
                return None;
            }
            match key.code {
                KeyCode::Enter => {
                    self.search = (!text.is_empty()).then_some(text);
                    self.scroll = 0;
                }
                KeyCode::Esc => {}
                KeyCode::Backspace => {
                    text.pop();
                    self.typing = Some(text);
                }
                KeyCode::Char(c) => {
                    text.push(c);
                    self.typing = Some(text);
                }
                _ => self.typing = Some(text),
            }
            return None;
        }

        // The width of the frame last drawn, not the terminal's: under `snapshot` and in
        // tests they differ, and the frame is what the keys act on.
        let narrow = self.frame_width.get() < WIDE;
        if (self.focus == Focus::Logs || self.logs_full) && self.log_key(key) {
            return None;
        }
        self.pending_g = false;
        if let KeyCode::Char(c) = key.code
            && let Some(why) = self.blocked(c)
        {
            self.set_status(why, true);
            return None;
        }
        if self.demo
            && let KeyCode::Char(c) = key.code
            && DEMO_INERT.contains(c)
            && !key.modifiers.contains(KeyModifiers::CONTROL)
        {
            self.set_status(
                format!("demo: {c} acts on real stacks; run devdeck where devenv stacks are up"),
                false,
            );
            return None;
        }
        match key.code {
            KeyCode::Char('q') => return Some(Exit::Quit),
            KeyCode::Esc => {
                if self.search.is_some() {
                    self.search = None;
                } else if self.logs_full {
                    self.logs_full = false;
                } else {
                    // Esc backs out of things; it never quits, so a reflexive Esc can't
                    // close the dashboard.
                    self.set_status("nothing to back out of; q quits", false);
                }
            }
            KeyCode::Char('/') if self.focus == Focus::Stacks => {
                self.typing_stack = true;
                self.typing = Some(String::new());
            }
            KeyCode::Char('/') => self.typing = Some(self.search.clone().unwrap_or_default()),
            KeyCode::Char('n') => self.next_stack_match(1),
            KeyCode::Char('N') => self.next_stack_match(-1),
            KeyCode::Char('z') => {
                self.sort = self.sort.next();
                self.sort_now();
                self.set_status(format!("stacks sorted by {}", self.sort.label()), false);
            }
            KeyCode::Char('e') => self.edit_config = true,
            KeyCode::Char('w') => {
                self.wrap = !self.wrap;
                self.scroll = 0;
                self.hscroll = 0;
                self.set_status(
                    if self.wrap {
                        "wrapping log lines"
                    } else {
                        "cutting log lines at the edge"
                    },
                    false,
                );
            }
            KeyCode::Char('W') => self.proc_wait(),
            KeyCode::Char('c') => self.clear_logs(),
            KeyCode::Char('C') => self.clear_all_logs(),
            KeyCode::Char('A') => {
                self.all_logs = !self.all_logs;
                self.scroll = 0;
                self.cursor = None;
                self.anchor = None;
                self.set_status(
                    if self.all_logs {
                        "logs: every process in the stack"
                    } else {
                        "logs: the selected process"
                    },
                    false,
                );
            }
            KeyCode::Char('T') => {
                self.times = !self.times;
                self.set_status(
                    if self.times {
                        "showing when devdeck received each line (blank: before it was open)"
                    } else {
                        "hiding times"
                    },
                    false,
                );
            }
            KeyCode::Char('m') => {
                self.mouse = !self.mouse;
                self.mouse_changed = true;
                self.set_status(
                    if self.mouse {
                        "mouse on: click to select, wheel to scroll"
                    } else {
                        "mouse off: drag to select text as usual; m turns it back on"
                    },
                    false,
                );
            }
            KeyCode::Char('Y') => self.copy_logs(true),
            KeyCode::Char('y') if self.focus == Focus::Logs || self.logs_full => {
                self.copy_logs(false)
            }
            KeyCode::Char('t') => self.toggle_dormant(),
            KeyCode::Char('b') => self.open_tasks(),
            KeyCode::Char('B') => self.open_worktrees(),
            KeyCode::Char('u') if key.modifiers.is_empty() => self.open_service_urls(),
            KeyCode::Char('P') => self.open_ports(),
            KeyCode::Char('U') => self.open_usage(),
            KeyCode::Char('O') => self.open_next_port(),
            KeyCode::Char('?') => self.help = true,
            // Panes sit left to right (stacks, processes, logs): h/l and the arrows
            // move between them as in lazygit or k9s; Tab cycles too.
            KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => self.cycle_focus(true, narrow),
            KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => {
                self.cycle_focus(false, narrow)
            }
            KeyCode::Char(c @ '1'..='9') => self.select_stack(c as usize - '1' as usize),
            KeyCode::Char('[') => self.step_stack(-1),
            KeyCode::Char(']') => self.step_stack(1),
            KeyCode::Down | KeyCode::Char('j') => self.move_sel(1, narrow),
            KeyCode::Up | KeyCode::Char('k') => self.move_sel(-1, narrow),
            KeyCode::PageUp => self.scroll_logs(self.page()),
            KeyCode::PageDown => self.scroll_logs(-self.page()),
            KeyCode::Char('G') => self.scroll = 0,
            // Enter drills in: stack -> its processes -> that process's logs -> full screen.
            KeyCode::Enter => match self.focus {
                Focus::Stacks => self.focus = Focus::Processes,
                Focus::Processes => self.focus = Focus::Logs,
                Focus::Logs => {
                    self.logs_full = !self.logs_full;
                    self.scroll = 0;
                }
            },
            KeyCode::Char('f') => {
                self.logs_full = !self.logs_full;
                self.scroll = 0;
            }
            KeyCode::Char('L') => self.filter = self.filter.next(),
            KeyCode::Char('E') => {
                self.min_level = self.min_level.next();
                self.scroll = 0;
            }
            KeyCode::Char('a') => return self.attach_exit(),
            KeyCode::Char('!') => {
                return self.stack().map(|s| Exit::Run(crate::jump::shell(s, &[])));
            }
            KeyCode::Char('i') => return self.edit_stack(),
            KeyCode::Char('r') => self.proc_action(Action::Restart),
            KeyCode::Char('s') => self.proc_action(Action::Stop),
            KeyCode::Char('S') => self.start(),
            KeyCode::Char('R') => self.restart_stack(),
            KeyCode::Char('x') => self.stop_others(),
            KeyCode::Char('D') => self.down(),
            KeyCode::Char('o') => self.open(false),
            KeyCode::Char('y') => self.open(true),
            _ => {}
        }
        None
    }

    fn handle_mouse(&mut self, m: MouseEvent) -> Option<Exit> {
        if !self.mouse || self.confirm.is_some() || self.help {
            return None;
        }
        if self.panel.is_some() {
            self.service_url_mouse(m);
            return None;
        }
        let (x, y) = (m.column, m.row);
        let hits = std::mem::take(&mut *self.hits.borrow_mut());
        let result = match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if inside(hits.logs_pane, x, y) {
                    self.drag = Some((y, y));
                }
                self.click(&hits, x, y)
            }
            // Dragging over the logs selects whole lines; letting go copies them.
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some((start, _)) = self.drag {
                    self.drag = Some((start, y));
                }
                None
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some((a, b)) = self.drag.take()
                    && a != b
                {
                    self.copy_rows(a.min(b), a.max(b));
                }
                None
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = m.kind == MouseEventKind::ScrollUp;
                if inside(hits.logs_pane, x, y) {
                    self.focus = Focus::Logs;
                    self.scroll_logs(if up { 3 } else { -3 });
                } else if inside(hits.stacks_pane, x, y) || hits.tabs_y == Some(y) {
                    self.step_stack(if up { -1 } else { 1 });
                } else if inside(hits.procs_pane, x, y) {
                    self.focus = Focus::Processes;
                    self.move_sel(if up { -1 } else { 1 }, false);
                }
                None
            }
            _ => None,
        };
        *self.hits.borrow_mut() = hits;
        result
    }

    fn click(&mut self, hits: &Hits, x: u16, y: u16) -> Option<Exit> {
        if inside(hits.url_action, x, y) {
            self.open_service_urls();
        } else if hits.tabs_y == Some(y) {
            if let Some(&(_, _, i)) = hits.tab_spans.iter().find(|(a, b, _)| x >= *a && x < *b) {
                self.select_stack(i);
            }
        } else if inside(hits.stacks_pane, x, y) {
            if let Some(&(_, i)) = hits.stack_rows.iter().find(|(row, _)| *row == y) {
                // Clicking the selected stack again in the picker attaches, like Enter.
                if self.mode == Mode::Picker && Some(i) == self.sel_index() {
                    return self.picker_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
                self.select_stack(i);
            }
            self.focus = Focus::Stacks;
        } else if inside(hits.procs_pane, x, y) {
            self.focus = Focus::Processes;
            if y >= hits.first_proc_y {
                // The table may have scrolled to keep the selection visible.
                let i = (y - hits.first_proc_y) as usize + hits.proc_offset;
                self.select_proc_at(i);
            }
        } else if inside(hits.logs_pane, x, y) {
            self.focus = Focus::Logs;
        }
        None
    }

    fn picker_key(&mut self, key: KeyEvent) -> Option<Exit> {
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return Some(Exit::Quit),
            KeyCode::Down | KeyCode::Char('j') => self.step_stack(1),
            KeyCode::Up | KeyCode::Char('k') => self.step_stack(-1),
            KeyCode::Char(c @ '1'..='9') => self.select_stack(c as usize - '1' as usize),
            KeyCode::Enter => {
                let s = self.stack()?;
                if s.reachable() && !s.orphan {
                    return self.attach_exit();
                }
                if s.live {
                    let why = if s.orphan {
                        "its folder is gone"
                    } else {
                        "it isn't answering"
                    };
                    self.set_status(format!("can't attach to {}: {why}", s.name()), true);
                    return None;
                }
                self.set_status(
                    format!("{} is stopped; press S to start it", s.name()),
                    true,
                );
            }
            KeyCode::Char('S') => self.start(),
            KeyCode::Char('t') => self.toggle_dormant(),
            _ => {}
        }
        None
    }

    fn cycle_focus(&mut self, forward: bool, narrow: bool) {
        // In narrow layouts the stacks are a tab strip, switched with [ ] and 1-9.
        let order: &[Focus] = if narrow {
            &[Focus::Processes, Focus::Logs]
        } else {
            &[Focus::Stacks, Focus::Processes, Focus::Logs]
        };
        let i = order.iter().position(|f| *f == self.focus).unwrap_or(0);
        let n = order.len();
        self.focus = order[if forward {
            (i + 1) % n
        } else {
            (i + n - 1) % n
        }];
    }

    /// Re-sort what is on screen now; the next discovery pass sorts the same way.
    fn sort_now(&mut self) {
        if self.sort == Sort::Problems {
            self.stacks.sort_by(Stack::default_order);
        } else {
            self.sort.apply(&mut self.stacks);
        }
    }

    fn next_stack_match(&mut self, dir: isize) {
        let Some(q) = self.stack_query.clone() else {
            return self.set_status("no stack search; / in the stack list starts one", false);
        };
        let n = self.stacks.len();
        let start = self.sel_index().unwrap_or(0);
        for k in 1..=n {
            let i = (start as isize + dir * k as isize).rem_euclid(n as isize) as usize;
            if stack_matches(&self.stacks[i], &q) {
                return self.select_stack(i);
            }
        }
        self.set_status(format!("no stack matches {q:?}"), true);
    }

    fn step_stack(&mut self, delta: isize) {
        if self.stacks.is_empty() {
            return;
        }
        let n = self.stacks.len() as isize;
        let i = match self.sel_index() {
            Some(i) => (i as isize + delta).rem_euclid(n),
            None => 0,
        };
        self.select_stack(i as usize);
    }

    fn move_sel(&mut self, delta: isize, narrow: bool) {
        let focus = if narrow && self.focus == Focus::Stacks {
            Focus::Processes
        } else {
            self.focus
        };
        match focus {
            Focus::Stacks => self.step_stack(delta),
            Focus::Processes => {
                let n = self.procs().len();
                if n > 0 {
                    let cur = self.proc_index().unwrap_or(0) as isize;
                    self.select_proc_at((cur + delta).clamp(0, n as isize - 1) as usize);
                }
            }
            Focus::Logs => {
                self.scroll_logs(-delta);
            }
        }
    }

    fn proc_action(&mut self, make: fn(String) -> Action) {
        let Some(s) = self.stack() else {
            return self.set_status("no stack selected", true);
        };
        if !s.reachable() {
            return self.set_status(
                if s.live {
                    "the manager isn't answering"
                } else {
                    "stack is stopped"
                },
                true,
            );
        }
        let Some(p) = self.proc() else {
            return self.set_status("that process is gone; pick another", true);
        };
        let (target, name) = (Target::of(s), p.name.clone());
        self.run_action(target, make(name));
    }

    fn start(&mut self) {
        let Some(s) = self.stack() else { return };
        if !s.live {
            let (name, root) = (s.name(), s.root.clone());
            self.confirm = Some(Confirm {
                title: format!("Start {name}?"),
                lines: crate::launcher::up_lines(s, &root),
                jobs: vec![(Target::of(s), Action::Up)],
            });
            return;
        }
        self.proc_action(Action::Start);
    }

    fn restart_stack(&mut self) {
        let Some(s) = self.stack().filter(|s| s.reachable()) else {
            return;
        };
        let target = Target::of(s);
        // Processes never started stay that way: restarting would start them.
        let names: Vec<String> = s
            .processes
            .iter()
            .filter(|p| p.phase != crate::protocol::Phase::NotStarted)
            .map(|p| p.name.clone())
            .collect();
        if names.is_empty() {
            return self.set_status("nothing here has been started to restart", true);
        }
        self.confirm = Some(Confirm {
            title: format!("Restart every started process in {}?", s.name()),
            lines: names.iter().map(|n| format!("  {n}")).collect(),
            jobs: names
                .into_iter()
                .map(|n| (target.clone(), Action::Restart(n)))
                .collect(),
        });
    }

    fn stop_others(&mut self) {
        let Some(keep) = self.stack() else { return };
        let keep_key = keep.key();
        let keep_name = keep.name();
        let targets = actions::stop_others_targets(&self.stacks, &keep_key);
        let hung: Vec<String> = self
            .stacks
            .iter()
            .filter(|s| s.live && s.unresponsive && !s.pinned && s.key() != keep_key)
            .map(|s| s.name())
            .collect();
        let mut jobs = Vec::new();
        let mut lines = Vec::new();
        for s in targets {
            let running: Vec<String> = s
                .processes
                .iter()
                .filter(|p| !matches!(p.phase, Phase::Stopped | Phase::NotStarted))
                .map(|p| p.name.clone())
                .collect();
            if running.is_empty() {
                continue;
            }
            lines.push(format!("  {}  ({})", s.name(), running.join(", ")));
            jobs.push((Target::of(s), Action::StopAll(running)));
        }
        if jobs.is_empty() {
            return self.set_status("nothing else is running (pinned stacks are kept)", false);
        }
        lines.push(String::new());
        lines.push("Pinned stacks keep running. Managers stay up, so S starts".into());
        lines.push("a process again.".into());
        if !hung.is_empty() {
            lines.push(format!("Skipped, not answering: {}", hung.join(", ")));
        }
        self.confirm = Some(Confirm {
            title: format!("Stop all stacks except {keep_name}?"),
            lines,
            jobs,
        });
    }

    fn down(&mut self) {
        let Some(s) = self.stack().filter(|s| s.live) else {
            return;
        };
        // A hung or orphaned manager can't be reached by `devenv processes down`, which
        // talks to the same socket or needs the folder; terminate it instead.
        if (s.unresponsive || s.orphan)
            && let Some(pid) = s.pid
        {
            let why = if s.orphan {
                "Its project folder is gone, so devenv can't reach it."
            } else {
                "Its socket isn't answering, so devenv can't reach it."
            };
            self.confirm = Some(Confirm {
                title: format!("Terminate the manager for {}?", s.name()),
                lines: vec![
                    why.into(),
                    format!("Sends SIGTERM to manager pid {pid}; its processes stop with it."),
                    format!("Runtime: {}", s.key().display()),
                ],
                jobs: vec![(Target::of(s), Action::Terminate(pid))],
            });
            return;
        }
        self.confirm = Some(Confirm {
            title: format!("Shut {} down?", s.name()),
            lines: vec![format!(
                "Runs `devenv processes down` in {}",
                s.root.display()
            )],
            jobs: vec![(Target::of(s), Action::Down)],
        });
    }

    fn toggle_dormant(&mut self) {
        self.show_dormant = !self.show_dormant;
        self.set_status(
            if self.show_dormant {
                format!(
                    "showing {} stopped stacks (S starts one)",
                    self.dormant_count
                )
            } else {
                "hiding stopped stacks".to_string()
            },
            false,
        );
        // Hiding applies now; showing waits for the next discovery pass (two seconds).
        if !self.show_dormant {
            self.stacks.retain(|s| !s.dormant);
        }
    }

    /// The `seq` of every line the logs pane can show, oldest first.
    fn log_seqs(&self) -> Vec<u64> {
        self.log_view()
            .map(|(_, lines)| lines.iter().map(|(_, l)| l.seq).collect())
            .unwrap_or_default()
    }

    /// One screen of log rows: what PgUp and PgDn move everywhere.
    fn page(&self) -> isize {
        self.log_height.get().max(1) as isize
    }

    /// Scroll the logs pane up (positive) or down by rows, from where the last frame
    /// actually showed, so scrolling past the oldest line and back costs nothing.
    fn scroll_logs(&mut self, rows: isize) {
        let from = self.scroll_seen.get().min(self.scroll) as isize;
        self.scroll = (from + rows).max(0) as usize;
    }

    /// Vim motions in the logs: j/k move a highlighted line, gg and G jump to the
    /// oldest and newest (G follows again), Ctrl-d/u move half a screen, V starts a
    /// selection that y copies, Esc drops the cursor. Returns whether it used the key.
    fn log_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let g = std::mem::take(&mut self.pending_g);
        let half = (self.log_height.get() / 2).max(1) as isize;
        let step: isize = match key.code {
            KeyCode::Char('j') | KeyCode::Down if !ctrl => 1,
            KeyCode::Char('k') | KeyCode::Up if !ctrl => -1,
            KeyCode::Char('d') if ctrl => half,
            KeyCode::Char('u') if ctrl => -half,
            KeyCode::PageDown => self.page(),
            KeyCode::PageUp => -self.page(),
            KeyCode::Char('g') if !g => {
                self.pending_g = true;
                return true;
            }
            KeyCode::Char('g') => isize::MIN,
            KeyCode::Char('G') => {
                self.cursor = None;
                self.anchor = None;
                self.scroll = 0;
                return true;
            }
            // With lines cut at the edge, ←/→ scroll sideways; at the left edge ← moves
            // to the previous pane as usual.
            KeyCode::Right if !self.wrap => {
                self.hscroll += 8;
                return true;
            }
            KeyCode::Left if !self.wrap && self.hscroll > 0 => {
                self.hscroll = self.hscroll.saturating_sub(8);
                return true;
            }
            KeyCode::Char('V') => {
                let seqs = self.log_seqs();
                let at = self.cursor.or(seqs.last().copied());
                self.cursor = at;
                self.anchor = if self.anchor.is_some() { None } else { at };
                return true;
            }
            KeyCode::Char('y') if self.cursor.is_some() => {
                self.copy_cursor();
                return true;
            }
            KeyCode::Esc if self.cursor.is_some() || self.anchor.is_some() => {
                if self.anchor.take().is_none() {
                    self.cursor = None;
                    self.scroll = 0;
                }
                return true;
            }
            _ => return false,
        };
        let seqs = self.log_seqs();
        if seqs.is_empty() {
            return true;
        }
        let last = seqs.len() - 1;
        let at = self
            .cursor
            .and_then(|c| seqs.iter().position(|s| *s >= c))
            .unwrap_or(last);
        let to = if step == isize::MIN {
            0
        } else {
            (at as isize + step).clamp(0, last as isize) as usize
        };
        self.cursor = Some(seqs[to]);
        true
    }

    /// Copy the cursor line, or the `V` selection.
    fn copy_cursor(&mut self) {
        let Some(c) = self.cursor else { return };
        let (lo, hi) = match self.anchor {
            Some(a) => (a.min(c), a.max(c)),
            None => (c, c),
        };
        let lines: Vec<String> = self
            .log_view()
            .map(|(_, lines)| {
                lines
                    .iter()
                    .filter(|(_, l)| (lo..=hi).contains(&l.seq))
                    .map(|(p, l)| self.plain_log_line(p.map(|(_, n)| n), l))
                    .collect()
            })
            .unwrap_or_default();
        if lines.is_empty() {
            return;
        }
        actions::copy(&(lines.join("\n") + "\n"));
        self.anchor = None;
        self.set_status(format!("copied {}", plural(lines.len(), "line")), false);
    }

    /// Clear the logs pane, like a terminal's clear: the selected process, or every process
    /// with `A`. Only devdeck's copy goes; devenv keeps its own, and `devdeck logs` still
    /// reads it.
    /// Put a marker line in every log buffer of one stack.
    fn mark_seam(&mut self, key: &Path, text: &str) {
        let names: Vec<LogKey> = self
            .logs
            .keys()
            .filter(|(k, _)| k == key)
            .cloned()
            .collect();
        for k in names {
            self.push_log(k, LogStream::Stdout, text.into());
        }
    }

    /// Clear every stack's log panes.
    fn clear_all_logs(&mut self) {
        for (key, buf) in self.logs.iter_mut() {
            buf.clear();
            self.cleared.insert(key.clone());
        }
        self.scroll = 0;
        self.set_status("cleared every stack's logs; devenv keeps them", false);
    }

    fn clear_logs(&mut self) {
        let Some(s) = self.stack() else { return };
        let key = s.key();
        let names: Vec<String> = if self.all_logs {
            s.processes.iter().map(|p| p.name.clone()).collect()
        } else {
            self.proc()
                .map(|p| vec![p.name.clone()])
                .unwrap_or_default()
        };
        for n in &names {
            if let Some(buf) = self.logs.get_mut(&(key.clone(), n.clone())) {
                buf.clear();
            }
            self.cleared.insert((key.clone(), n.clone()));
        }
        self.scroll = 0;
        self.set_status("cleared the view; devenv keeps the log", false);
    }

    /// Copy the log lines drawn on screen rows `top..=bottom`.
    fn copy_rows(&mut self, top: u16, bottom: u16) {
        let idx: Vec<usize> = self
            .shown_rows
            .borrow()
            .iter()
            .filter(|(y, _)| (top..=bottom).contains(y))
            .map(|(_, i)| *i)
            .collect();
        let (Some(&first), Some(&last)) = (idx.first(), idx.last()) else {
            return;
        };
        let lines = self.shown_logs.borrow()[first..=last].to_vec();
        actions::copy(&(lines.join("\n") + "\n"));
        self.set_status(format!("copied {}", plural(lines.len(), "line")), false);
    }

    /// Copy log lines: what the pane shows, or (all) every line that passes the filter.
    fn copy_logs(&mut self, all: bool) {
        let lines: Vec<String> = if all {
            self.log_view()
                .map(|(_, lines)| {
                    lines
                        .iter()
                        .map(|(p, l)| self.plain_log_line(p.map(|(_, n)| n), l))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            self.shown_logs.borrow().clone()
        };
        if lines.is_empty() {
            return self.set_status("no log lines to copy", true);
        }
        actions::copy(&(lines.join("\n") + "\n"));
        let what = if all {
            "every line that passes the filter"
        } else {
            "the lines on screen"
        };
        self.set_status(
            format!("copied {}: {what}", plural(lines.len(), "line")),
            false,
        );
    }

    fn proc_wait(&mut self) {
        let Some(s) = self.stack().filter(|s| s.reachable()) else {
            return self.set_status("stack isn't reachable", true);
        };
        let target = Target::of(s);
        self.run_action(target, Action::Wait);
    }

    /// Open the selected process's ports one after another, one per press.
    fn open_next_port(&mut self) {
        let Some(p) = self.proc() else { return };
        if p.ports.is_empty() {
            return self.set_status("this process has no port", true);
        }
        let i = self.port_cursor % p.ports.len();
        let (n, b) = (p.ports.len(), p.ports[i].clone());
        self.port_cursor = i + 1;
        let url = actions::url_for(b.port);
        match actions::open_url(&url) {
            Ok(m) => self.set_status(format!("{} ({}/{n}): {m}", b.name, i + 1), false),
            Err(e) => self.set_status(format!("{e:#}"), true),
        }
    }

    /// `i`: the stack's folder in the editor: a configured GUI editor starts on its
    /// own; $VISUAL/$EDITOR borrows the terminal.
    fn edit_stack(&mut self) -> Option<Exit> {
        let s = self.stack()?.clone();
        match crate::jump::edit(&s) {
            crate::jump::Edit::Handover(h) => return Some(Exit::Run(h)),
            crate::jump::Edit::Started(cmd) => {
                let started = if cfg!(test) {
                    Ok(())
                } else {
                    crate::jump::start_detached(&cmd, &s.root)
                };
                match started {
                    Ok(()) => self.set_status(format!("opened {} in {cmd}", s.id()), false),
                    Err(e) => self.set_status(format!("{e:#}"), true),
                }
            }
        }
        None
    }

    fn open(&mut self, copy_only: bool) {
        // Prefer a port named like a web endpoint; otherwise the first one.
        let Some(port) = self.proc().and_then(|p| {
            p.preferred_port(&crate::config::get().open_ports)
                .map(|b| b.port)
        }) else {
            return self.set_status("this process has no port", true);
        };
        let url = actions::url_for(port);
        if copy_only {
            actions::copy(&url);
            self.set_status(format!("copied {url}"), false);
        } else {
            match actions::open_url(&url) {
                Ok(m) => self.set_status(m, false),
                Err(e) => self.set_status(format!("{e:#}"), true),
            }
        }
    }

    // ---- what each key can do now -------------------------------------------------

    /// Why an action key can't act on the current selection, or `None` when it can.
    /// The footer leaves out every key this blocks, and pressing one shows the reason,
    /// so the two never disagree.
    fn blocked(&self, key: char) -> Option<String> {
        let in_logs = self.focus == Focus::Logs || self.logs_full;
        let stack = self.stack();
        let proc_ = self.proc();
        let needs_stack = || -> Option<String> {
            let s = stack?;
            if !s.live {
                Some(format!("{} is stopped. S starts it.", s.name()))
            } else if s.unresponsive {
                Some(format!(
                    "{}'s manager isn't answering. D ends it.",
                    s.name()
                ))
            } else {
                None
            }
        };
        let needs_proc = || -> Option<String> {
            needs_stack().or_else(|| proc_.is_none().then(|| "no process selected".into()))
        };
        let running = |p: &ProcessInfo| {
            !matches!(
                p.phase,
                Phase::NotStarted | Phase::Stopped | Phase::Exited | Phase::GaveUp
            )
        };
        let has_url = || -> Option<String> {
            needs_proc().or_else(|| {
                let p = proc_?;
                if p.ports.is_empty() {
                    Some(format!("{} has no port to open.", p.name))
                } else if !running(p) {
                    Some(format!("{} isn't running. S starts it.", p.name))
                } else {
                    None
                }
            })
        };
        stack?;
        match key {
            'r' => needs_proc(),
            's' => needs_proc().or_else(|| {
                let p = proc_?;
                (!running(p)).then(|| format!("{} is already stopped.", p.name))
            }),
            'S' if stack.is_some_and(|s| !s.live) => None,
            'S' => needs_proc().or_else(|| {
                let p = proc_?;
                running(p).then(|| format!("{} is already running. r restarts it.", p.name))
            }),
            'R' => needs_stack(),
            'a' => needs_stack(),
            'D' => stack
                .filter(|s| !s.live)
                .map(|s| format!("{} is already stopped.", s.name())),
            'o' | 'O' => has_url(),
            'y' if !in_logs => has_url(),
            _ => None,
        }
    }

    /// What `y` and `Y` copy in the logs right now, for the footer and help.
    fn copy_hints(&self) -> (String, String) {
        let total = self.log_view().map_or(0, |(_, lines)| lines.len());
        let y = match (self.cursor, self.anchor) {
            (Some(c), Some(a)) => {
                let (lo, hi) = (a.min(c), a.max(c));
                let n = self
                    .log_seqs()
                    .iter()
                    .filter(|s| (lo..=hi).contains(s))
                    .count();
                format!("copy {}", plural(n, "line"))
            }
            (Some(_), None) => "copy line".into(),
            _ => "copy screen".into(),
        };
        (y, format!("copy all {}", thousands(total)))
    }

    /// The footer's key hints for the focused pane and state, most useful first. Only
    /// keys that can act now are listed (see `blocked`). New keys append to their view.
    fn hints(&self) -> Vec<(&'static str, String)> {
        let mut h: Vec<(&'static str, String)> = Vec::new();
        let mut add = |k: &'static str, label: &str| h.push((k, label.to_string()));
        if self.confirm.is_some() {
            add("enter", "confirm");
            add("any key", "cancel");
            return h;
        }
        if self.help {
            add("j/k", "scroll");
            add("any other key", "close");
            return h;
        }
        if self.typing.is_some() {
            return h;
        }
        if let Some(p) = &self.panel {
            return panels::hints(p);
        }
        if self.mode == Mode::Dashboard && self.has_target_file && self.stack().is_some() {
            add("u", "URLs");
        }
        if self.mode == Mode::Picker {
            add("enter", "attach");
            add("j/k", "move");
            add("S", "start");
            add("t", "stopped stacks");
        } else if self.focus == Focus::Logs || self.logs_full {
            let (y, all) = self.copy_hints();
            add(
                "j/k",
                if self.cursor.is_some() {
                    "line"
                } else {
                    "pick line"
                },
            );
            if self.cursor.is_some() {
                add(
                    "V",
                    if self.anchor.is_some() {
                        "end select"
                    } else {
                        "select"
                    },
                );
            }
            if self.log_view().is_some_and(|(_, l)| !l.is_empty()) {
                add("y", &y);
                add("Y", &all);
            }
            add("/", "filter");
            add("E", "level");
            add("L", "stream");
            add(
                "A",
                if self.all_logs {
                    "one process"
                } else {
                    "all processes"
                },
            );
            add(
                "f",
                if self.logs_full {
                    "panes"
                } else {
                    "full screen"
                },
            );
            add("c", "clear");
            if self.wrap {
                add("w", "cut lines");
            } else {
                add("←/→", "scroll sideways");
                add("w", "wrap");
            }
            add("h", "processes");
        } else {
            let procs = self.focus == Focus::Processes;
            let stopped = self.stack().is_some_and(|s| !s.live);
            if procs {
                add("r", "restart");
                add("s", "stop");
            }
            add("S", if stopped { "start stack" } else { "start" });
            add("o", "open");
            if procs {
                add("y", "copy URL");
            }
            add("a", "attach");
            add("enter", if procs { "logs" } else { "processes" });
            if !procs {
                add("/", "find");
                add("[ ]", "stack");
            }
            add("R", "restart all");
            add("x", "stop others");
            add("D", "down");
            add("b", "tasks");
            add("B", "worktrees");
            add("P", "ports");
            add("U", "cpu/mem");
        }
        h.retain(|(k, _)| {
            let c = k.chars().next().unwrap_or(' ');
            k.chars().count() != 1 || self.blocked(c).is_none()
        });
        h
    }

    // ---- drawing -----------------------------------------------------------------

    fn draw(&self, f: &mut Frame) {
        self.frame_width.set(f.area().width);
        self.scroll_seen.set(self.scroll);
        *self.hits.borrow_mut() = Hits::default();
        let area = f.area();
        let [header, body, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .areas(area);
        self.draw_header(f, header);
        self.draw_footer(f, footer);

        if !self.loaded {
            f.render_widget(
                Paragraph::new("Looking for devenv stacks ...").style(self.theme.muted()),
                body,
            );
        } else if self.stacks.is_empty() {
            let mut lines = vec![Line::from("No devenv stacks are running.")];
            match &self.devenv {
                Some(Err(why)) => lines
                    .push(Line::from(format!("✕ {why}")).style(self.theme.fg(self.theme.error))),
                _ => lines.push(
                    Line::from("Start one with `devenv up -d` in a project folder.")
                        .style(self.theme.muted()),
                ),
            }
            let dirs: Vec<String> = crate::config::get()
                .runtime_dirs
                .iter()
                .map(|d| d.display().to_string())
                .collect();
            lines.push(Line::from(""));
            lines.push(
                Line::from(format!("Looked for running stacks in {}", dirs.join(", ")))
                    .style(self.theme.muted()),
            );
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);
        } else if self.mode == Mode::Picker {
            self.draw_stacks(f, body, true);
        } else if self.logs_full {
            self.draw_logs(f, body, true);
        } else if area.width >= WIDE {
            let [left, right] =
                Layout::horizontal([Constraint::Length(36), Constraint::Min(40)]).areas(body);
            self.draw_stacks(f, left, self.focus == Focus::Stacks);
            self.draw_right(f, right);
        } else {
            // Below 100 columns the stacks collapse into a tab strip; processes and logs
            // still stack vertically, which fits any width.
            let [tabs, rest] =
                Layout::vertical([Constraint::Length(1), Constraint::Min(3)]).areas(body);
            self.draw_tabs(f, tabs);
            self.draw_right(f, rest);
        }

        if self.panel.is_some() {
            self.draw_panel(f, body);
        }
        if let Some(c) = &self.confirm {
            self.draw_confirm(f, area, c);
        } else if self.help {
            self.draw_help(f, area);
        }
    }

    fn draw_header(&self, f: &mut Frame, area: Rect) {
        let t = &self.theme;
        let live: Vec<&Stack> = self.stacks.iter().filter(|s| s.live).collect();
        let ready: usize = live.iter().map(|s| s.ready_count().0).sum();
        let failed: usize = live.iter().map(|s| s.failed_count()).sum();
        let mut spans = vec![
            Span::styled(" devdeck ", t.badge(t.link)),
            Span::styled(
                if area.width >= NARROW {
                    format!("  {} stacks · ", live.len())
                } else {
                    " ".into()
                },
                t.muted(),
            ),
            Span::styled(format!("{ready} ready"), t.fg(t.success)),
        ];
        if failed > 0 {
            spans.push(Span::styled(" · ", t.muted()));
            spans.push(Span::styled(format!("{failed} failing"), t.fg(t.error)));
        }
        if self.pending > 0 {
            spans.push(Span::styled(
                format!(" · {} running", self.pending),
                t.fg(t.attention),
            ));
        }
        // Filters that hide something, so a quiet log pane isn't mistaken for a quiet stack.
        let mut filters: Vec<String> = Vec::new();
        if let Some(q) = self.search.as_deref().filter(|q| !q.is_empty()) {
            filters.push(format!("/{q}"));
        }
        let level = self.min_level.label().trim_start_matches(" · ");
        if !level.is_empty() {
            filters.push(level.to_string());
        }
        if self.filter != Streams::Both {
            filters.push(format!("{} only", self.filter.label()));
        }
        let filters = if filters.is_empty() {
            String::new()
        } else {
            format!("filter: {}  ", filters.join(", "))
        };
        let right = if area.width >= 80 {
            format!("{filters}{}  ? help ", self.host)
        } else {
            format!("{filters}? help ")
        };
        let used: usize = spans.iter().map(|s| s.width()).sum();
        let gap = (area.width as usize).saturating_sub(used + right.chars().count());
        spans.push(Span::raw(" ".repeat(gap)));
        spans.push(Span::styled(right, t.muted()));
        f.render_widget(Line::from(spans), area);
    }

    fn draw_footer(&self, f: &mut Frame, area: Rect) {
        let t = &self.theme;
        if let Some(text) = &self.typing {
            f.render_widget(
                Line::from(vec![
                    Span::styled(
                        if self.typing_stack {
                            " find stack: /"
                        } else {
                            " filter logs: /"
                        },
                        t.bold(t.focus),
                    ),
                    Span::styled(format!("{text}▏"), t.fg(t.text)),
                    Span::styled("   enter apply · esc cancel · empty clears", t.muted()),
                ]),
                area,
            );
            return;
        }
        let status = self
            .status
            .as_ref()
            .filter(|(at, _, _)| at.elapsed() < Duration::from_secs(6))
            .map(|(_, text, err)| (text.clone(), *err));
        let overlay = self.help || self.confirm.is_some() || self.panel.is_some();
        let line = footer_line(
            &self.hints(),
            !overlay,
            status.as_ref().map(|(text, err)| (text.as_str(), *err)),
            area.width as usize,
            t,
        );
        let url_panel = matches!(self.panel, Some(panels::Panel::ServiceUrls(_)));
        if self.mouse && (url_panel || self.has_target_file && !overlay) {
            self.hit_url_footer(&line, area, url_panel);
        }
        f.render_widget(line, area);
    }

    fn draw_stacks(&self, f: &mut Frame, area: Rect, focused: bool) {
        let t = &self.theme;
        let title = if self.mode == Mode::Picker {
            " Choose a stack to attach to "
        } else {
            " Stacks "
        };
        let block = Block::bordered()
            .title(Span::styled(
                title,
                t.bold(if focused { t.focus } else { t.text }),
            ))
            .border_style(t.border(focused));
        let inner = block.inner(area);
        f.render_widget(block, area);

        let sel = self.sel_index();
        let mut lines: Vec<Line> = Vec::new();
        let name_w = (inner.width as usize).saturating_sub(10).max(8);
        let mut hits = self.hits.borrow_mut();
        hits.stacks_pane = Some(area);
        hits.stack_rows.clear();
        for (i, s) in self.stacks.iter().enumerate() {
            hits.stack_rows.push((inner.y + lines.len() as u16, i));
            let (dot, color) = t.health(s.health());
            let count = s.count_label();
            let selected = Some(i) == sel;
            // The focused selection is one even reverse-video bar across the pane: its
            // text drops its colours (reversed, each colour would become a block of its
            // own), and both lines are padded to the full width.
            let bar = selected && focused;
            let row_style = if selected {
                t.selected_in(focused)
            } else {
                Style::new()
            };
            let plain = |style: Style| if bar { Style::new() } else { style };
            let pad = |line: Line<'static>| -> Line<'static> {
                if !bar {
                    return line;
                }
                let gap = (inner.width as usize).saturating_sub(line.width());
                let mut line = line;
                line.spans.push(Span::raw(" ".repeat(gap)));
                line
            };
            let marker = if selected { "▸" } else { " " };
            let name = truncate(&s.name(), name_w);
            let count_style = if s.failed_count() > 0 {
                t.fg(t.error)
            } else {
                t.muted()
            };
            lines.push(
                pad(Line::from(vec![
                    Span::styled(marker, plain(t.bold(t.focus))),
                    Span::styled(format!("{dot} "), plain(t.fg(color))),
                    Span::styled(
                        format!("{name:<name_w$}"),
                        plain(if s.live { t.fg(t.text) } else { t.muted() }),
                    ),
                    Span::styled(format!("{count:>7}"), plain(count_style)),
                ]))
                .style(row_style),
            );
            // Pinned stacks are shared by the others (Postgres, tracing): they always show,
            // and `x` never stops them.
            let off = s
                .processes
                .iter()
                .filter(|p| matches!(p.phase, Phase::NotStarted | Phase::Stopped))
                .count();
            let sub = [
                s.subdir(),
                (s.live && off > 0).then(|| format!("{off} off")),
                s.branch.clone(),
                s.pinned.then(|| "pinned".to_string()),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            let sub = if self.mode == Mode::Picker {
                format!("{sub}  {}", tilde(&s.root))
            } else {
                sub
            };
            if !sub.is_empty() {
                hits.stack_rows.push((inner.y + lines.len() as u16, i));
                lines.push(
                    pad(Line::from(Span::styled(
                        format!(
                            "    {}",
                            truncate(&sub, (inner.width as usize).saturating_sub(4))
                        ),
                        plain(t.muted()),
                    )))
                    .style(row_style),
                );
            }
        }

        if self.mode == Mode::Dashboard {
            let collisions = discovery::port_collisions(&self.stacks);
            if !collisions.is_empty() {
                lines.push(Line::raw(""));
                for (port, owners) in collisions {
                    lines.push(Line::from(Span::styled(
                        format!(" ⚠ :{port} claimed by"),
                        t.fg(t.attention),
                    )));
                    for o in owners {
                        lines.push(Line::from(Span::styled(
                            format!(
                                "   {}",
                                truncate(&o, (inner.width as usize).saturating_sub(3))
                            ),
                            t.fg(t.attention),
                        )));
                    }
                }
            }
        }
        f.render_widget(Paragraph::new(lines), inner);
    }

    fn draw_tabs(&self, f: &mut Frame, area: Rect) {
        let t = &self.theme;
        let sel = self.sel_index();
        let mut spans = vec![Span::raw(" ")];
        let mut hits = self.hits.borrow_mut();
        hits.tabs_y = Some(area.y);
        hits.tab_spans.clear();
        for (i, s) in self.stacks.iter().enumerate() {
            let start = area.x + spans.iter().map(|s| s.width() as u16).sum::<u16>();
            let name = s.name();
            if Some(i) == sel {
                // The selected tab keeps its health glyph and count: the stack list is
                // hidden at this width, so this is the only place they show.
                let (dot, _) = t.health(s.health());
                let count = s.count_label();
                spans.push(Span::styled(
                    format!(" {dot} {name} {count} "),
                    t.badge(t.focus),
                ));
            } else {
                let (dot, c) = t.health(s.health());
                spans.push(Span::styled(dot, t.fg(c)));
                spans.push(Span::styled(name, t.muted()));
            }
            let end = area.x + spans.iter().map(|s| s.width() as u16).sum::<u16>();
            hits.tab_spans.push((start, end, i));
            spans.push(Span::raw(" "));
        }
        f.render_widget(Line::from(spans), area);
    }

    fn draw_right(&self, f: &mut Frame, area: Rect) {
        let n = self.procs().len().max(1) as u16;
        let wide = area.width >= 70;
        let [top, bottom] =
            Layout::vertical([Constraint::Length(n + 3), Constraint::Min(4)]).areas(area);
        self.draw_procs(
            f,
            top,
            // Below WIDE the stack list is hidden and the processes stand in for it. That
            // is the whole frame's width: this pane is narrower than the frame.
            self.focus == Focus::Processes || self.focus == Focus::Stacks && f.area().width < WIDE,
            wide,
        );
        self.draw_logs(f, bottom, self.focus == Focus::Logs);
    }

    fn draw_procs(&self, f: &mut Frame, area: Rect, focused: bool, wide: bool) {
        let t = &self.theme;
        let Some(s) = self.stack() else { return };
        let mut title = format!(" {}", s.name());
        if let Some(d) = s.subdir() {
            title.push_str(&format!(" / {d}"));
        }
        if let Some(b) = &s.branch {
            title.push_str(&format!(" · {b}"));
        }
        if wide {
            title.push_str(&format!(" · {}", tilde(&s.root)));
        }
        title.push(' ');
        let block = Block::bordered()
            .title(Span::styled(
                truncate(&title, (area.width as usize).saturating_sub(4)),
                t.bold(if focused { t.focus } else { t.text }),
            ))
            .border_style(t.border(focused));

        let mut notes: Vec<String> = Vec::new();
        if s.orphan {
            notes.push(format!(
                "The project folder for this manager is gone (runtime {}). Process actions still work through its socket; D terminates the manager.",
                tilde(&s.key())
            ));
        }
        if s.unresponsive {
            let shown = if s.processes.is_empty() {
                ""
            } else {
                " Processes below are the last ones seen."
            };
            let why = s
                .error
                .clone()
                .unwrap_or_else(|| "The manager isn't answering".into());
            notes.push(format!(
                "{}.{shown} D terminates the manager.",
                why.trim_end_matches('.')
            ));
        }
        if !notes.is_empty() && s.processes.is_empty() {
            f.render_widget(
                Paragraph::new(notes.join("\n\n"))
                    .style(t.fg(t.attention))
                    .wrap(Wrap { trim: true })
                    .block(block),
                area,
            );
            return;
        }
        let block = match notes.first() {
            Some(n) => block.title_bottom(Span::styled(
                truncate(&format!(" {n} "), (area.width as usize).saturating_sub(4)),
                t.fg(t.attention),
            )),
            None => block,
        };

        if !s.live {
            let msg = s
                .error
                .clone()
                .unwrap_or_else(|| crate::launcher::stopped_note(s));
            f.render_widget(
                Paragraph::new(msg)
                    .style(t.muted())
                    .wrap(Wrap { trim: true })
                    .block(block),
                area,
            );
            return;
        }

        let procs = self.procs();
        let selected = self.proc_index();
        let rows: Vec<Row> = procs
            .iter()
            .enumerate()
            .map(|(i, p)| {
                // The focused row is a reverse-video bar; its cells drop their colours so
                // the bar is even (reversed, each colour would become a block of its own).
                let bar = focused && selected == Some(i);
                let plain = |style: Style| if bar { Style::new() } else { style };
                let (dot, c) = t.phase(p.phase);
                let ports = if wide {
                    p.ports
                        .iter()
                        .map(|b| format!("{} :{}", b.name, b.port))
                        .collect::<Vec<_>>()
                        .join("  ")
                } else {
                    p.ports
                        .iter()
                        .map(|b| b.port.to_string())
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                let ports = if ports.is_empty() {
                    "—".into()
                } else {
                    ports
                };
                let restarts_style = if p.restart_count > 0 {
                    t.fg(t.error)
                } else {
                    t.muted()
                };
                let age = self.phase_age(&s.key(), &p.name);
                let stuck = p.phase.is_transient()
                    && age.is_some_and(|(a, _)| a >= crate::config::get().stuck_after());
                let phase_style = if p.phase.is_failed() || stuck {
                    t.bold(c)
                } else {
                    t.fg(c)
                };
                // Show how long a process has been in its phase: ready for how long,
                // starting how long (the gap between "slow" and "stuck"), failed since.
                let phase_text = match age {
                    Some((a, seen)) if wide && p.phase != Phase::NotStarted => {
                        // "≥" when the phase predates devdeck starting.
                        let at_least = if seen { "" } else { "≥" };
                        format!("{} {at_least}{}", p.phase.words(), short_age(a))
                    }
                    _ => p.phase.words().to_string(),
                };
                // Not started or stopped on purpose: off, and left out of the stack's
                // ready count, so dimmed rather than shown as a problem.
                let off = matches!(p.phase, Phase::NotStarted | Phase::Stopped);
                let name_style = if off { t.muted() } else { t.fg(t.text) };
                Row::new(vec![
                    Cell::from(Span::styled(p.name.clone(), plain(name_style))),
                    Cell::from(Line::from(vec![
                        Span::styled(format!("{dot} "), plain(t.fg(c))),
                        Span::styled(phase_text, plain(phase_style)),
                    ])),
                    Cell::from(Span::styled(
                        p.restart_count.to_string(),
                        plain(restarts_style),
                    )),
                    Cell::from({
                        let mut spans = vec![Span::styled(ports, plain(t.fg(t.link)))];
                        for b in &p.ports {
                            if let Some(h) = self.http.get(&(s.key(), p.name.clone(), b.port)) {
                                let style = if h.is_bad() {
                                    t.bold(t.error)
                                } else {
                                    t.muted()
                                };
                                spans.push(Span::styled(format!("  {}", h.label()), plain(style)));
                            }
                        }
                        Line::from(spans)
                    }),
                ])
            })
            .collect();
        let name_w = procs
            .iter()
            .map(|p| p.name.chars().count())
            .max()
            .unwrap_or(8)
            .max(8) as u16
            + 2;
        let widths = if wide {
            [
                Constraint::Length(name_w),
                Constraint::Length(16),
                Constraint::Length(9),
                Constraint::Min(20),
            ]
        } else {
            [
                Constraint::Min(10),
                Constraint::Length(10),
                Constraint::Length(3),
                Constraint::Length(12),
            ]
        };
        let header = Row::new(if wide {
            vec!["PROCESS", "PHASE", "RESTARTS", "PORTS"]
        } else {
            vec!["PROCESS", "PHASE", "↻", "PORT"]
        })
        .style(t.bold(t.muted));
        // A failed process carries its last stderr line on the table's bottom edge, so the
        // reason is visible without opening the log.
        let block = match self
            .proc()
            .filter(|p| p.phase.is_failed())
            .and_then(|p| self.last_stderr(&s.key(), &p.name))
        {
            Some(line) => block.title_bottom(Span::styled(
                truncate(
                    &format!(" last stderr: {} ", strip_ansi(&line)),
                    (area.width as usize).saturating_sub(4),
                ),
                t.fg(t.error),
            )),
            None => block,
        };
        let table = Table::new(rows, widths)
            .header(header)
            .block(block)
            .row_highlight_style(t.selected_in(focused))
            .highlight_symbol("▸");
        let mut state = TableState::default().with_selected(self.proc_index());
        f.render_stateful_widget(table, area, &mut state);
        let mut hits = self.hits.borrow_mut();
        hits.procs_pane = Some(area);
        hits.proc_offset = state.offset();
        // Border, then the header row.
        hits.first_proc_y = area.y + 2;
    }

    fn last_stderr(&self, root: &std::path::Path, name: &str) -> Option<String> {
        self.logs
            .get(&(root.to_path_buf(), name.to_string()))?
            .iter()
            .rev()
            .find(|l| l.stream == LogStream::Stderr && !l.text.trim().is_empty())
            .map(|l| l.text.clone())
    }

    /// The log lines the pane shows, oldest first, after the stream and `/` filters: the
    /// selected process's, or with `A` every process's interleaved by arrival. Each
    /// line carries its process (index, name) in the whole-stack view.
    #[allow(clippy::type_complexity)]
    fn log_view(&self) -> Option<(String, Vec<(Option<(usize, &str)>, &LogLine)>)> {
        let s = self.stack()?;
        let needle = self.search.as_ref().map(|q| q.to_lowercase());
        let keep = |l: &LogLine| {
            self.filter.admits(l.stream)
                && self.min_level.admits(l.level)
                && needle
                    .as_ref()
                    .is_none_or(|n| l.text.to_lowercase().contains(n.as_str()))
        };
        if self.all_logs {
            let mut names: Vec<&str> = s.processes.iter().map(|p| p.name.as_str()).collect();
            names.sort_unstable();
            let mut lines: Vec<(Option<(usize, &str)>, &LogLine)> = Vec::new();
            for (i, name) in names.iter().enumerate() {
                if let Some(buf) = self.logs.get(&(s.key(), name.to_string())) {
                    lines.extend(
                        buf.iter()
                            .filter(|l| keep(l))
                            .map(|l| (Some((i, *name)), l)),
                    );
                }
            }
            lines.sort_by_key(|(_, l)| l.seq);
            return Some(("all processes".into(), lines));
        }
        let p = self.proc()?;
        let lines = self
            .logs
            .get(&(s.key(), p.name.clone()))
            .map(|buf| buf.iter().filter(|l| keep(l)).map(|l| (None, l)).collect())
            .unwrap_or_default();
        Some((p.name.clone(), lines))
    }

    /// Lines held for the logs pane's view, before any filter.
    fn held_lines(&self) -> usize {
        let Some(s) = self.stack() else { return 0 };
        let count = |name: &str| {
            self.logs
                .get(&(s.key(), name.to_string()))
                .map_or(0, |b| b.len())
        };
        if self.all_logs {
            s.processes.iter().map(|p| count(&p.name)).sum()
        } else {
            self.proc().map_or(0, |p| count(&p.name))
        }
    }

    /// Why the logs pane is empty, and what to press: an empty pane must never look like
    /// a hang.
    fn empty_logs_reason(&self) -> String {
        let Some(s) = self.stack() else {
            return String::new();
        };
        let names: Vec<String> = if self.all_logs {
            s.processes.iter().map(|p| p.name.clone()).collect()
        } else {
            self.proc()
                .map(|p| vec![p.name.clone()])
                .unwrap_or_default()
        };
        let held = self.held_lines();
        if held > 0 {
            let mut how = Vec::new();
            if self.search.is_some() {
                how.push("Esc clears the search");
            }
            if self.min_level != crate::loglevel::MinLevel::All {
                how.push("E shows every level");
            }
            if self.filter != Streams::Both {
                how.push("L shows both streams");
            }
            let lines = if held == 1 { "line" } else { "lines" };
            return format!("No lines match; {held} {lines} hidden. {}.", how.join(", "));
        }
        if !s.live {
            return format!("{} is stopped. S starts it.", s.name());
        }
        if let Some(p) = self.proc().filter(|_| !self.all_logs) {
            match p.phase {
                Phase::NotStarted => {
                    return format!("{} has not been started. S starts it.", p.name);
                }
                Phase::Stopped => return format!("{} is stopped. S starts it.", p.name),
                _ => {}
            }
        }
        if names
            .iter()
            .any(|n| self.cleared.contains(&(s.key(), n.clone())))
        {
            return "Cleared. New lines appear here as they arrive; devenv keeps the full log."
                .into();
        }
        "No output yet. New lines appear here as they arrive.".into()
    }

    /// A log line as copied: optional time and process prefix, colour codes removed.
    fn plain_log_line(&self, process: Option<&str>, l: &LogLine) -> String {
        let mut out = String::new();
        if self.times {
            out.push_str(&clock(l.at));
            out.push(' ');
        }
        if let Some(name) = process {
            out.push_str(name);
            out.push_str(" | ");
        }
        out.push_str(&strip_ansi(&l.text));
        out
    }

    fn draw_logs(&self, f: &mut Frame, area: Rect, focused: bool) {
        self.hits.borrow_mut().logs_pane = Some(area);
        let t = &self.theme;
        let Some((label, lines)) = self.log_view() else {
            f.render_widget(
                Block::bordered()
                    .title(" Logs ")
                    .border_style(t.border(focused)),
                area,
            );
            return;
        };
        let at = self
            .cursor
            .and_then(|c| lines.iter().position(|(_, l)| l.seq >= c));
        let follow = match (at, self.anchor) {
            (Some(i), Some(_)) => {
                format!("line {} of {} · selecting (y copies)", i + 1, lines.len())
            }
            (Some(i), None) => format!("line {} of {} · G to follow", i + 1, lines.len()),
            _ if self.scroll == 0 => "following".into(),
            _ => "scrolled".into(),
        };
        let search = match &self.search {
            Some(q) => format!(" · /{q}"),
            None => String::new(),
        };
        let held = self.held_lines();
        let count = if lines.len() == held {
            format!("{} lines", thousands(held))
        } else {
            format!("{} of {} lines", thousands(lines.len()), thousands(held))
        };
        let count = if self.wrap || self.hscroll == 0 {
            count
        } else {
            format!("{count} · from column {}", self.hscroll + 1)
        };
        let title = format!(
            " Logs · {label} · {}{}{search} · {count} · {follow} ",
            self.filter.label(),
            self.min_level.label()
        );
        let block = Block::bordered()
            .title(Span::styled(
                title,
                t.bold(if focused { t.focus } else { t.text }),
            ))
            .border_style(t.border(focused));
        let inner = block.inner(area);
        f.render_widget(block, area);

        if lines.is_empty() {
            f.render_widget(
                Paragraph::new(self.empty_logs_reason())
                    .style(t.muted())
                    .wrap(Wrap { trim: false }),
                inner,
            );
            return;
        }
        let height = inner.height as usize;
        let width = inner.width as usize;
        let highlight = self.search.as_deref().and_then(|q| {
            regex::RegexBuilder::new(&regex::escape(q))
                .case_insensitive(true)
                .build()
                .ok()
        });
        // Only the lines that can reach the screen are laid out: at most `height` rows
        // above the scroll position, each line at least one row.
        self.log_height.set(height);
        // With a cursor, lay out from the cursor line down, so it can be brought on screen.
        let cursor_at = self
            .cursor
            .and_then(|c| lines.iter().position(|(_, l)| l.seq >= c));
        let take = match cursor_at {
            Some(i) => (lines.len() - i + height).max(self.scroll + height),
            None => self.scroll + height,
        }
        .min(lines.len());
        // In the whole-stack view each process name is padded to the longest and coloured,
        // as docker compose does.
        let name_w = lines
            .iter()
            .filter_map(|(p, _)| p.map(|(_, n)| n.width()))
            .max()
            .unwrap_or(0);
        let mut rows: Vec<(usize, Line)> = Vec::new();
        for (idx, (proc_, l)) in lines[lines.len() - take..].iter().enumerate() {
            let raw = strip_ansi(&l.text);
            let text = crate::loglevel::compact(&raw);
            // Colour by the line's own level, on either stream: Python and many servers
            // write everything, info included, to stderr.
            let style = match l.level {
                crate::loglevel::Level::Error => t.fg(t.error),
                crate::loglevel::Level::Warn => t.fg(t.attention),
                crate::loglevel::Level::Debug => t.muted(),
                _ => t.fg(t.text),
            };
            let mut prefix: Vec<Span> = Vec::new();
            if self.times {
                prefix.push(Span::styled(format!("{} ", clock(l.at)), t.muted()));
            }
            if let Some((i, name)) = proc_ {
                prefix.push(Span::styled(
                    format!("{name:<name_w$} │ "),
                    if t.mono {
                        t.bold(t.text)
                    } else {
                        t.fg(PROCESS_COLOURS[i % PROCESS_COLOURS.len()])
                    },
                ));
            }
            let used: usize = prefix.iter().map(|s| s.content.width()).sum();
            let pieces = if self.wrap {
                wrap_width(&text, width.saturating_sub(used).max(8))
            } else {
                vec![text.chars().skip(self.hscroll).collect()]
            };
            for (n, piece) in pieces.into_iter().enumerate() {
                let mut line = highlight_line(piece, style, highlight.as_ref(), t);
                let lead = if n == 0 {
                    prefix.clone()
                } else {
                    vec![Span::raw(" ".repeat(used))]
                };
                line.spans.splice(0..0, lead);
                rows.push((idx, line));
            }
        }
        let max_scroll = rows.len().saturating_sub(height);
        let mut scroll = self.scroll.min(max_scroll);
        // Rows of the cursor line (and of a V selection), counted from the bottom.
        let base_idx = lines.len() - take;
        let sel = |i: usize| -> bool {
            let seq = lines[base_idx + i].1.seq;
            match (self.cursor, self.anchor) {
                (Some(c), Some(a)) => (a.min(c)..=a.max(c)).contains(&seq),
                (Some(c), None) => seq == c,
                _ => false,
            }
        };
        if let Some(ci) = cursor_at.map(|i| i - base_idx) {
            let first_row = rows.iter().position(|(i, _)| *i == ci);
            let last_row = rows.iter().rposition(|(i, _)| *i == ci);
            if let (Some(f0), Some(l0)) = (first_row, last_row) {
                let from_bottom_last = rows.len() - 1 - l0;
                let from_bottom_first = rows.len() - 1 - f0;
                if from_bottom_last < scroll {
                    scroll = from_bottom_last;
                } else if from_bottom_first >= scroll + height {
                    scroll = (from_bottom_first + 1).saturating_sub(height);
                }
            }
        }
        self.scroll_seen.set(scroll);
        let end = rows.len() - scroll;
        let start = end.saturating_sub(height);
        let visible = &rows[start..end];
        // Remember which logical lines are on screen, for `y`.
        let first = visible.first().map_or(0, |r| r.0);
        let last = visible.last().map_or(0, |r| r.0 + 1);
        let base = lines.len() - take;
        *self.shown_logs.borrow_mut() = lines[base + first..base + last.max(first)]
            .iter()
            .map(|(p, l)| self.plain_log_line(p.map(|(_, n)| n), l))
            .collect();
        *self.shown_rows.borrow_mut() = visible
            .iter()
            .enumerate()
            .map(|(row, (idx, _))| (inner.y + row as u16, idx - first))
            .collect();
        let selected = self.drag.map(|(a, b)| a.min(b)..=a.max(b));
        let rendered: Vec<Line> = visible
            .iter()
            .enumerate()
            .map(|(row, (i, l))| {
                let y = inner.y + row as u16;
                match &selected {
                    Some(r) if r.contains(&y) => l.clone().style(t.selected()),
                    _ if sel(*i) => l.clone().style(t.selected()),
                    _ => l.clone(),
                }
            })
            .collect();
        f.render_widget(Paragraph::new(rendered), inner);
    }

    fn draw_confirm(&self, f: &mut Frame, area: Rect, c: &Confirm) {
        let t = &self.theme;
        let w = (area.width.saturating_sub(4)).min(72);
        let h = (c.lines.len() as u16 + 5).min(area.height.saturating_sub(2));
        let rect = centered(area, w, h);
        f.render_widget(Clear, rect);
        let mut lines: Vec<Line> = c.lines.iter().map(|l| Line::from(l.as_str())).collect();
        lines.push(Line::raw(""));
        lines.push(Line::from(vec![
            Span::styled("enter", t.bold(t.focus)),
            Span::styled("  confirm    ", t.muted()),
            Span::styled("any other key", t.bold(t.focus)),
            Span::styled("  cancel", t.muted()),
        ]));
        let block = Block::bordered()
            .title(Span::styled(format!(" {} ", c.title), t.bold(t.attention)))
            .border_style(t.fg(t.attention));
        f.render_widget(
            Paragraph::new(lines)
                .block(block)
                .wrap(Wrap { trim: false }),
            rect,
        );
    }

    fn draw_help(&self, f: &mut Frame, area: Rect) {
        let t = &self.theme;
        let section = |title: &str, rows: &[(&str, &str)]| -> Vec<Line<'static>> {
            let mut out = vec![Line::from(Span::styled(
                format!(" {title}"),
                t.bold(t.text),
            ))];
            for (k, v) in rows {
                out.push(Line::from(vec![
                    Span::styled(format!("   {k:<15}"), t.bold(t.focus)),
                    Span::styled(v.to_string(), t.fg(t.text)),
                ]));
            }
            out.push(Line::raw(""));
            out
        };
        let sections: Vec<Vec<Line>> = HELP.iter().map(|(h, rows)| section(h, rows)).collect();
        // Two columns when there is room for both at full width, one scrolling column
        // otherwise.
        let col_w = 66u16;
        let two = area.width >= col_w * 2 + 6;
        let w = if two {
            col_w * 2 + 3
        } else {
            area.width.saturating_sub(4).min(col_w + 2)
        };
        let (left, right): (Vec<Line>, Vec<Line>) = if two {
            let total: usize = sections.iter().map(Vec::len).sum();
            let (mut l, mut r) = (Vec::new(), Vec::new());
            for sec in sections {
                if l.len() + sec.len() / 2 < total / 2 {
                    l.extend(sec);
                } else {
                    r.extend(sec);
                }
            }
            (l, r)
        } else {
            (sections.into_iter().flatten().collect(), Vec::new())
        };
        let tall = left.len().max(right.len()) as u16;
        let rect = centered(area, w, (tall + 2).min(area.height.saturating_sub(2)));
        let inner_h = rect.height.saturating_sub(2) as usize;
        let max_scroll = (tall as usize).saturating_sub(inner_h);
        let scroll = self.help_scroll.min(max_scroll);
        self.help_scroll_seen.set(scroll);
        f.render_widget(Clear, rect);
        let hint = if max_scroll > 0 {
            " j/k scroll · esc close "
        } else {
            " esc close "
        };
        let block = Block::bordered()
            .title(Span::styled(" Keys ", t.bold(t.focus)))
            .title_bottom(Line::from(Span::styled(hint, t.muted())).right_aligned())
            .border_style(t.fg(t.focus));
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        let cols = if two {
            Layout::horizontal([Constraint::Length(col_w), Constraint::Min(1)]).split(inner)
        } else {
            Layout::horizontal([Constraint::Min(1)]).split(inner)
        };
        f.render_widget(Paragraph::new(left).scroll((scroll as u16, 0)), cols[0]);
        if two {
            f.render_widget(Paragraph::new(right).scroll((scroll as u16, 0)), cols[1]);
        }
    }
}

fn short_age(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        _ => format!("{}h", s / 3600),
    }
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    Rect {
        x: area.x + area.width.saturating_sub(w) / 2,
        y: area.y + area.height.saturating_sub(h) / 2,
        width: w.min(area.width),
        height: h.min(area.height),
    }
}

/// Process name colours in the whole-stack log, as `devdeck logs` uses on a terminal.
const PROCESS_COLOURS: [ratatui::style::Color; 6] = [
    ratatui::style::Color::Cyan,
    ratatui::style::Color::Yellow,
    ratatui::style::Color::Green,
    ratatui::style::Color::Magenta,
    ratatui::style::Color::Blue,
    ratatui::style::Color::Red,
];

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Local wall-clock time `HH:MM:SS`, or blanks when the time isn't known.
fn clock(at: Option<i64>) -> String {
    let Some(secs) = at else {
        return " ".repeat(8);
    };
    // SAFETY: localtime_r only writes the tm we pass it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = secs as libc::time_t;
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
}

/// Split a line into pieces of at most `width` columns (wide characters count two).
/// Continuation pieces start with a two-space indent so each log line stays distinct.
fn wrap_width(s: &str, width: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthChar;
    // Continuation rows start with a marker, so a wrapped line can't pass for a new one.
    const INDENT: &str = "↳ ";
    let indent = if width > 8 { INDENT } else { "" };
    let indent_w = if indent.is_empty() { 0 } else { 2 };
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width && !cur.trim_start_matches(indent).trim().is_empty() {
            // Break after the last space when it isn't too far back, so words stay whole;
            // a long token (a URL, a hash) is cut at the edge.
            let start = if out.is_empty() { 0 } else { indent.len() };
            let carry = cur[start..]
                .rfind(' ')
                .map(|i| start + i + 1)
                .filter(|&i| cur[i..].chars().count() < width / 3);
            let rest = match carry {
                Some(i) => cur.split_off(i),
                None => String::new(),
            };
            out.push(std::mem::take(&mut cur).trim_end().to_string());
            cur.push_str(indent);
            cur.push_str(&rest);
            used = indent_w + rest.chars().map(|c| c.width().unwrap_or(0)).sum::<usize>();
        }
        cur.push(c);
        used += w;
    }
    out.push(cur);
    out
}

/// A log row with search matches highlighted.
fn highlight_line(
    text: String,
    style: Style,
    re: Option<&regex::Regex>,
    t: &crate::theme::Theme,
) -> Line<'static> {
    let Some(re) = re else {
        return Line::from(Span::styled(text, style));
    };
    let mut spans = Vec::new();
    let mut at = 0;
    for m in re.find_iter(&text) {
        if m.start() > at {
            spans.push(Span::styled(text[at..m.start()].to_string(), style));
        }
        spans.push(Span::styled(
            m.as_str().to_string(),
            style.bg(t.attention).fg(ratatui::style::Color::Black),
        ));
        at = m.end();
    }
    if at < text.len() {
        spans.push(Span::styled(text[at..].to_string(), style));
    }
    Line::from(spans)
}

/// Cut to `max` terminal columns, counting wide characters (CJK, emoji) as two.
fn truncate(s: &str, max: usize) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    if s.width() <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > max {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

fn tilde(p: &std::path::Path) -> String {
    let s = p.display().to_string();
    match std::env::var("HOME") {
        Ok(home) if s.starts_with(&home) => format!("~{}", &s[home.len()..]),
        _ => s,
    }
}

/// Drop ANSI escape sequences so coloured process output doesn't corrupt the layout.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.next() {
                // CSI (colours, cursor moves): parameters, then one final byte in @..~.
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC (hyperlinks, window titles) and the other string sequences run to
                // BEL or ST (ESC \); their payload is not text to show.
                Some(']' | 'P' | 'X' | '^' | '_') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                // Character set selection takes one more byte.
                Some('(' | ')' | '*' | '+') => {
                    chars.next();
                }
                _ => {}
            }
            continue;
        }
        if c == '\t' {
            out.push_str("    ");
        } else if !c.is_control() {
            out.push(c);
        }
    }
    out
}

#[path = "ui_panels.rs"]
mod panels;

#[path = "ui_service_urls.rs"]
mod service_urls_panel;

#[cfg(test)]
#[path = "ui_feature_tests.rs"]
mod feature_tests;

#[cfg(test)]
#[path = "ui_render_tests.rs"]
mod render_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(name: &str, procs: &[&str]) -> Stack {
        Stack {
            root: PathBuf::from(format!("/tmp/fake/{name}")),
            runtime: None,
            pid: None,
            worktree: None,
            branch: None,
            pinned: false,
            live: true,
            unresponsive: false,
            orphan: false,
            dormant: false,
            profile: None,
            tag: None,
            processes: procs
                .iter()
                .map(|p| ProcessInfo {
                    name: p.to_string(),
                    phase: crate::protocol::Phase::Ready,
                    restart_count: 0,
                    ports: vec![],
                })
                .collect(),
            error: None,
            binding: None,
            owner: None,
        }
    }

    fn mouse(kind: MouseEventKind, x: u16, y: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn render(app: &App, w: u16, h: u16) {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
    }

    #[test]
    fn clicks_select_stacks_and_processes() {
        let (tx, _rx) = mpsc::sync_channel(QUEUE);
        let mut app = App::new(Mode::Dashboard, tx);
        app.handle_msg(Msg::Stacks(vec![
            fake("a", &["web", "worker"]),
            fake("b", &["api"]),
        ]));
        render(&app, 120, 30);
        // Stack rows start at y=2 (header, border); "b" is the second stack.
        let b_row = app
            .hits
            .borrow()
            .stack_rows
            .iter()
            .find(|(_, i)| *i == 1)
            .unwrap()
            .0;
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 5, b_row));
        assert_eq!(app.sel_index(), Some(1));
        assert_eq!(app.focus, Focus::Stacks);

        app.select_stack(0);
        render(&app, 120, 30);
        let y = app.hits.borrow().first_proc_y + 1;
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 60, y));
        assert_eq!(app.proc().unwrap().name, "worker");
        assert_eq!(app.focus, Focus::Processes);

        let logs = app.hits.borrow().logs_pane.unwrap();
        app.handle_mouse(mouse(MouseEventKind::ScrollUp, logs.x + 2, logs.y + 2));
        assert_eq!((app.focus, app.scroll), (Focus::Logs, 3));
    }

    fn app_with(stacks: Vec<Stack>) -> (App, Receiver<Msg>) {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let mut app = App::new(Mode::Dashboard, tx);
        app.handle_msg(Msg::Stacks(stacks));
        (app, rx)
    }

    #[test]
    fn whole_stack_log_interleaves_by_arrival_and_live_lines_get_times() {
        let (mut app, _rx) = app_with(vec![fake("a", &["web", "db"])]);
        let key = app.stacks[0].key();
        app.push_log((key.clone(), "web".into()), LogStream::Stdout, "w1".into());
        app.logs_live.insert(key.clone());
        app.push_log((key.clone(), "db".into()), LogStream::Stderr, "d1".into());
        app.push_log((key.clone(), "web".into()), LogStream::Stdout, "w2".into());
        app.all_logs = true;
        let (label, lines) = app.log_view().unwrap();
        assert_eq!(label, "all processes");
        let got: Vec<(&str, &str)> = lines
            .iter()
            .map(|(p, l)| (p.unwrap().1, l.text.as_str()))
            .collect();
        assert_eq!(got, [("web", "w1"), ("db", "d1"), ("web", "w2")]);
        assert!(lines[0].1.at.is_none(), "backlog has no time");
        assert!(lines[1].1.at.is_some(), "live lines do");
        let d1 = lines[1].1.clone();
        app.times = true;
        assert!(app.plain_log_line(Some("db"), &d1).ends_with("db | d1"));
    }

    #[test]
    fn clear_empties_only_the_selected_process() {
        let (mut app, _rx) = app_with(vec![fake("a", &["web", "db"])]);
        let key = app.stacks[0].key();
        app.push_log((key.clone(), "web".into()), LogStream::Stdout, "w".into());
        app.push_log((key.clone(), "db".into()), LogStream::Stdout, "d".into());
        app.sel_proc = Some("web".into());
        app.clear_logs();
        assert!(app.logs[&(key.clone(), "web".to_string())].is_empty());
        assert_eq!(app.logs[&(key.clone(), "db".to_string())].len(), 1);
        app.all_logs = true;
        app.clear_logs();
        assert!(app.logs[&(key, "db".to_string())].is_empty());
    }

    #[test]
    fn vim_motions_move_a_log_cursor() {
        let (mut app, _rx) = app_with(vec![fake("a", &["web"])]);
        let key = app.stacks[0].key();
        for i in 0..5 {
            app.push_log(
                (key.clone(), "web".into()),
                LogStream::Stdout,
                format!("l{i}"),
            );
        }
        let seqs = app.log_seqs();
        app.focus = Focus::Logs;
        let press = |app: &mut App, c: KeyCode| {
            app.handle_key(KeyEvent::new(c, KeyModifiers::NONE));
        };
        press(&mut app, KeyCode::Char('k'));
        assert_eq!(app.cursor, Some(seqs[3]), "k starts one above the newest");
        press(&mut app, KeyCode::Char('g'));
        press(&mut app, KeyCode::Char('g'));
        assert_eq!(app.cursor, Some(seqs[0]), "gg goes to the oldest");
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.cursor, Some(seqs[1]));
        press(&mut app, KeyCode::Char('V'));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!((app.anchor, app.cursor), (Some(seqs[1]), Some(seqs[2])));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.anchor, None);
        press(&mut app, KeyCode::Char('G'));
        assert_eq!((app.cursor, app.scroll), (None, 0), "G follows again");
    }

    #[test]
    fn wraps_by_display_width() {
        assert_eq!(wrap_width("abcdef", 4), ["abcd", "ef"]);
        assert_eq!(wrap_width("日本語", 4), ["日本", "語"]);
        assert_eq!(wrap_width("abcdefghijklmn", 10), ["abcdefghij", "↳ klmn"]);
        assert_eq!(wrap_width("", 4), [""]);
        // Words stay whole when the last space is close to the edge.
        assert_eq!(
            wrap_width("payment failed for order", 20),
            ["payment failed for", "↳ order"]
        );
        // A long token is cut at the edge rather than leaving a short row.
        assert_eq!(
            wrap_width("see https://example.com/a/very/long/path", 20),
            ["see https://example.", "↳ com/a/very/long/pa", "↳ th"]
        );
    }

    #[test]
    fn highlights_every_match_ignoring_case() {
        let t = crate::theme::DARK;
        let re = regex::RegexBuilder::new("err")
            .case_insensitive(true)
            .build()
            .unwrap();
        let line = highlight_line("ERR one err two".into(), Style::default(), Some(&re), &t);
        let texts: Vec<&str> = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(texts, ["ERR", " one ", "err", " two"]);
    }

    #[test]
    fn vim_keys_move_between_panes_and_enter_drills_in() {
        let (mut app, _rx) = app_with(vec![fake("a", &["web"])]);
        let press = |app: &mut App, c: KeyCode| {
            app.handle_key(KeyEvent::new(c, KeyModifiers::NONE));
        };
        app.focus = Focus::Stacks;
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.focus, Focus::Processes);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.focus, Focus::Logs);
        press(&mut app, KeyCode::Enter);
        assert!(app.logs_full);
        press(&mut app, KeyCode::Esc);
        assert!(!app.logs_full);
        press(&mut app, KeyCode::Char('h'));
        assert_eq!(app.focus, Focus::Processes);
        press(&mut app, KeyCode::Char('l'));
        assert_eq!(app.focus, Focus::Logs);
    }

    #[test]
    fn stack_search_jumps_and_sort_keeps_the_selection() {
        let (mut app, _rx) = app_with(vec![
            fake("zeta", &["redis"]),
            fake("alpha", &["web"]),
            fake("mid", &["worker"]),
        ]);
        app.focus = Focus::Stacks;
        let press = |app: &mut App, c: KeyCode| {
            app.handle_key(KeyEvent::new(c, KeyModifiers::NONE));
        };
        // Search by a process name; the selection jumps as you type.
        for c in ['/', 'w', 'o', 'r'] {
            press(&mut app, KeyCode::Char(c));
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.stack().unwrap().name(), "mid");
        // Sorting by name moves rows but not the selection.
        press(&mut app, KeyCode::Char('z'));
        assert_eq!(app.sort, Sort::Name);
        assert_eq!(app.stacks[0].name(), "alpha");
        assert_eq!(app.stack().unwrap().name(), "mid");
        // n finds the next match, wrapping round to the same stack.
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(app.stack().unwrap().name(), "mid");
    }

    #[test]
    fn selection_follows_the_process_when_failures_reorder() {
        let (mut app, _rx) = app_with(vec![fake("a", &["web", "worker"])]);
        app.select_proc_at(0);
        assert_eq!(app.proc().unwrap().name, "web");
        // worker gives up and floats to the top; the selection must stay on web.
        let key = app.stacks[0].key();
        let mut info = app.stacks[0].processes[1].clone();
        info.phase = Phase::GaveUp;
        app.attached.insert(key.clone(), 1);
        app.handle_msg(Msg::Attach(key, 1, AttachEvent::Status { info }));
        assert_eq!(app.procs()[0].name, "worker");
        assert_eq!(app.proc().unwrap().name, "web");
    }

    #[test]
    fn a_vanished_stack_leaves_nothing_selected() {
        let (mut app, _rx) = app_with(vec![fake("a", &["web"]), fake("b", &["api"])]);
        app.select_stack(1);
        app.handle_msg(Msg::Stacks(vec![fake("a", &["web"])]));
        assert!(app.stack().is_none(), "must not slide onto another stack");
        assert!(app.proc().is_none());
    }

    #[test]
    fn stale_attach_generations_are_ignored() {
        let (mut app, _rx) = app_with(vec![fake("a", &["web"])]);
        let key = app.stacks[0].key();
        app.attached.insert(key.clone(), 2);
        let log = |line: &str| AttachEvent::Log {
            name: "web".into(),
            stream: LogStream::Stdout,
            line: line.into(),
        };
        app.handle_msg(Msg::Attach(key.clone(), 1, log("old")));
        app.handle_msg(Msg::Attach(key.clone(), 2, log("new")));
        let buf = &app.logs[&(key.clone(), "web".to_string())];
        assert_eq!(buf.len(), 1);
        // A closed stream keeps history; the seam is marked when it reattaches.
        app.handle_msg(Msg::AttachClosed(key.clone(), 2, None));
        assert_eq!(app.logs[&(key.clone(), "web".to_string())].len(), 1);
        assert!(app.detached.contains_key(&key));
        app.mark_seam(&key, "── stack restarted ──");
        assert_eq!(app.logs[&(key, "web".to_string())].len(), 2);
    }

    #[test]
    fn slash_filters_logs_and_esc_clears() {
        let (mut app, _rx) = app_with(vec![fake("a", &["web"])]);
        let press = |app: &mut App, c: KeyCode| {
            app.handle_key(KeyEvent::new(c, KeyModifiers::NONE));
        };
        for c in ['/', 'E', 'r', 'r'] {
            press(&mut app, KeyCode::Char(c));
        }
        assert_eq!(app.typing.as_deref(), Some("Err"));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.search.as_deref(), Some("Err"));
        // Esc clears the filter before it would quit.
        assert!(
            app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
                .is_none()
        );
        assert!(app.search.is_none());
    }

    #[test]
    fn long_log_lines_are_capped() {
        let (mut app, _rx) = app_with(vec![fake("a", &["web"])]);
        let key = (app.stacks[0].key(), "web".to_string());
        app.push_log(key.clone(), LogStream::Stdout, "é".repeat(LINE_CAP));
        assert!(app.logs[&key][0].text.len() <= LINE_CAP + 4);
    }

    #[test]
    fn tiny_terminals_do_not_panic() {
        let (mut app, _rx) = app_with(vec![fake("a-very-long-stack-name", &["web"])]);
        app.stacks[0].unresponsive = true;
        for (w, h) in [(1, 1), (5, 3), (12, 6), (40, 10), (61, 8), (100, 5)] {
            render(&app, w, h);
        }
        app.mode = Mode::Picker;
        render(&app, 3, 3);
    }

    #[test]
    fn clicks_select_narrow_tabs() {
        let (tx, _rx) = mpsc::sync_channel(QUEUE);
        let mut app = App::new(Mode::Dashboard, tx);
        app.handle_msg(Msg::Stacks(vec![fake("a", &["web"]), fake("b", &["api"])]));
        render(&app, 70, 20);
        let (x, _, _) = *app
            .hits
            .borrow()
            .tab_spans
            .iter()
            .find(|(_, _, i)| *i == 1)
            .unwrap();
        let y = app.hits.borrow().tabs_y.unwrap();
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
        assert_eq!(app.sel_index(), Some(1));
    }

    #[test]
    fn strips_ansi_colours() {
        assert_eq!(strip_ansi("\x1b[32mready\x1b[0m now"), "ready now");
        // A hyperlink (OSC 8, ended by ST) keeps its text, not its URL.
        assert_eq!(
            strip_ansi("see \x1b]8;;https://example.com\x1b\\docs\x1b]8;;\x1b\\ now"),
            "see docs now"
        );
        // A title change ended by BEL, a CSI ending in ~, a charset switch.
        assert_eq!(strip_ansi("\x1b]0;my title\x07a\x1b[3~b\x1b(Bc"), "abc");
    }

    #[test]
    fn truncates_with_ellipsis() {
        assert_eq!(truncate("feature-auth-refresh", 8), "feature…");
        assert_eq!(truncate("short", 8), "short");
        // Wide characters take two columns each.
        assert_eq!(truncate("日本語のログ", 7), "日本語…");
    }

    #[test]
    fn stream_filter_cycles() {
        assert!(Streams::Both.admits(LogStream::Stderr));
        assert!(!Streams::Stdout.admits(LogStream::Stderr));
        assert_eq!(Streams::Stderr.next(), Streams::Both);
    }
}
