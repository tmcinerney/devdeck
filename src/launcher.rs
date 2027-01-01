//! Starting things: stopped stacks (from devenv's trust database, see `trust`) and the
//! tasks their devenv.nix declares. Each verb maps to one devenv command in one folder,
//! which `--dry-run` prints instead of running.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Instant, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::discovery::Stack;
use crate::trust::Binding;

/// A task from `devenv tasks list --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// `oneshot` or `process` (every process is also a task).
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub after: Vec<String>,
    #[serde(default)]
    pub before: Vec<String>,
    #[serde(default = "yes")]
    pub has_exec: bool,
}

fn yes() -> bool {
    true
}

impl Task {
    /// One the user declared: not devenv's own (`devenv:*`), not a process, and with a
    /// command to run.
    pub fn is_user_task(&self) -> bool {
        !self.name.starts_with("devenv:") && self.kind != "process" && self.has_exec
    }
}

/// The files whose change means the task list may have changed. devenv evaluates the
/// whole config to list tasks (seconds, and it writes into `.devenv/`), so devdeck asks
/// only when one of these moved. Imports elsewhere aren't tracked: `--refresh` re-asks.
fn inputs(root: &Path, binding: Option<&Binding>) -> Vec<PathBuf> {
    let names = [
        "devenv.nix",
        "devenv.yaml",
        "devenv.lock",
        "devenv.local.nix",
        "devenv.local.yaml",
    ];
    let mut dirs = vec![root.to_path_buf()];
    if let Some(src) = binding
        .and_then(|b| b.from.as_deref())
        .and_then(|f| f.strip_prefix("path:"))
    {
        dirs.push(PathBuf::from(src));
    }
    dirs.iter()
        .flat_map(|d| names.iter().map(move |n| d.join(n)))
        .collect()
}

/// A fingerprint of the inputs: each file's size and modification time, the source
/// and the profiles.
fn stamp(root: &Path, binding: Option<&Binding>) -> String {
    let mut out = String::new();
    for p in inputs(root, binding) {
        let (len, mtime) = std::fs::metadata(&p)
            .map(|m| {
                let t = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                (m.len(), t)
            })
            .unwrap_or((0, 0));
        out.push_str(&format!("{}:{len}:{mtime};", p.display()));
    }
    if let Some(b) = binding {
        out.push_str(&format!(
            "from={};profiles={}",
            b.from.as_deref().unwrap_or(""),
            b.profiles.join(",")
        ));
    }
    out
}

/// FNV-1a: a stable file name for a folder's cache entry.
fn fnv(text: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir)
        .join("devdeck/tasks")
}

#[derive(Serialize, Deserialize)]
struct Cached {
    root: PathBuf,
    stamp: String,
    tasks: Vec<Task>,
}

fn cache_file(dir: &Path, root: &Path) -> PathBuf {
    dir.join(format!("{:016x}.json", fnv(&root.display().to_string())))
}

fn read_cache(dir: &Path, root: &Path, stamp: &str) -> Option<Vec<Task>> {
    let text = std::fs::read_to_string(cache_file(dir, root)).ok()?;
    let c: Cached = serde_json::from_str(&text).ok()?;
    (c.root == root && c.stamp == stamp).then_some(c.tasks)
}

fn write_cache(dir: &Path, root: &Path, stamp: String, tasks: &[Task]) {
    let c = Cached {
        root: root.to_path_buf(),
        stamp,
        tasks: tasks.to_vec(),
    };
    if std::fs::create_dir_all(dir).is_ok()
        && let Ok(text) = serde_json::to_string(&c)
    {
        let _ = std::fs::write(cache_file(dir, root), text);
    }
}

/// Every task devenv knows for the folder, from the cache when its inputs haven't
/// changed, otherwise from `devenv tasks list --json` (blocking: seconds).
pub fn tasks(root: &Path, binding: Option<&Binding>, refresh: bool) -> Result<Vec<Task>> {
    let dir = cache_dir();
    let stamp = stamp(root, binding);
    if !refresh && let Some(t) = read_cache(&dir, root, &stamp) {
        return Ok(t);
    }
    let out = Command::new(crate::actions::devenv_bin())
        .args(["tasks", "list", "--json"])
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| crate::actions::spawn_error(e, crate::actions::devenv_bin().as_ref()))
        .with_context(|| format!("in {}", root.display()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let last = strip_ansi(err.trim())
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim()
            .to_string();
        bail!("devenv tasks list failed in {}: {last}", root.display());
    }
    let tasks = parse_tasks(&String::from_utf8_lossy(&out.stdout))?;
    write_cache(&dir, root, stamp, &tasks);
    Ok(tasks)
}

pub fn parse_tasks(json: &str) -> Result<Vec<Task>> {
    let mut tasks: Vec<Task> =
        serde_json::from_str(json).context("devenv tasks list printed something unexpected")?;
    tasks.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(tasks)
}

/// The command `devdeck run` runs, as argv, in the stack's folder, after the stack's
/// group's launch prefix.
pub fn run_argv(prefix: &[String], task: &str) -> Vec<String> {
    crate::actions::with_prefix(prefix, ["tasks".into(), "run".into(), task.into()])
}

/// How a command reads in `--dry-run` and confirmations: `cd DIR && cmd args`.
pub fn shell_line(root: &Path, argv: &[String]) -> String {
    let quote = |s: &str| {
        if !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./:=@,+%".contains(c))
        {
            s.to_string()
        } else {
            format!("'{}'", s.replace('\'', "'\\''"))
        }
    };
    let cmd: Vec<String> = argv.iter().map(|a| quote(a)).collect();
    format!(
        "cd {} && {}",
        quote(&root.display().to_string()),
        cmd.join(" ")
    )
}

/// Drop terminal colour and cursor codes.
pub fn strip_ansi(text: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07").unwrap())
        .replace_all(text, "")
        .into_owned()
}

/// What the processes pane says for a stopped stack: how `S` starts it, and the source
/// and profiles devenv will use (saved with `devenv allow`).
pub fn stopped_note(s: &Stack) -> String {
    let mut msg = String::from("Stopped. Press S to start it with `devenv up -d`");
    if let Some(b) = &s.binding {
        if !b.profiles.is_empty() {
            msg.push_str(&format!(" (profiles: {})", b.profiles.join(", ")));
        }
        msg.push('.');
        if let Some(from) = &b.from {
            msg.push_str(&format!(" Bound to {from}."));
        }
    } else {
        msg.push('.');
    }
    msg
}

/// The confirmation for `S` on a stopped stack.
pub fn up_lines(s: &Stack, root: &std::path::Path) -> Vec<String> {
    let prefix = crate::groups::launch_prefix(s);
    let cmd = crate::actions::with_prefix(&prefix, ["up".into(), "-d".into()]);
    let mut lines = vec![format!("Runs `{}` in {}", cmd.join(" "), root.display())];
    if let Some(b) = &s.binding {
        if !b.profiles.is_empty() {
            lines.push(format!(
                "with the saved profiles: {}",
                b.profiles.join(", ")
            ));
        }
        if let Some(from) = &b.from {
            lines.push(format!("from {from}"));
        }
    }
    lines
}

/// The folder a task command acts on: `--stack` (a stack or any devenv folder), else
/// the stack holding the current folder, else the current folder if it has a devenv.nix.
/// Never falls back to some other checkout.
pub fn folder(stack: Option<&str>) -> Result<Stack> {
    let stacks = crate::discovery::discover();
    let plain = |dir: PathBuf| crate::discovery::describe(dir, None, None);
    if let Some(q) = stack {
        if let Ok(s) = crate::cli::find_stack(&stacks, q) {
            return Ok(s.clone());
        }
        if let Ok(dir) = std::fs::canonicalize(q)
            && dir.join("devenv.nix").is_file()
        {
            return Ok(plain(dir));
        }
        crate::cli::find_stack(&stacks, q)?;
    }
    let cwd = std::env::current_dir()?;
    if let Some(s) = crate::cli::stack_at(&stacks, &cwd) {
        return Ok(s.clone());
    }
    if let Some(dir) = cwd.ancestors().find(|d| d.join("devenv.nix").is_file()) {
        return Ok(plain(dir.to_path_buf()));
    }
    let ids: Vec<String> = stacks.iter().map(Stack::id).collect();
    bail!(
        "no stack here; pass --stack. Stacks: {}",
        if ids.is_empty() {
            "none (run `devenv allow` in a project folder)".into()
        } else {
            ids.join(", ")
        }
    )
}

/// `--dry-run` for `up` and `down`: the devenv command each stack would get.
pub fn dry_run(mut stacks: Vec<String>, flag: Option<String>, args: &[&str]) -> Result<()> {
    stacks.extend(flag);
    let queries: Vec<Option<&str>> = if stacks.is_empty() {
        vec![None]
    } else {
        stacks.iter().map(|s| Some(s.as_str())).collect()
    };
    for q in queries {
        let s = folder(q)?;
        let argv = crate::actions::with_prefix(
            &crate::groups::launch_prefix(&s),
            args.iter().map(|a| a.to_string()),
        );
        println!("{}", shell_line(&s.root, &argv));
    }
    Ok(())
}

/// `devdeck tasks`.
pub fn list_cmd(stack: Option<&str>, all: bool, refresh: bool, json: bool) -> Result<()> {
    let s = folder(stack)?;
    list_on(&s, all, refresh, json)
}

pub(crate) fn list_on(s: &Stack, all: bool, refresh: bool, json: bool) -> Result<()> {
    let id = s.id();
    let mut tasks = tasks(&s.root, s.binding.as_ref(), refresh)?;
    if !all {
        tasks.retain(Task::is_user_task);
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&tasks)?);
        return Ok(());
    }
    if tasks.is_empty() {
        println!("{id} declares no tasks (`devdeck tasks --all` lists devenv's own)");
        return Ok(());
    }
    let w = tasks.iter().map(|t| t.name.len()).max().unwrap_or(4).max(4);
    println!("{:<w$}  DESCRIPTION", "TASK");
    for t in &tasks {
        println!("{:<w$}  {}", t.name, t.description);
    }
    Ok(())
}

/// `devdeck run`: `devenv tasks run TASK` in the stack's folder, output passed through,
/// exit status kept.
pub fn run_cmd(stack: Option<&str>, task: &str, dry_run: bool) -> Result<()> {
    let s = folder(stack)?;
    run_on(&s, task, dry_run)
}

pub(crate) fn run_on(s: &Stack, task: &str, dry_run: bool) -> Result<()> {
    let root = &s.root;
    let id = s.id();
    let argv = run_argv(&crate::groups::launch_prefix(s), task);
    if dry_run {
        println!("{}", shell_line(root, &argv));
        return Ok(());
    }
    eprintln!("devdeck: {id}: {}", argv.join(" "));
    let started = Instant::now();
    let status = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(root)
        .status()
        .map_err(|e| crate::actions::spawn_error(e, argv[0].as_ref()))
        .with_context(|| format!("in {}", root.display()))?;
    let took = elapsed(started.elapsed());
    if status.success() {
        eprintln!("devdeck: {task} done in {took}");
        Ok(())
    } else {
        eprintln!("devdeck: {task} failed ({status}) after {took}");
        std::process::exit(status.code().unwrap_or(1));
    }
}

/// 0.4s, 12s, 3m05s.
pub fn elapsed(d: std::time::Duration) -> String {
    let s = d.as_secs();
    if s < 10 {
        format!("{:.1}s", d.as_secs_f64())
    } else if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m{:02}s", s / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::Binding;

    #[test]
    fn user_tasks_leave_out_devenv_and_processes() {
        let json = r#"[
          {"name":"demo:build","description":"Build the demo","type":"oneshot","after":[],"before":[],"hasExec":true},
          {"name":"devenv:enterShell","description":"Runs when entering the shell","type":"oneshot","hasExec":true},
          {"name":"devenv:processes:web","description":"","type":"process","hasExec":true},
          {"name":"app:noop","description":"","type":"oneshot","hasExec":false},
          {"name":"app:assets","type":"oneshot"}
        ]"#;
        let tasks = parse_tasks(json).unwrap();
        let user: Vec<&str> = tasks
            .iter()
            .filter(|t| t.is_user_task())
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(user, ["app:assets", "demo:build"]);
    }

    #[test]
    fn cache_holds_until_an_input_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("app");
        let ov = tmp.path().join("ov");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&ov).unwrap();
        std::fs::write(ov.join("devenv.nix"), "{ }").unwrap();
        let b = Binding {
            path: root.clone(),
            from: Some(format!("path:{}", ov.display())),
            profiles: vec![],
        };
        let cache = tmp.path().join("cache");
        let t = parse_tasks(r#"[{"name":"a:b","type":"oneshot"}]"#).unwrap();
        write_cache(&cache, &root, stamp(&root, Some(&b)), &t);
        assert_eq!(read_cache(&cache, &root, &stamp(&root, Some(&b))), Some(t));
        // The overlay's devenv.nix changes: the cached list no longer applies.
        std::fs::write(ov.join("devenv.nix"), "{ pkgs, ... }: { }").unwrap();
        assert_eq!(read_cache(&cache, &root, &stamp(&root, Some(&b))), None);
        // So does a different profile.
        let qa = Binding {
            profiles: vec!["qa".into()],
            ..b.clone()
        };
        assert_ne!(stamp(&root, Some(&b)), stamp(&root, Some(&qa)));
    }

    #[test]
    fn dry_run_line_quotes_what_needs_it() {
        let argv = vec![
            "devenv".to_string(),
            "tasks".into(),
            "run".into(),
            "app:build it".into(),
        ];
        assert_eq!(
            shell_line(Path::new("/w/my app"), &argv),
            "cd '/w/my app' && devenv tasks run 'app:build it'"
        );
        assert_eq!(strip_ansi("\x1b[32m✓\x1b[0m done"), "✓ done");
        assert_eq!(elapsed(std::time::Duration::from_millis(1234)), "1.2s");
        assert_eq!(elapsed(std::time::Duration::from_secs(185)), "3m05s");
    }

    #[test]
    fn stopped_note_names_profiles_and_source() {
        let mut s = Stack::default();
        assert_eq!(
            stopped_note(&s),
            "Stopped. Press S to start it with `devenv up -d`."
        );
        s.binding = Some(Binding {
            path: "/w/api".into(),
            from: Some("path:/ov/api".into()),
            profiles: vec!["qa".into()],
        });
        assert_eq!(
            stopped_note(&s),
            "Stopped. Press S to start it with `devenv up -d` (profiles: qa). Bound to path:/ov/api."
        );
    }
}
