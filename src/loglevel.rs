//! Reading log lines: their level, and a compact form of JSON lines.

use std::sync::OnceLock;

use regex::Regex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    /// No level found; shown and filtered like info.
    Unknown,
    Warn,
    Error,
}

/// The lowest level the logs pane shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MinLevel {
    #[default]
    All,
    Warn,
    Error,
}

impl MinLevel {
    pub fn next(self) -> Self {
        match self {
            MinLevel::All => MinLevel::Warn,
            MinLevel::Warn => MinLevel::Error,
            MinLevel::Error => MinLevel::All,
        }
    }

    pub fn admits(self, level: Level) -> bool {
        match self {
            MinLevel::All => true,
            MinLevel::Warn => level >= Level::Warn,
            MinLevel::Error => level == Level::Error,
        }
    }

    /// Title suffix; empty when every level shows.
    pub fn label(self) -> &'static str {
        match self {
            MinLevel::All => "",
            MinLevel::Warn => " · warnings and errors",
            MinLevel::Error => " · errors",
        }
    }
}

fn level_word(word: &str) -> Option<Level> {
    match word.to_ascii_lowercase().as_str() {
        "error" | "err" | "critical" | "crit" | "fatal" | "panic" | "emerg" | "alert" => {
            Some(Level::Error)
        }
        "warn" | "warning" => Some(Level::Warn),
        "info" | "notice" => Some(Level::Info),
        "debug" | "trace" => Some(Level::Debug),
        _ => None,
    }
}

fn level_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(error|err|critical|crit|fatal|panic|emerg|alert|warn|warning|info|notice|debug|trace)\b",
        )
        .unwrap()
    })
}

/// The line's level: a JSON `level`/`levelname`/`severity` field, else the first level
/// word in its first 120 characters (`[ERROR]`, `level=warn`, `WARNING:`). Tracebacks and
/// Rust panics count as errors.
pub fn detect(text: &str) -> Level {
    if let Some(v) = json(text) {
        for k in ["level", "levelname", "severity", "lvl"] {
            if let Some(l) = v.get(k).and_then(|x| x.as_str()).and_then(level_word) {
                return l;
            }
        }
    }
    let head: String = text.chars().take(120).collect();
    if head.starts_with("Traceback (most recent call last)") || head.contains("panicked at") {
        return Level::Error;
    }
    level_re()
        .find(&head)
        .and_then(|m| level_word(m.as_str()))
        .unwrap_or(Level::Unknown)
}

fn json(text: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    let t = text.trim();
    if !t.starts_with('{') {
        return None;
    }
    match serde_json::from_str(t).ok()? {
        serde_json::Value::Object(m) => Some(m),
        _ => None,
    }
}

/// A JSON log line as `LEVEL message  key=value ...`, leaving out its timestamp. Other
/// lines come back unchanged.
pub fn compact(text: &str) -> String {
    let Some(mut m) = json(text) else {
        return text.to_string();
    };
    let take = |m: &mut serde_json::Map<String, serde_json::Value>, keys: &[&str]| {
        keys.iter().find_map(|k| m.remove(*k))
    };
    let level = take(&mut m, &["level", "levelname", "severity", "lvl"]);
    let msg = take(&mut m, &["msg", "message", "event"]);
    for k in ["time", "timestamp", "ts", "@timestamp", "asctime"] {
        m.remove(k);
    }
    let plain = |v: serde_json::Value| match v {
        serde_json::Value::String(s) => s,
        other => other.to_string(),
    };
    let mut out = String::new();
    if let Some(l) = level {
        out.push_str(&plain(l).to_uppercase());
        out.push(' ');
    }
    if let Some(msg) = msg {
        out.push_str(&plain(msg));
    }
    for (k, v) in m {
        out.push_str(&format!("  {k}={}", plain(v)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_levels_in_common_shapes() {
        assert_eq!(
            detect("[2026-12-20 04:50:01] ERROR in app: boom"),
            Level::Error
        );
        assert_eq!(detect("WARNING:root:slow query"), Level::Warn);
        assert_eq!(detect("time=1 level=debug msg=x"), Level::Debug);
        assert_eq!(detect("INFO:     Uvicorn running"), Level::Info);
        assert_eq!(detect("Traceback (most recent call last):"), Level::Error);
        assert_eq!(detect("listening on 5000"), Level::Unknown);
        // A level word must be a whole word.
        assert_eq!(detect("errorless shutdown"), Level::Unknown);
    }

    #[test]
    fn reads_json_lines() {
        let line = r#"{"time":"2026-12-20T04:50:01Z","level":"warn","msg":"retrying","attempt":2}"#;
        assert_eq!(detect(line), Level::Warn);
        assert_eq!(compact(line), "WARN retrying  attempt=2");
        assert_eq!(compact("plain text"), "plain text");
    }

    #[test]
    fn min_level_filters() {
        assert!(MinLevel::All.admits(Level::Debug));
        assert!(!MinLevel::Warn.admits(Level::Unknown));
        assert!(MinLevel::Warn.admits(Level::Error));
        assert!(!MinLevel::Error.admits(Level::Warn));
    }
}
