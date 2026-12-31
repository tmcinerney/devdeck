//! Shell adapters and the runtime values attached to clap arguments.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::sync::Arc;

use clap::{CommandFactory, builder::ArgExt};
use clap_complete::Shell;
use clap_complete::engine::{
    ArgValueCompleter, CompletionCandidate, PathCompleter, ValueCompleter, complete as candidates,
};
use clap_complete::env::{EnvCompleter, Fish, Zsh};

use crate::{args::Cli, cli, discovery};

const REQUEST: &str = "DEVDECK_COMPLETE";

#[derive(Clone, Copy, Debug)]
pub(crate) enum RuntimeValue {
    Stack,
    StackOrFolder,
    Process,
}

impl ArgExt for RuntimeValue {}

pub fn generate(shell: Shell) -> io::Result<()> {
    let mut out = io::stdout().lock();
    match shell {
        Shell::Bash => out.write_all(include_bytes!("completion.bash")),
        Shell::Fish => Fish.write_registration(REQUEST, "devdeck", "devdeck", "devdeck", &mut out),
        Shell::Zsh => {
            let mut script = Vec::new();
            Zsh.write_registration(REQUEST, "devdeck", "devdeck", "devdeck", &mut script)?;
            // Zsh's completion words retain their quotes; clap needs ordinary argv.
            let script = String::from_utf8(script).map_err(io::Error::other)?;
            out.write_all(
                script
                    .replace(r#""${words[@]}""#, r#""${(@Q)words}""#)
                    .as_bytes(),
            )?;
            // compinit autoloads _devdeck on the first Tab. Sourcing the same file
            // instead (e.g. in .zshrc) only registers the completer.
            writeln!(
                out,
                "if [[ ${{funcstack[1]}} == _devdeck ]]; then _clap_dynamic_completer_devdeck \"$@\"; fi"
            )
        }
        // Preserve the static scripts for the other shells accepted by this command.
        _ => {
            clap_complete::generate(shell, &mut Cli::command(), "devdeck", &mut out);
            Ok(())
        }
    }
}

/// Handle a shell callback before normal parsing or any command dispatch. Missing or
/// malformed completion inputs are silent; they must not open the dashboard.
pub fn complete() -> bool {
    let request = std::env::var(REQUEST).unwrap_or_default();
    if !matches!(request.as_str(), "bash" | "fish" | "zsh") {
        return false;
    }
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new("--")) {
        return true;
    }
    let mut out = io::stdout().lock();
    if request == "bash" {
        if let (Some(line), Some(current), Some(point)) =
            (args.next(), args.next(), index("COMP_POINT"))
        {
            let _ = bash(line.as_bytes(), current.as_bytes(), point, &mut out);
        }
        return true;
    }

    let words: Vec<_> = args.collect();
    let (shell, cursor): (&dyn EnvCompleter, _) = if request == "fish" {
        (&Fish, words.len().checked_sub(1))
    } else {
        (&Zsh, index("_CLAP_COMPLETE_INDEX"))
    };
    if let Some(cursor) =
        cursor.filter(|&i| i > 0 && (i < words.len() || (request == "zsh" && i == words.len())))
    {
        let mut cmd = command(&words, cursor);
        let cwd = std::env::current_dir().ok();
        let _ = shell.write_complete(&mut cmd, words, cwd.as_deref(), &mut out);
    }
    true
}

fn index(var: &str) -> Option<usize> {
    std::env::var(var).ok()?.parse().ok()
}

fn bash(line: &[u8], current: &[u8], point: usize, out: &mut dyn Write) -> io::Result<()> {
    let Some(prefix) = line.get(..point) else {
        return Ok(());
    };
    // Bash's COMP_WORDS can split --stack=foo and foo:branch. Tokenize the line
    // without evaluating it. A marker makes an empty word at the cursor explicit.
    let mut marked = prefix.to_vec();
    marked.push(b'x');
    let Some(mut words) = shell_words(marked) else {
        return Ok(());
    };
    let Some(cursor) = words.len().checked_sub(1).filter(|&i| i > 0) else {
        return Ok(());
    };
    let word = &mut words[cursor];
    word.pop();
    let current = shell_words(current.to_vec())
        .and_then(|mut w| w.pop())
        .unwrap_or_default();
    let leading = word
        .strip_suffix(current.as_slice())
        .unwrap_or_default()
        .to_vec();
    let gap = word.is_empty() && line.get(point).is_some_and(u8::is_ascii_whitespace);
    if point < line.len()
        && let Some(full) = shell_words(line.to_vec())
    {
        words.extend(full.into_iter().skip(cursor + usize::from(!gap)));
    }
    let words: Vec<_> = words.into_iter().map(OsString::from_vec).collect();
    let mut cmd = command(&words, cursor);
    let cwd = std::env::current_dir().ok();
    for candidate in candidates(&mut cmd, words, cursor, cwd.as_deref())? {
        // Readline only replaces the part after its last word break.
        if let Some(suffix) = candidate
            .get_value()
            .as_bytes()
            .strip_prefix(leading.as_slice())
        {
            out.write_all(suffix)?;
            out.write_all(b"\n")?;
        }
    }
    Ok(())
}

fn shell_words(mut text: Vec<u8>) -> Option<Vec<Vec<u8>>> {
    // Let Tab work inside an as-yet unclosed quote.
    shlex::bytes::split(&text).or_else(|| {
        text.push(b'\'');
        shlex::bytes::split(&text).or_else(|| {
            *text.last_mut().unwrap() = b'"';
            shlex::bytes::split(&text)
        })
    })
}

fn command(words: &[OsString], cursor: usize) -> clap::Command {
    let cmd = Cli::command();
    let context = Arc::new((words.to_vec(), cursor));
    cmd.mut_subcommands(|sub| {
        sub.mut_args(|arg| {
            let Some(&kind) = arg.get::<RuntimeValue>() else {
                return arg;
            };
            let context = Arc::clone(&context);
            arg.add(ArgValueCompleter::new(move |prefix: &OsStr| {
                let Some(prefix) = prefix.to_str().filter(|s| !s.starts_with('-')) else {
                    return Vec::new();
                };
                match kind {
                    RuntimeValue::Process => processes(&context.0, context.1, prefix),
                    RuntimeValue::StackOrFolder if prefix.starts_with(['.', '/']) => {
                        PathCompleter::dir()
                            .complete(OsStr::new(prefix))
                            .into_iter()
                            .filter(|c| c.get_value().to_str().is_some_and(safe_value))
                            .collect()
                    }
                    RuntimeValue::Stack | RuntimeValue::StackOrFolder => {
                        discovery::discover_for_completion(false)
                            .into_iter()
                            .filter(|s| !s.dormant || matches!(kind, RuntimeValue::StackOrFolder))
                            .filter_map(|s| candidate(s.id(), prefix))
                            .collect()
                    }
                }
            }))
        })
    })
}

fn matches<'a>(args: impl IntoIterator<Item = &'a OsString>) -> Option<clap::ArgMatches> {
    // Reuse clap's parsing rules for --stack=ID, -sID, other options with values,
    // and --. The cursor token itself is not a committed argument.
    let (_, sub) = Cli::command()
        .ignore_errors(true)
        .try_get_matches_from(args)
        .ok()?
        .remove_subcommand()?;
    Some(sub)
}

fn processes(words: &[OsString], cursor: usize, prefix: &str) -> Vec<CompletionCandidate> {
    let selection = matches(
        words
            .iter()
            .take(cursor)
            .chain(words.iter().skip(cursor + 1)),
    );
    let stack = selection
        .as_ref()
        .and_then(|m| m.try_get_one::<String>("stack").ok().flatten());
    let previous = matches(words.iter().take(cursor));
    let first = previous
        .as_ref()
        .and_then(|m| m.try_get_many::<String>("processes").ok().flatten())
        .and_then(|mut p| p.next());
    let mut stacks = discovery::discover_for_completion(true);
    stacks.retain(|s| !s.dormant);

    if let Ok(s) = cli::resolve(
        &stacks,
        stack.map(String::as_str),
        first.map(String::as_str),
    ) {
        return s
            .processes
            .iter()
            .filter_map(|p| candidate(&p.name, prefix))
            .collect();
    }
    if stack.is_some() || first.is_some() {
        return Vec::new();
    }
    // Outside a stack, the CLI accepts a process name only if it has one owner.
    let mut owners = BTreeMap::new();
    for p in stacks.into_iter().flat_map(|s| s.processes) {
        owners
            .entry(p.name)
            .and_modify(|unique| *unique = false)
            .or_insert(true);
    }
    owners
        .into_iter()
        .filter(|&(_, unique)| unique)
        .filter_map(|(name, _)| candidate(name, prefix))
        .collect()
}

fn candidate(name: impl AsRef<str> + Into<OsString>, prefix: &str) -> Option<CompletionCandidate> {
    let s = name.as_ref();
    (s.starts_with(prefix) && safe_value(s)).then(|| CompletionCandidate::new(name))
}

fn safe_value(s: &str) -> bool {
    // Never offer a process name as a flag, or send control characters through a shell protocol.
    !s.is_empty() && !s.starts_with('-') && !s.chars().any(char::is_control)
}
