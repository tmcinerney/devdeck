//! The command line: clap definitions only. `main.rs` dispatches; the skill text and
//! completions are generated from these.

use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

use crate::completion::{RuntimeValue, StackScope};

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
    pub command: Option<Cmd>,
}

#[derive(Args)]
pub struct StackArg {
    /// Stack to act on: its id from `devdeck ls` (e.g. `shop-login/api`), its
    /// name, its folder, or a unique part of its id.
    #[arg(long, short = 's', add = RuntimeValue::Stack)]
    pub stack: Option<String>,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Open the interactive dashboard (the default).
    Ui,
    /// Open the dashboard over made-up stacks, to try devdeck without devenv. Keys that
    /// would act on a stack only say what they would do.
    Demo,
    /// List stacks: running ones, shared ones, and with --all every stopped one that
    /// could be started (folders devenv is allowed in, and other worktrees of running repos).
    Ls {
        /// Include startable stopped stacks; show disk use in text output.
        #[arg(long, short = 'a', visible_alias = "available")]
        all: bool,
        /// Only stacks in this group (config `groups`, matched by git remote owner).
        #[arg(long, short = 'g', value_name = "GROUP")]
        group: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
        /// Measure and include disk_bytes in JSON (requires --all and --json).
        #[arg(long, requires_all = ["all", "json"])]
        disk: bool,
    },
    /// Show disk use for running and stopped stacks, one row per worktree, largest first.
    ///
    /// Counts allocated bytes in local state, dependency and build directories.
    /// Skips symlinks, other mounted devices, the Nix store and external state.
    Du {
        /// Print JSON with exact disk_bytes.
        #[arg(long)]
        json: bool,
    },
    /// List processes with phase, restarts and ports, across running stacks.
    Ps {
        #[command(flatten)]
        stack: StackArg,
        /// Add CPU (percent of one core, over half a second) and memory for each process,
        /// counting everything it started, and a total per stack.
        #[arg(long, short = 'u')]
        usage: bool,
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
        #[arg(add = RuntimeValue::Process)]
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
        #[arg(required_unless_present = "all", add = RuntimeValue::Process)]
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
        #[arg(required_unless_present = "all", add = RuntimeValue::Process)]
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
        #[arg(required_unless_present = "all", add = RuntimeValue::Process)]
        processes: Vec<String>,
        /// Every process in the stack that has been started (never-started ones stay so).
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
    #[command(add = StackScope::RunningFolder)]
    Attach {
        /// Stack id, name, folder or unique part of its id. Omit to choose interactively.
        #[arg(add = RuntimeValue::Stack)]
        stack: Option<String>,
    },
    /// Start a stopped stack in the background (`devenv up -d` in its folder).
    #[command(add = StackScope::Startable)]
    Up {
        /// Stacks (ids, names, unique parts) or devenv folders; several start one by one.
        /// Omit to start the current folder's stack.
        #[arg(add = RuntimeValue::Stack)]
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
    /// main branch, its last commit, flags (merged, idle, uncommitted changes, in use) and stacks.
    Worktrees {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// List the tasks a stack's devenv.nix declares (`devenv tasks list`, cached until
    /// its devenv files change). Works on stopped stacks.
    #[command(add = StackScope::Folder)]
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
    #[command(add = StackScope::Folder)]
    Run {
        /// Task name, as `devdeck tasks` shows it (e.g. `app:build`).
        task: String,
        #[command(flatten)]
        stack: StackArg,
        /// Print the devenv command instead of running it.
        #[arg(long)]
        dry_run: bool,
    },
    /// Open a shell in a stack's environment (`devenv shell` in its folder, behind its
    /// group's launch prefix), or run one command in it: `devdeck shell -s api -- pytest`.
    #[command(add = StackScope::Folder)]
    Shell {
        #[command(flatten)]
        stack: StackArg,
        /// Print the devenv command instead of running it.
        #[arg(long)]
        dry_run: bool,
        /// A command to run in the environment instead of an interactive shell.
        #[arg(last = true)]
        cmd: Vec<String>,
    },
    /// Open a stack's folder in the editor (config `editor`, else $VISUAL or $EDITOR).
    #[command(add = StackScope::Folder)]
    Edit {
        #[command(flatten)]
        stack: StackArg,
    },
    /// Shut a stack down (`devenv processes down`): its processes and its manager.
    #[command(add = StackScope::RunningFolder)]
    Down {
        /// Stacks to shut down; omit for the current folder's stack.
        #[arg(add = RuntimeValue::Stack)]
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
        #[arg(add = RuntimeValue::Process)]
        process: String,
        /// Port name, as `devdeck ps` shows it (e.g. http); omit for the preferred one.
        name: Option<String>,
        #[command(flatten)]
        stack: StackArg,
        /// Print every port of the process as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Stream stack lifecycle and process health snapshots, including stopped stacks.
    ///
    /// Prints a snapshot as soon as discovery finishes, even if empty. Then prints a
    /// new complete snapshot when the list or status changes. Read-only; no disk scan
    /// or network health checks. Stops on Ctrl-C or when the output pipe closes.
    Stream {
        /// One JSON object per line: version (1), type (snapshot), stacks (as in ls --all --json).
        #[arg(long, required = true)]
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
    #[command(add = StackScope::Discovered)]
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
    /// Serve the Model Context Protocol on stdin/stdout, so an agent can list stacks and
    /// processes, read logs, start, stop and restart, wait until ready, run tasks and check
    /// ports without a shell. Register it with e.g. `claude mcp add devdeck -- devdeck mcp`.
    Mcp,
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
    /// zsh: write `_devdeck` into a folder on $fpath. bash: `eval "$(devdeck completions bash)"`.
    /// Bash, Zsh and Fish complete stack ids and process names at runtime. The Nix
    /// package installs all three scripts.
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
