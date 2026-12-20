//! The port map: every port every stack's processes declare, in one list sorted by
//! port, with clashes called out: two running processes on one port, a stopped process
//! whose port another stack now holds (it would fail to start), and a port held by a
//! program outside devenv.

use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

use serde::Serialize;

use crate::discovery::Stack;
use crate::protocol::Phase;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PortRow {
    pub port: u16,
    pub stack: String,
    pub key: PathBuf,
    pub process: String,
    /// The port's name in devenv (`http`, `postgres`).
    pub name: String,
    pub phase: Phase,
    /// The process runs (or is starting), so it holds the port.
    pub running: bool,
    /// Other processes, `stack/process`, that hold this port while this one runs too.
    pub clashes: Vec<String>,
    /// For a process that isn't running: who holds its port now (another stack's
    /// process, or "another program").
    pub held_by: Option<String>,
}

impl PortRow {
    pub fn trouble(&self) -> Option<String> {
        if !self.clashes.is_empty() {
            Some(format!("clash: {}", self.clashes.join(", ")))
        } else {
            self.held_by.as_ref().map(|h| format!("held by {h}"))
        }
    }
}

fn holds(phase: Phase) -> bool {
    !matches!(
        phase,
        Phase::Stopped | Phase::NotStarted | Phase::Exited | Phase::GaveUp
    )
}

/// Every declared port of every live stack's processes, sorted by port. Stopped stacks
/// have no manager to ask, so their ports aren't known until they run.
pub fn table(stacks: &[Stack]) -> Vec<PortRow> {
    let mut rows = Vec::new();
    for s in stacks.iter().filter(|s| s.live) {
        for p in &s.processes {
            for b in &p.ports {
                rows.push(PortRow {
                    port: b.port,
                    stack: s.id(),
                    key: s.key(),
                    process: p.name.clone(),
                    name: b.name.clone(),
                    phase: p.phase,
                    running: holds(p.phase),
                    clashes: Vec::new(),
                    held_by: None,
                });
            }
        }
    }
    rows.sort_by(|a, b| {
        a.port
            .cmp(&b.port)
            .then(a.stack.cmp(&b.stack))
            .then(a.process.cmp(&b.process))
    });
    let owners: Vec<(u16, String, bool)> = rows
        .iter()
        .map(|r| (r.port, format!("{}/{}", r.stack, r.process), r.running))
        .collect();
    for r in rows.iter_mut() {
        let me = format!("{}/{}", r.stack, r.process);
        let others: Vec<String> = owners
            .iter()
            .filter(|(port, who, running)| *port == r.port && *running && *who != me)
            .map(|(_, who, _)| who.clone())
            .collect();
        if r.running {
            r.clashes = others;
        } else {
            r.held_by = others.into_iter().next();
        }
    }
    rows
}

/// For stopped processes whose port nothing in devenv holds, check whether something
/// else listens there (a connect to localhost; quick, and only on request).
pub fn probe(rows: &mut [PortRow]) {
    for r in rows
        .iter_mut()
        .filter(|r| !r.running && r.held_by.is_none())
    {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, r.port));
        if TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok() {
            r.held_by = Some("another program".into());
        }
    }
}

/// `devdeck ports`.
pub fn list_cmd(json: bool, all: bool) -> anyhow::Result<()> {
    let stacks = crate::discovery::discover();
    let mut rows = table(&stacks);
    probe(&mut rows);
    if !all {
        rows.retain(|r| r.running || r.trouble().is_some());
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("No ports: no running process declares one.");
        return Ok(());
    }
    let sw = rows.iter().map(|r| r.stack.len()).max().unwrap_or(5).max(5);
    let pw = rows
        .iter()
        .map(|r| r.process.len())
        .max()
        .unwrap_or(7)
        .max(7);
    println!(
        "{:>5}  {:<sw$}  {:<pw$}  {:<10}  {:<12}  PROBLEM",
        "PORT", "STACK", "PROCESS", "NAME", "PHASE"
    );
    let mut trouble = false;
    for r in &rows {
        let t = r.trouble();
        trouble |= t.is_some();
        println!(
            "{:>5}  {:<sw$}  {:<pw$}  {:<10}  {:<12}  {}",
            r.port,
            r.stack,
            r.process,
            r.name,
            r.phase.label(),
            t.unwrap_or_default()
        );
    }
    if trouble {
        return Err(crate::cli::ExitStatus(1).into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{PortBinding, ProcessInfo};

    fn stack(root: &str, procs: &[(&str, Phase, u16)]) -> Stack {
        Stack {
            root: root.into(),
            live: true,
            processes: procs
                .iter()
                .map(|(n, ph, port)| ProcessInfo {
                    name: (*n).into(),
                    phase: *ph,
                    restart_count: 0,
                    ports: vec![PortBinding {
                        name: "http".into(),
                        port: *port,
                    }],
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn clashes_and_held_ports_are_called_out() {
        let stacks = [
            stack(
                "/w/shop",
                &[
                    ("api", Phase::Ready, 5000),
                    ("docs", Phase::NotStarted, 4000),
                ],
            ),
            stack(
                "/w/admin",
                &[("api", Phase::Starting, 5000), ("web", Phase::Ready, 4000)],
            ),
            stack("/w/blog", &[("web", Phase::Ready, 8080)]),
        ];
        let rows = table(&stacks);
        let ports: Vec<u16> = rows.iter().map(|r| r.port).collect();
        assert_eq!(ports, [4000, 4000, 5000, 5000, 8080]);
        let row = |stack: &str, port: u16| {
            rows.iter()
                .find(|r| r.stack == stack && r.port == port)
                .unwrap()
        };
        assert_eq!(row("shop", 5000).clashes, ["admin/api"]);
        assert_eq!(row("admin", 5000).clashes, ["shop/api"]);
        assert_eq!(row("shop", 4000).held_by.as_deref(), Some("admin/web"));
        assert_eq!(
            row("shop", 4000).trouble().as_deref(),
            Some("held by admin/web")
        );
        assert!(row("admin", 4000).trouble().is_none(), "the holder is fine");
        assert!(row("blog", 8080).trouble().is_none());
    }

    #[test]
    fn probe_finds_another_program_on_a_stopped_process_port() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut rows = table(&[stack("/w/shop", &[("api", Phase::Stopped, port)])]);
        probe(&mut rows);
        assert_eq!(rows[0].held_by.as_deref(), Some("another program"));
    }
}
