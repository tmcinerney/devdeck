//! `devdeck up` runs what `devdeck up --dry-run` prints, launch prefix included, however
//! the stack is named: by path or from inside its folder. devenv is a script that
//! records how it was called; nothing real starts.

use std::path::Path;
use std::process::{Command, Output};

fn devdeck(root: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_devdeck"))
        .args(args)
        .current_dir(cwd)
        .env("DEVDECK_CONFIG", root.join("config.toml"))
        .env("DEVDECK_RUNTIME_DIRS", root.join("runtimes"))
        .env("DEVDECK_DEVENV", root.join("devenv"))
        .env("DEVDECK_PIN", root.join("shop"))
        .env("DEVDECK_AVAILABLE", "0")
        .env("DEVDECK_WORKTREES", "0")
        .env("XDG_CACHE_HOME", root.join("cache"))
        .output()
        .unwrap()
}

#[test]
fn up_by_path_or_from_the_folder_uses_the_groups_launch_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    std::fs::create_dir_all(root.join("runtimes")).unwrap();
    let shop = root.join("shop");
    std::fs::create_dir_all(&shop).unwrap();
    std::fs::write(shop.join("devenv.nix"), "{ ... }: { }\n").unwrap();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(&shop)
                .output()
                .unwrap()
                .status
                .success()
        );
    };
    git(&["init", "-q"]);
    git(&["remote", "add", "origin", "git@github.com:acme/shop.git"]);
    std::fs::write(
        root.join("config.toml"),
        "[groups.work]\nowners = [\"acme\"]\nlaunch_prefix = [\"env\", \"LAUNCHED_VIA=prefix\"]\n",
    )
    .unwrap();
    let calls = root.join("calls");
    let devenv = root.join("devenv");
    std::fs::write(
        &devenv,
        format!(
            "#!/bin/sh\nif [ \"$1 $2\" = 'tasks list' ]; then printf '%s\\n' '[{{\"name\":\"app:build\",\"type\":\"oneshot\"}}]'; fi\necho \"${{LAUNCHED_VIA:-bare}} $*\" >> '{}'\n",
            calls.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&devenv, std::fs::Permissions::from_mode(0o755)).unwrap();

    let shop_arg = shop.to_str().unwrap();
    let dry = devdeck(&root, &root, &["up", shop_arg, "--dry-run"]);
    let printed = String::from_utf8_lossy(&dry.stdout);
    assert!(
        printed.contains("env LAUNCHED_VIA=prefix"),
        "dry run: {printed}"
    );

    let by_path = devdeck(&root, &root, &["up", shop_arg]);
    assert!(
        by_path.status.success(),
        "{}",
        String::from_utf8_lossy(&by_path.stderr)
    );
    let inside = devdeck(&root, &shop, &["up"]);
    assert!(
        inside.status.success(),
        "{}",
        String::from_utf8_lossy(&inside.stderr)
    );

    let exact = devdeck(&root, &root, &["stack-action", "up", "--root", shop_arg]);
    assert!(
        exact.status.success(),
        "{}",
        String::from_utf8_lossy(&exact.stderr)
    );
    let tasks = devdeck(&root, &root, &["stack-action", "tasks", "--root", shop_arg]);
    assert!(
        tasks.status.success(),
        "{}",
        String::from_utf8_lossy(&tasks.stderr)
    );
    assert!(String::from_utf8_lossy(&tasks.stdout).contains("app:build"));
    let bad = devdeck(
        &root,
        &root,
        &["stack-action", "run", "--root", shop_arg, "--", "--help"],
    );
    assert!(String::from_utf8_lossy(&bad.stderr).contains("invalid task name"));
    let run = devdeck(
        &root,
        &root,
        &["stack-action", "run", "--root", shop_arg, "--", "app:build"],
    );
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );

    assert_eq!(
        std::fs::read_to_string(&calls).unwrap(),
        "prefix up -d\nprefix up -d\nprefix up -d\nbare tasks list --json\nprefix tasks run app:build\n",
        "all launches addressed the fixture folder; task execution kept the prefix"
    );
}
