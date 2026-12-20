mod actions;
mod alerts;
mod backlog;
mod cli;
mod config;
mod demo;
mod discovery;
mod groups;
mod health;
mod launcher;
mod loglevel;
mod ports;
mod protocol;
mod skill;
mod theme;
mod trust;
mod ui;
mod worktrees;

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Result;
use clap::{Args, CommandFactory, Parser, Subcommand};

use actions::Action;

/// See and control every running devenv stack on this machine.
///
/// With no command, opens the dashboard. Process commands find the stack from --stack,
/// the current folder, or the only running stack with that process.
///
/// AI agents: run `devdeck skill` for full usage instructions.
#[derive(Parser)]
#[command(version, about, long_about)]
pub struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Args)]
struct StackArg {
    /// Stack to act on: its id from `devdeck ls` (e.g. `shop-login/api`), its
    /// name, its folder, or a unique part of its id.
    #[arg(long, short = 's')]
    stack: Option<String>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Open the interactive dashboard (the default).
    Ui,
    /// List stacks: running ones, shared ones, and with --all every stopped one that
    /// could be started (folders devenv is allowed in, and other worktrees of running repos).
    Ls {
        /// Also list stopped stacks that could be started.
        #[arg(long, short = 'a', visible_alias = "available")]
        all: bool,
        /// Only stacks in this group (config `groups`, matched by git remote owner).
        #[arg(long, short = 'g', value_name = "GROUP")]
        group: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// List processes with phase, restarts and ports, across running stacks.
    Ps {
        #[command(flatten)]
        stack: StackArg,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print recent output of one or more processes, filter it, and follow it with -f.
    ///
    /// With no process, reads every process in the stack and prefixes each line with its
    /// process. Both streams print to stdout. With --grep, exits 1 when nothing matched.
    Logs {
        /// Process names, as `devdeck ps` shows them; omit for every process in the stack.
        processes: Vec<String>,
        #[command(flatten)]
        stack: StackArg,
        /// Lines to show per process, from the end (stdout and stderr together).
        #[arg(long, short = 'n', default_value_t = 100)]
        tail: usize,
        /// Keep printing new lines until interrupted.
        #[arg(long, short = 'f')]
        follow: bool,
        /// Only lines matching this regular expression (colour codes are ignored).
        #[arg(long, short = 'g', value_name = "REGEX")]
        grep: Option<String>,
        /// Match --grep without regard to case.
        #[arg(long, short = 'i', requires = "grep")]
        ignore_case: bool,
        /// Show the lines that don't match --grep.
        #[arg(long, short = 'v', requires = "grep")]
        invert: bool,
        /// Lines of context around each match.
        #[arg(long, short = 'C', default_value_t = 0, requires = "grep")]
        context: usize,
        /// Only stdout.
        #[arg(long, conflicts_with = "stderr")]
        stdout: bool,
        /// Only stderr.
        #[arg(long)]
        stderr: bool,
        /// One JSON object per line: stack, process, stream, line.
        #[arg(long)]
        json: bool,
    },
    /// Start processes that are stopped (dependencies start first).
    Start {
        /// Process names, as `devdeck ps` shows them.
        #[arg(required_unless_present = "all")]
        processes: Vec<String>,
        /// Every process in the stack.
        #[arg(long, short = 'a', conflicts_with = "processes")]
        all: bool,
        #[command(flatten)]
        stack: StackArg,
    },
    /// Stop processes; the stack's manager keeps running.
    Stop {
        /// Process names, as `devdeck ps` shows them.
        #[arg(required_unless_present = "all")]
        processes: Vec<String>,
        /// Every process in the stack.
        #[arg(long, short = 'a', conflicts_with = "processes")]
        all: bool,
        #[command(flatten)]
        stack: StackArg,
    },
    /// Restart processes.
    Restart {
        /// Process names, as `devdeck ps` shows them.
        #[arg(required_unless_present = "all")]
        processes: Vec<String>,
        /// Every process in the stack.
        #[arg(long, short = 'a', conflicts_with = "processes")]
        all: bool,
        #[command(flatten)]
        stack: StackArg,
    },
    /// Wait until every process in a stack settles; exit 1 if any gave up.
    Wait {
        #[command(flatten)]
        stack: StackArg,
        /// Give up waiting after this many seconds.
        #[arg(long, default_value_t = 120)]
        timeout: u64,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Hand the terminal to `devenv processes attach` for a stack; with no stack, choose one.
    Attach {
        /// Stack id, name, folder or unique part of its id. Omit to choose interactively.
        stack: Option<String>,
    },
    /// Start a stopped stack in the background (`devenv up -d` in its folder).
    Up {
        /// Stacks (ids, names, unique parts) or devenv folders; several start one by one.
        /// Omit to start the current folder's stack.
        stacks: Vec<String>,
        #[command(flatten)]
        stack: StackArg,
        /// Then block until every process settles, as `devdeck wait` does; exit 1 if
        /// any gave up.
        #[arg(long)]
        wait: bool,
        /// Seconds --wait waits for each stack.
        #[arg(long, default_value_t = 120, requires = "wait")]
        timeout: u64,
        /// Print the devenv command for each stack instead of running it.
        #[arg(long, conflicts_with = "wait")]
        dry_run: bool,
    },
    /// List the ports of every running stack's processes, sorted by port, with clashes:
    /// two processes on one port, or a stopped process whose port is taken. Exits 1 if
    /// there is any.
    Ports {
        /// Also list ports of processes that aren't running and have no problem.
        #[arg(long, short = 'a')]
        all: bool,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// List every worktree of each repo that has a stack: its branch against the repo's
    /// main branch, its last commit, flags (merged, idle, uncommitted changes) and stacks.
    Worktrees {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// List the tasks a stack's devenv.nix declares (`devenv tasks list`, cached until
    /// its devenv files change). Works on stopped stacks.
    Tasks {
        #[command(flatten)]
        stack: StackArg,
        /// Also list devenv's own tasks and the processes.
        #[arg(long, short = 'a')]
        all: bool,
        /// Ask devenv again instead of using the cached list.
        #[arg(long)]
        refresh: bool,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Run a task (`devenv tasks run TASK` in the stack's folder); its output prints as
    /// it comes and the exit status is the task's.
    Run {
        /// Task name, as `devdeck tasks` shows it (e.g. `app:build`).
        task: String,
        #[command(flatten)]
        stack: StackArg,
        /// Print the devenv command instead of running it.
        #[arg(long)]
        dry_run: bool,
    },
    /// Shut a stack down (`devenv processes down`): its processes and its manager.
    Down {
        /// Stacks to shut down; omit for the current folder's stack.
        stacks: Vec<String>,
        #[command(flatten)]
        stack: StackArg,
        /// Print the devenv command for each stack instead of running it.
        #[arg(long)]
        dry_run: bool,
    },
    /// Print a process's port: the one named, or the preferred one (http, https, ui, web).
    Port {
        /// Process name, as `devdeck ps` shows it.
        process: String,
        /// Port name, as `devdeck ps` shows it (e.g. http); omit for the preferred one.
        name: Option<String>,
        #[command(flatten)]
        stack: StackArg,
        /// Print every port of the process as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Stream phase changes (e.g. server starting -> ready, worker -> gave_up) until
    /// interrupted, from one stack or every running one.
    Events {
        #[command(flatten)]
        stack: StackArg,
        /// One JSON object per change: time, stack, process, phase, previous, restart_count.
        #[arg(long)]
        json: bool,
    },
    /// Print a line whenever a process gives up or crash-loops (restarts 3 times in two
    /// minutes), in every running stack or one, until interrupted.
    Watch {
        #[command(flatten)]
        stack: StackArg,
        /// Also send each as a notification (see the `notify_via` setting).
        #[arg(long)]
        notify: bool,
        /// One JSON object per alert: stack, process, kind (gave_up, crash_loop), restarts, text.
        #[arg(long)]
        json: bool,
    },
    /// Show the settings in effect and where each came from.
    Config {
        /// Write a commented config file with every setting, if none exists.
        #[arg(long)]
        init: bool,
        /// Print the path of the config file and nothing else.
        #[arg(long, conflicts_with = "init")]
        path: bool,
        /// Check the config file (or FILE) and exit 1 if it has errors.
        #[arg(long, value_name = "FILE", num_args = 0..=1, conflicts_with_all = ["init", "path"])]
        check: Option<Option<PathBuf>>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print a shell completion script, generated from these commands.
    ///
    /// fish: `devdeck completions fish > ~/.config/fish/completions/devdeck.fish`.
    /// zsh: write `_devdeck` into a folder on $fpath. bash: `source <(devdeck completions bash)`.
    /// The Nix package installs all three.
    Completions {
        /// The shell to generate for.
        shell: clap_complete::Shell,
    },
    /// Print usage instructions for AI agents (a SKILL.md), generated from these commands.
    Skill {
        /// Write a small DIR/devdeck/SKILL.md that tells agents to run `devdeck skill`,
        /// so it never goes stale. DIR is where your agent loads skills, e.g. ~/.claude/skills.
        #[arg(long, value_name = "DIR")]
        install: Option<PathBuf>,
    },
    /// Render one dashboard frame as text, for layout checks. Reads only.
    #[command(hide = true)]
    Snapshot {
        /// Size as WIDTHxHEIGHT.
        size: String,
        /// Navigation keys to press first.
        #[arg(long, default_value = "")]
        keys: String,
        /// Render the stack chooser instead of the dashboard.
        #[arg(long)]
        picker: bool,
        /// Use made-up stacks and logs instead of this machine's (for docs).
        #[arg(long)]
        demo: bool,
        /// Print HTML with colours instead of plain text.
        #[arg(long)]
        html: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Cmd::Ui) {
        Cmd::Ui => dashboard(),
        Cmd::Ls { all, group, json } => cli::ls(all, group.as_deref(), json),
        Cmd::Ps { stack, json } => cli::ps(stack.stack.as_deref(), json),
        Cmd::Logs {
            processes,
            stack,
            tail,
            follow,
            grep,
            ignore_case,
            invert,
            context,
            stdout,
            stderr,
            json,
        } => {
            let streams = match (stdout, stderr) {
                (true, _) => cli::Streams::Stdout,
                (_, true) => cli::Streams::Stderr,
                _ => cli::Streams::Both,
            };
            cli::logs(
                stack.stack.as_deref(),
                cli::LogQuery {
                    processes,
                    tail,
                    follow,
                    streams,
                    grep,
                    ignore_case,
                    invert,
                    context,
                    json,
                },
            )
        }
        Cmd::Start {
            processes,
            all,
            stack,
        } => cli::control(stack.stack.as_deref(), Action::Start, &processes, all),
        Cmd::Stop {
            processes,
            all,
            stack,
        } => cli::control(stack.stack.as_deref(), Action::Stop, &processes, all),
        Cmd::Restart {
            processes,
            all,
            stack,
        } => cli::control(stack.stack.as_deref(), Action::Restart, &processes, all),
        Cmd::Wait {
            stack,
            timeout,
            json,
        } => cli::wait(stack.stack.as_deref(), timeout, json),
        Cmd::Attach { stack: Some(s) } => attach(cli::attach_root(&s)?),
        Cmd::Attach { stack: None } => finish(ui::run(ui::Mode::Picker)?),
        Cmd::Up {
            stacks,
            stack,
            dry_run: true,
            ..
        } => launcher::dry_run(stacks, stack.stack, &["up", "-d"]),
        Cmd::Up {
            stacks,
            stack,
            wait,
            timeout,
            ..
        } => cli::lifecycle_many(stacks, stack.stack, Action::Up, wait.then_some(timeout)),
        Cmd::Worktrees { json } => worktrees::list_cmd(json),
        Cmd::Ports { all, json } => ports::list_cmd(json, all),
        Cmd::Tasks {
            stack,
            all,
            refresh,
            json,
        } => launcher::list_cmd(stack.stack.as_deref(), all, refresh, json),
        Cmd::Run {
            task,
            stack,
            dry_run,
        } => launcher::run_cmd(stack.stack.as_deref(), &task, dry_run),
        Cmd::Down {
            stacks,
            stack,
            dry_run: true,
        } => launcher::dry_run(stacks, stack.stack, &["processes", "down"]),
        Cmd::Down { stacks, stack, .. } => {
            cli::lifecycle_many(stacks, stack.stack, Action::Down, None)
        }
        Cmd::Port {
            process,
            name,
            stack,
            json,
        } => cli::port(stack.stack.as_deref(), &process, name.as_deref(), json),
        Cmd::Watch {
            stack,
            notify,
            json,
        } => alerts::watch(stack.stack.as_deref(), notify, json),
        Cmd::Events { stack, json } => cli::events(stack.stack.as_deref(), json),
        Cmd::Completions { shell } => {
            clap_complete::generate(
                shell,
                &mut Cli::command(),
                "devdeck",
                &mut std::io::stdout(),
            );
            Ok(())
        }
        Cmd::Config { init: true, .. } => config::init(),
        Cmd::Config {
            check: Some(file), ..
        } => config::check(file.as_deref()),
        Cmd::Config { path: true, .. } => {
            println!("{}", config::path().display());
            Ok(())
        }
        Cmd::Config { json, .. } => config::show(json),
        Cmd::Skill { install } => {
            let text = skill::render(&Cli::command());
            match install {
                Some(dir) => {
                    let path = skill::install(&dir, &skill::stub())?;
                    println!("wrote {} (it defers to `devdeck skill`)", path.display());
                }
                None => print!("{text}"),
            }
            Ok(())
        }
        Cmd::Snapshot {
            size,
            keys,
            picker,
            demo,
            html,
        } => {
            let (w, h) = size
                .split_once('x')
                .ok_or_else(|| anyhow::anyhow!("use WIDTHxHEIGHT"))?;
            let mode = if picker {
                ui::Mode::Picker
            } else {
                ui::Mode::Dashboard
            };
            print!(
                "{}",
                ui::snapshot(mode, w.parse()?, h.parse()?, &keys, demo, html)?
            );
            Ok(())
        }
    }
}

/// The dashboard. `a` lends the terminal to devenv's attach view; leaving it (Ctrl-C,
/// which only detaches; q does nothing there) comes back here.
fn dashboard() -> Result<()> {
    loop {
        match ui::run(ui::Mode::Dashboard)? {
            ui::Exit::Quit => return Ok(()),
            ui::Exit::Attach(root) => attach_and_return(&root)?,
        }
    }
}

/// Run devenv's per-stack view as a child and wait for it, on a cleared screen that
/// starts with how to get back.
pub(crate) fn attach_and_return(root: &Path) -> Result<()> {
    eprintln!(
        "\x1b[2J\x1b[H── devdeck: attached to {}. Ctrl-C returns to devdeck; processes keep running ──",
        root.display()
    );
    // Ctrl-C reaches the whole foreground process group. Ignore it here so only the
    // child leaves; the child gets the default handler back before exec.
    // SAFETY: signal() is async-signal-safe, and pre_exec runs only that.
    let previous = unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
    let status = unsafe {
        Command::new(actions::devenv_bin())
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

fn finish(exit: ui::Exit) -> Result<()> {
    match exit {
        ui::Exit::Quit => Ok(()),
        ui::Exit::Attach(root) => attach(root),
    }
}

/// Hand the terminal to devenv's own per-stack view. Replaces this process.
fn attach(root: PathBuf) -> Result<()> {
    eprintln!(
        "devdeck: attaching to {} (Ctrl-C detaches; processes keep running)",
        root.display()
    );
    let err = Command::new(actions::devenv_bin())
        .args(["processes", "attach"])
        .current_dir(&root)
        .exec();
    Err(err.into())
}
