//! Process actions (restart, stop, start) go straight to the stack's control socket, so
//! they reach the exact manager on screen. Stack-level actions that devenv only offers
//! through its CLI (`down`, `up -d`) run `devenv` in the stack's folder.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::discovery::Stack;
use crate::protocol;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Restart(String),
    Stop(String),
    Start(String),
    /// Stop each named process, keeping the manager alive so `S` can start them again.
    /// (A nameless `devenv processes stop` shuts the manager down instead.)
    StopAll(Vec<String>),
    /// Shut the stack's manager down (`devenv processes down`).
    Down,
    /// Bring a stopped stack up in the background (`devenv up -d`).
    Up,
    /// Send SIGTERM to the manager process: for a manager whose folder is gone or whose
    /// socket stopped answering, where the CLI can't reach it.
    Terminate(i32),
    /// Wait until every process has settled, then report how they ended up.
    Wait,
}

/// Where an action goes: the stack's folder and, when it is running, its socket.
#[derive(Debug, Clone)]
pub struct Target {
    pub root: PathBuf,
    pub socket: Option<PathBuf>,
    /// Put in front of `devenv` (the stack's group's `launch_prefix`).
    pub prefix: Vec<String>,
    /// Another stack (a second devenv profile) runs from the same folder: devenv's CLI
    /// there acts on whichever profile it picks, so CLI actions are refused.
    pub shared_folder: bool,
}

/// Why the devenv CLI can't be pointed at one of several stacks in a folder.
pub fn shared_folder_error(root: &Path) -> String {
    format!(
        "more than one devenv profile runs in {}; devenv's CLI there would act on the profile it picks, which may not be this one. Run `devenv -P <profile> …` there yourself",
        root.display()
    )
}

impl Target {
    pub fn of(stack: &Stack) -> Self {
        Target {
            root: stack.root.clone(),
            socket: stack.socket(),
            prefix: crate::groups::launch_prefix(stack),
            shared_folder: stack.profile.is_some(),
        }
    }
}

impl Action {
    pub fn describe(&self) -> String {
        match self {
            Action::Restart(n) => format!("restart {n}"),
            Action::Stop(n) => format!("stop {n}"),
            Action::Start(n) => format!("start {n}"),
            Action::StopAll(names) => format!("stop {} processes", names.len()),
            Action::Down => "devenv processes down".into(),
            Action::Up => "devenv up -d".into(),
            Action::Terminate(pid) => format!("terminate manager {pid}"),
            Action::Wait => "wait until settled".into(),
        }
    }

    /// Whether the action runs `devenv` in the project folder (unusable when it's gone).
    pub fn needs_folder(&self) -> bool {
        matches!(self, Action::Down | Action::Up)
    }

    fn cli_args(&self) -> &'static [&'static str] {
        match self {
            Action::Down => &["processes", "down"],
            Action::Up => &["up", "-d"],
            _ => &[],
        }
    }
}

pub fn devenv_bin() -> String {
    crate::config::get().devenv.clone()
}

/// A failed start of `program`, worded for a person: a missing devenv says so and how to
/// point devdeck at it, instead of a bare "No such file or directory".
pub fn spawn_error(e: std::io::Error, program: &std::ffi::OsStr) -> anyhow::Error {
    let program = program.to_string_lossy();
    if e.kind() == std::io::ErrorKind::NotFound && program != devenv_bin() {
        // A launch prefix or another tool: name it, and leave devenv out of it.
        anyhow::anyhow!("{program} wasn't found (No such file or directory)")
    } else if e.kind() == std::io::ErrorKind::NotFound {
        anyhow::anyhow!(
            "{program} isn't installed or isn't on PATH (install devenv from devenv.sh, or set `devenv` in devdeck's config to its full path)"
        )
    } else {
        anyhow::Error::from(e).context(format!("run {program}"))
    }
}

/// Whether devenv is installed and new enough to speak the protocol devdeck reads:
/// `Ok(version)`, or why not. Runs `devenv version`, so call it off the UI thread.
pub fn devenv_check() -> Result<String, String> {
    let bin = devenv_bin();
    let out = Command::new(&bin)
        .arg("version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("{:#}", spawn_error(e, bin.as_ref())))?;
    let text = String::from_utf8_lossy(&out.stdout);
    devenv_version_ok(&text)
}

/// Read `devenv 2.4.0 (aarch64-darwin)` and compare it with the version devdeck speaks.
pub fn devenv_version_ok(text: &str) -> Result<String, String> {
    let parse = |v: &str| -> Option<(u32, u32)> {
        let mut it = v.split('.');
        Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
    };
    let version = text
        .split_whitespace()
        .find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .unwrap_or("");
    let want = crate::protocol::SUPPORTED_DEVENV;
    match (parse(version), parse(want)) {
        (Some(have), Some(need)) if have >= need => Ok(version.to_string()),
        (Some(_), _) => Err(format!(
            "devenv {version} is older than {want}, the first with the process manager devdeck reads; update devenv"
        )),
        _ => Err(format!(
            "couldn't tell devenv's version from {:?}",
            text.trim()
        )),
    }
}

/// `prefix… devenv args…` as argv.
pub fn with_prefix(prefix: &[String], args: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut argv = prefix.to_vec();
    argv.push(devenv_bin());
    argv.extend(args);
    argv
}

/// How long a CLI action may run before devdeck stops waiting. The action itself keeps
/// going, so the outcome is then unknown rather than failed.
const CLI_DEADLINE: Duration = Duration::from_secs(120);

/// Run an action and return a short result. Blocking; call from a worker thread.
pub fn run(target: &Target, action: &Action) -> Result<String> {
    let socket = || target.socket.as_deref().context("the stack isn't running");
    match action {
        Action::Restart(n) => protocol::control(socket()?, "restart", std::slice::from_ref(n)),
        Action::Stop(n) => protocol::control(socket()?, "stop", std::slice::from_ref(n)),
        Action::Start(n) => protocol::control(socket()?, "start", std::slice::from_ref(n)),
        Action::StopAll(names) => {
            let sock = socket()?;
            let mut failed = Vec::new();
            for n in names {
                if let Err(e) = protocol::control(sock, "stop", std::slice::from_ref(n)) {
                    failed.push(format!("{n}: {e}"));
                }
            }
            if failed.is_empty() {
                Ok(format!("stopped {} processes", names.len()))
            } else {
                bail!("some stops failed: {}", failed.join("; "))
            }
        }
        Action::Terminate(pid) => {
            // Check again right before signalling: the pid file may be stale, and its
            // pid reused by something else.
            let runtime = target
                .socket
                .as_deref()
                .and_then(|s| s.parent()?.parent())
                .context("no runtime folder to check the manager against")?;
            if !crate::discovery::is_manager(*pid, runtime) {
                bail!(
                    "pid {pid} is no longer devenv's manager (its pid file is stale), so it \
                     wasn't signalled. Removing {} clears the stale stack.",
                    runtime.display()
                );
            }
            // SAFETY: plain kill(2) with SIGTERM on a pid just checked to be the manager.
            if unsafe { libc::kill(*pid, libc::SIGTERM) } != 0 {
                bail!("kill {pid}: {}", std::io::Error::last_os_error());
            }
            Ok(format!("sent SIGTERM to {pid}"))
        }
        Action::Wait => {
            let procs = protocol::settle(socket()?, protocol::SETTLE)?;
            let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
            for p in &procs {
                *counts.entry(p.phase.label()).or_default() += 1;
            }
            let summary: Vec<String> = counts.iter().map(|(k, v)| format!("{v} {k}")).collect();
            Ok(format!("settled: {}", summary.join(", ")))
        }
        Action::Down | Action::Up if target.shared_folder => {
            bail!(shared_folder_error(&target.root))
        }
        Action::Down | Action::Up => run_cli(&target.root, &target.prefix, action),
    }
}

fn run_cli(root: &Path, prefix: &[String], action: &Action) -> Result<String> {
    if !root.is_dir() {
        bail!("{} no longer exists", root.display());
    }
    let argv = with_prefix(prefix, action.cli_args().iter().map(|a| a.to_string()));
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).current_dir(root);
    run_captured(cmd, &action.describe(), CLI_DEADLINE)
        .with_context(|| format!("in {}", root.display()))
}

/// Run a command to completion, keeping its output, but give up after `deadline`.
/// stdout and stderr are drained on their own threads while it runs: a pipe holds
/// about 64 KB, and a child that fills one blocks until someone reads it, so waiting
/// first and reading after would stall any command that prints more than that.
/// How long to keep reading a command's output after it exits (see `run_captured`).
const READ_AFTER_EXIT: Duration = Duration::from_secs(1);

fn run_captured(mut cmd: Command, what: &str, deadline: Duration) -> Result<String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| spawn_error(e, cmd.get_program()))
        .with_context(|| format!("run {what}"))?;
    // Each reader keeps what it has read in a shared buffer, so the output so far can be
    // taken without waiting for the pipe to close: a background process the command
    // started (a daemon from `up -d`) can hold the pipe open long after it exits.
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (done_tx, done) = std::sync::mpsc::channel::<()>();
        let shared = buf.clone();
        thread::spawn(move || {
            if let Some(mut p) = pipe {
                let mut chunk = [0u8; 8192];
                loop {
                    match p.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => shared.lock().unwrap().extend_from_slice(&chunk[..n]),
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            }
            let _ = done_tx.send(());
        });
        (buf, done)
    };
    let out = drain(child.stdout.take().map(|p| Box::new(p) as _));
    let err = drain(child.stderr.take().map(|p| Box::new(p) as _));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > deadline {
            // Left running on purpose: a first `devenv up` can still be building, and
            // killing it mid-build would leave the stack half up. The readers end when
            // the command (and anything holding its pipes) exits.
            bail!(
                "{what} still running after {}s; outcome unknown",
                deadline.as_secs()
            );
        }
        thread::sleep(Duration::from_millis(100));
    };
    // The command has exited: give its pipes a moment to drain, then take what was read.
    let settle = Instant::now() + READ_AFTER_EXIT;
    let take = |(buf, done): &(
        std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        std::sync::mpsc::Receiver<()>,
    )| {
        let _ = done.recv_timeout(settle.saturating_duration_since(Instant::now()));
        String::from_utf8_lossy(&buf.lock().unwrap()).into_owned()
    };
    let text = format!("{}{}", take(&out), take(&err));
    if !status.success() {
        bail!("{what} failed: {}", last_line(&text));
    }
    Ok(last_line(&text))
}

fn last_line(text: &str) -> String {
    text.lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Stacks that "stop all but this" would stop: every other reachable stack, except
/// pinned shared stacks such as a shared Postgres, which other worktrees depend on, and
/// stacks in another group than the kept one (when it has one), so stopping work stacks
/// never touches personal ones.
pub fn stop_others_targets<'a>(stacks: &'a [Stack], keep: &Path) -> Vec<&'a Stack> {
    stop_others_in(&crate::config::get().groups, stacks, keep)
}

fn stop_others_in<'a>(
    groups: &crate::groups::Groups,
    stacks: &'a [Stack],
    keep: &Path,
) -> Vec<&'a Stack> {
    let group_of = |s: &Stack| crate::groups::group_in(groups, s);
    let group = stacks.iter().find(|s| s.key() == keep).and_then(group_of);
    stacks
        .iter()
        .filter(|s| s.reachable() && !s.pinned && s.key() != keep)
        .filter(|s| group.is_none() || group_of(s) == group)
        .collect()
}

/// Tell the user something happened while they may be looking elsewhere (see
/// `alerts::notify`). `DEVDECK_NOTIFY=0` turns it off.
pub fn notify(text: &str) {
    crate::alerts::notify(text);
}

pub fn url_for(port: u16) -> String {
    format!("http://localhost:{port}")
}

/// Open a URL locally, or, over SSH, copy it to the local clipboard with OSC 52.
pub fn open_url(url: &str) -> Result<String> {
    if std::env::var_os("SSH_CONNECTION").is_some() {
        copy_osc52(url);
        return Ok(format!("copied {url} (over SSH)"));
    }
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    Command::new(opener)
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(format!("opened {url}"))
}

/// Run devenv's per-stack view as a child and wait for it, on a cleared screen that
/// starts with how to get back.
pub fn attach_and_return(root: &Path) -> Result<()> {
    eprintln!(
        "\x1b[2J\x1b[H── devdeck: attached to {}. Ctrl-C returns to devdeck; processes keep running ──",
        root.display()
    );
    // Ctrl-C reaches the whole foreground process group. Ignore it here so only the
    // child leaves; the child gets the default handler back before exec.
    // SAFETY: signal() is async-signal-safe, and pre_exec runs only that.
    let previous = unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
    let status = unsafe {
        Command::new(devenv_bin())
            .args(["processes", "attach"])
            .current_dir(root)
            .pre_exec(|| {
                libc::signal(libc::SIGINT, libc::SIG_DFL);
                Ok(())
            })
            .status()
    };
    unsafe { libc::signal(libc::SIGINT, previous) };
    status?;
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// What tests copied, kept here instead of the real clipboard.
    pub static COPIED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Put text on the clipboard: pbcopy on the Mac itself, OSC 52 (the terminal's own
/// clipboard escape) over SSH or elsewhere. Tests keep it in `COPIED` instead.
/// Set by `devdeck snapshot`, which drives the dashboard with keys but must only read:
/// copies are dropped rather than reaching the clipboard (or the terminal, as OSC 52).
pub static READ_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn copy(text: &str) {
    if READ_ONLY.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    #[cfg(test)]
    COPIED.with(|c| *c.borrow_mut() = Some(text.to_string()));
    #[cfg(not(test))]
    copy_to_clipboard(text);
}

#[cfg(not(test))]
fn copy_to_clipboard(text: &str) {
    if cfg!(target_os = "macos") && std::env::var_os("SSH_CONNECTION").is_none() {
        use std::io::Write;
        if let Ok(mut child) = Command::new("pbcopy").stdin(Stdio::piped()).spawn() {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
            return;
        }
    }
    copy_osc52(text);
}

pub fn copy_osc52(text: &str) {
    use std::io::Write;
    let encoded = base64(text.as_bytes());
    let _ = write!(std::io::stdout(), "\x1b]52;c;{encoded}\x07");
    let _ = std::io::stdout().flush();
}

fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminate_never_signals_a_pid_that_is_no_longer_the_manager() {
        let dir = tempfile::tempdir().unwrap();
        let procs = dir.path().join("devenv-0a1b2c/processes");
        std::fs::create_dir_all(&procs).unwrap();
        let mut other = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = other.id() as i32;
        std::fs::write(procs.join("native-manager.pid"), pid.to_string()).unwrap();
        let target = Target {
            root: dir.path().into(),
            socket: Some(procs.join("native.sock")),
            prefix: Vec::new(),
            shared_folder: false,
        };
        let err = run(&target, &Action::Terminate(pid)).unwrap_err();
        assert!(
            err.to_string().contains("no longer devenv's manager"),
            "{err}"
        );
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            other.try_wait().unwrap().is_none(),
            "the unrelated process is still running"
        );
        other.kill().unwrap();
        other.wait().unwrap();
    }

    #[test]
    fn stop_others_stays_inside_the_kept_stacks_group() {
        let mut groups = crate::groups::Groups::new();
        for (g, o) in [("work", "acme"), ("personal", "me")] {
            groups.insert(
                g.into(),
                crate::groups::Group {
                    owners: vec![o.into()],
                    launch_prefix: vec![],
                },
            );
        }
        let s = |root: &str, owner: &str| Stack {
            root: root.into(),
            live: true,
            owner: (!owner.is_empty()).then(|| owner.to_string()),
            ..Default::default()
        };
        let stacks = [
            s("/w/shop", "acme"),
            s("/w/admin", "acme"),
            s("/p/blog", "me"),
            s("/x/lib", ""),
        ];
        let names = |keep: &str| -> Vec<String> {
            stop_others_in(&groups, &stacks, Path::new(keep))
                .iter()
                .map(|s| s.root.display().to_string())
                .collect()
        };
        assert_eq!(names("/w/shop"), ["/w/admin"]);
        assert_eq!(names("/p/blog"), Vec::<String>::new());
        // An ungrouped stack keeps the old behaviour: every other stack.
        assert_eq!(names("/x/lib"), ["/w/shop", "/w/admin", "/p/blog"]);
    }

    #[test]
    fn base64_matches_reference() {
        assert_eq!(
            base64(b"http://localhost:5000"),
            "aHR0cDovL2xvY2FsaG9zdDo1MDAw"
        );
        assert_eq!(base64(b"ab"), "YWI=");
    }

    #[test]
    fn long_cli_output_does_not_stall_the_wait() {
        // More than a pipe's ~64 KB on each stream: if the output were only read after
        // the command exits, the command would block on a full pipe and never exit.
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "head -c 300000 /dev/zero | tr '\\0' x; echo; \
             head -c 300000 /dev/zero | tr '\\0' y >&2; echo >&2; echo done >&2",
        ]);
        let started = Instant::now();
        let out = run_captured(cmd, "big output", Duration::from_secs(20)).unwrap();
        assert!(
            out == "done",
            "last line was {} bytes, not \"done\"",
            out.len()
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn failed_cli_reports_its_last_line() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo working; echo 'it broke' >&2; exit 3"]);
        let err = run_captured(cmd, "thing", Duration::from_secs(10)).unwrap_err();
        assert_eq!(err.to_string(), "thing failed: it broke");
    }

    #[test]
    fn stop_all_never_shuts_the_manager_down() {
        // A nameless `devenv processes stop` is `down`; StopAll must name each process
        // and go to the socket, never the CLI.
        let a = Action::StopAll(vec!["web".into(), "worker".into()]);
        assert!(!a.needs_folder());
        assert!(a.cli_args().is_empty());
        assert_eq!(Action::Down.cli_args(), ["processes", "down"]);
    }

    #[test]
    fn devenv_versions_older_than_the_protocol_are_named() {
        assert_eq!(
            devenv_version_ok("devenv 2.4.0 (aarch64-darwin)\n"),
            Ok("2.4.0".into())
        );
        assert_eq!(devenv_version_ok("devenv 2.10.1"), Ok("2.10.1".into()));
        let old = devenv_version_ok("devenv 1.11.2 (x86_64-linux)").unwrap_err();
        assert!(old.contains("1.11.2 is older than 2.4"), "{old}");
        assert!(devenv_version_ok("").is_err());
    }

    #[test]
    fn a_missing_program_says_so_in_words() {
        let e = spawn_error(
            std::io::Error::from(std::io::ErrorKind::NotFound),
            "devenv".as_ref(),
        );
        assert!(format!("{e:#}").contains("devenv isn't installed or isn't on PATH"));
    }

    #[test]
    fn a_background_child_holding_the_pipe_does_not_hold_up_the_result() {
        let mut cmd = Command::new("sh");
        // The way `up -d` can leave a daemon behind: it inherits stdout and outlives us.
        cmd.args(["-c", "echo started; sleep 20 & exit 0"]);
        let began = Instant::now();
        let out = run_captured(cmd, "up", Duration::from_secs(10)).unwrap();
        assert_eq!(out, "started");
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{:?}",
            began.elapsed()
        );
    }
}
