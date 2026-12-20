//! Worktrees: every checkout of each repo that has a stack, with how far its branch is
//! from the repo's main branch, when it last had a commit, whether it has uncommitted
//! changes, and which stacks run there. For finding the worktree you want, and the ones
//! that are finished (merged) or idle and could be cleaned up.
//!
//! This runs git a few times per worktree, so it is only done on request (`devdeck
//! worktrees`, `B` in the dashboard), never on the two-second refresh.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;

use crate::discovery::{Health, Stack};

/// A worktree with no commit for this long, and nothing running, is idle.
pub const IDLE_DAYS: i64 = 14;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Repo {
    /// The main checkout's folder name.
    pub name: String,
    /// The main checkout.
    pub main: PathBuf,
    /// The branch worktrees are compared with (`origin/main`, or a local `main`).
    pub base: Option<String>,
    pub worktrees: Vec<Worktree>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: Option<String>,
    /// Commits on this branch that the base lacks, and base commits this branch lacks.
    pub ahead: Option<usize>,
    pub behind: Option<usize>,
    /// Everything on this branch is in the base already (and it isn't the base itself).
    pub merged: bool,
    /// Uncommitted changes to tracked files, or untracked files.
    pub dirty: bool,
    /// Unix time of the last commit on HEAD.
    pub last_commit: Option<i64>,
    pub stacks: Vec<WorktreeStack>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WorktreeStack {
    pub id: String,
    pub key: PathBuf,
    pub live: bool,
    pub state: String,
}

impl Worktree {
    pub fn running(&self) -> bool {
        self.stacks.iter().any(|s| s.live)
    }

    /// Days since the last commit, when nothing runs here and that is `IDLE_DAYS` or more.
    pub fn idle_days(&self, now: i64) -> Option<i64> {
        let days = (now - self.last_commit?) / 86_400;
        (!self.running() && days >= IDLE_DAYS).then_some(days)
    }

    /// `+3 −12`, `=` when level with the base, `?` when unknown.
    pub fn vs_base(&self) -> String {
        match (self.ahead, self.behind) {
            (Some(0), Some(0)) => "=".into(),
            (Some(a), Some(b)) => {
                let mut parts = Vec::new();
                if a > 0 {
                    parts.push(format!("+{a}"));
                }
                if b > 0 {
                    parts.push(format!("−{b}"));
                }
                parts.join(" ")
            }
            _ => "?".into(),
        }
    }

    /// Short flags: merged, idle, dirty.
    pub fn flags(&self, now: i64) -> Vec<String> {
        let mut f = Vec::new();
        if self.merged {
            f.push("merged".into());
        }
        if let Some(d) = self.idle_days(now) {
            f.push(format!("idle {d}d"));
        }
        if self.dirty {
            f.push("changes".into());
        }
        f
    }
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The branch to compare with: origin's default branch, else origin/main or
/// origin/master, else a local main or master.
fn base_branch(main: &Path) -> Option<String> {
    if let Some(head) = git(
        main,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    ) {
        return Some(head);
    }
    ["origin/main", "origin/master", "main", "master"]
        .into_iter()
        .find(|b| git(main, &["rev-parse", "--verify", "--quiet", b]).is_some())
        .map(String::from)
}

fn inspect(path: &Path, base: Option<&str>) -> Worktree {
    let branch = crate::discovery::git_branch(path);
    let (ahead, behind) = base
        .and_then(|b| {
            git(
                path,
                &[
                    "rev-list",
                    "--left-right",
                    "--count",
                    &format!("HEAD...{b}"),
                ],
            )
        })
        .and_then(|out| {
            let mut it = out.split_whitespace().map(|n| n.parse::<usize>().ok());
            Some((it.next()??, it.next()??))
        })
        .map_or((None, None), |(a, b)| (Some(a), Some(b)));
    let is_base = match (base, branch.as_deref()) {
        (Some(b), Some(br)) => b == br || b.rsplit('/').next() == Some(br),
        _ => false,
    };
    // Without --no-optional-locks, status may refresh the index and take index.lock,
    // making the user's own git commands fail while devdeck looks.
    let dirty =
        git(path, &["--no-optional-locks", "status", "--porcelain"]).is_some_and(|s| !s.is_empty());
    Worktree {
        path: path.to_path_buf(),
        merged: ahead == Some(0) && !is_base && branch.is_some(),
        dirty,
        last_commit: git(path, &["log", "-1", "--format=%ct"]).and_then(|t| t.parse().ok()),
        branch,
        ahead,
        behind,
        stacks: Vec::new(),
    }
}

fn worktree_paths(main: &Path) -> Vec<PathBuf> {
    git(main, &["worktree", "list", "--porcelain"])
        .map(|text| {
            text.lines()
                .filter_map(|l| l.strip_prefix("worktree "))
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .collect()
        })
        .unwrap_or_default()
}

pub fn stack_state(s: &Stack) -> String {
    if s.run_state() != crate::discovery::RunState::Running {
        return s.count_label();
    }
    let (ready, total) = s.ready_count();
    match s.health() {
        Health::Failing => format!("{ready}/{total} failing"),
        _ => format!("{ready}/{total}"),
    }
}

/// Every worktree of every repo that has a stack (running or startable), with git
/// facts gathered in parallel. Blocking: up to a few seconds with many worktrees.
/// How many worktrees of one repo are inspected at once.
const SURVEY_PARALLEL: usize = 8;

pub fn survey(stacks: &[Stack]) -> Vec<Repo> {
    // Repos by their main checkout (the first entry of `git worktree list`).
    let mut mains: BTreeMap<PathBuf, ()> = BTreeMap::new();
    for s in stacks.iter().filter(|s| !s.orphan) {
        if let Some(wt) = &s.worktree
            && let Some(first) = worktree_paths(wt).into_iter().next()
        {
            mains.insert(first, ());
        }
    }
    let handles: Vec<_> = mains
        .into_keys()
        .map(|main| {
            std::thread::spawn(move || {
                let base = base_branch(&main);
                let paths = worktree_paths(&main);
                // A few git processes at a time, not one per worktree: a repo can have
                // a hundred.
                let mut worktrees = Vec::with_capacity(paths.len());
                for chunk in paths.chunks(SURVEY_PARALLEL) {
                    std::thread::scope(|scope| {
                        let running: Vec<_> = chunk
                            .iter()
                            .map(|p| scope.spawn(|| inspect(p, base.as_deref())))
                            .collect();
                        worktrees.extend(running.into_iter().filter_map(|h| h.join().ok()));
                    });
                }
                Repo {
                    name: main
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    main,
                    base,
                    worktrees,
                }
            })
        })
        .collect();
    let mut repos: Vec<Repo> = handles.into_iter().filter_map(|h| h.join().ok()).collect();
    attach_stacks(&mut repos, stacks);
    repos
}

/// Put each stack under the worktree that holds it.
pub fn attach_stacks(repos: &mut [Repo], stacks: &[Stack]) {
    for r in repos.iter_mut() {
        for w in r.worktrees.iter_mut() {
            let canon = std::fs::canonicalize(&w.path).unwrap_or_else(|_| w.path.clone());
            w.stacks = stacks
                .iter()
                .filter(|s| s.worktree.as_deref() == Some(canon.as_path()))
                .map(|s| WorktreeStack {
                    id: s.id(),
                    key: s.key(),
                    live: s.live,
                    state: stack_state(s),
                })
                .collect();
        }
        // Running first, then the main checkout, then by name.
        let main = r.main.clone();
        r.worktrees.sort_by(|a, b| {
            b.running()
                .cmp(&a.running())
                .then((b.path == main).cmp(&(a.path == main)))
                .then(a.path.cmp(&b.path))
        });
    }
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 45s, 12m, 5h, 3d.
pub fn age(secs: i64) -> String {
    match secs.max(0) {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

fn folder_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

/// `devdeck worktrees`.
pub fn list_cmd(json: bool) -> anyhow::Result<()> {
    let stacks = crate::discovery::discover();
    let repos = survey(&stacks);
    if json {
        println!("{}", serde_json::to_string_pretty(&repos)?);
        return Ok(());
    }
    if repos.is_empty() {
        println!("No stacks are in a git checkout.");
        return Ok(());
    }
    let now = now();
    for (i, r) in repos.iter().enumerate() {
        if i > 0 {
            println!();
        }
        println!(
            "{}  {}  (compared with {})",
            r.name,
            r.main.display(),
            r.base.as_deref().unwrap_or("no main branch found")
        );
        let nw = r
            .worktrees
            .iter()
            .map(|w| folder_name(&w.path).len())
            .max()
            .unwrap_or(8)
            .max(8);
        let bw = r
            .worktrees
            .iter()
            .map(|w| w.branch.as_deref().unwrap_or("-").len())
            .max()
            .unwrap_or(6)
            .max(6);
        println!(
            "  {:<nw$}  {:<bw$}  {:<9}  {:<6}  {:<18}  STACKS",
            "WORKTREE", "BRANCH", "VS BASE", "COMMIT", "FLAGS"
        );
        for w in &r.worktrees {
            let stacks: Vec<String> = w
                .stacks
                .iter()
                .map(|s| format!("{} {}", s.id, s.state))
                .collect();
            println!(
                "  {:<nw$}  {:<bw$}  {:<9}  {:<6}  {:<18}  {}",
                folder_name(&w.path),
                w.branch.as_deref().unwrap_or("-"),
                w.vs_base(),
                w.last_commit.map(|t| age(now - t)).unwrap_or("-".into()),
                w.flags(now).join(", "),
                if stacks.is_empty() {
                    "-".into()
                } else {
                    stacks.join(", ")
                }
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(dir: &Path, script: &str) {
        let ok = Command::new("sh")
            .args(["-c", script])
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap()
            .success();
        assert!(ok, "{script}");
    }

    #[test]
    fn survey_compares_worktrees_with_main_and_flags_them() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("shop");
        std::fs::create_dir_all(&main).unwrap();
        sh(
            &main,
            "git init -q -b main && git commit -q --allow-empty -m one && \
             git worktree add -q -b done ../shop-done && \
             git worktree add -q -b feature ../shop-feature && \
             git commit -q --allow-empty -m two && \
             cd ../shop-feature && git commit -q --allow-empty -m mine && touch new.txt",
        );
        let canon = |p: PathBuf| std::fs::canonicalize(p).unwrap();
        let stack = Stack {
            root: canon(tmp.path().join("shop-feature")),
            worktree: Some(canon(tmp.path().join("shop-feature"))),
            live: true,
            ..Default::default()
        };
        let repos = survey(&[stack]);
        assert_eq!(repos.len(), 1);
        let r = &repos[0];
        assert_eq!(r.base.as_deref(), Some("main"));
        let by = |name: &str| r.worktrees.iter().find(|w| w.path.ends_with(name)).unwrap();
        let f = by("shop-feature");
        assert_eq!((f.ahead, f.behind), (Some(1), Some(1)));
        assert_eq!(f.vs_base(), "+1 −1");
        assert!(f.dirty && !f.merged && f.running());
        assert_eq!(f.stacks.len(), 1);
        let d = by("shop-done");
        assert!(d.merged, "a branch with nothing of its own is merged");
        assert_eq!(d.vs_base(), "−1");
        let m = by("shop");
        assert!(!m.merged, "main is never 'merged'");
        assert_eq!(m.vs_base(), "=");
        // The running worktree sorts first, then the main checkout.
        assert!(r.worktrees[0].path.ends_with("shop-feature"));
        assert!(r.worktrees[1].path.ends_with("shop"));
    }

    #[test]
    fn idle_needs_old_commits_and_nothing_running() {
        let now = 100 * 86_400;
        let mut w = Worktree {
            last_commit: Some(now - 20 * 86_400),
            ..Default::default()
        };
        assert_eq!(w.idle_days(now), Some(20));
        assert_eq!(w.flags(now), ["idle 20d"]);
        w.stacks.push(WorktreeStack {
            id: "x".into(),
            key: "/k".into(),
            live: true,
            state: "1/1".into(),
        });
        assert_eq!(w.idle_days(now), None);
        w.last_commit = Some(now - 3 * 86_400);
        w.stacks.clear();
        assert_eq!(w.idle_days(now), None);
        assert_eq!(age(90), "1m");
        assert_eq!(age(3 * 86_400 + 5), "3d");
    }
}
