//! Render tests for the launcher, worktree, port, resource and jump features: made-up
//! stacks driven with keys, frames compared with reviewed insta snapshots.

use super::*;
use crate::protocol::{Phase, PortBinding};
use crate::trust::Binding;
use ratatui::backend::TestBackend;

const W: u16 = 120;
const H: u16 = 32;

fn app() -> App {
    let (tx, _rx) = mpsc::sync_channel(QUEUE);
    let mut app = App::new(Mode::Dashboard, tx);
    app.host = "dev@laptop".into();
    app
}

fn proc_(name: &str, phase: Phase, ports: &[(&str, u16)]) -> ProcessInfo {
    ProcessInfo {
        name: name.into(),
        phase,
        restart_count: 0,
        ports: ports
            .iter()
            .map(|(n, p)| PortBinding {
                name: (*n).into(),
                port: *p,
            })
            .collect(),
    }
}

fn stopped(root: &str, branch: &str, binding: Option<Binding>) -> Stack {
    Stack {
        root: root.into(),
        worktree: Some(root.into()),
        branch: Some(branch.into()),
        dormant: binding.is_some(),
        binding,
        ..Default::default()
    }
}

fn running(root: &str, branch: &str, procs: Vec<ProcessInfo>) -> Stack {
    Stack {
        root: root.into(),
        runtime: Some(format!("/tmp/devenv-{}", root.replace('/', "-")).into()),
        pid: Some(1),
        worktree: Some(root.into()),
        branch: Some(branch.into()),
        live: true,
        processes: procs,
        ..Default::default()
    }
}

fn keys(app: &mut App, keys: &str) {
    for c in keys.chars() {
        let code = match c {
            '\t' => KeyCode::Tab,
            '\n' => KeyCode::Enter,
            '\x1b' => KeyCode::Esc,
            c => KeyCode::Char(c),
        };
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }
}

fn frame(app: &App, w: u16, h: u16) -> String {
    let mut term = ratatui::Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let buf = term.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..h {
        let line: String = (0..w).map(|x| buf[(x, y)].symbol()).collect();
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn bound(path: &str, from: Option<&str>, profiles: &[&str]) -> Option<Binding> {
    Some(Binding {
        path: path.into(),
        from: from.map(Into::into),
        profiles: profiles.iter().map(|p| p.to_string()).collect(),
    })
}

/// Nothing running: every folder devenv is allowed in is listed as stopped, so the
/// dashboard is a launcher. The selected one says how S starts it.
fn launcher() -> App {
    let mut app = app();
    app.handle_msg(Msg::Stacks(vec![
        stopped(
            "/home/dev/src/shop/api",
            "main",
            bound(
                "/home/dev/src/shop/api",
                Some("path:/home/dev/envs/shop/api"),
                &["qa"],
            ),
        ),
        stopped(
            "/home/dev/src/blog",
            "main",
            bound("/home/dev/src/blog", None, &[]),
        ),
    ]));
    app.status = None;
    app
}

#[test]
fn nothing_running_lists_every_allowed_folder() {
    insta::assert_snapshot!(frame(&launcher(), W, H));
}

#[test]
fn nothing_running_fits_80x24() {
    insta::assert_snapshot!(frame(&launcher(), 80, 24));
}

#[test]
fn start_confirms_with_profiles_and_source() {
    let mut app = launcher();
    keys(&mut app, "S");
    let text = frame(&app, W, H);
    assert!(text.contains("with the saved profiles: qa"), "{text}");
    assert!(text.contains("from path:/home/dev/envs/shop/api"), "{text}");
    keys(&mut app, "\x1b");
    assert!(app.confirm.is_none());
}

#[test]
fn allowed_folders_hide_once_something_runs() {
    let mut app = app();
    app.handle_msg(Msg::Stacks(vec![
        running(
            "/home/dev/src/blog",
            "main",
            vec![proc_("web", Phase::Ready, &[("http", 8080)])],
        ),
        stopped(
            "/home/dev/src/shop/api",
            "main",
            bound("/home/dev/src/shop/api", None, &[]),
        ),
    ]));
    assert_eq!(app.stacks.len(), 1);
    assert_eq!(app.dormant_count, 1);
}

fn with_tasks(app: &mut App, names: &[(&str, &str)]) {
    keys(app, "b");
    let Some(panels::Panel::Tasks(t)) = &app.panel else {
        panic!("b opens the task overlay")
    };
    let (key, generation) = (t.key.clone(), t.request);
    let mut list: Vec<crate::launcher::Task> = names
        .iter()
        .map(|(n, d)| crate::launcher::Task {
            name: n.to_string(),
            description: d.to_string(),
            kind: "oneshot".into(),
            after: vec![],
            before: vec![],
            has_exec: true,
        })
        .collect();
    list.push(crate::launcher::Task {
        name: "devenv:enterShell".into(),
        description: "Runs when entering the shell".into(),
        kind: "oneshot".into(),
        after: vec![],
        before: vec![],
        has_exec: true,
    });
    app.handle_msg(Msg::Panel(panels::PanelMsg::List(
        key,
        generation,
        Ok(list),
    )));
}

#[test]
fn task_overlay_waits_for_devenv_then_lists_declared_tasks() {
    let mut app = launcher();
    keys(&mut app, "b");
    assert!(frame(&app, W, H).contains("Asking devenv for the tasks"));
    keys(&mut app, "\x1b");
    with_tasks(
        &mut app,
        &[
            (
                "shop:build-installer",
                "Build the installer and print where it landed",
            ),
            ("shop:seed", "Load sample data"),
        ],
    );
    keys(&mut app, "j");
    insta::assert_snapshot!(frame(&app, W, H));
    keys(&mut app, "a");
    assert!(
        frame(&app, W, H).contains("devenv:enterShell"),
        "a shows devenv's own"
    );
}

#[test]
fn task_run_shows_output_and_how_it_ended() {
    let mut app = launcher();
    with_tasks(&mut app, &[("shop:seed", "Load sample data")]);
    // One Enter only picks the task; it says what a second one would run.
    keys(&mut app, "\n");
    match &app.panel {
        Some(panels::Panel::Tasks(t)) => assert!(t.run.is_none(), "one Enter ran a task"),
        _ => panic!("closed"),
    }
    let status = app
        .status
        .as_ref()
        .map(|(_, t, _)| t.clone())
        .unwrap_or_default();
    assert!(status.contains("enter again runs shop:seed"), "{status}");
    // Another key cancels; Enter, Enter runs it.
    keys(&mut app, "j\n");
    match &app.panel {
        Some(panels::Panel::Tasks(t)) => assert!(t.run.is_none(), "j didn't cancel"),
        _ => panic!("closed"),
    }
    keys(&mut app, "\n");
    let generation = match &app.panel {
        Some(panels::Panel::Tasks(t)) => t.run.as_ref().unwrap().generation,
        _ => panic!("still open"),
    };
    for l in [
        "• Running shop:seed",
        "loaded 42 rows",
        "✓ Running shop:seed in 1.20s",
    ] {
        app.handle_msg(Msg::Panel(panels::PanelMsg::Line(generation, l.into())));
    }
    app.handle_msg(Msg::Panel(panels::PanelMsg::Done(
        generation,
        "api".into(),
        "shop:seed".into(),
        false,
        "failed (exit status: 2)".into(),
        Duration::from_millis(1500),
    )));
    insta::assert_snapshot!(frame(&app, 80, 24));
    // Esc closes it; the dashboard keeps its selection.
    keys(&mut app, "\x1b");
    assert!(app.panel.is_none());
    assert_eq!(app.stack().map(|s| s.name()), Some("api".into()));
}

#[test]
fn task_finishing_after_the_overlay_closed_says_so() {
    let mut app = launcher();
    with_tasks(&mut app, &[("shop:seed", "Load sample data")]);
    keys(&mut app, "\n\n\x1b");
    app.handle_msg(Msg::Panel(panels::PanelMsg::Done(
        99,
        "api".into(),
        "shop:seed".into(),
        true,
        "done".into(),
        Duration::from_secs(3),
    )));
    let status = app.status.as_ref().map(|(_, t, _)| t.clone());
    assert_eq!(status.as_deref(), Some("api: shop:seed done in 3.0s"));
}

fn worktree(
    path: &str,
    branch: &str,
    ahead: usize,
    behind: usize,
    days: i64,
) -> crate::worktrees::Worktree {
    crate::worktrees::Worktree {
        path: path.into(),
        branch: Some(branch.into()),
        ahead: Some(ahead),
        behind: Some(behind),
        merged: ahead == 0 && branch != "main",
        dirty: false,
        last_commit: Some(crate::worktrees::now() - days * 86_400 - 60),
        stacks: Vec::new(),
        in_use: false,
    }
}

#[test]
fn worktrees_group_under_their_repo_with_flags() {
    let mut app = app();
    let shop = running(
        "/home/dev/src/shop-login",
        "login-fix",
        vec![proc_("api", Phase::Ready, &[("http", 8000)])],
    );
    let blog = stopped(
        "/home/dev/src/blog",
        "main",
        bound("/home/dev/src/blog", None, &[]),
    );
    app.handle_msg(Msg::Stacks(vec![shop.clone(), blog.clone()]));
    keys(&mut app, "B");
    assert!(frame(&app, W, H).contains("Asking git about each worktree"));
    let request = match &app.panel {
        Some(panels::Panel::Worktrees(w)) => w.request,
        _ => panic!("B opens the worktrees"),
    };
    let mut fix = worktree("/home/dev/src/shop-login", "login-fix", 3, 12, 0);
    fix.dirty = true;
    let repos = vec![
        crate::worktrees::Repo {
            name: "shop".into(),
            main: "/home/dev/src/shop".into(),
            base: Some("origin/main".into()),
            worktrees: vec![
                fix,
                worktree("/home/dev/src/shop", "main", 0, 0, 1),
                worktree("/home/dev/src/shop-old", "old-spike", 0, 40, 30),
                worktree("/home/dev/src/shop-wip", "wip", 2, 5, 21),
            ],
        },
        crate::worktrees::Repo {
            name: "blog".into(),
            main: "/home/dev/src/blog".into(),
            base: Some("origin/main".into()),
            worktrees: vec![worktree("/home/dev/src/blog", "main", 0, 0, 2)],
        },
    ];
    let disk = [
        (shop.worktree.clone().unwrap(), Some(2 << 30)),
        (blog.worktree.clone().unwrap(), Some(512 << 20)),
    ]
    .into_iter()
    .collect();
    app.handle_msg(Msg::Panel(panels::PanelMsg::Worktrees(
        request, repos, disk,
    )));
    let text = frame(&app, W, H);
    insta::assert_snapshot!(text);
    let small = frame(&app, 80, 24);
    assert!(
        small.contains("shop-login  login-fix")
            && small.contains("2.0 GiB")
            && small.contains("idle 30d"),
        "{small}"
    );
    // Enter on blog's worktree selects its stopped stack and closes the overlay.
    keys(&mut app, "jjjj\n");
    assert!(app.panel.is_none());
    assert_eq!(app.stack().map(|s| s.name()), Some("blog".into()));
}

#[test]
fn a_crash_loop_shows_in_the_status_line() {
    let mut app = app();
    let stack = running(
        "/home/dev/src/shop",
        "main",
        vec![proc_("worker", Phase::Ready, &[])],
    );
    let key = stack.key();
    app.handle_msg(Msg::Stacks(vec![stack]));
    let generation = *app
        .attached
        .get(&key)
        .expect("the dashboard attaches to it");
    for restarts in 0..=3 {
        let mut info = proc_("worker", Phase::Starting, &[]);
        info.restart_count = restarts;
        app.handle_msg(Msg::Attach(
            key.clone(),
            generation,
            AttachEvent::Status { info },
        ));
    }
    let text = frame(&app, W, H);
    let footer = text.lines().nth(H as usize - 1).unwrap();
    assert!(
        footer.contains("shop: worker is crash-looping (3 restarts in 120s)"),
        "{footer}"
    );
}

#[test]
fn port_map_lists_every_stack_and_flags_clashes() {
    let mut app = app();
    app.handle_msg(Msg::Stacks(vec![
        running(
            "/home/dev/src/shop",
            "main",
            vec![
                proc_("api", Phase::Ready, &[("http", 5000)]),
                proc_("db", Phase::Ready, &[("postgres", 5432)]),
                proc_("docs", Phase::NotStarted, &[("http", 4000)]),
            ],
        ),
        running(
            "/home/dev/src/shop-login",
            "login-fix",
            vec![
                proc_("api", Phase::Starting, &[("http", 5000)]),
                proc_("storybook", Phase::Ready, &[("http", 4000)]),
            ],
        ),
    ]));
    keys(&mut app, "P");
    let request = match &app.panel {
        Some(panels::Panel::Ports(p)) => p.request,
        _ => panic!("P opens the port map"),
    };
    let rows = crate::ports::table(&app.all_stacks);
    app.handle_msg(Msg::Panel(panels::PanelMsg::Ports(request, rows)));
    insta::assert_snapshot!(frame(&app, W, H));
    let small = frame(&app, 80, 24);
    assert!(small.contains("clash: shop-login/api"), "{small}");
    // Enter goes to that process.
    keys(&mut app, "jj\n");
    assert!(app.panel.is_none());
    assert_eq!(app.stack().map(|s| s.name()), Some("shop".into()));
    assert_eq!(app.sel_proc.as_deref(), Some("api"));
}

#[test]
fn usage_shows_each_process_and_stack_total() {
    use crate::resources::{StackUsage, Usage};
    let mut app = app();
    app.handle_msg(Msg::Stacks(vec![running(
        "/home/dev/src/shop",
        "main",
        vec![
            proc_("api", Phase::Ready, &[("http", 5000)]),
            proc_("db", Phase::Ready, &[("postgres", 5432)]),
        ],
    )]));
    keys(&mut app, "U");
    let request = match &app.panel {
        Some(panels::Panel::Usage(u)) => u.request,
        _ => panic!("U opens the usage overlay"),
    };
    assert!(frame(&app, W, H).contains("Measuring"));
    let proc_usage = |name: &str, cpu: f64, mb: u64, pids: usize| Usage {
        process: name.into(),
        cpu: Some(cpu),
        memory: mb << 20,
        pids: (0..pids as i32).collect(),
    };
    let id = app.all_stacks[0].id();
    app.handle_msg(Msg::Panel(panels::PanelMsg::Usage(
        request,
        vec![StackUsage {
            stack: id,
            cpu: Some(14.5),
            memory: 412 << 20,
            processes: vec![
                proc_usage("api", 12.0, 380, 3),
                proc_usage("db", 2.5, 32, 1),
            ],
        }],
    )));
    insta::assert_snapshot!(frame(&app, W, H));
    let small = frame(&app, 80, 24);
    assert!(small.contains("380M") && small.contains("14%"), "{small}");
    // Enter goes to that process; the dashboard is as it was otherwise.
    keys(&mut app, "j\n");
    assert!(app.panel.is_none());
    assert_eq!(app.sel_proc.as_deref(), Some("db"));
}

#[test]
fn a_running_task_can_be_stopped_with_its_whole_process_group() {
    use std::os::unix::process::CommandExt;
    // A task that starts a child of its own, as `devenv tasks run` does.
    let mut child = std::process::Command::new("sh")
        .args(["-c", "sleep 30 & wait"])
        .process_group(0)
        .spawn()
        .unwrap();
    let generation = u64::MAX - 7;
    panels::running().lock().unwrap().push(panels::Running {
        generation,
        pgid: child.id() as i32,
        what: "seed in shop".into(),
    });
    let stopped = panels::stop_running(|r| r.generation == generation);
    panels::running()
        .lock()
        .unwrap()
        .retain(|r| r.generation != generation);
    assert_eq!(stopped, vec!["seed in shop".to_string()]);
    let status = child.wait().unwrap();
    assert!(!status.success(), "the task was stopped: {status}");
}

#[test]
fn restart_all_leaves_never_started_processes_alone() {
    let mut app = app();
    app.handle_msg(Msg::Stacks(vec![running(
        "/w/shop",
        "main",
        vec![
            proc_("web", Phase::Ready, &[]),
            proc_("admin", Phase::NotStarted, &[]),
        ],
    )]));
    keys(&mut app, "R");
    let c = app.confirm.as_ref().expect("R asks first");
    let jobs: Vec<String> = c.jobs.iter().map(|(_, a)| a.describe()).collect();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert!(jobs[0].contains("web"), "{jobs:?}");
}
