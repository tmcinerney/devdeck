//! Non-interactive commands, for scripts and agents as much as people.
//!
//! Naming follows Docker: `ls` lists stacks, `ps` lists processes, `logs`, `start`,
//! `stop`, `restart`, `wait`, `attach`, `up`, `down`. A process is named by itself
//! (`server`) and its stack is found from, in order: `--stack`, the stack whose folder
//! holds the current directory, or the only running stack with a process of that name.
//! Every listing has `--json`. Commands exit non-zero when they fail.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::actions::{self, Action, Target};
use crate::discovery::{self, Stack};
use crate::disk;
use crate::protocol::{self, AttachEvent, LogStream, Phase};

/// A command's chosen exit status, for an outcome that isn't an error: a search that
/// matched nothing, an action that failed on some processes. `main` exits with it
/// quietly; any other error exits 2, as grep does, so scripts can tell them apart.
#[derive(Debug)]
pub struct ExitStatus(pub u8);

impl std::fmt::Display for ExitStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "exit status {}", self.0)
    }
}

impl std::error::Error for ExitStatus {}

/// Whether `query` names `s` outright: its id, its name or its folder.
fn names_exactly(s: &Stack, query: &str) -> bool {
    s.id() == query
        || s.name() == query
        || std::fs::canonicalize(query).is_ok_and(|p| p == s.root || p == s.key())
}

/// Find a stack by id (`shop-login/api`), name, folder path, or a unique part of
/// its id. Errors list the candidates.
pub fn find_stack<'a>(stacks: &'a [Stack], query: &str) -> Result<&'a Stack> {
    if let Some(s) = stacks.iter().find(|s| s.id() == query) {
        return Ok(s);
    }
    let by_name: Vec<&Stack> = stacks.iter().filter(|s| s.name() == query).collect();
    if by_name.len() == 1 {
        return Ok(by_name[0]);
    }
    let path = std::fs::canonicalize(query).ok();
    if let Some(p) = &path
        && let Some(s) = stacks.iter().find(|s| &s.root == p || &s.key() == p)
    {
        return Ok(s);
    }
    let partial: Vec<&Stack> = if by_name.len() > 1 {
        by_name
    } else {
        stacks.iter().filter(|s| s.id().contains(query)).collect()
    };
    match partial.as_slice() {
        [one] => Ok(one),
        [] if stacks.is_empty() => bail!("no stack matches {query:?}: no stacks are running"),
        [] => bail!(
            "no stack matches {query:?}. Stacks: {}",
            ids(stacks.iter()).join(", ")
        ),
        many => bail!(
            "{query:?} matches several stacks: {}",
            ids(many.iter().copied()).join(", ")
        ),
    }
}

fn ids<'a>(stacks: impl Iterator<Item = &'a Stack>) -> Vec<String> {
    stacks.map(Stack::id).collect()
}

/// The stack whose project folder holds `dir`, preferring the deepest match.
pub fn stack_at<'a>(stacks: &'a [Stack], dir: &Path) -> Option<&'a Stack> {
    stacks
        .iter()
        .filter(|s| !s.orphan && dir.starts_with(&s.root))
        .max_by_key(|s| s.root.components().count())
}

/// Resolve the stack a command acts on. With a process name, a unique owner among
/// running stacks is enough; without one, `--stack` or the current folder is required.
pub fn resolve<'a>(
    stacks: &'a [Stack],
    stack: Option<&str>,
    process: Option<&str>,
) -> Result<&'a Stack> {
    if let Some(q) = stack {
        return find_stack(stacks, q);
    }
    let cwd = std::env::current_dir().ok();
    if let Some(s) = cwd.as_deref().and_then(|d| stack_at(stacks, d)) {
        return Ok(s);
    }
    let Some(name) = process else {
        bail!(
            "no stack here; pass --stack. Stacks: {}",
            ids(stacks.iter().filter(|s| s.live)).join(", ")
        );
    };
    let owners: Vec<&Stack> = stacks
        .iter()
        .filter(|s| s.live && s.processes.iter().any(|p| p.name == name))
        .collect();
    match owners.as_slice() {
        [one] => Ok(one),
        [] => bail!("no running stack has a process named {name:?}"),
        many => bail!(
            "{name:?} runs in several stacks ({}); pass --stack",
            ids(many.iter().copied()).join(", ")
        ),
    }
}

fn live_stacks(all: bool) -> Vec<Stack> {
    let mut stacks = discovery::discover();
    if !all {
        stacks.retain(|s| !s.dormant);
    }
    stacks
}

fn state_label(s: &Stack) -> String {
    use crate::discovery::RunState;
    match s.run_state() {
        RunState::Running if s.orphan => "folder gone".into(),
        RunState::Running => format!("{} ready", s.count_label()),
        RunState::Hung => s.count_label(),
        RunState::Stopped | RunState::Dormant => {
            match s.binding.as_ref().filter(|b| !b.profiles.is_empty()) {
                Some(b) => format!("stopped [{}]", b.profiles.join(",")),
                None => s.count_label(),
            }
        }
    }
}

/// The stack row shared by `ls --json` and the lifecycle feed.
#[derive(PartialEq, Eq, serde::Serialize)]
pub(crate) struct StackRow {
    branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    disk_bytes: Option<Option<u64>>,
    dormant: bool,
    error: Option<String>,
    from: Option<String>,
    group: Option<String>,
    id: String,
    live: bool,
    name: String,
    orphan: bool,
    owner: Option<String>,
    pid: Option<i32>,
    pinned: bool,
    pub(crate) processes: Vec<protocol::ProcessInfo>,
    profile: Option<String>,
    profiles: Vec<String>,
    root: PathBuf,
    runtime: Option<PathBuf>,
    state: String,
    unresponsive: bool,
    worktree: Option<PathBuf>,
}

impl From<Stack> for StackRow {
    fn from(s: Stack) -> Self {
        let id = s.id();
        let name = s.name();
        let state = state_label(&s);
        let group = crate::groups::group_of(&s);
        let (from, profiles) = s.binding.map(|b| (b.from, b.profiles)).unwrap_or_default();
        Self {
            branch: s.branch,
            disk_bytes: None,
            dormant: s.dormant,
            error: s.error,
            from,
            group,
            id,
            live: s.live,
            name,
            orphan: s.orphan,
            owner: s.owner,
            pid: s.pid,
            pinned: s.pinned,
            processes: s.processes,
            profile: s.profile,
            profiles,
            root: s.root,
            runtime: s.runtime,
            state,
            unresponsive: s.unresponsive,
            worktree: s.worktree,
        }
    }
}

/// `devdeck ls`: one line per stack.
pub fn ls(all: bool, group: Option<&str>, json: bool, disk: bool) -> Result<()> {
    let mut stacks = live_stacks(all);
    if let Some(g) = group {
        if !crate::config::get().groups.contains_key(g) {
            let known: Vec<String> = crate::config::get().groups.keys().cloned().collect();
            bail!(
                "no group {g:?} in the config; groups: {}",
                if known.is_empty() {
                    "none (see `devdeck config --init`)".into()
                } else {
                    known.join(", ")
                }
            );
        }
        stacks.retain(|s| crate::groups::group_of(s).as_deref() == Some(g));
    }
    // Polling clients use --all --json. Only walk the disk for text or explicit opt-in.
    let totals = (all && (!json || disk)).then(|| disk::measure(disk::roots(&stacks)));
    let bytes = |s: &Stack| totals.as_ref()?.get(disk::root(s)?).copied().flatten();
    if json {
        let out: Vec<_> = stacks
            .into_iter()
            .map(|s| {
                let disk_bytes = totals.as_ref().map(|_| bytes(&s));
                let mut row = StackRow::from(s);
                row.disk_bytes = disk_bytes;
                row
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    let w = stacks
        .iter()
        .map(|s| s.id().len())
        .max()
        .unwrap_or(5)
        .max(5);
    print!("{:<w$}  {:<12}  {:<28}  ", "STACK", "STATE", "BRANCH");
    if all {
        print!("{:>10}  ", "DISK");
    }
    println!("PATH");
    for s in &stacks {
        print!(
            "{:<w$}  {:<12}  {:<28}  ",
            s.id(),
            state_label(s),
            s.branch.as_deref().unwrap_or("-"),
        );
        if all {
            print!("{:>10}  ", disk::human(bytes(s)));
        }
        println!("{}", s.root.display());
        if let Some(e) = &s.error {
            println!("{:<w$}  ! {e}", "");
        }
    }
    Ok(())
}

/// `devdeck du`: one line per checkout, or stack folder when outside Git.
pub fn du(json: bool) -> Result<()> {
    #[derive(serde::Serialize)]
    struct Row<'a> {
        path: &'a Path,
        stacks: Vec<String>,
        disk_bytes: Option<u64>,
    }

    let stacks = discovery::discover();
    let mut checkouts: BTreeMap<&Path, Vec<String>> = BTreeMap::new();
    for s in &stacks {
        if let Some(root) = disk::root(s) {
            checkouts.entry(root).or_default().push(s.id());
        }
    }
    let totals = disk::measure(checkouts.keys().map(|p| p.to_path_buf()));
    let mut rows: Vec<_> = checkouts
        .into_iter()
        .map(|(path, mut stacks)| {
            stacks.sort_unstable();
            Row {
                path,
                stacks,
                disk_bytes: totals[path],
            }
        })
        .collect();
    rows.sort_unstable_by(|a, b| {
        b.disk_bytes
            .cmp(&a.disk_bytes)
            .then_with(|| a.path.cmp(b.path))
    });
    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
    } else {
        println!("{:>10}  {:<20}  PATH", "DISK", "STACKS");
        for row in rows {
            println!(
                "{:>10}  {:<20}  {}",
                disk::human(row.disk_bytes),
                row.stacks.join(", "),
                row.path.display()
            );
        }
    }
    Ok(())
}

/// `devdeck ps`: one line per process, across stacks or for one.
pub fn ps(stack: Option<&str>, json: bool, usage: bool) -> Result<()> {
    let stacks = live_stacks(false);
    let chosen: Vec<&Stack> = match stack {
        Some(q) => vec![find_stack(&stacks, q)?],
        None => stacks.iter().filter(|s| s.live).collect(),
    };
    // CPU is a rate: two readings half a second apart.
    let used: Vec<crate::resources::StackUsage> = if usage {
        let owned: Vec<Stack> = chosen.iter().map(|s| (*s).clone()).collect();
        let mut sampler = crate::resources::Sampler::default();
        sampler.sample(&owned);
        std::thread::sleep(Duration::from_millis(500));
        sampler.sample(&owned)
    } else {
        Vec::new()
    };
    let usage_of = |s: &Stack, p: &str| {
        used.iter()
            .find(|u| u.stack == s.id())
            .and_then(|u| u.processes.iter().find(|x| x.process == p))
    };
    if json {
        let out: Vec<_> = chosen
            .iter()
            .flat_map(|s| {
                s.processes.iter().map(move |p| {
                    let mut v = serde_json::json!({
                        "stack": s.id(),
                        "name": p.name,
                        "phase": p.phase,
                        "restart_count": p.restart_count,
                        "ports": p.ports,
                    });
                    if usage {
                        let u = usage_of(s, &p.name);
                        v["cpu_percent"] = serde_json::json!(u.and_then(|u| u.cpu));
                        v["memory_bytes"] = serde_json::json!(u.map(|u| u.memory));
                    }
                    v
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    let w = chosen
        .iter()
        .map(|s| s.id().len())
        .max()
        .unwrap_or(5)
        .max(5);
    let usage_col = |s: &Stack, p: &str| -> String {
        if !usage {
            return String::new();
        }
        match usage_of(s, p) {
            Some(u) => format!(
                "{:>6}  {:>6}  ",
                crate::resources::percent(u.cpu),
                crate::resources::bytes(u.memory)
            ),
            None => format!("{:>6}  {:>6}  ", "-", "-"),
        }
    };
    println!(
        "{:<w$}  {:<20}  {:<12}  {:>8}  {}PORTS",
        "STACK",
        "PROCESS",
        "PHASE",
        "RESTARTS",
        if usage {
            format!("{:>6}  {:>6}  ", "CPU", "MEM")
        } else {
            String::new()
        }
    );
    for s in chosen {
        if s.unresponsive {
            println!(
                "{:<w$}  (hung: {})",
                s.id(),
                s.error.as_deref().unwrap_or("")
            );
        }
        for p in &s.processes {
            let ports: Vec<String> = p
                .ports
                .iter()
                .map(|b| format!("{}:{}", b.name, b.port))
                .collect();
            println!(
                "{:<w$}  {:<20}  {:<12}  {:>8}  {}{}",
                s.id(),
                p.name,
                p.phase.label(),
                p.restart_count,
                usage_col(s, &p.name),
                ports.join(" ")
            );
        }
        if let Some(u) = used
            .iter()
            .find(|u| u.stack == s.id() && !u.processes.is_empty())
        {
            println!(
                "{:<w$}  {:<20}  {:<12}  {:>8}  {:>6}  {:>6}",
                s.id(),
                "(stack total)",
                "",
                "",
                crate::resources::percent(u.cpu),
                crate::resources::bytes(u.memory)
            );
        }
    }
    Ok(())
}

fn require_process(s: &Stack, name: &str) -> Result<()> {
    if s.processes.iter().any(|p| p.name == name) {
        return Ok(());
    }
    let names: Vec<&str> = s.processes.iter().map(|p| p.name.as_str()).collect();
    bail!(
        "{} has no process {name:?}. Processes: {}",
        s.id(),
        names.join(", ")
    )
}

fn socket_of(s: &Stack) -> Result<PathBuf> {
    if !s.reachable() {
        bail!(
            "{} is {}",
            s.id(),
            if s.run_state() == crate::discovery::RunState::Hung {
                "not answering"
            } else {
                "stopped"
            }
        );
    }
    s.socket().context("stack has no socket")
}

pub use crate::protocol::Streams;

/// What `devdeck logs` shows.
pub struct LogQuery {
    /// Processes to read; empty means every process in the stack.
    pub processes: Vec<String>,
    pub tail: usize,
    pub follow: bool,
    pub streams: Streams,
    /// Regular expression a line must match (after colour codes are removed).
    pub grep: Option<String>,
    pub ignore_case: bool,
    /// Show lines that don't match instead.
    pub invert: bool,
    /// Lines of context around each match.
    pub context: usize,
    pub json: bool,
}

struct Line<'a> {
    process: &'a str,
    stream: LogStream,
    text: String,
}

/// Keep matching lines plus `context` lines either side, per process and stream, with
/// `--` between separate groups as grep does. Returns the lines to print, `None` for a
/// group break.
fn select<'a>(
    lines: Vec<Line<'a>>,
    re: Option<&regex::Regex>,
    invert: bool,
    context: usize,
) -> Vec<Option<Line<'a>>> {
    let Some(re) = re else {
        return lines.into_iter().map(Some).collect();
    };
    let hit: Vec<bool> = lines
        .iter()
        .map(|l| re.is_match(&crate::ui::strip_ansi(&l.text)) != invert)
        .collect();
    let mut keep = vec![false; lines.len()];
    for (i, h) in hit.iter().enumerate() {
        if *h {
            let lo = i.saturating_sub(context);
            let hi = (i + context).min(lines.len() - 1);
            // Context stays within one process and stream.
            for (j, k) in keep.iter_mut().enumerate().take(hi + 1).skip(lo) {
                if lines[j].process == lines[i].process && lines[j].stream == lines[i].stream {
                    *k = true;
                }
            }
        }
    }
    let mut out = Vec::new();
    let mut last: Option<usize> = None;
    for (i, l) in lines.into_iter().enumerate() {
        if !keep[i] {
            continue;
        }
        if context > 0 && last.is_some_and(|p| p + 1 != i) {
            out.push(None);
        }
        last = Some(i);
        out.push(Some(l));
    }
    out
}

/// `devdeck logs`: recent lines, optionally filtered, then (with `follow`) new ones.
/// Exits 1 when a filter matched nothing, so scripts can test for a line.
pub fn logs(stack: Option<&str>, q: LogQuery) -> Result<()> {
    let stacks = live_stacks(false);
    let s = resolve(&stacks, stack, q.processes.first().map(String::as_str))?;
    for p in &q.processes {
        require_process(s, p)?;
    }
    let socket = socket_of(s)?;
    let names: Vec<String> = if q.processes.is_empty() {
        s.processes.iter().map(|p| p.name.clone()).collect()
    } else {
        q.processes.clone()
    };
    let re = q
        .grep
        .as_deref()
        .map(|g| {
            regex::RegexBuilder::new(g)
                .case_insensitive(q.ignore_case)
                .build()
        })
        .transpose()
        .context("bad --grep pattern")?;
    let prefix = names.len() > 1;
    let width = names.iter().map(String::len).max().unwrap_or(0);
    let id = s.id();

    let colour = {
        use std::io::IsTerminal;
        std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
    };
    let mut stdout = std::io::stdout().lock();
    let mut emit = |l: &Line| -> Result<()> {
        if q.json {
            let v = serde_json::json!({
                "stack": id, "process": l.process, "stream": if l.stream == LogStream::Stderr { "stderr" } else { "stdout" }, "line": l.text,
            });
            writeln!(stdout, "{v}")?;
            return Ok(());
        }
        let text = if prefix && colour {
            // A colour per process, as docker compose does.
            let c = 31 + names.iter().position(|n| n == l.process).unwrap_or(0) % 6;
            format!("\x1b[{c}m{:<width$} |\x1b[0m {}", l.process, l.text)
        } else if prefix {
            format!("{:<width$} | {}", l.process, l.text)
        } else {
            l.text.clone()
        };
        // Both streams go to stdout, as with `docker compose logs`, so pipes see every
        // line; `--stderr` / `--stdout` or `--json` tell them apart.
        writeln!(stdout, "{text}")?;
        Ok(())
    };

    // The manager keeps stdout and stderr apart, so the backlog prints stdout then
    // stderr for each process; followed lines arrive in order.
    let mut backlog = Vec::new();
    for name in &names {
        let (out, err) = protocol::logs(&socket, name, q.tail)?;
        // The manager tails each stream separately; keep `tail` lines per process.
        let mut lines: Vec<Line> = Vec::new();
        for (stream, text) in [(LogStream::Stdout, out), (LogStream::Stderr, err)] {
            if q.streams.admits(stream) {
                lines.extend(text.lines().map(|t| Line {
                    process: name,
                    stream,
                    text: t.to_string(),
                }));
            }
        }
        let skip = lines.len().saturating_sub(q.tail);
        backlog.extend(lines.into_iter().skip(skip));
    }
    let selected = select(backlog, re.as_ref(), q.invert, q.context);
    let matched = selected.iter().any(Option::is_some);
    for l in &selected {
        match l {
            Some(l) => emit(l)?,
            None if !q.json => writeln!(std::io::stdout(), "--")?,
            None => {}
        }
    }
    if !q.follow {
        if re.is_some() && !matched {
            return Err(ExitStatus(1).into());
        }
        return Ok(());
    }
    // attach replays a short backlog first; skip it, since the tail above covers it.
    let mut live = false;
    for ev in protocol::attach(&socket)? {
        match ev? {
            AttachEvent::Snapshot { .. } => live = true,
            AttachEvent::Log { name, stream, line } if live && q.streams.admits(stream) => {
                let Some(process) = names.iter().find(|n| **n == name) else {
                    continue;
                };
                let hit = re
                    .as_ref()
                    .is_none_or(|r| r.is_match(&crate::ui::strip_ansi(&line)) != q.invert);
                if hit {
                    emit(&Line {
                        process,
                        stream,
                        text: line,
                    })?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// `devdeck start|stop|restart PROCESS...`: through the stack's socket.
pub fn control(
    stack: Option<&str>,
    make: fn(String) -> Action,
    names: &[String],
    all: bool,
) -> Result<()> {
    let stacks = live_stacks(false);
    let s = resolve(&stacks, stack, names.first().map(String::as_str))?;
    for n in names {
        require_process(s, n)?;
    }
    let every: Vec<String>;
    let names = if all {
        // Restarting every process leaves alone the ones never started (on-demand
        // processes): a restart would start them.
        let restart = matches!(make(String::new()), Action::Restart(_));
        every = s
            .processes
            .iter()
            .filter(|p| !(restart && p.phase == crate::protocol::Phase::NotStarted))
            .map(|p| p.name.clone())
            .collect();
        &every
    } else {
        names
    };
    socket_of(s)?;
    let target = Target::of(s);
    let mut failed = false;
    for n in names {
        let action = make(n.clone());
        match actions::run(&target, &action) {
            Ok(out) if out.is_empty() => println!("{}: {}", s.id(), action.describe()),
            Ok(out) => println!("{}: {} ({out})", s.id(), action.describe()),
            Err(e) => {
                eprintln!("{}: {} failed: {e}", s.id(), action.describe());
                failed = true;
            }
        }
    }
    if failed {
        return Err(ExitStatus(1).into());
    }
    Ok(())
}

/// `devdeck wait`: block until the stack settles. Exits 1 if anything gave up.
pub fn wait(stack: Option<&str>, timeout: u64, json: bool) -> Result<()> {
    let stacks = live_stacks(false);
    let s = resolve(&stacks, stack, None)?;
    if !wait_on(s, timeout, json)? {
        return Err(ExitStatus(1).into());
    }
    Ok(())
}

/// Wait for one stack and print how it ended up. Returns false if anything gave up.
fn wait_on(s: &Stack, timeout: u64, json: bool) -> Result<bool> {
    let socket = socket_of(s)?;
    let procs = protocol::settle(&socket, Duration::from_secs(timeout))
        .with_context(|| format!("{} didn't settle within {timeout}s", s.id()))?;
    let failed: Vec<&str> = procs
        .iter()
        .filter(|p| p.phase == Phase::GaveUp)
        .map(|p| p.name.as_str())
        .collect();
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "stack": s.id(),
                "processes": procs,
                "gave_up": failed,
            }))?
        );
    } else {
        for p in &procs {
            println!("{}  {:<20}  {}", s.id(), p.name, p.phase.label());
        }
    }
    if !failed.is_empty() && !json {
        eprintln!("{}: gave up: {}", s.id(), failed.join(", "));
    }
    Ok(failed.is_empty())
}

/// After `up`, the stack's manager takes a moment to open its socket: find the stack
/// for `root` once it answers, within `timeout`.
fn await_stack(root: &Path, timeout: Duration) -> Result<Stack> {
    let until = std::time::Instant::now() + timeout;
    loop {
        if let Some(s) = discovery::discover()
            .into_iter()
            .find(|s| s.root == root && s.reachable())
        {
            return Ok(s);
        }
        if std::time::Instant::now() > until {
            bail!("{} started but its manager isn't answering", root.display());
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// `up`/`down` for each named stack in turn (or the current folder's); one failing
/// doesn't stop the rest, but the command exits 1. With `wait` (up only), then block
/// until each started stack settles, as `devdeck wait` does.
pub fn lifecycle_many(
    mut stacks: Vec<String>,
    flag: Option<String>,
    action: Action,
    wait: Option<u64>,
) -> Result<()> {
    stacks.extend(flag);
    let queries: Vec<Option<&str>> = if stacks.is_empty() {
        vec![None]
    } else {
        stacks.iter().map(|s| Some(s.as_str())).collect()
    };
    let mut failed = false;
    let mut started = Vec::new();
    for q in &queries {
        match lifecycle(*q, action.clone()) {
            Ok(root) => started.push(root),
            Err(e) if queries.len() == 1 => return Err(e),
            Err(e) => {
                eprintln!("{}: {e:#}", q.unwrap_or("."));
                failed = true;
            }
        }
    }
    if let Some(timeout) = wait {
        for root in &started {
            let ok = await_stack(root, Duration::from_secs(30))
                .and_then(|s| wait_on(&s, timeout, false));
            match ok {
                Ok(true) => {}
                Ok(false) => failed = true,
                Err(e) => {
                    eprintln!("{e:#}");
                    failed = true;
                }
            }
        }
    }
    if failed {
        return Err(ExitStatus(1).into());
    }
    Ok(())
}

/// `devdeck up` / `devdeck down` for one stack: the devenv CLI in the stack's folder.
/// These need an explicit stack (or the current folder); a process name never picks
/// one. Returns the stack's folder.
pub fn lifecycle(stack: Option<&str>, action: Action) -> Result<PathBuf> {
    // The same choice of stack as `--dry-run` makes (any devenv folder, running or
    // not: the named one, or the current folder's), so the command that runs, launch
    // prefix included, is the one it printed.
    let s = &crate::launcher::folder(stack)?;
    // `down` stops a whole stack: a part of its id ("api") is not enough to pick one.
    if action == Action::Down
        && let Some(q) = stack
        && !names_exactly(s, q)
    {
        bail!(
            "{q:?} only partly matches {}; say `devdeck down {}`",
            s.id(),
            s.id()
        );
    }
    if action == Action::Down && !s.live {
        bail!("{} isn't running", s.id());
    }
    if action == Action::Up && s.live {
        bail!("{} is already running", s.id());
    }
    let out = actions::run(&Target::of(s), &action)?;
    println!(
        "{}: {}{}",
        s.id(),
        action.describe(),
        if out.is_empty() {
            String::new()
        } else {
            format!(" ({out})")
        }
    );
    Ok(s.root.clone())
}

/// `devdeck port`: a process's port, by name or the preferred one (config `open_ports`).
pub fn port(stack: Option<&str>, process: &str, name: Option<&str>, json: bool) -> Result<()> {
    let stacks = live_stacks(false);
    let s = resolve(&stacks, stack, Some(process))?;
    require_process(s, process)?;
    let p = s
        .processes
        .iter()
        .find(|p| p.name == process)
        .expect("checked");
    if json {
        println!("{}", serde_json::to_string_pretty(&p.ports)?);
        return Ok(());
    }
    let found = match name {
        Some(n) => p.ports.iter().find(|b| b.name == n),
        None => p.preferred_port(&crate::config::get().open_ports),
    };
    match found {
        Some(b) => {
            println!("{}", b.port);
            Ok(())
        }
        None if p.ports.is_empty() => bail!("{process} has no ports"),
        None => {
            let names: Vec<&str> = p.ports.iter().map(|b| b.name.as_str()).collect();
            bail!(
                "{process} has no port {:?}. Ports: {}",
                name.unwrap_or(""),
                names.join(", ")
            )
        }
    }
}

/// `devdeck events`: phase changes as they happen, from one stack or every running one,
/// until interrupted. One line each, or one JSON object with `--json`.
pub fn events(stack: Option<&str>, json: bool) -> Result<()> {
    let stacks = live_stacks(false);
    let chosen: Vec<&Stack> = match stack {
        Some(q) => vec![find_stack(&stacks, q)?],
        None => stacks.iter().filter(|s| s.reachable()).collect(),
    };
    if chosen.is_empty() {
        bail!("no stacks are running");
    }
    let (tx, rx) = std::sync::mpsc::channel::<(String, String, Phase, Option<Phase>, usize)>();
    for s in chosen {
        let socket = socket_of(s)?;
        let id = s.id();
        let tx = tx.clone();
        std::thread::spawn(move || -> Result<()> {
            let mut last: std::collections::HashMap<String, Phase> = Default::default();
            for ev in protocol::attach(&socket)? {
                match ev? {
                    AttachEvent::Snapshot { processes } => {
                        for p in processes {
                            last.insert(p.name, p.phase);
                        }
                    }
                    AttachEvent::Status { info } => {
                        let before = last.insert(info.name.clone(), info.phase);
                        if before != Some(info.phase) {
                            let _ = tx.send((
                                id.clone(),
                                info.name,
                                info.phase,
                                before,
                                info.restart_count,
                            ));
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        });
    }
    drop(tx);
    let mut out = std::io::stdout().lock();
    for (stack, process, phase, before, restarts) in rx {
        let time = now_rfc3339();
        if json {
            let v = serde_json::json!({
                "time": time, "stack": stack, "process": process,
                "phase": phase, "previous": before, "restart_count": restarts,
            });
            writeln!(out, "{v}")?;
        } else {
            let from = before
                .map(|b| format!("{} -> ", b.label()))
                .unwrap_or_default();
            writeln!(out, "{time}  {stack}  {process}  {from}{}", phase.label())?;
        }
        out.flush()?;
    }
    Ok(())
}

/// The current UTC time as `2026-12-18T23:45:01Z`, without a date library.
fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// The folder to hand to `devenv processes attach` for a stack named on the command line.
pub fn attach_root(stack: &str) -> Result<PathBuf> {
    let stacks = live_stacks(false);
    let s = find_stack(&stacks, stack)?;
    if s.orphan || !s.reachable() {
        bail!("can't attach to {}: it is {}", s.id(), state_label(s));
    }
    if s.profile.is_some() {
        bail!(crate::actions::shared_folder_error(&s.root));
    }
    Ok(s.root.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ProcessInfo;

    fn stack(root: &str, worktree: Option<&str>, procs: &[&str]) -> Stack {
        Stack {
            root: root.into(),
            runtime: Some(format!("/tmp/devenv-{}", root.len()).into()),
            pid: Some(1),
            worktree: worktree.map(PathBuf::from),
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
                .map(|n| ProcessInfo {
                    name: n.to_string(),
                    phase: Phase::Ready,
                    restart_count: 0,
                    ports: vec![],
                })
                .collect(),
            error: None,
            binding: None,
            owner: None,
        }
    }

    fn fixture() -> Vec<Stack> {
        vec![
            stack(
                "/w/shop-login/api",
                Some("/w/shop-login"),
                &["server", "redis"],
            ),
            stack("/w/admin-ui", Some("/w/admin-ui"), &["admin"]),
            stack("/w/other/api", Some("/w/other"), &["server"]),
        ]
    }

    fn lines(texts: &[&str]) -> Vec<Line<'static>> {
        texts
            .iter()
            .map(|t| Line {
                process: "web",
                stream: LogStream::Stdout,
                text: t.to_string(),
            })
            .collect()
    }

    fn shown(out: &[Option<Line>]) -> Vec<String> {
        out.iter()
            .map(|l| l.as_ref().map_or("--".into(), |l| l.text.clone()))
            .collect()
    }

    #[test]
    fn grep_with_context_and_breaks() {
        let re = regex::Regex::new("err").unwrap();
        let input = lines(&["a", "err 1", "b", "c", "d", "err 2", "e"]);
        let out = select(input, Some(&re), false, 1);
        assert_eq!(shown(&out), ["a", "err 1", "b", "--", "d", "err 2", "e"]);
        let out = select(lines(&["ok", "err", "ok"]), Some(&re), true, 0);
        assert_eq!(shown(&out), ["ok", "ok"]);
    }

    #[test]
    fn grep_ignores_colour_codes() {
        let re = regex::Regex::new("^ERROR").unwrap();
        let out = select(lines(&["\x1b[31mERROR\x1b[0m boom"]), Some(&re), false, 0);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn timestamps_are_rfc3339() {
        let t = now_rfc3339();
        assert_eq!(t.len(), 20, "{t}");
        assert!(t.starts_with("20") && t.ends_with('Z') && t.as_bytes()[10] == b'T');
    }

    #[test]
    fn ids_include_the_subfolder() {
        let s = fixture();
        assert_eq!(s[0].id(), "shop-login/api");
        assert_eq!(s[1].id(), "admin-ui");
    }

    #[test]
    fn finds_stacks_by_id_name_or_unique_part() {
        let s = fixture();
        assert_eq!(
            find_stack(&s, "shop-login/api").unwrap().id(),
            "shop-login/api"
        );
        assert_eq!(find_stack(&s, "admin-ui").unwrap().id(), "admin-ui");
        assert_eq!(find_stack(&s, "admin").unwrap().id(), "admin-ui");
        let err = find_stack(&s, "api").unwrap_err().to_string();
        assert!(err.contains("several"), "{err}");
        assert!(find_stack(&s, "nope").is_err());
        // `down` needs the stack named outright, not a unique part of its id.
        assert!(names_exactly(&s[1], "admin-ui"));
        assert!(!names_exactly(&s[1], "admin"));
        assert!(names_exactly(&s[0], "shop-login/api"));
    }

    #[test]
    fn a_process_name_picks_its_only_stack() {
        let s = fixture();
        // Tests run from the repo folder, which is no stack's folder.
        assert_eq!(resolve(&s, None, Some("admin")).unwrap().id(), "admin-ui");
        let err = resolve(&s, None, Some("server")).unwrap_err().to_string();
        assert!(err.contains("--stack"), "{err}");
        assert!(resolve(&s, None, None).is_err(), "no stack without a hint");
    }

    #[test]
    fn current_folder_picks_the_deepest_stack() {
        let s = fixture();
        let found = stack_at(&s, Path::new("/w/shop-login/api/app")).unwrap();
        assert_eq!(found.id(), "shop-login/api");
        assert!(stack_at(&s, Path::new("/elsewhere")).is_none());
    }
}
