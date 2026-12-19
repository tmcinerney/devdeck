//! Process actions (restart, stop, start) go straight to the stack's control socket, so
//! they reach the exact manager on screen. Stack-level actions that devenv only offers
//! through its CLI (`down`, `up -d`) run `devenv` in the stack's folder.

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
}

impl Target {
    pub fn of(stack: &Stack) -> Self {
        Target {
            root: stack.root.clone(),
            socket: stack.socket(),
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
            // SAFETY: plain kill(2) with SIGTERM on the pid devdeck read from the
            // manager's own pid file.
            if unsafe { libc::kill(*pid, libc::SIGTERM) } != 0 {
                bail!("kill {pid}: {}", std::io::Error::last_os_error());
            }
            Ok(format!("sent SIGTERM to {pid}"))
        }
        Action::Wait => {
            let sock = socket()?;
            protocol::wait(sock, Duration::from_secs(120))?;
            let procs = protocol::list(sock)?;
            let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
            for p in &procs {
                *counts.entry(p.phase.label()).or_default() += 1;
            }
            let summary: Vec<String> = counts.iter().map(|(k, v)| format!("{v} {k}")).collect();
            Ok(format!("settled: {}", summary.join(", ")))
        }
        Action::Down | Action::Up => run_cli(&target.root, action),
    }
}

fn run_cli(root: &Path, action: &Action) -> Result<String> {
    if !root.is_dir() {
        bail!("{} no longer exists", root.display());
    }
    let mut child = Command::new(devenv_bin())
        .args(action.cli_args())
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("run {} in {}", action.describe(), root.display()))?;
    let started = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if started.elapsed() > CLI_DEADLINE {
            bail!(
                "{} still running after {}s; outcome unknown",
                action.describe(),
                CLI_DEADLINE.as_secs()
            );
        }
        thread::sleep(Duration::from_millis(100));
    }
    let out = child.wait_with_output()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        bail!("{} failed: {}", action.describe(), last_line(&text));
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
/// pinned shared stacks such as a shared Postgres, which other worktrees depend on.
pub fn stop_others_targets<'a>(stacks: &'a [Stack], keep: &Path) -> Vec<&'a Stack> {
    stacks
        .iter()
        .filter(|s| s.reachable() && !s.pinned && s.key() != keep)
        .collect()
}

/// Tell the user something happened while they may be looking elsewhere: a macOS
/// notification locally, the terminal bell over SSH. `DEVDECK_NOTIFY=0` turns it off.
pub fn notify(text: &str) {
    if cfg!(test) || !crate::config::get().notify {
        return;
    }
    if cfg!(target_os = "macos") && std::env::var_os("SSH_CONNECTION").is_none() {
        let quoted = text.replace('\\', "\\\\").replace('"', "\\\"");
        let child = Command::new("osascript")
            .args([
                "-e",
                &format!("display notification \"{quoted}\" with title \"devdeck\""),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        // Reap it so it doesn't linger as a zombie.
        if let Ok(mut child) = child {
            thread::spawn(move || child.wait());
        }
    } else {
        use std::io::Write;
        let _ = std::io::stdout().write_all(b"\x07");
    }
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

/// Put text on the clipboard: pbcopy on the Mac itself, OSC 52 (the terminal's own
/// clipboard escape) over SSH or elsewhere.
pub fn copy(text: &str) {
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
    fn base64_matches_reference() {
        assert_eq!(
            base64(b"http://localhost:5000"),
            "aHR0cDovL2xvY2FsaG9zdDo1MDAw"
        );
        assert_eq!(base64(b"ab"), "YWI=");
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
}
