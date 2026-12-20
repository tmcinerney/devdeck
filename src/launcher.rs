//! Starting things: stopped stacks (from devenv's trust database, see `trust`) and the
//! tasks their devenv.nix declares. Each verb maps to one devenv command in one folder,
//! which `--dry-run` prints instead of running.

use crate::discovery::Stack;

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
    let mut lines = vec![format!("Runs `devenv up -d` in {}", root.display())];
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::Binding;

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
