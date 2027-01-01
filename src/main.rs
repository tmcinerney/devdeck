use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

use anyhow::Result;
use clap::{CommandFactory, Parser};

use devdeck::actions::{self, Action};
use devdeck::args::{Cli, Cmd};
use devdeck::{alerts, cli, config, jump, launcher, ports, skill, ui, worktrees};

fn main() -> ExitCode {
    quiet_on_closed_pipe();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => match e.downcast_ref::<cli::ExitStatus>() {
            Some(s) => ExitCode::from(s.0),
            // The reader of our output went away (`devdeck logs | head`): not an error.
            None if e.chain().any(|c| {
                c.downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::BrokenPipe)
            }) =>
            {
                ExitCode::from(141)
            }
            None => {
                eprintln!("devdeck: {e:#}");
                ExitCode::from(2)
            }
        },
    }
}

/// `devdeck config | head -1`: once the reader closes the pipe, `println!` panics.
/// Rust ignores SIGPIPE, and restoring it would also kill devdeck on a write to a
/// manager's socket that closed, so leave quietly instead, as a shell tool does.
fn quiet_on_closed_pipe() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info
            .payload()
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| info.payload().downcast_ref::<&str>().copied())
            .unwrap_or("");
        if msg.starts_with("failed printing to stdout") && msg.contains("Broken pipe") {
            std::process::exit(141); // 128 + SIGPIPE, what a shell reports
        }
        previous(info);
    }));
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Cmd::Ui) {
        Cmd::Ui => dashboard(),
        Cmd::Demo => ui::run_demo(),
        Cmd::Ls {
            all,
            group,
            json,
            disk,
        } => cli::ls(all, group.as_deref(), json, disk),
        Cmd::Du { json } => cli::du(json),
        Cmd::Ps { stack, usage, json } => cli::ps(stack.stack.as_deref(), json, usage),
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
        Cmd::Mcp => devdeck::mcp::serve(),
        Cmd::Shell {
            stack,
            dry_run,
            cmd,
        } => jump::shell_cmd(stack.stack.as_deref(), &cmd, dry_run),
        Cmd::Edit { stack } => jump::edit_cmd(stack.stack.as_deref()),
        Cmd::StackAction(args) => devdeck::stack_action::run(args),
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
            match install {
                Some(dir) => {
                    let path = skill::install(&dir, &skill::stub())?;
                    println!("wrote {} (it defers to `devdeck skill`)", path.display());
                }
                None => print!("{}", skill::render(&Cli::command())),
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
            ui::Exit::Attach(root) => actions::attach_and_return(&root)?,
            ui::Exit::Run(h) => {
                jump::hand_over(&h)?;
            }
        }
    }
}

fn finish(exit: ui::Exit) -> Result<()> {
    match exit {
        ui::Exit::Quit => Ok(()),
        ui::Exit::Attach(root) => attach(root),
        ui::Exit::Run(h) => jump::hand_over(&h).map(|_| ()),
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
