//! Overlays that sit over the dashboard: the task runner (`b`), worktrees (`B`),
//! the port map (`P`), resource use (`U`) and service URLs (`u`). Each keeps its own
//! state in `App::panel` and takes every key while open; Esc or q closes it and the
//! dashboard is as it was.

use super::*;
use crate::disk;
use crate::launcher::{self, Task};
use crate::ports::{self, PortRow};
use crate::resources::{self, StackUsage};
use crate::worktrees::{self, Repo};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use unicode_width::UnicodeWidthStr;

/// The open overlay.
pub(super) enum Panel {
    Tasks(Box<Tasks>),
    Worktrees(Worktrees),
    Ports(Ports),
    Usage(Usage),
    ServiceUrls(service_urls_panel::Urls),
}

/// How often the usage overlay samples while open.
const USAGE_EVERY: Duration = Duration::from_secs(2);

pub(super) struct Usage {
    /// None until the first sample; CPU shows once there are two.
    pub(super) stacks: Option<Vec<StackUsage>>,
    pub(super) sel: usize,
    pub(super) request: u64,
    /// Cleared when the overlay closes, which stops its sampling thread.
    alive: Arc<AtomicBool>,
}

impl Drop for Usage {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
    }
}

impl Usage {
    /// Selectable rows: (stack id, process name).
    fn rows(&self) -> Vec<(&str, &str)> {
        self.stacks
            .iter()
            .flatten()
            .flat_map(|s| {
                s.processes
                    .iter()
                    .map(move |p| (s.stack.as_str(), p.process.as_str()))
            })
            .collect()
    }
}

pub(super) struct Ports {
    /// None until the stopped processes' ports have been probed.
    pub(super) rows: Option<Vec<PortRow>>,
    pub(super) sel: usize,
    pub(super) request: u64,
}

pub(super) struct Worktrees {
    /// None while the worktrees are surveyed and measured.
    pub(super) repos: Option<Vec<Repo>>,
    disk: disk::Totals,
    /// Index into every worktree row, across repos.
    pub(super) sel: usize,
    pub(super) request: u64,
}

impl Worktrees {
    fn rows(&self) -> Vec<&worktrees::Worktree> {
        self.repos
            .iter()
            .flatten()
            .flat_map(|r| r.worktrees.iter())
            .collect()
    }
}

pub(super) enum PanelMsg {
    /// A stack's task list arrived (or failed): stack key, request generation.
    List(PathBuf, u64, Result<Vec<Task>, String>),
    /// A line of a running task's output, by run generation.
    Line(u64, String),
    /// A task finished: run generation, stack id, task, success, how it ended, duration.
    Done(u64, String, String, bool, String, Duration),
    /// The worktree survey and disk usage, by request generation.
    Worktrees(u64, Vec<Repo>, disk::Totals),
    /// The port map, by request generation.
    Ports(u64, Vec<PortRow>),
    /// A resource sample, by request generation.
    Usage(u64, Vec<StackUsage>),
}

pub(super) struct Tasks {
    pub(super) key: PathBuf,
    pub(super) root: PathBuf,
    pub(super) id: String,
    pub(super) binding: Option<crate::trust::Binding>,
    /// The stack's group's launch prefix.
    pub(super) prefix: Vec<String>,
    /// None while devenv is asked.
    pub(super) list: Option<Result<Vec<Task>, String>>,
    /// devenv's own tasks and processes too (`a`).
    pub(super) all: bool,
    pub(super) sel: usize,
    pub(super) request: u64,
    pub(super) run: Option<Run>,
    /// The task a first Enter picked; a second Enter runs it. Tasks are whatever the
    /// stack declares (migrations, seeds, resets), so one keypress never runs one.
    pub(super) armed: Option<String>,
}

/// A task started from the overlay that hasn't ended: its process group, so it can be
/// stopped from the overlay (`x`) or when devdeck quits.
pub(super) struct Running {
    pub(super) generation: u64,
    pub(super) pgid: i32,
    pub(super) what: String,
}

pub(super) fn running() -> &'static std::sync::Mutex<Vec<Running>> {
    static RUNNING: std::sync::Mutex<Vec<Running>> = std::sync::Mutex::new(Vec::new());
    &RUNNING
}

/// SIGTERM the process group of each running task that `which` picks; returns what was
/// signalled. devdeck reads a task's output through pipes, so one left running after
/// devdeck quits would die of SIGPIPE part-way through, or run on unseen.
pub(super) fn stop_running(which: impl Fn(&Running) -> bool) -> Vec<String> {
    let mut stopped = Vec::new();
    for r in running().lock().unwrap().iter().filter(|r| which(r)) {
        // SAFETY: kill() has no memory-safety preconditions.
        if unsafe { libc::kill(-r.pgid, libc::SIGTERM) } == 0 {
            stopped.push(r.what.clone());
        }
    }
    stopped
}

pub(super) struct Run {
    pub(super) generation: u64,
    pub(super) task: String,
    pub(super) lines: VecDeque<String>,
    pub(super) started: Instant,
    /// Success, how it ended, how long it took.
    pub(super) done: Option<(bool, String, Duration)>,
}

/// Output lines a run keeps.
const RUN_KEEP: usize = 2000;

static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_generation() -> u64 {
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Tasks {
    fn shown(&self) -> Vec<&Task> {
        match &self.list {
            Some(Ok(t)) => t.iter().filter(|t| self.all || t.is_user_task()).collect(),
            _ => Vec::new(),
        }
    }
}

/// The footer while an overlay is open.
pub(super) fn hints(p: &Panel) -> Vec<(&'static str, String)> {
    let h = |k: &'static str, v: &str| (k, v.to_string());
    match p {
        Panel::ServiceUrls(urls) => urls.hints(),
        Panel::Usage(u) => {
            let mut out = Vec::new();
            if !u.rows().is_empty() {
                out.push(h("enter", "go to the process"));
                out.push(h("j/k", "move"));
            }
            out.push(h("esc", "close"));
            out
        }
        Panel::Ports(p) => {
            let mut out = Vec::new();
            if p.rows.as_ref().is_some_and(|r| !r.is_empty()) {
                out.push(h("enter", "go to the process"));
                out.push(h("o", "open in browser"));
                out.push(h("j/k", "move"));
            }
            out.push(h("r", "re-read"));
            out.push(h("esc", "close"));
            out
        }
        Panel::Worktrees(w) => {
            let mut out = Vec::new();
            if !w.rows().is_empty() {
                out.push(h("enter", "go to its stack"));
                out.push(h("S", "start it"));
                out.push(h("j/k", "move"));
            }
            if w.repos.is_some() {
                out.push(h("r", "refresh"));
            }
            out.push(h("esc", "close"));
            out
        }
        Panel::Tasks(t) => {
            let mut out = Vec::new();
            if !t.shown().is_empty() {
                out.push(h("enter", if t.armed.is_some() { "run it" } else { "run" }));
                out.push(h("j/k", "move"));
            }
            if t.run.as_ref().is_some_and(|r| r.done.is_none()) {
                out.push(h("x", "stop task"));
            }
            out.push(h("r", "re-read"));
            out.push(h("a", if t.all { "declared only" } else { "all tasks" }));
            out.push(h("esc", "close"));
            out
        }
    }
}

impl App {
    /// `b`: the selected stack's tasks. Listing evaluates the stack's config (seconds),
    /// so it happens on a thread and is cached until the devenv files change.
    pub(super) fn open_tasks(&mut self) {
        let Some(s) = self.stack() else { return };
        if s.orphan {
            return self.set_status("this stack's folder is gone, so it has no tasks", true);
        }
        let mut t = Tasks {
            key: s.key(),
            root: s.root.clone(),
            id: s.id(),
            binding: s.binding.clone(),
            prefix: crate::groups::launch_prefix(s),
            list: None,
            all: false,
            sel: 0,
            request: 0,
            run: None,
            armed: None,
        };
        self.request_tasks(&mut t, false);
        self.panel = Some(Panel::Tasks(Box::new(t)));
    }

    fn request_tasks(&self, t: &mut Tasks, refresh: bool) {
        t.request = next_generation();
        t.list = None;
        let (tx, key, root, binding, generation) = (
            self.tx.clone(),
            t.key.clone(),
            t.root.clone(),
            t.binding.clone(),
            t.request,
        );
        thread::spawn(move || {
            let result = if cfg!(test) {
                Err("not in tests".to_string())
            } else {
                launcher::tasks(&root, binding.as_ref(), refresh).map_err(|e| format!("{e:#}"))
            };
            let _ = tx.send(Msg::Panel(PanelMsg::List(key, generation, result)));
        });
    }

    /// `B`: survey and measure worktrees on demand, off the dashboard refresh thread.
    pub(super) fn open_worktrees(&mut self) {
        let request = next_generation();
        // Start on the selected stack's worktree once it arrives.
        self.panel = Some(Panel::Worktrees(Worktrees {
            repos: None,
            disk: disk::Totals::new(),
            sel: 0,
            request,
        }));
        if self.demo {
            let (repos, disk) = crate::demo::worktrees(&self.all_stacks);
            self.worktrees_arrived(request, repos, disk);
        } else if !cfg!(test) {
            let (tx, stacks) = (self.tx.clone(), self.all_stacks.clone());
            thread::spawn(move || {
                let repos = worktrees::survey(&stacks);
                let paths = repos
                    .iter()
                    .flat_map(|r| &r.worktrees)
                    .map(|w| w.path.clone());
                let disk = disk::measure(paths);
                let _ = tx.send(Msg::Panel(PanelMsg::Worktrees(request, repos, disk)));
            });
        }
    }

    fn worktrees_arrived(&mut self, request: u64, mut repos: Vec<Repo>, disk: disk::Totals) {
        {
            let sel_key = self.sel_key.clone();
            if let Some(Panel::Worktrees(w)) = &mut self.panel
                && w.request == request
            {
                worktrees::attach_stacks(&mut repos, &self.all_stacks);
                w.repos = Some(repos);
                w.disk = disk;
                w.sel = w
                    .rows()
                    .iter()
                    .position(|r| r.stacks.iter().any(|s| Some(&s.key) == sel_key.as_ref()))
                    .unwrap_or(0);
            }
        }
    }

    pub(super) fn panel_msg(&mut self, msg: PanelMsg) {
        let tasks = match &mut self.panel {
            Some(Panel::Tasks(t)) => Some(t),
            _ => None,
        };
        match msg {
            PanelMsg::Worktrees(request, repos, disk) => {
                self.worktrees_arrived(request, repos, disk)
            }
            PanelMsg::Usage(request, stacks) => {
                if let Some(Panel::Usage(u)) = &mut self.panel
                    && u.request == request
                {
                    u.stacks = Some(stacks);
                }
            }
            PanelMsg::Ports(request, rows) => {
                if let Some(Panel::Ports(p)) = &mut self.panel
                    && p.request == request
                {
                    p.rows = Some(rows);
                }
            }
            PanelMsg::List(key, generation, result) => {
                if let Some(t) = tasks.filter(|t| t.key == key && t.request == generation) {
                    t.list = Some(result);
                    t.sel = 0;
                }
            }
            PanelMsg::Line(generation, line) => {
                if let Some(run) = tasks
                    .and_then(|t| t.run.as_mut())
                    .filter(|r| r.generation == generation)
                {
                    if run.lines.len() >= RUN_KEEP {
                        run.lines.pop_front();
                    }
                    run.lines.push_back(line);
                }
            }
            PanelMsg::Done(generation, id, task, ok, how, took) => {
                let shown = tasks
                    .and_then(|t| t.run.as_mut())
                    .filter(|r| r.generation == generation);
                let text = format!(
                    "{id}: {task} {} {}",
                    if ok { "done in" } else { "failed after" },
                    launcher::elapsed(took)
                );
                match shown {
                    Some(run) => run.done = Some((ok, how, took)),
                    // Closed while it ran: say how it ended.
                    None => {
                        actions::notify(&text);
                        self.set_status(text, !ok);
                    }
                }
            }
        }
    }

    pub(super) fn panel_key(&mut self, key: KeyEvent) -> Option<Exit> {
        let mut t = match self.panel.take() {
            Some(Panel::Tasks(t)) => t,
            Some(Panel::Worktrees(w)) => return self.worktrees_key(w, key),
            Some(Panel::Ports(p)) => return self.ports_key(p, key),
            Some(Panel::Usage(u)) => return self.usage_key(u, key),
            Some(Panel::ServiceUrls(urls)) => return self.service_urls_key(urls, key),
            None => return None,
        };
        let n = t.shown().len();
        let armed = t.armed.take();
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('b') => return None,
            KeyCode::Down | KeyCode::Char('j') if n > 0 => t.sel = (t.sel + 1).min(n - 1),
            KeyCode::Up | KeyCode::Char('k') => t.sel = t.sel.saturating_sub(1),
            KeyCode::Char('x') if t.run.as_ref().is_some_and(|r| r.done.is_none()) => {
                let generation = t.run.as_ref().map(|r| r.generation).unwrap_or_default();
                if !stop_running(|r| r.generation == generation).is_empty() {
                    self.set_status("stopping the task (SIGTERM to its process group)", false);
                }
            }
            KeyCode::Char('r') if t.run.as_ref().is_none_or(|r| r.done.is_some()) => {
                self.request_tasks(&mut t, true)
            }
            KeyCode::Char('a') => {
                t.all = !t.all;
                t.sel = 0;
            }
            KeyCode::Enter => {
                if t.run.as_ref().is_some_and(|r| r.done.is_none()) {
                    self.set_status("a task is already running here; wait for it", true);
                } else if let Some(task) = t.shown().get(t.sel).map(|t| t.name.clone()) {
                    if armed.as_deref() == Some(task.as_str()) {
                        self.status = None;
                        t.run = Some(self.start_task(&t, task));
                    } else {
                        self.set_status(
                            format!("enter again runs {task} in {}; any other key cancels", t.id),
                            false,
                        );
                        t.armed = Some(task);
                    }
                }
            }
            _ => {}
        }
        self.panel = Some(Panel::Tasks(t));
        None
    }

    fn worktrees_key(&mut self, mut w: Worktrees, key: KeyEvent) -> Option<Exit> {
        let n = w.rows().len();
        let chosen = w
            .rows()
            .get(w.sel)
            .and_then(|r| r.stacks.first())
            .map(|s| s.key.clone());
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('B') => return None,
            KeyCode::Down | KeyCode::Char('j') if n > 0 => w.sel = (w.sel + 1).min(n - 1),
            KeyCode::Up | KeyCode::Char('k') => w.sel = w.sel.saturating_sub(1),
            KeyCode::Char('r') if w.repos.is_some() => return self.open_worktrees_again(),
            KeyCode::Enter | KeyCode::Char('S') => {
                let Some(key_) = chosen else {
                    self.panel = Some(Panel::Worktrees(w));
                    self.set_status("no stack in this worktree", true);
                    return None;
                };
                self.jump_to_stack(&key_);
                if key.code == KeyCode::Char('S') && !self.demo {
                    self.start();
                }
                return None;
            }
            _ => {}
        }
        self.panel = Some(Panel::Worktrees(w));
        None
    }

    /// `P`: every port of every running stack, with clashes. Stopped processes' ports
    /// are probed on a thread, so the list shows once that is done (well under a second).
    pub(super) fn open_ports(&mut self) {
        let request = next_generation();
        let mut rows = ports::table(&self.all_stacks);
        let tx = self.tx.clone();
        thread::spawn(move || {
            if !cfg!(test) {
                ports::probe(&mut rows);
            }
            let _ = tx.send(Msg::Panel(PanelMsg::Ports(request, rows)));
        });
        self.panel = Some(Panel::Ports(Ports {
            rows: None,
            sel: 0,
            request,
        }));
    }

    /// `U`: CPU and memory of every running process, sampled every two seconds on a
    /// thread until the overlay closes. A process counts its whole process tree.
    pub(super) fn open_usage(&mut self) {
        let request = next_generation();
        let alive = Arc::new(AtomicBool::new(true));
        if !cfg!(test) {
            let (tx, stacks, alive) = (self.tx.clone(), self.all_stacks.clone(), alive.clone());
            thread::spawn(move || {
                let mut sampler = resources::Sampler::default();
                while alive.load(Ordering::Relaxed) {
                    let sample = sampler.sample(&stacks);
                    if tx
                        .send(Msg::Panel(PanelMsg::Usage(request, sample)))
                        .is_err()
                    {
                        return;
                    }
                    thread::sleep(USAGE_EVERY);
                }
            });
        }
        self.panel = Some(Panel::Usage(Usage {
            stacks: None,
            sel: 0,
            request,
            alive,
        }));
    }

    fn usage_key(&mut self, mut u: Usage, key: KeyEvent) -> Option<Exit> {
        let rows = u.rows();
        let n = rows.len();
        let chosen = rows.get(u.sel).map(|(s, p)| (s.to_string(), p.to_string()));
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('U') => return None,
            KeyCode::Down | KeyCode::Char('j') if n > 0 => u.sel = (u.sel + 1).min(n - 1),
            KeyCode::Up | KeyCode::Char('k') => u.sel = u.sel.saturating_sub(1),
            KeyCode::Enter => {
                if let Some((stack, process)) = chosen
                    && let Some(key_) = self
                        .all_stacks
                        .iter()
                        .find(|s| s.id() == stack)
                        .map(|s| s.key().to_path_buf())
                {
                    self.jump_to_stack(&key_);
                    self.sel_proc = Some(process);
                    self.focus = Focus::Processes;
                    return None;
                }
            }
            _ => {}
        }
        self.panel = Some(Panel::Usage(u));
        None
    }

    fn ports_key(&mut self, mut p: Ports, key: KeyEvent) -> Option<Exit> {
        let n = p.rows.as_ref().map_or(0, Vec::len);
        let row = p.rows.as_ref().and_then(|r| r.get(p.sel)).cloned();
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('P') => return None,
            KeyCode::Down | KeyCode::Char('j') if n > 0 => p.sel = (p.sel + 1).min(n - 1),
            KeyCode::Up | KeyCode::Char('k') => p.sel = p.sel.saturating_sub(1),
            KeyCode::Char('r') => {
                self.open_ports();
                return None;
            }
            KeyCode::Char('o') if row.is_some() => {
                let url = actions::url_for(row.unwrap().port);
                match actions::open_url(&url) {
                    Ok(m) => self.set_status(m, false),
                    Err(e) => self.set_status(format!("open {url}: {e}"), true),
                }
            }
            KeyCode::Enter => {
                if let Some(r) = row {
                    self.jump_to_stack(&r.key);
                    self.sel_proc = Some(r.process);
                    self.focus = Focus::Processes;
                    return None;
                }
            }
            _ => {}
        }
        self.panel = Some(Panel::Ports(p));
        None
    }

    fn open_worktrees_again(&mut self) -> Option<Exit> {
        self.open_worktrees();
        None
    }

    /// Select a stack by key, showing stopped stacks if it is one of them.
    pub(super) fn jump_to_stack(&mut self, key: &Path) {
        if !self.stacks.iter().any(|s| s.key() == key)
            && let Some(s) = self.all_stacks.iter().find(|s| s.key() == key)
        {
            self.show_dormant = true;
            self.stacks.push(s.clone());
            self.sort_now();
        }
        if let Some(i) = self.stacks.iter().position(|s| s.key() == key) {
            self.select_stack(i);
            self.focus = Focus::Stacks;
        }
    }

    /// Run `devenv tasks run TASK` in the stack's folder on threads, streaming its
    /// output. It runs in its own process group with no terminal, so keys and Ctrl-C in
    /// devdeck never reach it.
    fn start_task(&self, t: &Tasks, task: String) -> Run {
        let generation = next_generation();
        let run = Run {
            generation,
            task: task.clone(),
            lines: VecDeque::new(),
            started: Instant::now(),
            done: None,
        };
        if cfg!(test) {
            return run;
        }
        let argv = launcher::run_argv(&t.prefix, &task);
        let (tx, root, id) = (self.tx.clone(), t.root.clone(), t.id.clone());
        thread::spawn(move || {
            use std::io::BufRead;
            use std::os::unix::process::CommandExt;
            let started = Instant::now();
            let line = move |l: String| Msg::Panel(PanelMsg::Line(generation, l));
            let child = Command::new(&argv[0])
                .args(&argv[1..])
                .current_dir(&root)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0)
                .spawn();
            let mut child = match child {
                Ok(c) => {
                    running().lock().unwrap().push(Running {
                        generation,
                        pgid: c.id() as i32,
                        what: format!("{task} in {id}"),
                    });
                    c
                }
                Err(e) => {
                    let _ = tx.send(Msg::Panel(PanelMsg::Done(
                        generation,
                        id,
                        task,
                        false,
                        format!("couldn't start devenv: {e}"),
                        started.elapsed(),
                    )));
                    return;
                }
            };
            let readers: Vec<_> = [
                child
                    .stdout
                    .take()
                    .map(|o| Box::new(o) as Box<dyn std::io::Read + Send>),
                child
                    .stderr
                    .take()
                    .map(|e| Box::new(e) as Box<dyn std::io::Read + Send>),
            ]
            .into_iter()
            .flatten()
            .map(|r| {
                let tx = tx.clone();
                thread::spawn(move || {
                    // By bytes, so a line that isn't UTF-8 is shown (lossily) rather
                    // than ending the reader and losing the rest of the output.
                    for l in std::io::BufReader::new(r)
                        .split(b'\n')
                        .map_while(Result::ok)
                    {
                        let l = String::from_utf8_lossy(&l);
                        let l = l.strip_suffix('\r').unwrap_or(&l);
                        if tx.send(line(launcher::strip_ansi(l))).is_err() {
                            return;
                        }
                    }
                })
            })
            .collect();
            for r in readers {
                let _ = r.join();
            }
            let waited = child.wait();
            running()
                .lock()
                .unwrap()
                .retain(|r| r.generation != generation);
            let (ok, how) = match waited {
                Ok(s) if s.success() => (true, "done".to_string()),
                Ok(s) => (false, format!("failed ({s})")),
                Err(e) => (false, format!("failed: {e}")),
            };
            let _ = tx.send(Msg::Panel(PanelMsg::Done(
                generation,
                id,
                task,
                ok,
                how,
                started.elapsed(),
            )));
        });
        run
    }

    pub(super) fn draw_panel(&self, f: &mut Frame, area: Rect) {
        match &self.panel {
            Some(Panel::Tasks(t)) => self.draw_tasks(f, area, t),
            Some(Panel::Worktrees(w)) => self.draw_worktrees(f, area, w),
            Some(Panel::Ports(p)) => self.draw_ports(f, area, p),
            Some(Panel::Usage(u)) => self.draw_usage(f, area, u),
            Some(Panel::ServiceUrls(urls)) => self.draw_service_urls(f, area, urls),
            None => {}
        }
    }

    fn draw_tasks(&self, f: &mut Frame, area: Rect, t: &Tasks) {
        let th = &self.theme;
        let w = area.width.saturating_sub(4).min(110);
        let h = area.height.saturating_sub(2);
        let rect = centered(area, w, h);
        f.render_widget(Clear, rect);
        let block = Block::bordered()
            .title(Span::styled(
                format!(" Tasks · {} ", t.id),
                th.bold(th.focus),
            ))
            .border_style(th.fg(th.focus));
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        let width = inner.width as usize;

        let mut list: Vec<Line> = Vec::new();
        match &t.list {
            None => list.push(Line::styled(
                "Asking devenv for the tasks (it evaluates the config: a few seconds the first time) ...",
                th.muted(),
            )),
            Some(Err(e)) => {
                list.push(Line::styled(format!("✕ {e}"), th.fg(th.error)));
                list.push(Line::styled("r tries again.", th.muted()));
            }
            Some(Ok(_)) if t.shown().is_empty() => list.push(Line::styled(
                if t.all {
                    "devenv lists no tasks here."
                } else {
                    "This stack's devenv.nix declares no tasks. a lists devenv's own."
                },
                th.muted(),
            )),
            Some(Ok(_)) => {
                let shown = t.shown();
                let nw = shown.iter().map(|t| t.name.len()).max().unwrap_or(0).min(40);
                for (i, task) in shown.iter().enumerate() {
                    let sel = i == t.sel;
                    let mark = if sel { "▸ " } else { "  " };
                    let name = format!("{mark}{:<nw$}  ", task.name);
                    let desc = truncate(&task.description, width.saturating_sub(name.len()));
                    let style = if sel {
                        th.bold(th.focus)
                    } else {
                        Style::new().fg(th.text)
                    };
                    list.push(Line::from(vec![
                        Span::styled(name, style),
                        Span::styled(desc, th.muted()),
                    ]));
                }
            }
        }

        let Some(run) = &t.run else {
            f.render_widget(Paragraph::new(list), inner);
            return;
        };
        let list_h = (list.len() as u16).min(inner.height / 3).max(1);
        let [top, rule, out] = Layout::vertical([
            Constraint::Length(list_h),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .areas(inner);
        // Keep the selection on screen.
        let skip = t.sel.saturating_sub(list_h as usize - 1);
        f.render_widget(
            Paragraph::new(list.into_iter().skip(skip).collect::<Vec<_>>()),
            top,
        );
        let (glyph, text, colour) = match &run.done {
            None => (
                "◐",
                format!(
                    "{} running {}",
                    run.task,
                    launcher::elapsed(run.started.elapsed())
                ),
                th.attention,
            ),
            Some((true, _, took)) => (
                "✓",
                format!("{} done in {}", run.task, launcher::elapsed(*took)),
                th.success,
            ),
            Some((false, how, took)) => (
                "✕",
                format!("{} {how} after {}", run.task, launcher::elapsed(*took)),
                th.error,
            ),
        };
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(format!("{glyph} "), th.bold(colour)),
                Span::styled(truncate(&text, width.saturating_sub(2)), th.bold(colour)),
            ])),
            rule,
        );
        let rows = out.height as usize;
        let lines: Vec<Line> = run
            .lines
            .iter()
            .skip(run.lines.len().saturating_sub(rows))
            .map(|l| Line::raw(truncate(l, width)))
            .collect();
        f.render_widget(Paragraph::new(lines), out);
    }

    fn draw_worktrees(&self, f: &mut Frame, area: Rect, w: &Worktrees) {
        let th = &self.theme;
        let width = area.width.saturating_sub(4).min(130);
        let rect = centered(area, width, area.height.saturating_sub(2));
        f.render_widget(Clear, rect);
        let block = Block::bordered()
            .title(Span::styled(" Worktrees ", th.bold(th.focus)))
            .border_style(th.fg(th.focus));
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        let width = inner.width as usize;
        let Some(repos) = &w.repos else {
            f.render_widget(
                Paragraph::new("Asking git about each worktree and measuring disk use ...")
                    .style(th.muted()),
                inner,
            );
            return;
        };
        if repos.is_empty() {
            f.render_widget(
                Paragraph::new("No stack is in a git checkout.").style(th.muted()),
                inner,
            );
            return;
        }
        let now = worktrees::now();
        fn name(p: &Path) -> std::borrow::Cow<'_, str> {
            p.file_name().unwrap_or_default().to_string_lossy()
        }
        // Leave room for the disk column and a failing stack's state at 80 columns.
        let names = width.saturating_sub(53).max(14);
        let (max_name, max_branch) =
            repos
                .iter()
                .flat_map(|r| &r.worktrees)
                .fold((8, 6), |(nw, bw), w| {
                    (
                        nw.max(name(&w.path).width()),
                        bw.max(w.branch.as_deref().unwrap_or("-").width()),
                    )
                });
        let nw = max_name.clamp(8, (names - max_branch.min(names / 2)).clamp(8, 28));
        let bw = max_branch.clamp(6, (names - nw).clamp(6, 28));
        let fit = |text: &str, columns| {
            let mut text = truncate(text, columns);
            text.extend(std::iter::repeat_n(
                ' ',
                columns.saturating_sub(text.width()),
            ));
            text
        };
        let mut lines: Vec<Line> = vec![Line::styled(
            format!(
                "   {:<nw$}  {:<bw$}  {:>8}  {:>6}  {:>10}  state · stacks",
                "worktree", "branch", "vs base", "commit", "disk"
            ),
            th.muted(),
        )];
        let mut sel_line = 0;
        let mut row = 0;
        for r in repos {
            lines.push(Line::raw(""));
            lines.push(Line::from(vec![
                Span::styled(r.name.clone(), th.bold(th.text)),
                Span::styled(
                    format!(
                        "  {}  · compared with {}",
                        tilde(&r.main),
                        r.base.as_deref().unwrap_or("(no main branch found)")
                    ),
                    th.muted(),
                ),
            ]));
            for wt in &r.worktrees {
                let sel = row == w.sel;
                if sel {
                    sel_line = lines.len();
                }
                row += 1;
                let failing = wt.stacks.iter().find(|s| s.failing);
                let (glyph, colour) = if failing.is_some() {
                    ("✕", th.error)
                } else if wt.stacks.iter().any(|s| s.live) {
                    ("●", th.success)
                } else if wt.stacks.is_empty() {
                    (" ", th.muted)
                } else {
                    ("○", th.muted)
                };
                let head = format!(
                    " {}  {}  {:>8}  {:>6}  {:>10}  ",
                    fit(&name(&wt.path), nw),
                    fit(wt.branch.as_deref().unwrap_or("-"), bw),
                    wt.vs_base(),
                    wt.last_commit
                        .map(|t| worktrees::age(now - t))
                        .unwrap_or("-".into()),
                    disk::human(w.disk.get(&wt.path).copied().flatten()),
                );
                let mut rest = width.saturating_sub(head.width() + 2);
                let mut spans = vec![
                    Span::styled(if sel { "▸" } else { " " }, th.bold(th.focus)),
                    Span::styled(glyph, th.fg(colour)),
                    Span::styled(
                        head,
                        if sel {
                            th.bold(th.focus)
                        } else {
                            Style::new().fg(th.text)
                        },
                    ),
                ];
                // Keep the first failure readable before flags or long stack IDs.
                if rest > 0
                    && let Some(stack) = failing
                {
                    let state = truncate(&format!("{}  ", stack.state), rest);
                    rest = rest.saturating_sub(state.width());
                    spans.push(Span::styled(state, th.fg(th.error)));
                }
                if rest > 0 {
                    let flags = wt.flags(now).join(" ");
                    if !flags.is_empty() {
                        let flags = truncate(&format!("{flags}  "), rest);
                        rest = rest.saturating_sub(flags.width());
                        spans.push(Span::styled(flags, th.fg(th.attention)));
                    }
                }
                if rest > 0 {
                    let mut stacks = String::new();
                    for stack in &wt.stacks {
                        if !stacks.is_empty() {
                            stacks.push_str(", ");
                        }
                        stacks.push_str(&stack.id);
                        if !failing.is_some_and(|s| std::ptr::eq(s, stack)) {
                            stacks.push(' ');
                            stacks.push_str(&stack.state);
                        }
                    }
                    spans.push(Span::styled(truncate(&stacks, rest), th.muted()));
                }
                lines.push(Line::from(spans));
            }
        }
        let h = inner.height as usize;
        let skip = (sel_line + 1).saturating_sub(h);
        f.render_widget(
            Paragraph::new(lines.into_iter().skip(skip).collect::<Vec<_>>()),
            inner,
        );
    }

    fn draw_ports(&self, f: &mut Frame, area: Rect, p: &Ports) {
        let th = &self.theme;
        let width = area.width.saturating_sub(4).min(110);
        let rect = centered(area, width, area.height.saturating_sub(2));
        f.render_widget(Clear, rect);
        let trouble = p
            .rows
            .iter()
            .flatten()
            .filter(|r| r.trouble().is_some())
            .count();
        let title = match trouble {
            0 => " Ports ".to_string(),
            n => format!(" Ports · {} ", plural(n, "problem")),
        };
        let block = Block::bordered()
            .title(Span::styled(
                title,
                th.bold(if trouble > 0 { th.error } else { th.focus }),
            ))
            .border_style(th.fg(th.focus));
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        let width = inner.width as usize;
        let Some(rows) = &p.rows else {
            f.render_widget(
                Paragraph::new("Checking which ports are taken ...").style(th.muted()),
                inner,
            );
            return;
        };
        if rows.is_empty() {
            f.render_widget(
                Paragraph::new(
                    "No running process declares a port. Stopped stacks' ports show once they run.",
                )
                .style(th.muted())
                .wrap(Wrap { trim: true }),
                inner,
            );
            return;
        }
        let sw = rows
            .iter()
            .map(|r| r.stack.len())
            .max()
            .unwrap_or(5)
            .clamp(5, 28);
        let pw = rows
            .iter()
            .map(|r| r.process.len())
            .max()
            .unwrap_or(7)
            .clamp(7, 20);
        let mut lines = vec![Line::styled(
            format!(
                "     {:>5}  {:<sw$}  {:<pw$}  {:<8}  problem",
                "port", "stack", "process", "name"
            ),
            th.muted(),
        )];
        for (i, r) in rows.iter().enumerate() {
            let sel = i == p.sel;
            let (glyph, colour) = match (r.trouble().is_some(), r.running) {
                (true, _) => ("✕", th.error),
                (false, true) => ("●", th.success),
                (false, false) => ("○", th.muted),
            };
            let head = format!(
                " {:>5}  {:<sw$}  {:<pw$}  {:<8}  ",
                r.port,
                truncate(&r.stack, sw),
                truncate(&r.process, pw),
                truncate(&r.name, 8),
            );
            let used = head.chars().count() + 3;
            let mut spans = vec![
                Span::styled(if sel { "▸" } else { " " }, th.bold(th.focus)),
                Span::styled(format!("{glyph} "), th.fg(colour)),
                Span::styled(
                    head,
                    if sel {
                        th.bold(th.focus)
                    } else if r.running {
                        Style::new().fg(th.text)
                    } else {
                        th.muted()
                    },
                ),
            ];
            match r.trouble() {
                Some(t) => spans.push(Span::styled(
                    truncate(&t, width.saturating_sub(used)),
                    th.fg(th.error),
                )),
                None if !r.running => spans.push(Span::styled(r.phase.label(), th.muted())),
                None => {}
            }
            lines.push(Line::from(spans));
        }
        let h = inner.height as usize;
        let skip = (p.sel + 2).saturating_sub(h);
        f.render_widget(
            Paragraph::new(lines.into_iter().skip(skip).collect::<Vec<_>>()),
            inner,
        );
    }

    fn draw_usage(&self, f: &mut Frame, area: Rect, u: &Usage) {
        let th = &self.theme;
        let width = area.width.saturating_sub(4).min(90);
        let rect = centered(area, width, area.height.saturating_sub(2));
        f.render_widget(Clear, rect);
        let block = Block::bordered()
            .title(Span::styled(" CPU and memory ", th.bold(th.focus)))
            .border_style(th.fg(th.focus));
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        let Some(stacks) = u.stacks.as_ref() else {
            f.render_widget(Paragraph::new("Measuring ...").style(th.muted()), inner);
            return;
        };
        if stacks.iter().all(|s| s.processes.is_empty()) {
            f.render_widget(
                Paragraph::new("No process is running.").style(th.muted()),
                inner,
            );
            return;
        }
        let nw = stacks
            .iter()
            .flat_map(|s| s.processes.iter().map(|p| p.process.len() + 2))
            .chain(stacks.iter().map(|s| s.stack.len()))
            .max()
            .unwrap_or(10)
            .clamp(10, 40);
        let mut lines = vec![Line::styled(
            format!("  {:<nw$}  {:>6}  {:>7}  {:>5}", "", "CPU", "MEM", "procs"),
            th.muted(),
        )];
        let mut i = 0;
        let mut sel_line = 0;
        for s in stacks.iter().filter(|s| !s.processes.is_empty()) {
            lines.push(Line::styled(
                format!(
                    "  {:<nw$}  {:>6}  {:>7}",
                    truncate(&s.stack, nw),
                    resources::percent(s.cpu),
                    resources::bytes(s.memory)
                ),
                th.bold(th.text),
            ));
            for p in &s.processes {
                let sel = i == u.sel;
                if sel {
                    sel_line = lines.len();
                }
                let name = format!("  {}", p.process);
                lines.push(Line::from(vec![
                    Span::styled(if sel { "▸ " } else { "  " }, th.bold(th.focus)),
                    Span::styled(
                        format!(
                            "{:<nw$}  {:>6}  {:>7}  {:>5}",
                            truncate(&name, nw),
                            resources::percent(p.cpu),
                            resources::bytes(p.memory),
                            p.pids.len()
                        ),
                        if sel {
                            th.bold(th.focus)
                        } else {
                            Style::new().fg(th.text)
                        },
                    ),
                ]));
                i += 1;
            }
        }
        lines.push(Line::styled(
            "  A process counts every process it started. CPU is percent of one core.",
            th.muted(),
        ));
        let h = inner.height as usize;
        let skip = (sel_line + 2).saturating_sub(h);
        f.render_widget(
            Paragraph::new(lines.into_iter().skip(skip).collect::<Vec<_>>()),
            inner,
        );
    }
}
