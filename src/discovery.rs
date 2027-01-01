//! Find every devenv stack on this machine.
//!
//! A stack's runtime folder is `/tmp/devenv-<hash>/processes/`. Many such folders are
//! stale, so a stack counts as live only when `native-manager.pid` names a running
//! process and the socket answers `list`. The project folder is that process's working
//! directory, and the project's `.devenv/run` symlink points back at the runtime folder.
//!
//! A stack is identified by its runtime folder, not its project folder: two devenv
//! profiles can run from one folder, each with its own manager.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::protocol::{self, ProcessInfo};

#[derive(Debug, Clone, Default)]
pub struct Stack {
    /// The devenv root: the folder holding devenv.nix (or the overlay's bound folder).
    pub root: PathBuf,
    pub runtime: Option<PathBuf>,
    pub pid: Option<i32>,
    /// Git worktree (or checkout) root containing `root`, when there is one.
    pub worktree: Option<PathBuf>,
    pub branch: Option<String>,
    pub pinned: bool,
    /// The manager process is running.
    pub live: bool,
    /// The manager is running but its socket didn't answer (hung or overloaded).
    pub unresponsive: bool,
    /// The project folder is unknown or gone (for example a deleted worktree), so only
    /// socket actions work; folder-based CLI actions are disabled.
    pub orphan: bool,
    /// A stopped worktree of a repo that has a running stack: offered so it can be
    /// started, hidden by default because there can be many.
    pub dormant: bool,
    /// Set when several stacks share a project folder: the runtime folder's name.
    pub profile: Option<String>,
    /// Set when two stacks would otherwise have the same id (two checkouts of one repo
    /// with the same folder name): their branch, or failing that their folder.
    pub tag: Option<String>,
    pub processes: Vec<ProcessInfo>,
    pub error: Option<String>,
    /// devenv's trust entry for the folder: where an out-of-tree binding comes from and
    /// the profiles saved with it (see `trust`).
    pub binding: Option<crate::trust::Binding>,
    /// The owner in the checkout's git remote (`acme` in `git@github.com:acme/shop`),
    /// which decides the stack's group (see `groups`).
    pub owner: Option<String>,
}

/// Why a running manager's socket failed, with its cause. A protocol mismatch is named
/// only when the socket answered with something devdeck couldn't read; a refused or
/// timed-out connection is not a version problem.
fn socket_error(e: &anyhow::Error) -> String {
    let io = e
        .chain()
        .any(|c| c.downcast_ref::<std::io::Error>().is_some());
    if io {
        format!("the manager is running but its socket failed: {e:#}")
    } else {
        format!(
            "the manager answered in a form devdeck can't read: {e:#} (devdeck speaks the devenv {} protocol)",
            protocol::SUPPORTED_DEVENV
        )
    }
}

/// What a stack is doing, from the flags discovery sets. `orphan` and `pinned` stay
/// flags: they say where a stack came from, not whether it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    /// The manager runs and answers.
    Running,
    /// The manager runs but its socket doesn't answer.
    Hung,
    /// Not running.
    Stopped,
    /// A stopped worktree offered so it can be started (hidden by default).
    Dormant,
}

impl Stack {
    /// The default order: pinned first, then problems, then by name and folder.
    pub fn default_order(a: &Stack, b: &Stack) -> std::cmp::Ordering {
        b.pinned
            .cmp(&a.pinned)
            .then(a.health().cmp(&b.health()))
            .then_with(|| a.name().cmp(&b.name()))
            .then_with(|| a.root.cmp(&b.root))
    }

    pub fn run_state(&self) -> RunState {
        if self.unresponsive {
            RunState::Hung
        } else if self.live {
            RunState::Running
        } else if self.dormant {
            RunState::Dormant
        } else {
            RunState::Stopped
        }
    }

    /// The short state shown beside a stack: "hung", "2/3" (ready of counted), or
    /// "stopped".
    pub fn count_label(&self) -> String {
        match self.run_state() {
            RunState::Hung => "hung".into(),
            RunState::Running => {
                let (ready, total) = self.ready_count();
                format!("{ready}/{total}")
            }
            RunState::Stopped | RunState::Dormant => "stopped".into(),
        }
    }

    /// The name used to address this stack on the command line: the worktree name,
    /// then `/subfolder` when the devenv root is a subfolder, then `@runtime` when
    /// profiles share the folder. For example `services`, `shop-login/api`.
    pub fn id(&self) -> String {
        let mut id = self.name();
        if let Some(sub) = self.subdir() {
            id.push('/');
            id.push_str(&sub);
        }
        if let Some(p) = &self.profile {
            id.push('@');
            id.push_str(p);
        }
        if let Some(t) = &self.tag {
            id.push(':');
            id.push_str(t);
        }
        id
    }

    /// Stable identity: the runtime folder when known, else the project folder.
    pub fn key(&self) -> PathBuf {
        self.runtime.clone().unwrap_or_else(|| self.root.clone())
    }

    /// Live and answering, so socket actions can reach it.
    pub fn reachable(&self) -> bool {
        self.live && !self.unresponsive
    }

    pub fn socket(&self) -> Option<PathBuf> {
        self.runtime
            .as_ref()
            .map(|r| r.join("processes/native.sock"))
    }

    /// Short display name: the worktree folder, or the devenv root's folder.
    pub fn name(&self) -> String {
        if self.orphan {
            return "(folder gone)".into();
        }
        // A pinned shared stack is named by its own folder (`services`), not its repo's.
        let base = if self.pinned {
            &self.root
        } else {
            self.worktree.as_deref().unwrap_or(&self.root)
        };
        // A stack nested deeper in a repo (`stacks/web`) is named by its own folder.
        let nested = self
            .worktree
            .as_ref()
            .and_then(|wt| self.root.strip_prefix(wt).ok())
            .is_some_and(|rel| rel.components().count() > 1);
        let base = if nested { &self.root } else { base };
        base.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| base.display().to_string())
    }

    /// The devenv root relative to its worktree, when it is a subfolder (`py`).
    pub fn subdir(&self) -> Option<String> {
        let wt = self.worktree.as_ref()?;
        let rel = self.root.strip_prefix(wt).ok()?;
        if rel.components().count() > 1 {
            return None; // a nested stack is already named by its own folder
        }
        let rel = rel.display().to_string();
        (!rel.is_empty() && rel != self.name()).then_some(rel)
    }

    /// Ready processes, out of those meant to be running. A process never started (an
    /// optional one, `start.enable = false`) or stopped on purpose doesn't count against
    /// the stack; one that exited or gave up still does.
    pub fn ready_count(&self) -> (usize, usize) {
        let started = self.processes.iter().filter(|p| {
            !matches!(
                p.phase,
                protocol::Phase::NotStarted | protocol::Phase::Stopped
            )
        });
        let (mut ready, mut total) = (0, 0);
        for p in started {
            total += 1;
            if p.phase == protocol::Phase::Ready {
                ready += 1;
            }
        }
        (ready, total)
    }

    pub fn failed_count(&self) -> usize {
        self.processes
            .iter()
            .filter(|p| p.phase.is_failed())
            .count()
    }

    pub fn health(&self) -> Health {
        if !self.live {
            return Health::Stopped;
        }
        if self.unresponsive {
            return Health::Failing;
        }
        let (ready, total) = self.ready_count();
        if self.failed_count() > 0 {
            Health::Failing
        } else if total > 0 && ready == total {
            Health::Ready
        } else {
            Health::Partial
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Health {
    Failing,
    Partial,
    Ready,
    Stopped,
}

pub fn discover() -> Vec<Stack> {
    let cfg = crate::config::get();
    discover_config(&cfg, Some(PROBE_DEADLINE), None)
}

/// Use the same discovery inputs as command dispatch, with short budgets for
/// the subprocesses and sockets. Stack ID completion never probes sockets.
pub(crate) fn discover_for_completion(processes: bool) -> Vec<Stack> {
    const BUDGET: Duration = Duration::from_millis(100);
    let (cfg, _) = crate::config::load_or_defaults();
    discover_config(&cfg, processes.then_some(BUDGET), Some(BUDGET))
}

fn discover_config(
    cfg: &crate::config::Config,
    probe_deadline: Option<Duration>,
    worktree_budget: Option<Duration>,
) -> Vec<Stack> {
    let bases: Vec<&Path> = cfg.runtime_dirs.iter().map(PathBuf::as_path).collect();
    let bindings = if cfg.available {
        crate::trust::bindings()
    } else {
        Vec::new()
    };
    discover_with(
        &bases,
        &cfg.pins,
        cfg.worktrees,
        &bindings,
        probe_deadline,
        worktree_budget,
    )
}

/// Discovery in one folder for tests. It never looks for stopped worktrees: those come
/// from `git worktree list` in the test's own checkout, which differs per machine.
#[cfg(test)]
pub fn discover_in(base: &Path, pins: &[PathBuf]) -> Vec<Stack> {
    discover_in_all(&[base], pins, false, &[])
}

/// Whether `dir` and the socket in it belong to this user. A shared `/tmp` lets anyone
/// make a `devenv-*` folder; one planted by another user could otherwise name this
/// user's own pid and feed devdeck made-up processes, ports and logs.
fn owned_by_me(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid() has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    let mine = |p: &Path| fs::symlink_metadata(p).is_ok_and(|m| m.uid() == me);
    let socket = dir.join("processes").join("native.sock");
    mine(dir) && (!socket.exists() || mine(&socket))
}

/// How long one discovery pass waits for every socket, in total.
const PROBE_DEADLINE: Duration = Duration::from_millis(2000);

pub fn discover_in_all(
    bases: &[&Path],
    pins: &[PathBuf],
    worktrees: bool,
    bindings: &[crate::trust::Binding],
) -> Vec<Stack> {
    discover_with(bases, pins, worktrees, bindings, Some(PROBE_DEADLINE), None)
}

fn discover_with(
    bases: &[&Path],
    pins: &[PathBuf],
    worktrees: bool,
    bindings: &[crate::trust::Binding],
    probe_deadline: Option<Duration>,
    worktree_budget: Option<Duration>,
) -> Vec<Stack> {
    let mut by_key: BTreeMap<PathBuf, Stack> = BTreeMap::new();

    // Identify live managers synchronously (cheap), then ask their sockets in parallel
    // so one hung manager can't delay the rest.
    let (tx, rx) = mpsc::channel();
    let mut asked = 0;
    for base in bases {
        for entry in fs::read_dir(base).into_iter().flatten().flatten() {
            if !entry.file_name().to_string_lossy().starts_with("devenv-") {
                continue;
            }
            let runtime = fs::canonicalize(entry.path()).unwrap_or_else(|_| entry.path());
            if by_key.contains_key(&runtime) || !owned_by_me(&runtime) {
                continue;
            }
            let Some(stack) = identify(&runtime) else {
                continue;
            };
            if probe_deadline.is_some() {
                let socket = stack.socket().expect("identified stacks have a runtime");
                let tx = tx.clone();
                let key = runtime.clone();
                thread::spawn(move || {
                    let _ = tx.send((key, protocol::list(&socket)));
                });
                asked += 1;
            }
            by_key.insert(runtime, stack);
        }
    }
    drop(tx);
    let until = Instant::now() + probe_deadline.unwrap_or_default();
    for _ in 0..asked {
        let Some(left) = until.checked_duration_since(Instant::now()) else {
            break;
        };
        let Ok((key, result)) = rx.recv_timeout(left) else {
            break;
        };
        let Some(stack) = by_key.get_mut(&key) else {
            continue;
        };
        stack.unresponsive = false;
        match result {
            Ok(p) => stack.processes = p,
            Err(e) => {
                stack.unresponsive = true;
                stack.error = Some(socket_error(&e));
            }
        }
    }
    for stack in by_key.values_mut() {
        if stack.unresponsive
            && stack.error.is_none()
            && let Some(deadline) = probe_deadline
        {
            stack.error = Some(format!(
                "manager is running but didn't answer within {}s",
                deadline.as_secs_f32()
            ));
        }
    }

    for pin in pins {
        let pin = fs::canonicalize(pin).unwrap_or_else(|_| pin.clone());
        let mut found = false;
        for stack in by_key.values_mut().filter(|s| s.root == pin) {
            stack.pinned = true;
            found = true;
        }
        if !found && pin.is_dir() {
            let runtime = fs::read_link(pin.join(".devenv/run")).ok();
            let mut stack = describe(pin.clone(), runtime, None);
            stack.pinned = true;
            by_key.insert(stack.key(), stack);
        }
    }

    add_bound(&mut by_key, bindings);
    if worktrees && !add_stopped_worktrees(&mut by_key, worktree_budget.map(|d| Instant::now() + d))
    {
        // Don't suggest IDs from an incomplete set; an unseen sibling can change them.
        return Vec::new();
    }

    let mut stacks: Vec<Stack> = by_key.into_values().collect();
    // Profiles: when stacks share a folder, label each with its runtime folder.
    let mut per_root: BTreeMap<PathBuf, usize> = BTreeMap::new();
    for s in &stacks {
        *per_root.entry(s.root.clone()).or_default() += 1;
    }
    for s in &mut stacks {
        if per_root[&s.root] > 1 {
            s.profile = s
                .runtime
                .as_ref()
                .and_then(|r| r.file_name())
                .map(|n| n.to_string_lossy().into_owned());
        }
    }
    disambiguate(&mut stacks);
    stacks.sort_by(Stack::default_order);
    stacks
}

/// Give stacks that share an id a `:branch` tag (or `:folder` when branches clash too),
/// so every id on the command line names exactly one stack.
fn disambiguate(stacks: &mut [Stack]) {
    let count = |stacks: &[Stack]| {
        let mut n: BTreeMap<String, usize> = BTreeMap::new();
        for s in stacks.iter() {
            *n.entry(s.id()).or_default() += 1;
        }
        n
    };
    let dup = count(stacks);
    for s in stacks.iter_mut().filter(|s| dup[&s.id()] > 1) {
        s.tag = s.branch.clone();
    }
    let dup = count(stacks);
    for s in stacks.iter_mut().filter(|s| dup[&s.id()] > 1) {
        s.tag = Some(s.root.display().to_string());
    }
}

/// Every folder devenv is allowed in: running stacks get their binding, and the rest are
/// listed as stopped (dormant) so `S` or `devdeck up` can start them, even when nothing
/// runs. Out-of-tree bindings have no devenv.nix of their own, so only this finds them.
fn add_bound(by_key: &mut BTreeMap<PathBuf, Stack>, bindings: &[crate::trust::Binding]) {
    for b in bindings {
        let root = fs::canonicalize(&b.path).unwrap_or_else(|_| b.path.clone());
        let mut found = false;
        for s in by_key.values_mut().filter(|s| s.root == root) {
            s.binding = Some(b.clone());
            found = true;
        }
        if found {
            continue;
        }
        let mut stack = describe(root.clone(), None, None);
        stack.dormant = true;
        stack.binding = Some(b.clone());
        by_key.insert(root, stack);
    }
}

/// Other worktrees of the repos that have a running stack, at the same subfolder, that
/// have a devenv.nix but no running stack: listed as stopped so `S` can bring one up.
fn add_stopped_worktrees(by_key: &mut BTreeMap<PathBuf, Stack>, deadline: Option<Instant>) -> bool {
    let mut seen_repos = std::collections::BTreeSet::new();
    let mut candidates: Vec<PathBuf> = Vec::new();
    for s in by_key.values().filter(|s| s.live && !s.orphan) {
        let Some(wt) = &s.worktree else { continue };
        let rel = s
            .root
            .strip_prefix(wt)
            .unwrap_or(Path::new(""))
            .to_path_buf();
        // Visit each repo once per subfolder, telling repos apart without running git.
        let Some(repo) = common_git_dir(wt) else {
            continue;
        };
        if !seen_repos.insert((repo, rel.clone())) {
            continue;
        }
        let text = match worktree_list(wt, deadline) {
            Ok(Some(text)) => text,
            Ok(None) => continue,
            Err(WorktreeTimeout) => return false,
        };
        for path in worktree_paths(&text) {
            candidates.push(path.join(&rel));
        }
    }
    for root in candidates {
        let root = fs::canonicalize(&root).unwrap_or(root);
        if !root.join("devenv.nix").is_file() || by_key.values().any(|s| s.root == root) {
            continue;
        }
        let mut stack = describe(root.clone(), None, None);
        stack.dormant = true;
        by_key.insert(root, stack);
    }
    true
}

fn worktree_paths(porcelain: &str) -> Vec<PathBuf> {
    porcelain
        .lines()
        .filter_map(|l| l.strip_prefix("worktree "))
        .map(PathBuf::from)
        .collect()
}

/// A runtime folder whose manager is alive, before its socket is asked anything.
/// Marked unresponsive until the socket answers.
fn identify(runtime: &Path) -> Option<Stack> {
    let procs = runtime.join("processes");
    if !procs.join("native.sock").exists() {
        return None;
    }
    let pid: i32 = fs::read_to_string(procs.join("native-manager.pid"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    if !alive(pid) {
        return None;
    }
    // A manager whose folder can't be read or no longer exists is still shown, so it
    // can be inspected and shut down.
    let cwd = process_cwd(pid).filter(|p| p.is_dir());
    let orphan = cwd.is_none();
    let root = cwd.unwrap_or_else(|| runtime.to_path_buf());
    let mut stack = describe(root, Some(runtime.to_path_buf()), Some(pid));
    stack.orphan = orphan;
    if orphan {
        stack.worktree = None;
        stack.branch = None;
    }
    stack.unresponsive = true;
    Some(stack)
}

pub fn describe(root: PathBuf, runtime: Option<PathBuf>, pid: Option<i32>) -> Stack {
    let worktree = git_root(&root);
    let branch = worktree.as_deref().and_then(git_branch);
    let owner = worktree.as_deref().and_then(crate::groups::remote_owner);
    Stack {
        live: pid.is_some(),
        root,
        runtime,
        pid,
        worktree,
        branch,
        pinned: false,
        unresponsive: false,
        orphan: false,
        dormant: false,
        profile: None,
        tag: None,
        processes: Vec::new(),
        error: None,
        binding: None,
        owner,
    }
}

/// Whether `pid` is still devenv's manager for `runtime`: the pid file still names it,
/// it is running, and it is devenv (on Linux, its command line names the runtime folder,
/// as `devenv daemon-processes <runtime>/processes/daemon-config.json` does; on macOS its
/// executable is devenv's). A manager killed outright leaves its pid file behind, and
/// the system can hand that pid to an unrelated program, which must never be signalled.
pub fn is_manager(pid: i32, runtime: &Path) -> bool {
    let named = fs::read_to_string(runtime.join("processes/native-manager.pid"))
        .ok()
        .and_then(|t| t.trim().parse::<i32>().ok());
    named == Some(pid) && alive(pid) && runs_devenv(pid, runtime)
}

#[cfg(target_os = "macos")]
fn runs_devenv(pid: i32, _runtime: &Path) -> bool {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: proc_pidpath writes at most `buf.len()` bytes and returns how many.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return false;
    }
    buf.truncate(n as usize);
    let path = PathBuf::from(String::from_utf8_lossy(&buf).into_owned());
    path.file_name()
        .is_some_and(|n| n.to_string_lossy().contains("devenv"))
}

#[cfg(not(target_os = "macos"))]
fn runs_devenv(pid: i32, runtime: &Path) -> bool {
    let Ok(cmdline) = fs::read(format!("/proc/{pid}/cmdline")) else {
        return false;
    };
    let cmdline = String::from_utf8_lossy(&cmdline);
    let mut names = vec![runtime.to_path_buf()];
    names.extend(fs::canonicalize(runtime));
    names
        .iter()
        .any(|r| cmdline.contains(&*r.to_string_lossy()))
}

pub fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists and can be signalled.
    pid > 0 && unsafe { libc::kill(pid, 0) } == 0
}

#[cfg(target_os = "macos")]
pub fn process_cwd(pid: i32) -> Option<PathBuf> {
    use std::ffi::CStr;
    use std::mem::{MaybeUninit, size_of};
    let mut info = MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    let size = size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: proc_pidinfo writes at most `size` bytes into `info`.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if n != size {
        return None;
    }
    // SAFETY: proc_pidinfo filled the struct; the path is a NUL-terminated C string.
    let info = unsafe { info.assume_init() };
    let raw = &info.pvi_cdir.vip_path;
    // SAFETY: `vip_path` is a contiguous [[c_char; 32]; 32] = MAXPATHLEN bytes.
    let bytes = unsafe { std::slice::from_raw_parts(raw.as_ptr().cast::<libc::c_char>(), 32 * 32) };
    let cstr =
        CStr::from_bytes_until_nul(unsafe { &*(bytes as *const [libc::c_char] as *const [u8]) })
            .ok()?;
    let path = PathBuf::from(cstr.to_str().ok()?);
    (!path.as_os_str().is_empty()).then_some(path)
}

#[cfg(not(target_os = "macos"))]
pub fn process_cwd(pid: i32) -> Option<PathBuf> {
    fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

pub fn git_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|d| d.join(".git").exists())
        .map(Path::to_path_buf)
}

/// A checkout's own git directory: `.git` itself, or for a linked worktree the folder
/// its `.git` file points at.
fn git_dir(worktree: &Path) -> Option<PathBuf> {
    let dot_git = worktree.join(".git");
    if !dot_git.is_file() {
        return Some(dot_git);
    }
    let text = fs::read_to_string(&dot_git).ok()?;
    let dir = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
    Some(if dir.is_absolute() {
        dir
    } else {
        worktree.join(dir)
    })
}

/// The repository's shared git directory, the same for every worktree of a repo:
/// `<main>/.git` for a linked worktree's `<main>/.git/worktrees/<name>`. Read from
/// files, so telling repos apart costs no subprocess.
fn common_git_dir(worktree: &Path) -> Option<PathBuf> {
    let dir = git_dir(worktree)?;
    if let Ok(common) = fs::read_to_string(dir.join("commondir")) {
        let common = PathBuf::from(common.trim());
        let common = if common.is_absolute() {
            common
        } else {
            dir.join(common)
        };
        return Some(fs::canonicalize(&common).unwrap_or(common));
    }
    Some(fs::canonicalize(&dir).unwrap_or(dir))
}

/// `git worktree list --porcelain` per repository, kept for a few discovery passes:
/// worktrees come and go far less often than the dashboard refreshes.
fn worktree_list(
    worktree: &Path,
    deadline: Option<Instant>,
) -> Result<Option<String>, WorktreeTimeout> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    const KEEP: Duration = Duration::from_secs(10);
    static CACHE: Mutex<BTreeMap<PathBuf, (Instant, String)>> = Mutex::new(BTreeMap::new());
    let Some(repo) = common_git_dir(worktree) else {
        return Ok(None);
    };
    if let Ok(cache) = CACHE.lock()
        && let Some((at, text)) = cache.get(&repo)
        && at.elapsed() < KEEP
    {
        return Ok(Some(text.clone()));
    }
    let mut git = std::process::Command::new("git");
    git.args(["worktree", "list", "--porcelain"])
        .current_dir(worktree)
        .stderr(std::process::Stdio::null());
    let bytes = match deadline {
        Some(deadline) => worktree_output(git, deadline)?,
        None => git.output().ok().map(|out| out.stdout),
    };
    let Some(bytes) = bytes else { return Ok(None) };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if let Ok(mut cache) = CACHE.lock() {
        cache.insert(repo, (Instant::now(), text.clone()));
    }
    Ok(Some(text))
}

struct WorktreeTimeout;

fn worktree_output(
    mut git: std::process::Command,
    deadline: Instant,
) -> Result<Option<Vec<u8>>, WorktreeTimeout> {
    use std::io::Read;
    use std::process::Stdio;

    if Instant::now() >= deadline {
        return Err(WorktreeTimeout);
    }
    let Ok(mut child) = git.stdin(Stdio::null()).stdout(Stdio::piped()).spawn() else {
        return Ok(None);
    };
    let mut pipe = child.stdout.take().expect("stdout is piped");
    let (tx, rx) = mpsc::channel();
    // Drain the pipe while git runs; waiting first can block on a full pipe.
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = pipe.read_to_end(&mut bytes).ok().map(|_| bytes);
        let _ = tx.send(result);
    });
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                return rx
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .map_err(|_| WorktreeTimeout);
            }
            Ok(Some(_)) => return Ok(None),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(2)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(WorktreeTimeout);
            }
        }
    }
}

/// The branch a checkout or linked worktree has checked out, read from its HEAD file.
pub fn git_branch(worktree: &Path) -> Option<String> {
    let head = fs::read_to_string(git_dir(worktree)?.join("HEAD")).ok()?;
    match head.trim().strip_prefix("ref: refs/heads/") {
        Some(branch) => Some(branch.to_string()),
        None => Some(head.trim().chars().take(8).collect()),
    }
}

/// Ports that more than one process (in any stack) claims.
pub fn port_collisions(stacks: &[Stack]) -> BTreeMap<u16, Vec<String>> {
    let mut owners: BTreeMap<u16, Vec<String>> = BTreeMap::new();
    for s in stacks.iter().filter(|s| s.live) {
        // Declared ports of stopped processes aren't claimed by anything.
        for p in s.processes.iter().filter(|p| {
            !matches!(
                p.phase,
                protocol::Phase::Stopped | protocol::Phase::NotStarted | protocol::Phase::Exited
            )
        }) {
            for b in &p.ports {
                owners
                    .entry(b.port)
                    .or_default()
                    .push(format!("{}/{}", s.name(), p.name));
            }
        }
    }
    owners.retain(|_, v| v.len() > 1);
    owners
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Phase, PortBinding};

    /// A runtime folder whose pid file names `child`.
    fn runtime_for(dir: &Path, child: &std::process::Child) -> PathBuf {
        let procs = dir.join("processes");
        fs::create_dir_all(&procs).unwrap();
        fs::write(procs.join("native-manager.pid"), child.id().to_string()).unwrap();
        dir.to_path_buf()
    }

    #[test]
    fn a_reused_pid_is_not_the_manager() {
        // The pid file names a live process that isn't devenv: what a manager killed
        // outright leaves behind once the pid is reused.
        let dir = tempfile::tempdir().unwrap();
        let mut other = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let runtime = runtime_for(&dir.path().join("devenv-0a1b2c"), &other);
        assert!(alive(other.id() as i32));
        assert!(!is_manager(other.id() as i32, &runtime));
        other.kill().unwrap();
        other.wait().unwrap();
    }

    #[test]
    fn the_manager_named_in_its_pid_file_is() {
        // A stand-in manager: an executable called devenv inside the runtime folder, so
        // both its path (macOS) and its command line (Linux) name what they should.
        let dir = tempfile::tempdir().unwrap();
        let rt = dir.path().join("devenv-0a1b2c");
        fs::create_dir_all(&rt).unwrap();
        let bin = rt.join("devenv");
        let mut manager = stand_in_manager(&bin);
        let runtime = runtime_for(&rt, &manager);
        let pid = manager.id() as i32;
        // Until the child has exec'd, its command line is still this test binary's.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !is_manager(pid, &runtime) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(is_manager(pid, &runtime));
        // Another pid than the file names is not.
        assert!(!is_manager(std::process::id() as i32, &runtime));
        // Kill the whole group, so a shell's sleep child doesn't outlive the test.
        // SAFETY: kill with a negative pid signals the group the child leads.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
        manager.wait().unwrap();
        assert!(!is_manager(pid, &runtime), "a dead pid is not the manager");
    }

    /// A long-running process that looks like devenv's manager at `bin`, a path inside
    /// the runtime folder, and leads its own process group.
    ///
    /// macOS checks the executable's path, so a copy of `sleep` runs from there. Linux
    /// checks the command line, so a shell carries the path as its `$0`. That avoids
    /// copying `sleep`, which in Nix builds is a multi-call coreutils binary that won't
    /// run under another name, and which isn't at /bin or /usr/bin in the build sandbox.
    fn stand_in_manager(bin: &Path) -> std::process::Child {
        use std::os::unix::process::CommandExt;
        #[cfg(target_os = "macos")]
        let mut cmd = {
            let sleep = ["/bin/sleep", "/usr/bin/sleep"]
                .into_iter()
                .map(PathBuf::from)
                .find(|p| p.exists())
                .or_else(|| which_on_path("sleep"))
                .expect("sleep on PATH");
            fs::copy(sleep, bin).unwrap();
            let mut cmd = std::process::Command::new(bin);
            cmd.arg("30");
            cmd
        };
        #[cfg(not(target_os = "macos"))]
        let mut cmd = {
            // `; :` stops the shell from exec-ing sleep in its place.
            let mut cmd = std::process::Command::new("sh");
            cmd.arg("-c").arg("sleep 30; :").arg(bin);
            cmd
        };
        cmd.process_group(0).spawn().unwrap()
    }

    #[cfg(target_os = "macos")]
    fn which_on_path(name: &str) -> Option<PathBuf> {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|d| d.join(name))
            .find(|p| p.is_file())
    }

    fn proc(name: &str, phase: Phase, port: Option<u16>) -> ProcessInfo {
        ProcessInfo {
            name: name.into(),
            phase,
            restart_count: 0,
            ports: port
                .map(|p| PortBinding {
                    name: "http".into(),
                    port: p,
                })
                .into_iter()
                .collect(),
        }
    }

    fn stack(root: &str, procs: Vec<ProcessInfo>) -> Stack {
        Stack {
            root: root.into(),
            runtime: None,
            pid: Some(1),
            worktree: None,
            branch: None,
            pinned: false,
            live: true,
            unresponsive: false,
            orphan: false,
            dormant: false,
            profile: None,
            tag: None,
            processes: procs,
            error: None,
            binding: None,
            owner: None,
        }
    }

    #[test]
    fn health_prefers_failure() {
        let s = stack(
            "/a",
            vec![
                proc("a", Phase::Ready, None),
                proc("b", Phase::GaveUp, None),
            ],
        );
        assert_eq!(s.health(), Health::Failing);
        let s = stack("/a", vec![proc("a", Phase::Ready, None)]);
        assert_eq!(s.health(), Health::Ready);
        let s = stack("/a", vec![proc("a", Phase::Starting, None)]);
        assert_eq!(s.health(), Health::Partial);
    }

    #[test]
    fn processes_never_started_dont_count() {
        let s = stack(
            "/a",
            vec![
                proc("web", Phase::Ready, None),
                proc("admin", Phase::NotStarted, None),
                proc("panel", Phase::Stopped, None),
            ],
        );
        assert_eq!(s.ready_count(), (1, 1));
        assert_eq!(s.health(), Health::Ready);
    }

    #[test]
    fn collisions_cross_stacks() {
        let a = stack("/x/a", vec![proc("agent", Phase::Ready, Some(8126))]);
        let b = stack(
            "/x/b",
            vec![
                proc("collector", Phase::Ready, Some(8126)),
                proc("web", Phase::Ready, Some(3000)),
            ],
        );
        let c = port_collisions(&[a, b]);
        assert_eq!(c.len(), 1);
        assert_eq!(c[&8126].len(), 2);
    }

    #[test]
    fn stale_runtime_dirs_are_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        // A folder with no socket, and one with a socket file but a dead pid.
        fs::create_dir_all(tmp.path().join("devenv-aaaa/processes")).unwrap();
        let dead = tmp.path().join("devenv-bbbb/processes");
        fs::create_dir_all(&dead).unwrap();
        fs::write(dead.join("native.sock"), "").unwrap();
        fs::write(dead.join("native-manager.pid"), "999999").unwrap();
        assert!(discover_in(tmp.path(), &[]).is_empty());
    }

    #[test]
    fn hung_managers_are_unresponsive_not_stopped_and_profiles_are_labelled() {
        // Two runtime folders whose "manager" is this test process (alive, same cwd) and
        // whose socket is a plain file that can't answer: a hung manager, twice.
        let tmp = tempfile::tempdir().unwrap();
        for name in ["devenv-aaaa", "devenv-bbbb"] {
            let dir = tmp.path().join(name).join("processes");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("native.sock"), "").unwrap();
            fs::write(
                dir.join("native-manager.pid"),
                std::process::id().to_string(),
            )
            .unwrap();
        }
        let stacks = discover_in(tmp.path(), &[]);
        assert_eq!(stacks.len(), 2, "profiles sharing a folder stay separate");
        for s in &stacks {
            assert!(s.live && s.unresponsive && !s.reachable());
            assert_eq!(s.health(), Health::Failing);
            assert!(s.error.is_some());
            assert!(s.profile.is_some());
        }
        assert_ne!(stacks[0].key(), stacks[1].key());
    }

    #[test]
    fn parses_worktree_porcelain() {
        let text = "worktree /r/main\nHEAD abc\nbranch refs/heads/main\n\nworktree /r/.worktrees/x\nHEAD def\ndetached\n";
        assert_eq!(
            worktree_paths(text),
            vec![PathBuf::from("/r/main"), PathBuf::from("/r/.worktrees/x")]
        );
    }

    #[test]
    fn stopped_pin_is_listed() {
        let tmp = tempfile::tempdir().unwrap();
        let common = tmp.path().join("shared/services");
        fs::create_dir_all(&common).unwrap();
        let stacks = discover_in(&tmp.path().join("nothing"), &[common]);
        assert_eq!(stacks.len(), 1);
        assert!(stacks[0].pinned && !stacks[0].live);
        assert_eq!(stacks[0].name(), "services");
    }

    #[test]
    fn reads_branch_from_linked_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let gitdir = tmp.path().join("repo/.git/worktrees/wt");
        fs::create_dir_all(&gitdir).unwrap();
        fs::write(gitdir.join("HEAD"), "ref: refs/heads/feature-x\n").unwrap();
        let wt = tmp.path().join("wt");
        fs::create_dir_all(wt.join("py")).unwrap();
        fs::write(wt.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
        assert_eq!(git_root(&wt.join("py")).unwrap(), wt);
        assert_eq!(git_branch(&wt).as_deref(), Some("feature-x"));
    }

    #[test]
    fn worktrees_of_one_repo_share_a_common_git_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("repo");
        fs::create_dir_all(main.join(".git/worktrees/wt")).unwrap();
        fs::write(main.join(".git/worktrees/wt/commondir"), "../..\n").unwrap();
        let wt = tmp.path().join("wt");
        fs::create_dir_all(&wt).unwrap();
        fs::write(
            wt.join(".git"),
            format!("gitdir: {}\n", main.join(".git/worktrees/wt").display()),
        )
        .unwrap();
        let other = tmp.path().join("other");
        fs::create_dir_all(other.join(".git")).unwrap();
        assert_eq!(common_git_dir(&wt), common_git_dir(&main));
        assert_ne!(common_git_dir(&other), common_git_dir(&main));
    }

    #[test]
    fn run_state_and_its_label() {
        let mut s = stack("/w/shop", vec![]);
        s.live = true;
        assert_eq!(s.run_state(), RunState::Running);
        assert_eq!(s.count_label(), "0/0");
        s.unresponsive = true;
        assert_eq!(
            (s.run_state(), s.count_label().as_str()),
            (RunState::Hung, "hung")
        );
        s.live = false;
        s.unresponsive = false;
        assert_eq!(
            (s.run_state(), s.count_label().as_str()),
            (RunState::Stopped, "stopped")
        );
        s.dormant = true;
        assert_eq!(s.run_state(), RunState::Dormant);
    }

    #[test]
    fn a_refused_socket_keeps_its_cause_and_blames_no_version() {
        let refused =
            anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::ConnectionRefused))
                .context("connect /tmp/x/native.sock");
        let msg = socket_error(&refused);
        assert!(msg.contains("refused"), "{msg}");
        assert!(!msg.contains("protocol"), "{msg}");

        let garbled = anyhow::anyhow!("unexpected reply").context("list");
        assert!(socket_error(&garbled).contains("protocol"));
    }

    #[test]
    fn only_runtime_folders_this_user_owns_are_read() {
        let mine = tempfile::tempdir().unwrap();
        assert!(owned_by_me(mine.path()));
        // SAFETY: geteuid() has no preconditions.
        if unsafe { libc::geteuid() } != 0 {
            // Owned by root, as a folder another user planted would be owned by them.
            assert!(!owned_by_me(Path::new("/")));
        }
    }
}
