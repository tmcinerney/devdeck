//! Allocated blocks in worktree-local development state and dependency/build directories.
//! One scan per checkout, regardless of how many stacks or profiles share it.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::discovery::Stack;

pub(crate) type Totals = BTreeMap<PathBuf, Option<u64>>;

pub(crate) fn root(stack: &Stack) -> Option<&Path> {
    (!stack.orphan).then(|| stack.worktree.as_deref().unwrap_or(&stack.root))
}

pub(crate) fn roots(stacks: &[Stack]) -> impl Iterator<Item = PathBuf> + '_ {
    stacks.iter().filter_map(root).map(Path::to_path_buf)
}

pub(crate) fn measure(roots: impl IntoIterator<Item = PathBuf>) -> Totals {
    let mut roots: Vec<_> = roots.into_iter().collect();
    roots.sort_unstable();
    roots.dedup();
    let bytes: Vec<_> = roots.iter().map(|root| scan(root, &roots)).collect();
    roots.into_iter().zip(bytes).collect()
}

fn development_dir(name: &OsStr) -> bool {
    matches!(
        name.to_str(),
        Some(
            ".devenv"
                | ".direnv"
                | "node_modules"
                | ".venv"
                | "target"
                | "pgdata"
                | "postgres-data"
        )
    )
}

fn allocated(m: &Metadata) -> u64 {
    m.blocks() * 512
}

fn scan(root: &Path, roots: &[PathBuf]) -> Option<u64> {
    if !root.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let mut bytes = 0;
    let mut linked = HashSet::new();
    let mut pending = vec![(root.to_path_buf(), false)];
    while let Some((path, counted)) = pending.pop() {
        let entries = match fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(_) if path == root => return None,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                let name = entry.file_name();
                if name == ".git" {
                    continue;
                }
                let path = entry.path();
                // Other checkouts own their own state, even if they have no known stack.
                if roots.binary_search(&path).is_ok()
                    || path.join(".git").symlink_metadata().is_ok()
                {
                    continue;
                }
                let count = counted || development_dir(&name);
                if count && let Ok(m) = entry.metadata() {
                    bytes += allocated(&m);
                }
                pending.push((path, count));
            } else if counted
                && kind.is_file()
                && let Ok(m) = entry.metadata()
                && (m.nlink() == 1 || linked.insert((m.dev(), m.ino())))
            {
                bytes += allocated(&m);
            }
        }
    }
    Some(bytes)
}

pub(crate) fn human(bytes: Option<u64>) -> String {
    let Some(bytes) = bytes else {
        return "-".into();
    };
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut n = bytes as f64 / 1024.0;
    let units = ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    let mut unit = 0;
    while n >= 1023.95 && unit < units.len() - 1 {
        n /= 1024.0;
        unit += 1;
    }
    format!("{n:.1} {}", units[unit])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn put(root: &Path, path: &str) -> u64 {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, [1; 8192]).unwrap();
        allocated(&fs::metadata(path).unwrap())
    }

    fn blocks(root: &Path, paths: &[&str]) -> u64 {
        paths
            .iter()
            .map(|p| allocated(&fs::metadata(root.join(p)).unwrap()))
            .sum()
    }

    #[test]
    fn counts_local_allocated_blocks_once_without_following_links_or_nested_roots() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("shop");
        let state = put(&root, ".devenv/state/postgres/db");
        let deps = put(&root, "api/node_modules/pkg/index.js");
        put(&root, "api/main.rs");
        put(&root, ".git/objects/pack");
        put(&root, "nested/.git");
        put(&root, "nested/.venv/data");
        put(dir.path(), "external/database");
        symlink(dir.path().join("external"), root.join("pgdata")).unwrap();
        symlink(
            dir.path().join("external/database"),
            root.join(".devenv/external"),
        )
        .unwrap();
        symlink(&root, root.join(".devenv/loop")).unwrap();
        fs::hard_link(
            root.join(".devenv/state/postgres/db"),
            root.join("api/node_modules/db"),
        )
        .unwrap();
        // A known standalone stack nested inside a directory that would otherwise count.
        let nested = root.join("api/node_modules/isolated");
        let venv = put(&nested, ".venv/lib");
        let sparse = fs::File::create(root.join(".devenv/sparse")).unwrap();
        sparse.set_len(1024 * 1024 * 1024).unwrap();
        let totals = measure([
            root.clone(),
            nested.clone(),
            root.clone(),
            root.join("gone"),
        ]);
        assert_eq!(totals.len(), 3);
        assert_eq!(
            totals[&root],
            Some(
                state
                    + deps
                    + blocks(
                        &root,
                        &[
                            ".devenv",
                            ".devenv/state",
                            ".devenv/state/postgres",
                            ".devenv/sparse",
                            "api/node_modules",
                            "api/node_modules/pkg",
                        ]
                    )
            )
        );
        assert_eq!(totals[&nested], Some(venv + blocks(&nested, &[".venv"])));
        assert_eq!(totals[&root.join("gone")], None);
    }
}
