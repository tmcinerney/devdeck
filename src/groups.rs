//! Groups: stacks sorted into named sets (such as work and personal) by the owner in
//! their checkout's git remote, each with an optional command that devdeck puts in front
//! of the devenv commands it runs for that group's stacks (`up`, tasks). The prefix is
//! how a group's stacks start under their own secrets (for example a secrets tool's
//! `exec --`), without devdeck knowing anything about the tool. `x` (stop the others)
//! stays inside the selected stack's group.
//!
//! ```toml
//! [groups.work]
//! owners = ["acme"]
//! launch_prefix = ["secrets-tool", "exec", "--profile", "dev", "--"]
//!
//! [groups.personal]
//! owners = ["my-github-name"]
//! ```

use std::path::{Path, PathBuf};

use crate::discovery::Stack;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// Owners (users or organisations) in the git remote, compared without case.
    #[serde(default)]
    pub owners: Vec<String>,
    /// Words put in front of `devenv` when devdeck runs it for these stacks.
    #[serde(default)]
    pub launch_prefix: Vec<String>,
}

/// The git dir holding the checkout's config: the common dir for a linked worktree.
fn common_git_dir(worktree: &Path) -> Option<PathBuf> {
    let dot = worktree.join(".git");
    if dot.is_dir() {
        return Some(dot);
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let dir = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
    let dir = if dir.is_absolute() {
        dir
    } else {
        worktree.join(dir)
    };
    match std::fs::read_to_string(dir.join("commondir")) {
        Ok(c) => {
            let c = PathBuf::from(c.trim());
            Some(if c.is_absolute() { c } else { dir.join(c) })
        }
        Err(_) => Some(dir),
    }
}

/// `origin`'s URL (or the first remote's) from a git config file.
pub fn remote_url(config: &str) -> Option<String> {
    let mut section: Option<String> = None;
    let mut first: Option<String> = None;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            section = Some(line.to_string());
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if k.trim() != "url"
            || !section
                .as_deref()
                .is_some_and(|s| s.starts_with("[remote "))
        {
            continue;
        }
        let url = v.trim().to_string();
        if section.as_deref() == Some("[remote \"origin\"]") {
            return Some(url);
        }
        first.get_or_insert(url);
    }
    first
}

/// The owner in a remote URL: `git@host:owner/repo.git`, `https://host/owner/repo`,
/// `ssh://git@host/owner/repo`.
pub fn owner_of(url: &str) -> Option<String> {
    let path = url.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = path.rsplit(['/', ':']);
    let _repo = parts.next()?;
    let owner = parts.next()?;
    (!owner.is_empty() && !owner.contains('@')).then(|| owner.to_string())
}

/// The owner of the checkout holding a stack, from its git remote.
pub fn remote_owner(worktree: &Path) -> Option<String> {
    let config = std::fs::read_to_string(common_git_dir(worktree)?.join("config")).ok()?;
    owner_of(&remote_url(&config)?)
}

pub type Groups = std::collections::BTreeMap<String, Group>;

/// The group a stack's owner falls in, by name.
pub fn group_of(s: &Stack) -> Option<String> {
    group_in(&crate::config::get().groups, s)
}

pub fn group_in(groups: &Groups, s: &Stack) -> Option<String> {
    let owner = s.owner.as_deref()?;
    groups
        .iter()
        .find(|(_, g)| g.owners.iter().any(|o| o.eq_ignore_ascii_case(owner)))
        .map(|(name, _)| name.clone())
}

/// What goes in front of `devenv` for this stack.
pub fn launch_prefix(s: &Stack) -> Vec<String> {
    let Some(name) = group_of(s) else {
        return Vec::new();
    };
    crate::config::get()
        .groups
        .get(&name)
        .map(|g| g.launch_prefix.clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owners_match_without_case_and_ungrouped_stays_none() {
        let mut groups = Groups::new();
        groups.insert(
            "work".into(),
            Group {
                owners: vec!["Acme".into()],
                launch_prefix: vec!["secrets".into(), "exec".into(), "--".into()],
            },
        );
        let s = |owner: Option<&str>| Stack {
            owner: owner.map(Into::into),
            ..Default::default()
        };
        assert_eq!(group_in(&groups, &s(Some("acme"))).as_deref(), Some("work"));
        assert_eq!(group_in(&groups, &s(Some("me"))), None);
        assert_eq!(group_in(&groups, &s(None)), None);
    }

    #[test]
    fn owner_from_every_url_shape() {
        for (url, owner) in [
            ("git@github.com:acme/shop.git", "acme"),
            ("https://github.com/acme/shop", "acme"),
            ("https://github.com/acme/shop.git/", "acme"),
            ("ssh://git@gitlab.com/acme/shop.git", "acme"),
            ("git@github.com:me/dotfiles", "me"),
        ] {
            assert_eq!(owner_of(url).as_deref(), Some(owner), "{url}");
        }
        assert_eq!(owner_of("shop"), None);
    }

    #[test]
    fn origin_wins_over_other_remotes() {
        let cfg = "[core]\n\tbare = false\n[remote \"upstream\"]\n\turl = git@github.com:them/shop.git\n\
                   [remote \"origin\"]\n\turl = git@github.com:me/shop.git\n[branch \"main\"]\n\tremote = origin\n";
        assert_eq!(
            remote_url(cfg).as_deref(),
            Some("git@github.com:me/shop.git")
        );
        let only = "[remote \"fork\"]\n  url = https://github.com/me/x\n";
        assert_eq!(remote_url(only).as_deref(), Some("https://github.com/me/x"));
    }

    #[test]
    fn linked_worktrees_read_the_common_config() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("main");
        let gd = main.join(".git");
        std::fs::create_dir_all(gd.join("worktrees/fix")).unwrap();
        std::fs::write(
            gd.join("config"),
            "[remote \"origin\"]\n\turl = git@github.com:acme/shop.git\n",
        )
        .unwrap();
        std::fs::write(gd.join("worktrees/fix/commondir"), "../..\n").unwrap();
        let wt = tmp.path().join("fix");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(
            wt.join(".git"),
            format!("gitdir: {}\n", gd.join("worktrees/fix").display()),
        )
        .unwrap();
        assert_eq!(remote_owner(&wt).as_deref(), Some("acme"));
        assert_eq!(remote_owner(&main).as_deref(), Some("acme"));
    }
}
