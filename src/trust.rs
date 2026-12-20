//! Folders devenv has been allowed in, read from its trust database.
//!
//! `devenv allow` records each folder in `<devenv home>/allowed`, one JSON object per
//! line: `{"path": …}` for a folder with its own devenv.nix, plus `"from"` for one bound
//! to an out-of-tree source (`devenv --from path:… allow`) and `"profiles"` saved with
//! `devenv --profile qa allow`. Older devenv versions wrote plain paths, optionally
//! prefixed with a 64-character hash and a colon. devenv applies the saved source and
//! profiles itself whenever it runs in that folder, so devdeck only reads them to show.
//!
//! The file is devenv's own and has no list command, so this reads it leniently: lines it
//! can't parse are skipped, and folders that no longer exist are dropped (devenv never
//! prunes entries for deleted worktrees).

use std::path::PathBuf;

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
pub struct Binding {
    pub path: PathBuf,
    /// The `--from` source for an out-of-tree binding.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Profiles devenv activates in this folder unless others are passed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
}

#[derive(Deserialize)]
struct Line {
    path: String,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    profiles: Vec<String>,
}

/// devenv's home: `$DEVENV_HOME`, else `$XDG_DATA_HOME/devenv`, else
/// `~/.local/share/devenv` (on macOS too: devenv uses XDG paths everywhere).
pub fn devenv_home(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    if let Some(h) = env("DEVENV_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(h));
    }
    if let Some(x) = env("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(x).join("devenv"));
    }
    env("HOME").map(|h| PathBuf::from(h).join(".local/share/devenv"))
}

pub fn db_path() -> Option<PathBuf> {
    devenv_home(&|k| std::env::var_os(k)).map(|h| h.join("allowed"))
}

/// Every allowed folder that still exists, in file order, one entry per folder (the
/// last line for a folder wins, as in devenv).
pub fn bindings() -> Vec<Binding> {
    let Some(path) = db_path() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    parse(&text)
        .into_iter()
        .filter(|b| b.path.is_dir())
        .collect()
}

pub fn parse(text: &str) -> Vec<Binding> {
    let mut out: Vec<Binding> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let b = if line.starts_with('{') {
            let Ok(l) = serde_json::from_str::<Line>(line) else {
                continue;
            };
            Binding {
                path: PathBuf::from(l.path),
                from: l.from.filter(|f| !f.is_empty()),
                profiles: l.profiles,
            }
        } else {
            Binding {
                path: PathBuf::from(legacy_path(line)),
                ..Default::default()
            }
        };
        out.retain(|o| o.path != b.path);
        out.push(b);
    }
    out
}

/// `<64-char hash>:<path>` from older devenv versions, or a bare path.
fn legacy_path(line: &str) -> &str {
    if line.len() > 65 && line.as_bytes()[64] == b':' {
        &line[65..]
    } else {
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_format_and_keeps_the_last_line_per_folder() {
        let hash = "a".repeat(64);
        let text = format!(
            "{{\"path\":\"/w/api\",\"from\":\"path:/ov/api\"}}\n\
             {{\"path\":\"/w/own\",\"profiles\":[\"qa\"]}}\n\
             not json {{\n\
             {{\"broken\": true}}\n\
             /w/plain\n\
             {hash}:/w/hashed\n\
             {{\"path\":\"/w/api\",\"from\":\"path:/ov/api2\",\"profiles\":[\"x\"]}}\n"
        );
        let b = parse(&text);
        let paths: Vec<_> = b.iter().map(|b| b.path.display().to_string()).collect();
        assert_eq!(
            paths,
            ["/w/own", "not json {", "/w/plain", "/w/hashed", "/w/api"]
        );
        assert_eq!(b[4].from.as_deref(), Some("path:/ov/api2"));
        assert_eq!(b[4].profiles, ["x"]);
        assert_eq!(b[0].profiles, ["qa"]);
        assert_eq!(b[0].from, None);
    }

    #[test]
    fn home_follows_devenv() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| std::ffi::OsString::from(v))
            }
        };
        assert_eq!(
            devenv_home(&env(&[("DEVENV_HOME", "/d"), ("HOME", "/h")])),
            Some(PathBuf::from("/d"))
        );
        assert_eq!(
            devenv_home(&env(&[("XDG_DATA_HOME", "/x"), ("HOME", "/h")])),
            Some(PathBuf::from("/x/devenv"))
        );
        assert_eq!(
            devenv_home(&env(&[("DEVENV_HOME", ""), ("HOME", "/h")])),
            Some(PathBuf::from("/h/.local/share/devenv"))
        );
    }
}
