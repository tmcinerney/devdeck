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
    keys(&mut app, "\n\x1b");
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
