//! Exact targets for integrations that show a discovery snapshot before acting.

use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::actions::{self, Action, Target};
use crate::args::{ExactStackAction, StackOperation};
use crate::cli::{ExitStatus, report_settled};
use crate::discovery::{self, Stack};
use crate::launcher;
use crate::protocol::{ManagerSocket, Phase};

pub fn run(args: ExactStackAction) -> Result<()> {
    use StackOperation::*;

    let ExactStackAction {
        operation,
        root,
        runtime,
        pid,
        name,
    } = args;
    if !root.is_absolute() || runtime.as_deref().is_some_and(|p| !p.is_absolute()) {
        bail!("root and runtime must be absolute paths from devdeck ls");
    }
    if std::fs::canonicalize(&root).as_deref().ok() != Some(root.as_path()) {
        bail!("stack root changed or no longer exists: {}", root.display());
    }
    if matches!(operation, Start | Stop | Restart | Run) != name.is_some() {
        bail!("supply a name only for start, stop, restart or run");
    }
    let stacks = discovery::discover();
    let same_folder = |s: &&Stack| !s.orphan && canonical_root(s, &root);
    let chosen = stacks
        .iter()
        .filter(same_folder)
        .find(|s| match pid {
            Some(pid) => s.live && s.pid == Some(pid) && s.runtime == runtime,
            None => !s.live,
        })
        .context("stack or manager changed; refresh devdeck ls and choose again")?;

    let manager = match pid {
        Some(pid) => {
            if matches!(operation, Up) {
                bail!("stack is already running");
            }
            if chosen.unresponsive != matches!(operation, Terminate) {
                bail!(
                    "manager state changed; terminate requires a hung manager, other actions require an answering manager"
                );
            }
            Some((chosen.socket().context("stack has no socket")?, pid))
        }
        None if matches!(operation, Up | Tasks | Run) => None,
        None => bail!("this operation requires the manager's runtime and PID"),
    };
    let peer = manager
        .as_ref()
        .map(|(path, pid)| ManagerSocket { path, pid: *pid });

    match operation {
        Up => {
            if stacks.iter().filter(same_folder).any(|s| s.live) {
                bail!("stack is already running");
            }
            println!(
                "{}: {}",
                chosen.id(),
                actions::run(&Target::of(chosen), &Action::Up)?
            );
        }
        Tasks => {
            if let Some(peer) = peer {
                peer.verify()?;
            }
            launcher::list_on(chosen, false, false, false)?;
        }
        Run => {
            let name = name.as_deref().context("missing task name")?;
            // Do not let a task name be interpreted as an option by devenv.
            if name.is_empty() || name.starts_with('-') {
                bail!("invalid task name");
            }
            if let Some(peer) = peer {
                peer.verify()?;
            }
            launcher::run_on(chosen, name, false)?;
        }
        Down | Terminate => {
            let peer = peer.context("missing manager identity")?;
            peer.verify()?;
            // Native devenv stops the manager with SIGTERM. Do not call its folder-
            // based CLI here: it would resolve the manager again and can escalate to
            // SIGKILL. Reuse the dashboard's last-moment pidfile/executable check.
            let out = actions::run(&Target::of(chosen), &Action::Terminate(peer.pid))?;
            println!("{}: {out}", chosen.id());
        }
        Wait => {
            let processes = peer.context("missing manager identity")?.settle()?;
            if !report_settled(chosen, &processes, false)? {
                return Err(ExitStatus(1).into());
            }
        }
        Start | Stop | Restart | RestartAll => {
            let peer = peer.context("missing manager identity")?;
            let command = match operation {
                Start => "start",
                Stop => "stop",
                _ => "restart",
            };
            if let Some(name) = name {
                if !chosen.processes.iter().any(|p| p.name == name) {
                    bail!("no process named {name:?} in {}", chosen.id());
                }
                let out = peer.control(command, std::slice::from_ref(&name))?;
                println!("{}: {command} {name} {out}", chosen.id());
            } else {
                let mut tried = false;
                for process in &chosen.processes {
                    if process.phase == Phase::NotStarted {
                        continue;
                    }
                    tried = true;
                    peer.control(command, std::slice::from_ref(&process.name))?;
                    println!("{}: restarted {}", chosen.id(), process.name);
                }
                if !tried {
                    bail!("no previously started processes to restart");
                }
            }
        }
    }
    Ok(())
}

fn canonical_root(stack: &Stack, root: &Path) -> bool {
    stack.root == root || std::fs::canonicalize(&stack.root).as_deref().ok() == Some(root)
}
