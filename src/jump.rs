//! Jump from a stack to where its work happens: a shell in its environment
//! (`devenv shell`, `!`, `devdeck shell`) and its folder in an editor (`i`, `devdeck
//! edit`). Opening a process's URL in the browser is `o` (see `actions::open_url`).

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use anyhow::{Context, Result};

use crate::discovery::Stack;

/// A command that borrows the terminal and gives it back when it ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handover {
    pub root: PathBuf,
    pub argv: Vec<String>,
    /// Printed above it, e.g. "devenv shell in shop-login/api".
    pub what: String,
    /// How to leave it, e.g. "exit".
    pub leave: String,
}

/// `devenv shell` in the stack's folder, behind its group's launch prefix, running `cmd`
/// when one is given. devenv applies a saved `--from` and profiles on its own.
pub fn shell(s: &Stack, cmd: &[String]) -> Handover {
    let mut args = vec!["shell".to_string()];
    if !cmd.is_empty() {
        args.push("--".into());
        args.extend(cmd.iter().cloned());
    }
    Handover {
        root: s.root.clone(),
        argv: crate::actions::with_prefix(&crate::groups::launch_prefix(s), args),
        what: format!("devenv shell in {}", s.id()),
        leave: "exit (or Ctrl-D)".into(),
    }
}

/// Where `i` opens a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Editor {
    /// The configured `editor` (a GUI app such as `code` or `zed`), started on its own.
    Detached(String),
    /// $VISUAL or $EDITOR, which takes the terminal until it quits.
    InTerminal(String),
}

pub fn editor(configured: &str, env: impl Fn(&str) -> Option<String>) -> Editor {
    if !configured.trim().is_empty() {
        return Editor::Detached(configured.trim().to_string());
    }
    let from_env = ["VISUAL", "EDITOR"]
        .into_iter()
        .find_map(|k| env(k).filter(|v| !v.trim().is_empty()));
    Editor::InTerminal(from_env.unwrap_or_else(|| "vi".into()))
}

/// The editor command with the folder as its last argument. The command may carry
/// arguments of its own ("code --new-window"), so it runs through sh.
pub fn editor_argv(cmd: &str, path: &Path) -> Vec<String> {
    vec![
        "sh".into(),
        "-c".into(),
        format!("{cmd} \"$1\""),
        "sh".into(),
        path.to_string_lossy().into_owned(),
    ]
}

/// What `i` or `devdeck edit` does for a stack.
pub enum Edit {
    Started(String),
    Handover(Handover),
}

pub fn edit(s: &Stack) -> Edit {
    let configured = crate::config::get().editor.clone();
    match editor(&configured, |k| std::env::var(k).ok()) {
        Editor::Detached(cmd) => Edit::Started(cmd),
        Editor::InTerminal(cmd) => Edit::Handover(Handover {
            root: s.root.clone(),
            argv: editor_argv(&cmd, &s.root),
            what: format!("{cmd} in {}", s.id()),
            leave: "quit the editor".into(),
        }),
    }
}

/// Start a GUI editor on the folder without waiting for it or giving it the terminal.
pub fn start_detached(cmd: &str, root: &Path) -> Result<()> {
    let argv = editor_argv(cmd, root);
    Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .with_context(|| format!("run {cmd}"))?;
    Ok(())
}

/// Run a handover in this terminal and wait for it. Ctrl-C goes to the child only:
/// devdeck ignores it meanwhile, and the child gets the default handler back.
pub fn hand_over(h: &Handover) -> Result<ExitStatus> {
    eprintln!(
        "\x1b[2J\x1b[H── devdeck: {}. {} returns to devdeck; processes keep running ──",
        h.what, h.leave
    );
    // SAFETY: signal() is async-signal-safe, and pre_exec runs only that.
    let previous = unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
    let status = unsafe {
        Command::new(&h.argv[0])
            .args(&h.argv[1..])
            .current_dir(&h.root)
            .pre_exec(|| {
                libc::signal(libc::SIGINT, libc::SIG_DFL);
                Ok(())
            })
            .status()
    };
    unsafe { libc::signal(libc::SIGINT, previous) };
    status.map_err(|e| crate::actions::spawn_error(e, h.argv[0].as_ref()))
}

/// `devdeck shell [-s STACK] [-- CMD...]`: replaces this process, so the exit code is
/// the command's.
pub fn shell_cmd(stack: Option<&str>, cmd: &[String], dry_run: bool) -> Result<()> {
    let s = crate::launcher::folder(stack)?;
    let h = shell(&s, cmd);
    if dry_run {
        println!("{}", crate::launcher::shell_line(&h.root, &h.argv));
        return Ok(());
    }
    let err = Command::new(&h.argv[0])
        .args(&h.argv[1..])
        .current_dir(&h.root)
        .exec();
    Err(err).with_context(|| format!("run {}", h.argv[0]))
}

/// `devdeck edit [-s STACK]`: open the stack's folder in the editor.
pub fn edit_cmd(stack: Option<&str>) -> Result<()> {
    let s = crate::launcher::folder(stack)?;
    match edit(&s) {
        Edit::Started(cmd) => {
            start_detached(&cmd, &s.root)?;
            eprintln!("devdeck: opened {} in {cmd}", s.root.display());
            Ok(())
        }
        Edit::Handover(h) => {
            let err = Command::new(&h.argv[0])
                .args(&h.argv[1..])
                .current_dir(&h.root)
                .exec();
            Err(err).with_context(|| format!("run {}", h.argv[0]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configured_editor_starts_on_its_own() {
        let env = |_: &str| Some("nvim".to_string());
        assert_eq!(editor(" zed ", env), Editor::Detached("zed".into()));
    }

    #[test]
    fn otherwise_visual_then_editor_then_vi_in_the_terminal() {
        let both = |k: &str| Some(if k == "VISUAL" { "hx" } else { "nano" }.to_string());
        assert_eq!(editor("", both), Editor::InTerminal("hx".into()));
        let editor_only = |k: &str| (k == "EDITOR").then(|| "nano".to_string());
        assert_eq!(editor("", editor_only), Editor::InTerminal("nano".into()));
        let blank = |_: &str| Some("  ".to_string());
        assert_eq!(editor("", blank), Editor::InTerminal("vi".into()));
    }

    #[test]
    fn the_editor_command_keeps_its_arguments_and_gets_the_folder_last() {
        let argv = editor_argv("code --new-window", Path::new("/src/my shop"));
        assert_eq!(argv[2], "code --new-window \"$1\"");
        assert_eq!(argv[4], "/src/my shop");
    }

    #[test]
    fn shell_runs_devenv_shell_with_the_command_after_a_separator() {
        let s = Stack {
            root: "/src/shop".into(),
            ..Default::default()
        };
        let h = shell(&s, &[]);
        assert_eq!(h.argv[1..], ["shell"]);
        let h = shell(&s, &["pytest".into(), "-x".into()]);
        assert_eq!(h.argv[1..], ["shell", "--", "pytest", "-x"]);
        assert_eq!(h.root, PathBuf::from("/src/shop"));
    }
}
