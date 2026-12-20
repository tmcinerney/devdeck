//! Alerts: a process that gave up, or one that keeps restarting (a crash loop), noticed
//! while the dashboard or `devdeck watch` is running, and how to tell the user.
//!
//! A crash loop is `LOOP_RESTARTS` restarts within `LOOP_WINDOW`. Each process alerts
//! for a loop at most once per `LOOP_QUIET`, so a process that keeps crashing doesn't
//! flood the screen. Nothing alerts on first sight: a process already gave up when
//! devdeck started is shown, not announced.

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::protocol::{Phase, ProcessInfo};

pub const LOOP_RESTARTS: usize = 3;
pub const LOOP_WINDOW: Duration = Duration::from_secs(120);
pub const LOOP_QUIET: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    GaveUp,
    CrashLoop,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Alert {
    pub stack: String,
    pub process: String,
    pub kind: Kind,
    pub restarts: usize,
    pub text: String,
}

#[derive(Default)]
struct Seen {
    phase: Option<Phase>,
    restart_count: usize,
    /// When each recent restart was noticed.
    restarts: VecDeque<Instant>,
    looped_at: Option<Instant>,
}

#[derive(Default)]
pub struct Watcher {
    seen: HashMap<(PathBuf, String), Seen>,
}

impl Watcher {
    /// Compare a stack's processes with what was seen last time and return new alerts.
    pub fn observe(
        &mut self,
        stack: &str,
        key: &Path,
        procs: &[ProcessInfo],
        now: Instant,
    ) -> Vec<Alert> {
        let mut out = Vec::new();
        for p in procs {
            let first = !self.seen.contains_key(&(key.to_path_buf(), p.name.clone()));
            let seen = self
                .seen
                .entry((key.to_path_buf(), p.name.clone()))
                .or_default();
            if first {
                seen.phase = Some(p.phase);
                seen.restart_count = p.restart_count;
                continue;
            }
            // devenv resets the count when a process is restarted by hand or the stack
            // comes back; only increases are crashes.
            if p.restart_count > seen.restart_count {
                for _ in seen.restart_count..p.restart_count {
                    seen.restarts.push_back(now);
                }
            }
            seen.restart_count = p.restart_count;
            while seen
                .restarts
                .front()
                .is_some_and(|t| now.duration_since(*t) > LOOP_WINDOW)
            {
                seen.restarts.pop_front();
            }
            let quiet = seen
                .looped_at
                .is_none_or(|t| now.duration_since(t) >= LOOP_QUIET);
            if seen.restarts.len() >= LOOP_RESTARTS && quiet && p.phase != Phase::GaveUp {
                seen.looped_at = Some(now);
                out.push(Alert {
                    stack: stack.into(),
                    process: p.name.clone(),
                    kind: Kind::CrashLoop,
                    restarts: p.restart_count,
                    text: format!(
                        "{stack}: {} is crash-looping ({} restarts in {}s)",
                        p.name,
                        seen.restarts.len(),
                        LOOP_WINDOW.as_secs()
                    ),
                });
            }
            if p.phase == Phase::GaveUp && seen.phase != Some(Phase::GaveUp) {
                out.push(Alert {
                    stack: stack.into(),
                    process: p.name.clone(),
                    kind: Kind::GaveUp,
                    restarts: p.restart_count,
                    text: format!(
                        "{stack}: {} gave up after {} restarts",
                        p.name, p.restart_count
                    ),
                });
            }
            seen.phase = Some(p.phase);
        }
        out
    }
}

/// How a notification reaches the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// OSC 9: the terminal shows a desktop notification (iTerm2, Ghostty, WezTerm,
    /// Windows Terminal, kitty, foot). Works over SSH. Wrapped for tmux.
    Osc9,
    /// The OS: osascript on macOS, notify-send on Linux.
    System,
    /// The terminal bell.
    Bell,
}

/// `notify_via = "auto"`: the terminal's own notification where it is known to show
/// one (and over SSH, where the OS route can't reach the user's screen), otherwise
/// the OS's.
pub fn pick(setting: &str, env: &dyn Fn(&str) -> Option<String>) -> Via {
    match setting {
        "osc9" => return Via::Osc9,
        "system" => return Via::System,
        "bell" => return Via::Bell,
        _ => {}
    }
    let term = env("TERM_PROGRAM").unwrap_or_default().to_lowercase();
    let known = ["iterm.app", "ghostty", "wezterm"].contains(&term.as_str())
        || env("WT_SESSION").is_some()
        || env("KITTY_WINDOW_ID").is_some()
        || env("TERM").is_some_and(|t| t.contains("kitty") || t.contains("foot"));
    if known || env("SSH_CONNECTION").is_some() {
        Via::Osc9
    } else if cfg!(target_os = "macos")
        || env("DISPLAY").is_some()
        || env("WAYLAND_DISPLAY").is_some()
    {
        Via::System
    } else {
        Via::Bell
    }
}

/// The escape sequence for OSC 9, passed through tmux when inside it.
pub fn osc9(text: &str, tmux: bool) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    if tmux {
        format!("\x1bPtmux;\x1b\x1b]9;{clean}\x07\x1b\\")
    } else {
        format!("\x1b]9;{clean}\x07")
    }
}

/// Tell the user. `DEVDECK_NOTIFY=0` (`notify = false`) turns every route off.
pub fn notify(text: &str) {
    let cfg = crate::config::get();
    if cfg!(test) || !cfg.notify {
        return;
    }
    let env = |k: &str| std::env::var(k).ok();
    match pick(&cfg.notify_via, &env) {
        Via::Osc9 => {
            let mut out = std::io::stdout();
            let _ = out.write_all(osc9(text, env("TMUX").is_some()).as_bytes());
            let _ = out.flush();
        }
        Via::System => system(text),
        Via::Bell => {
            let _ = std::io::stdout().write_all(b"\x07");
        }
    }
}

fn system(text: &str) {
    let child = if cfg!(target_os = "macos") {
        let quoted = text.replace('\\', "\\\\").replace('"', "\\\"");
        Command::new("osascript")
            .args([
                "-e",
                &format!("display notification \"{quoted}\" with title \"devdeck\""),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    } else {
        Command::new("notify-send")
            .args(["devdeck", text])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    };
    match child {
        // Reap it so it doesn't linger as a zombie.
        Ok(mut c) => {
            std::thread::spawn(move || c.wait());
        }
        Err(_) => {
            let _ = std::io::stdout().write_all(b"\x07");
        }
    }
}

/// `devdeck watch`: print alerts from every running stack (or one) until interrupted;
/// with `notify`, also send each as a notification.
pub fn watch(stack: Option<&str>, notify_too: bool, json: bool) -> anyhow::Result<()> {
    let mut w = Watcher::default();
    if !json {
        eprintln!(
            "devdeck: watching for processes that give up or restart {LOOP_RESTARTS} times in {}s (Ctrl-C stops)",
            LOOP_WINDOW.as_secs()
        );
    }
    loop {
        let stacks = crate::discovery::discover();
        let chosen: Vec<&crate::discovery::Stack> = match stack {
            Some(q) => vec![crate::cli::find_stack(&stacks, q)?],
            None => stacks.iter().filter(|s| s.reachable()).collect(),
        };
        let now = Instant::now();
        for s in chosen {
            for a in w.observe(&s.id(), &s.key(), &s.processes, now) {
                if json {
                    println!("{}", serde_json::to_string(&a)?);
                } else {
                    println!("{}", a.text);
                }
                let _ = std::io::stdout().flush();
                if notify_too {
                    notify(&a.text);
                }
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str, phase: Phase, restarts: usize) -> ProcessInfo {
        ProcessInfo {
            name: name.into(),
            phase,
            restart_count: restarts,
            ports: vec![],
        }
    }

    #[test]
    fn three_restarts_in_two_minutes_is_a_loop_announced_once() {
        let mut w = Watcher::default();
        let key = Path::new("/k");
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        assert!(
            w.observe("shop", key, &[p("api", Phase::Ready, 0)], at(0))
                .is_empty()
        );
        assert!(
            w.observe("shop", key, &[p("api", Phase::Starting, 1)], at(10))
                .is_empty()
        );
        assert!(
            w.observe("shop", key, &[p("api", Phase::Starting, 2)], at(20))
                .is_empty()
        );
        let a = w.observe("shop", key, &[p("api", Phase::Starting, 3)], at(30));
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].kind, Kind::CrashLoop);
        assert_eq!(a[0].text, "shop: api is crash-looping (3 restarts in 120s)");
        // Still looping a minute later: quiet.
        assert!(
            w.observe("shop", key, &[p("api", Phase::Starting, 6)], at(90))
                .is_empty()
        );
        // Five minutes after the alert, still looping: again.
        let a = w.observe("shop", key, &[p("api", Phase::Starting, 12)], at(331));
        assert_eq!(a.len(), 1);
    }

    #[test]
    fn slow_restarts_are_not_a_loop() {
        let mut w = Watcher::default();
        let key = Path::new("/k");
        let t0 = Instant::now();
        for (i, s) in [0u64, 100, 200, 300, 400].iter().enumerate() {
            let a = w.observe(
                "shop",
                key,
                &[p("api", Phase::Ready, i)],
                t0 + Duration::from_secs(*s),
            );
            assert!(a.is_empty(), "restart {i} at {s}s");
        }
    }

    #[test]
    fn gave_up_alerts_on_the_change_not_on_first_sight() {
        let mut w = Watcher::default();
        let key = Path::new("/k");
        let now = Instant::now();
        let first = w.observe(
            "shop",
            key,
            &[p("old", Phase::GaveUp, 5), p("api", Phase::Ready, 0)],
            now,
        );
        assert!(first.is_empty(), "already gave up when devdeck started");
        let a = w.observe(
            "shop",
            key,
            &[p("old", Phase::GaveUp, 5), p("api", Phase::GaveUp, 2)],
            now,
        );
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].text, "shop: api gave up after 2 restarts");
        assert!(
            w.observe("shop", key, &[p("api", Phase::GaveUp, 2)], now)
                .is_empty(),
            "once"
        );
    }

    #[test]
    fn auto_picks_the_terminal_where_it_can_show_one() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert_eq!(
            pick("auto", &env(&[("TERM_PROGRAM", "ghostty")])),
            Via::Osc9
        );
        assert_eq!(
            pick("auto", &env(&[("SSH_CONNECTION", "1 2 3 4")])),
            Via::Osc9
        );
        assert_eq!(
            pick("bell", &env(&[("TERM_PROGRAM", "ghostty")])),
            Via::Bell
        );
        assert_eq!(
            pick("auto", &env(&[])),
            if cfg!(target_os = "macos") {
                Via::System
            } else {
                Via::Bell
            }
        );
        assert_eq!(osc9("a\nb", false), "\x1b]9;ab\x07");
        assert_eq!(osc9("x", true), "\x1bPtmux;\x1b\x1b]9;x\x07\x1b\\");
    }
}
