//! `devdeck skill`: instructions for AI agents, in the SKILL.md format agent harnesses
//! load. The command reference is generated from the same clap definitions that parse
//! the command line, so it changes whenever a command or flag does and can't go stale.
//! Only the short workflow section above it is written by hand.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use clap::{Arg, Command};

const FRONTMATTER: &str = r#"---
name: devdeck
description: See, search and control the devenv stacks (devenv up / process-compose style services such as Postgres, Redis, API servers and workers) running on this machine, and start stopped ones. Use when asked what's running, why a local service is down, to read or search its logs, to restart or stop processes, to start or shut down a project's or worktree's stack, or to wait until a stack is ready.
---
"#;

const INTRO: &str = r#"
# devdeck

`devdeck` talks to every running devenv stack over its process-manager socket. Use it
instead of `devenv up`, `devenv processes ...` or reading log files by hand. Prefer the
long flag names shown below in commands you write.

## How to work with it

1. **Find the stack.** `devdeck ls` lists running stacks; `devdeck ls --available` adds
   every stopped stack that can be started (each folder `devenv allow` was run in, with
   its saved profiles, and other worktrees of running repos). A stack's id is its worktree name plus its subfolder,
   such as `shop-login/api`; checkouts that would share an id get `:branch` added.
   `--stack` also accepts the name, the folder, or any unique part of the id (`--stack
   login`). If several match, the error lists them: pick one or ask the user.
2. **Look before acting.** `devdeck ps --json` shows every process with its phase,
   restarts and ports. Phases: `ready` (running), `starting`, `waiting` (on a
   dependency), `stopping`, `stopped`, `exited` (finished), `gave_up` (crashed and
   stopped retrying). `--usage` adds CPU and memory (`cpu_percent`, `memory_bytes`)
   per process and per stack, for "why is the laptop slow".
   The phase is the health signal. Old error lines in a log (Postgres logs everything,
   including past `FATAL` lines, to stderr) do not mean a `ready` process is broken.

   In the dashboard, select a stack and press `u` to show its service URLs from the
   optional `devdeck.targets.toml` (`[[targets]]` entries with `label` and `url`). Use
   `j`/`k` or click to select, `o` or click `open URL` to open (copies over SSH), and
   `Esc` to close. The file is literal data: no commands, variable expansion,
   credentials, query strings, fragments or probes. Don't put secrets in labels or paths.

3. **Read logs.** `devdeck logs PROCESS --tail 200`; `--grep REGEX --ignore-case
   --context 3` to search; no process name reads the whole stack. `--follow` streams.
   A `--grep` that matches nothing exits 1. The log has no timestamps of its own, so
   stdout comes before stderr in the backlog.
4. **Act.** `devdeck restart PROCESS` (or `--all` for every process in the stack),
   `stop`, `start`. `devdeck up STACK --wait` starts a stopped stack and waits until it
   settles; `devdeck down STACK` shuts one down completely. `devdeck wait --stack STACK`
   blocks until everything settles and exits 1 if anything gave up.
5. **Run a task.** `devdeck tasks --stack STACK` lists what its devenv.nix declares
   (builds, installers, seeds), stopped or not; `devdeck run TASK --stack STACK` runs
   one, streaming its output, and exits with its status. `--dry-run` on `run`, `up` and
   `down` prints the exact devenv command instead, for running it yourself.
   `devdeck shell --stack STACK -- CMD` runs one command in the stack's environment
   (its toolchain, behind its group's launch prefix), e.g. the repo's tests.
6. **Port trouble.** `devdeck ports --json` lists every running stack's ports and
   flags clashes (two processes on one port, or a stopped process whose port another
   stack or program holds); it exits 1 when there is one.
7. **Find worktrees.** `devdeck worktrees --json` lists every worktree of each repo with
   a stack: branch, commits ahead of and behind the main branch, last commit, whether
   it is merged, idle, has uncommitted changes or is in use by a process, and its stacks.
   `devdeck du --json` ranks worktrees with running or stopped stacks by `disk_bytes`
   in local state and dependency/build directories. `devdeck ls --all` and the dashboard's
   `B` view show the same total; press `r` to refresh the Worktrees view, including disk use.
   For stack rows in JSON, use `devdeck ls --all --json --disk`; without `--disk` JSON skips
   the disk scan. Symlinks and other filesystems mounted under the worktree aren't counted.
8. **Connect or watch.** `devdeck port PROCESS` prints its port; `devdeck events --json`
   streams phase changes until interrupted; `devdeck watch --json` prints only problems
   (a process that gave up or is crash-looping).

## Rules

- `down`, and `stop` on processes the user didn't name, stop services other work may
  depend on. Confirm with the user unless they asked for exactly that.
- A stack shown as `hung` is not answering its socket; don't act on it without asking.
- When the user keeps groups of stacks apart (`devdeck ls --json` shows each stack's
  `group`, such as work and personal), stay inside the group you were asked about.
- Add `--json` when you will parse output. Exit status 1 is an answer (no match, gave
  up, a clash); 2 is an error such as an unknown stack.
- `devdeck config` shows the settings in effect (config file and `DEVDECK_*` variables).
"#;

/// The whole skill document.
pub fn render(cmd: &Command) -> String {
    let mut out = format!("{FRONTMATTER}{INTRO}");
    out.push_str("\n## Command reference\n\n");
    out.push_str(
        "Generated from the command definitions; `devdeck COMMAND --help` says the same.\n",
    );
    for sub in cmd.get_subcommands().filter(|s| !s.is_hide_set()) {
        if matches!(sub.get_name(), "skill" | "completions") {
            continue;
        }
        let _ = write!(out, "\n### `devdeck {}`\n\n", usage(sub));
        let about = sub
            .get_long_about()
            .or(sub.get_about())
            .map(|s| s.to_string())
            .unwrap_or_default();
        let _ = writeln!(out, "{}", about.trim());
        let args: Vec<&Arg> = sub
            .get_arguments()
            .filter(|a| !a.is_hide_set() && a.get_id() != "help")
            .collect();
        if !args.is_empty() {
            out.push('\n');
            for a in args {
                let _ = writeln!(out, "- {}: {}", arg_name(a), help(a));
            }
        }
    }
    out
}

fn usage(sub: &Command) -> String {
    let mut parts = vec![sub.get_name().to_string()];
    for a in sub.get_arguments().filter(|a| a.is_positional()) {
        let name = a.get_id().as_str().to_uppercase();
        let many = a.get_num_args().is_some_and(|n| n.max_values() > 1);
        let dots = if many { "..." } else { "" };
        parts.push(if a.is_required_set() {
            format!("{name}{dots}")
        } else {
            format!("[{name}{dots}]")
        });
    }
    if sub
        .get_arguments()
        .any(|a| !a.is_positional() && a.get_id() != "help")
    {
        parts.push("[OPTIONS]".into());
    }
    parts.join(" ")
}

fn arg_name(a: &Arg) -> String {
    if a.is_positional() {
        return format!("`{}`", a.get_id().as_str().to_uppercase());
    }
    let takes_value = a.get_action().takes_values();
    let value = if takes_value {
        let v = a
            .get_value_names()
            .and_then(|v| v.first())
            .map(|v| v.to_string())
            .unwrap_or_else(|| a.get_id().as_str().to_uppercase());
        format!(" {v}")
    } else {
        String::new()
    };
    let long = a.get_long().map(|l| format!("--{l}{value}"));
    let short = a.get_short().map(|s| format!("-{s}"));
    match (long, short) {
        (Some(l), Some(s)) => format!("`{l}` (`{s}`)"),
        (Some(l), None) => format!("`{l}`"),
        (None, Some(s)) => format!("`{s}{value}`"),
        (None, None) => format!("`{}`", a.get_id()),
    }
}

fn help(a: &Arg) -> String {
    let text = a
        .get_long_help()
        .or(a.get_help())
        .map(|h| h.to_string())
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let defaults: Vec<String> = a
        .get_default_values()
        .iter()
        .map(|v| v.to_string_lossy().into_owned())
        .filter(|v| !v.is_empty() && v != "false")
        .collect();
    if defaults.is_empty() {
        text
    } else {
        let stop = if text.ends_with('.') { "" } else { "." };
        format!("{text}{stop} Default: {}.", defaults.join(", "))
    }
}

/// The installed file: the same trigger description, and a body that defers to
/// `devdeck skill`, so what an agent reads always matches the installed binary.
pub fn stub() -> String {
    format!(
        "{FRONTMATTER}\n# devdeck\n\nRun `devdeck skill` and follow what it prints: it is generated \
         from the installed devdeck, so it is always current. `devdeck --help` and \
         `devdeck COMMAND --help` give the same reference.\n"
    )
}

/// Write `DIR/devdeck/SKILL.md`, replacing an earlier copy that devdeck wrote.
pub fn install(dir: &Path, text: &str) -> Result<PathBuf> {
    let target = dir.join("devdeck").join("SKILL.md");
    if let Ok(existing) = std::fs::read_to_string(&target)
        && !existing.starts_with("---\nname: devdeck\n")
    {
        bail!("{} exists and wasn't written by devdeck", target.display());
    }
    std::fs::create_dir_all(target.parent().expect("has a parent"))?;
    std::fs::write(&target, text)?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    /// The hand-written intro can't drift from the CLI: every `--flag` it names exists.
    #[test]
    fn intro_only_names_real_flags() {
        let cmd = crate::args::Cli::command();
        let mut known = std::collections::HashSet::new();
        for sub in cmd.get_subcommands() {
            for a in sub.get_arguments() {
                if let Some(l) = a.get_long() {
                    known.insert(l.to_string());
                }
                for alias in a.get_all_aliases().unwrap_or_default() {
                    known.insert(alias.to_string());
                }
            }
        }
        let re = regex::Regex::new(r"--([a-z][a-z-]*)").unwrap();
        for m in re.captures_iter(INTRO) {
            assert!(
                known.contains(&m[1]),
                "skill intro names --{} which no command has",
                &m[1]
            );
        }
    }

    use super::*;

    #[test]
    fn every_visible_command_and_flag_is_documented() {
        let cmd = crate::args::Cli::command();
        let doc = render(&cmd);
        for sub in cmd.get_subcommands().filter(|s| !s.is_hide_set()) {
            if matches!(sub.get_name(), "skill" | "completions") {
                continue;
            }
            assert!(
                doc.contains(&format!("### `devdeck {}", sub.get_name())),
                "{} missing",
                sub.get_name()
            );
            for a in sub.get_arguments().filter(|a| !a.is_hide_set()) {
                if let Some(l) = a.get_long().filter(|l| *l != "help") {
                    assert!(doc.contains(&format!("--{l}")), "--{l} missing");
                }
                assert!(
                    a.get_id() == "help" || a.get_help().is_some(),
                    "{} {} has no help text",
                    sub.get_name(),
                    a.get_id()
                );
            }
        }
        assert!(doc.contains("`--stack STACK` (`-s`)"));
        assert!(doc.contains("`--all` (`-a`)"));
    }

    #[test]
    fn install_refuses_someone_elses_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = install(dir.path(), "---\nname: devdeck\nx").unwrap();
        assert!(p.ends_with("devdeck/SKILL.md"));
        install(dir.path(), "---\nname: devdeck\ny").unwrap();
        std::fs::write(&p, "mine").unwrap();
        assert!(install(dir.path(), "---\nname: devdeck\nz").is_err());
    }
}
