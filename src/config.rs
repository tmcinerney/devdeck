//! Settings: built-in defaults, then `~/.config/devdeck/config.toml`, then `DEVDECK_*`
//! environment variables. `devdeck config` prints the result and where each value came
//! from; `devdeck config --init` writes a commented starting file.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// The file as written. Every field is optional; unknown keys are an error so typos show.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    pins: Option<Vec<PathBuf>>,
    runtime_dirs: Option<Vec<PathBuf>>,
    devenv: Option<String>,
    notify: Option<bool>,
    notify_via: Option<String>,
    editor: Option<String>,
    worktrees: Option<bool>,
    available: Option<bool>,
    stuck_after_secs: Option<u64>,
    open_ports: Option<Vec<String>>,
    http: Option<HttpFile>,
    logs: Option<LogsFile>,
    groups: Option<std::collections::BTreeMap<String, crate::groups::Group>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LogsFile {
    history: Option<usize>,
    keep: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct HttpFile {
    enabled: Option<bool>,
    interval_secs: Option<u64>,
    timeout_ms: Option<u64>,
    ports: Option<Vec<String>>,
    path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Default,
    File,
    Env,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Config {
    /// Stacks always listed, even when stopped.
    pub pins: Vec<PathBuf>,
    /// Folders searched for devenv's `devenv-*` runtime folders.
    pub runtime_dirs: Vec<PathBuf>,
    /// The devenv binary used for `up` and `down`.
    pub devenv: String,
    /// Notify when a process gives up or crash-loops while the dashboard is open.
    pub notify: bool,
    /// How: auto, osc9 (the terminal's own notification), system, or bell.
    pub notify_via: String,
    /// A GUI editor `i` starts on a stack's folder; empty: $VISUAL/$EDITOR in the terminal.
    pub editor: String,
    /// Look for stopped worktrees of repos that have a running stack.
    pub worktrees: bool,
    /// List every folder devenv is allowed in (its trust database), running or not.
    pub available: bool,
    /// A process starting, waiting or stopping longer than this is flagged.
    pub stuck_after_secs: u64,
    /// Port names `o` and `y` prefer, in order; otherwise the first port.
    pub open_ports: Vec<String>,
    pub http: HttpProbe,
    pub logs: Logs,
    /// Named groups of stacks by git remote owner, each with a launch prefix.
    pub groups: std::collections::BTreeMap<String, crate::groups::Group>,
    /// Where the file was read from, if one exists.
    pub file: Option<PathBuf>,
    /// Where each setting came from, by key.
    pub sources: Vec<(String, Source)>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct HttpProbe {
    pub enabled: bool,
    pub interval_secs: u64,
    pub timeout_ms: u64,
    /// Port names that get a check.
    pub ports: Vec<String>,
    /// The path requested.
    pub path: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Logs {
    /// Lines per process read from devenv's log when a stack is first shown.
    pub history: usize,
    /// Lines per process kept in memory; at least `history`.
    pub keep: usize,
}

impl Config {
    pub fn stuck_after(&self) -> Duration {
        Duration::from_secs(self.stuck_after_secs)
    }
    pub fn http_every(&self) -> Duration {
        Duration::from_secs(self.http.interval_secs.max(1))
    }
    pub fn http_timeout(&self) -> Duration {
        Duration::from_millis(self.http.timeout_ms.max(50))
    }
    pub fn is_http_port(&self, name: &str) -> bool {
        self.http.ports.iter().any(|p| p == name)
    }
}

static CONFIG: RwLock<Option<Arc<Config>>> = RwLock::new(None);

/// The settings in effect, loaded on first use. A broken file is reported and ignored,
/// so a typo never stops the dashboard from opening.
pub fn get() -> Arc<Config> {
    if let Some(c) = CONFIG.read().ok().and_then(|g| g.clone()) {
        return c;
    }
    let (c, err) = load_or_defaults();
    if let Some(e) = err {
        eprintln!("devdeck: ignoring config: {e}");
    }
    let c = Arc::new(c);
    if let Ok(mut g) = CONFIG.write() {
        *g = Some(c.clone());
    }
    c
}

/// Read the file again (after editing it). Returns the error if the file is broken; the
/// defaults are used meanwhile.
pub fn reload() -> Option<String> {
    let (c, err) = load_or_defaults();
    if let Ok(mut g) = CONFIG.write() {
        *g = Some(Arc::new(c));
    }
    err
}

pub(crate) fn load_or_defaults() -> (Config, Option<String>) {
    // Tests run with the defaults, never this machine's config file or DEVDECK_* settings.
    if cfg!(test) {
        let none = |_: &str| None;
        return (
            load(Path::new("/nonexistent"), &none).expect("defaults load"),
            None,
        );
    }
    let env = |k: &str| std::env::var_os(k);
    match load(&path(), &env) {
        Ok(c) => (c, None),
        Err(e) => (
            load(Path::new("/nonexistent"), &env).expect("defaults load"),
            Some(format!("{e:#}")),
        ),
    }
}

/// Make sure a config file exists (writing the template), for editing.
pub fn ensure_file() -> Result<PathBuf> {
    let p = path();
    if !p.exists() {
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&p, TEMPLATE)?;
    }
    Ok(p)
}

/// `$DEVDECK_CONFIG`, else `$XDG_CONFIG_HOME/devdeck/config.toml`, else
/// `~/.config/devdeck/config.toml`.
pub fn path() -> PathBuf {
    if let Some(p) = std::env::var_os("DEVDECK_CONFIG") {
        return p.into();
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("devdeck/config.toml")
}

fn expand(p: &Path) -> PathBuf {
    match (p.strip_prefix("~"), std::env::var_os("HOME")) {
        (Ok(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => p.to_path_buf(),
    }
}

fn default_runtime_dirs(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from("/tmp")];
    if let Some(xdg) = env("XDG_RUNTIME_DIR").map(PathBuf::from)
        && !dirs.contains(&xdg)
    {
        dirs.push(xdg);
    }
    dirs
}

fn load(path: &Path, env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Result<Config> {
    let (file, found): (File, Option<PathBuf>) = match std::fs::read_to_string(path) {
        Ok(text) => (
            toml::from_str(&text).with_context(|| format!("{}", path.display()))?,
            Some(path.to_path_buf()),
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (File::default(), None),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    let mut sources = Vec::new();
    let mut note = |key: &str, s: Source| sources.push((key.to_string(), s));

    // Each setting: env wins, then the file, then the default.
    let paths_env = |k: &str| {
        env(k).map(|v| {
            std::env::split_paths(&v)
                .filter(|p| !p.as_os_str().is_empty())
                .collect::<Vec<_>>()
        })
    };
    let flag_env = |k: &str| env(k).map(|v| v != "0" && v != "false");

    let pins = if let Some(v) = paths_env("DEVDECK_PIN") {
        note("pins", Source::Env);
        v
    } else if let Some(v) = &file.pins {
        note("pins", Source::File);
        v.iter().map(|p| expand(p)).collect()
    } else {
        note("pins", Source::Default);
        Vec::new()
    };
    let runtime_dirs = if let Some(v) = paths_env("DEVDECK_RUNTIME_DIRS") {
        note("runtime_dirs", Source::Env);
        v
    } else if let Some(v) = &file.runtime_dirs {
        note("runtime_dirs", Source::File);
        v.iter().map(|p| expand(p)).collect()
    } else {
        note("runtime_dirs", Source::Default);
        default_runtime_dirs(env)
    };
    let devenv = if let Some(v) = env("DEVDECK_DEVENV") {
        note("devenv", Source::Env);
        v.to_string_lossy().into_owned()
    } else if let Some(v) = &file.devenv {
        note("devenv", Source::File);
        expand(Path::new(v)).to_string_lossy().into_owned()
    } else {
        note("devenv", Source::Default);
        "devenv".into()
    };
    let notify_via = if let Some(v) = env("DEVDECK_NOTIFY_VIA") {
        note("notify_via", Source::Env);
        v.to_string_lossy().into_owned()
    } else if let Some(v) = &file.notify_via {
        note("notify_via", Source::File);
        v.clone()
    } else {
        note("notify_via", Source::Default);
        "auto".into()
    };
    if !["auto", "osc9", "system", "bell"].contains(&notify_via.as_str()) {
        bail!("notify_via must be auto, osc9, system or bell, not {notify_via:?}");
    }
    let editor = if let Some(v) = env("DEVDECK_EDITOR") {
        note("editor", Source::Env);
        v.to_string_lossy().into_owned()
    } else if let Some(v) = &file.editor {
        note("editor", Source::File);
        v.clone()
    } else {
        note("editor", Source::Default);
        String::new()
    };
    let mut pick_bool = |key: &str, env_key: &str, file_v: Option<bool>, default: bool| {
        if let Some(v) = flag_env(env_key) {
            note(key, Source::Env);
            v
        } else if let Some(v) = file_v {
            note(key, Source::File);
            v
        } else {
            note(key, Source::Default);
            default
        }
    };
    let notify = pick_bool("notify", "DEVDECK_NOTIFY", file.notify, true);
    let worktrees = pick_bool("worktrees", "DEVDECK_WORKTREES", file.worktrees, true);
    let available = pick_bool("available", "DEVDECK_AVAILABLE", file.available, true);
    let http_file = file.http.unwrap_or_default();
    let http_enabled = pick_bool("http.enabled", "DEVDECK_HTTP", http_file.enabled, true);

    let mut from_file =
        |key: &str, set: bool| note(key, if set { Source::File } else { Source::Default });
    from_file("stuck_after_secs", file.stuck_after_secs.is_some());
    from_file("open_ports", file.open_ports.is_some());
    from_file("http.interval_secs", http_file.interval_secs.is_some());
    from_file("http.timeout_ms", http_file.timeout_ms.is_some());
    from_file("http.ports", http_file.ports.is_some());
    from_file("http.path", http_file.path.is_some());
    let logs_file = file.logs.unwrap_or_default();
    from_file("logs.history", logs_file.history.is_some());
    from_file("logs.keep", logs_file.keep.is_some());
    from_file("groups", file.groups.is_some());
    let history = logs_file.history.unwrap_or(2000);
    let keep = logs_file.keep.unwrap_or(10_000).max(history).max(1);

    let path_req = http_file.path.unwrap_or_else(|| "/".into());
    if !path_req.starts_with('/') {
        bail!("http.path must start with /");
    }
    Ok(Config {
        pins,
        runtime_dirs,
        devenv,
        notify,
        notify_via,
        editor,
        worktrees,
        available,
        stuck_after_secs: file.stuck_after_secs.unwrap_or(60),
        open_ports: file
            .open_ports
            .unwrap_or_else(|| ["http", "https", "ui", "web"].map(String::from).to_vec()),
        http: HttpProbe {
            enabled: http_enabled,
            interval_secs: http_file.interval_secs.unwrap_or(10),
            timeout_ms: http_file.timeout_ms.unwrap_or(800),
            ports: http_file
                .ports
                .unwrap_or_else(|| ["http", "ui", "web"].map(String::from).to_vec()),
            path: path_req,
        },
        logs: Logs { history, keep },
        groups: file.groups.unwrap_or_default(),
        file: found,
        sources,
    })
}

/// A commented starting file showing every setting at its default.
pub const TEMPLATE: &str = r#"# devdeck settings. Every key is optional; DEVDECK_* environment variables win over
# this file. `devdeck config` shows what is in effect and where each value came from.

# Stacks always listed, even when stopped. `~` is expanded.
# pins = ["~/code/shared-services"]

# Folders searched for devenv's runtime folders (devenv-*).
# runtime_dirs = ["/tmp"]

# The devenv binary used for `up` and `down`.
# devenv = "devenv"

# Notify when a process gives up, or restarts 3 times in 2 minutes (a crash loop), while
# the dashboard or `devdeck watch --notify` is running.
# notify = true

# How: "auto" (the terminal's own notification, OSC 9, in terminals known to show one
# and over SSH; otherwise the OS's), "osc9", "system" (osascript, notify-send) or "bell".
# notify_via = "auto"

# The editor `i` and `devdeck edit` open a stack's folder in: a GUI app started on its
# own ("code", "zed", "open -a Xcode"). Empty: $VISUAL or $EDITOR, in this terminal.
# editor = ""

# List stopped worktrees of repos that have a running stack (`t`, `ls -a`).
# worktrees = true

# List every folder devenv is allowed in (`devenv allow`), running or not, so stopped
# stacks can be started from devdeck (`t`, `ls -a`).
# available = true

# Flag a process that has been starting, waiting or stopping this long.
# stuck_after_secs = 60

# Port names that `o` and `y` prefer, in order; otherwise the first port.
# open_ports = ["http", "https", "ui", "web"]

[http]
# Send ready processes' web ports a GET and show the status next to the port.
# enabled = true
# interval_secs = 10
# timeout_ms = 800
# ports = ["http", "ui", "web"]
# path = "/"

[logs]
# Lines per process read from devenv's log when the dashboard first shows a stack
# (devenv itself replays only the last 50).
# history = 2000
# Lines per process kept while the dashboard is open; at least `history`.
# keep = 10000

# Groups of stacks, by the owner in their checkout's git remote. `devdeck ls --group`
# filters by them, `x` stops only stacks in the selected stack's group, and
# `launch_prefix` goes in front of `devenv` when devdeck starts a stack or runs a task.
# [groups.work]
# owners = ["acme"]
# launch_prefix = ["secrets-tool", "exec", "--"]
# [groups.personal]
# owners = ["my-github-name"]
"#;

/// Parse a config file strictly, for scripts and Nix builds.
pub fn check(file: Option<&Path>) -> Result<()> {
    let p = file.map_or_else(path, Path::to_path_buf);
    if !p.exists() {
        anyhow::bail!("no config file at {}", p.display());
    }
    if let Err(e) = load(&p, &|_| None) {
        // A broken file is the answer `--check` was asked for, not a failure to run: 1.
        eprintln!("{e:#}");
        return Err(crate::cli::ExitStatus(1).into());
    }
    println!("{} is valid", p.display());
    Ok(())
}

/// `devdeck config`: print the effective settings.
pub fn show(json: bool) -> Result<()> {
    let c = get();
    if json {
        println!("{}", serde_json::to_string_pretty(&*c)?);
        return Ok(());
    }
    match &c.file {
        Some(f) => println!("# from {}", f.display()),
        None if path().exists() => println!(
            "# {} has errors (above); using defaults and environment",
            path().display()
        ),
        None => println!(
            "# no file at {} (devdeck config --init writes one)",
            path().display()
        ),
    }
    let src = |k: &str| {
        c.sources
            .iter()
            .find(|(key, _)| key == k)
            .map_or("default", |(_, s)| match s {
                Source::Default => "default",
                Source::File => "file",
                Source::Env => "env",
            })
    };
    let list = |v: &[String]| format!("{v:?}");
    let paths = |v: &[PathBuf]| {
        format!(
            "{:?}",
            v.iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
        )
    };
    let rows = [
        ("pins", paths(&c.pins)),
        ("runtime_dirs", paths(&c.runtime_dirs)),
        ("devenv", format!("{:?}", c.devenv)),
        ("notify", c.notify.to_string()),
        ("notify_via", format!("{:?}", c.notify_via)),
        ("editor", format!("{:?}", c.editor)),
        ("worktrees", c.worktrees.to_string()),
        ("available", c.available.to_string()),
        ("stuck_after_secs", c.stuck_after_secs.to_string()),
        ("open_ports", list(&c.open_ports)),
        ("http.enabled", c.http.enabled.to_string()),
        ("http.interval_secs", c.http.interval_secs.to_string()),
        ("http.timeout_ms", c.http.timeout_ms.to_string()),
        ("http.ports", list(&c.http.ports)),
        ("http.path", format!("{:?}", c.http.path)),
        ("logs.history", c.logs.history.to_string()),
        ("logs.keep", c.logs.keep.to_string()),
        (
            "groups",
            c.groups
                .iter()
                .map(|(n, g)| format!("{n}: {:?} {:?}", g.owners, g.launch_prefix))
                .collect::<Vec<_>>()
                .join("; "),
        ),
    ];
    for (k, v) in rows {
        println!("{k:<20} = {v:<40}  # {}", src(k));
    }
    Ok(())
}

/// `devdeck config --init`: write the template, never over an existing file.
pub fn init() -> Result<()> {
    let p = path();
    if p.exists() {
        bail!("{} already exists", p.display());
    }
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&p, TEMPLATE)?;
    println!("wrote {}", p.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn no_env(_: &str) -> Option<OsString> {
        None
    }

    #[test]
    fn defaults_without_a_file() {
        let c = load(Path::new("/nonexistent/devdeck.toml"), &no_env).unwrap();
        assert!(c.file.is_none());
        assert_eq!(c.stuck_after_secs, 60);
        assert!(c.is_http_port("http") && !c.is_http_port("main"));
    }

    #[test]
    fn the_template_parses() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.toml");
        std::fs::write(&p, TEMPLATE).unwrap();
        load(&p, &no_env).unwrap();
    }

    #[test]
    fn file_then_env() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.toml");
        std::fs::write(
            &p,
            "notify = false\nstuck_after_secs = 5\n[http]\nports = [\"api\"]\n",
        )
        .unwrap();
        let c = load(&p, &no_env).unwrap();
        assert!(!c.notify);
        assert_eq!(c.stuck_after_secs, 5);
        assert!(c.is_http_port("api"));
        let env = |k: &str| (k == "DEVDECK_NOTIFY").then(|| OsString::from("1"));
        let c = load(&p, &env).unwrap();
        assert!(c.notify, "env wins over the file");
        assert!(c.sources.contains(&("notify".into(), Source::Env)));
    }

    #[test]
    fn typos_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.toml");
        std::fs::write(&p, "notfy = false\n").unwrap();
        assert!(load(&p, &no_env).is_err());
    }
}

#[cfg(test)]
mod logs_tests {
    use super::*;

    #[test]
    fn logs_settings_default_and_keep_at_least_history() {
        let none = |_: &str| None;
        let c = load(Path::new("/nonexistent"), &none).unwrap();
        assert_eq!((c.logs.history, c.logs.keep), (2000, 10_000));
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.toml");
        std::fs::write(&p, "[logs]\nhistory = 5000\nkeep = 100\n").unwrap();
        let c = load(&p, &none).unwrap();
        assert_eq!((c.logs.history, c.logs.keep), (5000, 5000));
    }
}
