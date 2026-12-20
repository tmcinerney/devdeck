//! CPU and memory per process and per stack.
//!
//! devenv's native manager runs each process as the leader of its own Unix session and
//! records it in `<runtime>/processes/guardians/*.json` (`{"name": "web", "tree":
//! {"leader": {"pid": 4085}}}`). A process's usage is its leader plus every descendant.
//! CPU is the change in CPU time between two samples, so the first sample has none;
//! memory is resident set size.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::Instant;

use serde::Serialize;

use crate::discovery::Stack;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Proc {
    pub ppid: i32,
    /// Resident memory in bytes.
    pub rss: u64,
    /// CPU time used so far, in seconds.
    pub cpu: f64,
}

/// One reading of every process on the machine.
pub type Table = HashMap<i32, Proc>;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Usage {
    pub process: String,
    /// Percent of one core over the last interval; None until there are two samples.
    pub cpu: Option<f64>,
    pub memory: u64,
    /// The OS processes counted: the leader and its descendants.
    pub pids: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StackUsage {
    pub stack: String,
    pub cpu: Option<f64>,
    pub memory: u64,
    pub processes: Vec<Usage>,
}

/// Each process's session leader, by name, from the manager's guardian records.
pub fn leaders(runtime: &Path) -> BTreeMap<String, i32> {
    let mut out = BTreeMap::new();
    let dir = runtime.join("processes/guardians");
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.path().extension().is_none_or(|x| x != "json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(e.path()) else {
            continue;
        };
        if let Some((name, pid)) = parse_guardian(&text) {
            out.insert(name, pid);
        }
    }
    out
}

pub fn parse_guardian(text: &str) -> Option<(String, i32)> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let name = v.get("name")?.as_str()?.to_string();
    let pid = v
        .pointer("/tree/leader/pid")
        .or_else(|| v.get("session_id"))
        .and_then(|p| p.as_i64())?;
    Some((name, pid as i32))
}

/// Every process on the machine: /proc on Linux, `ps` elsewhere.
pub fn read_table() -> Table {
    if cfg!(target_os = "linux") {
        linux_table()
    } else {
        ps_table()
    }
}

fn linux_table() -> Table {
    // SAFETY: sysconf only reads system constants.
    let tick = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
    let mut out = Table::new();
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else {
            continue;
        };
        if let Some(p) = parse_proc_stat(&stat, tick, page) {
            out.insert(pid, p);
        }
    }
    out
}

/// `/proc/PID/stat`: the command can hold spaces and parentheses, so fields are counted
/// from the last `)`.
pub fn parse_proc_stat(stat: &str, tick: f64, page: u64) -> Option<Proc> {
    let rest = &stat[stat.rfind(')')? + 2..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // After the command: state(0) ppid(1) ... utime(11) stime(12) ... rss(21).
    let ppid = f.get(1)?.parse().ok()?;
    let utime: f64 = f.get(11)?.parse().ok()?;
    let stime: f64 = f.get(12)?.parse().ok()?;
    let rss: u64 = f.get(21)?.parse().ok()?;
    Some(Proc {
        ppid,
        rss: rss * page,
        cpu: (utime + stime) / tick,
    })
}

fn ps_table() -> Table {
    let Ok(out) = std::process::Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,rss=,time="])
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return Table::new();
    };
    parse_ps(&String::from_utf8_lossy(&out.stdout))
}

/// `ps -A -o pid=,ppid=,rss=,time=`: rss in KiB, time as `[[dd-]hh:]mm:ss[.ss]`.
pub fn parse_ps(text: &str) -> Table {
    let mut out = Table::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        let [pid, ppid, rss, time] = f[..] else {
            continue;
        };
        let (Ok(pid), Ok(ppid), Ok(rss)) = (pid.parse(), ppid.parse(), rss.parse::<u64>()) else {
            continue;
        };
        out.insert(
            pid,
            Proc {
                ppid,
                rss: rss * 1024,
                cpu: parse_cputime(time).unwrap_or(0.0),
            },
        );
    }
    out
}

fn parse_cputime(t: &str) -> Option<f64> {
    let (days, rest) = match t.split_once('-') {
        Some((d, r)) => (d.parse::<f64>().ok()?, r),
        None => (0.0, t),
    };
    let mut secs = 0.0;
    for part in rest.split(':') {
        secs = secs * 60.0 + part.parse::<f64>().ok()?;
    }
    Some(days * 86_400.0 + secs)
}

/// `leader` and everything below it.
pub fn tree(table: &Table, leader: i32) -> Vec<i32> {
    if !table.contains_key(&leader) {
        return Vec::new();
    }
    let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
    for (pid, p) in table {
        children.entry(p.ppid).or_default().push(*pid);
    }
    let mut out = vec![leader];
    let mut i = 0;
    while i < out.len() {
        let me = out[i];
        if let Some(c) = children.get(&me) {
            out.extend(c.iter().filter(|p| **p != me));
        }
        i += 1;
    }
    out.sort();
    out
}

/// Two readings and the time between them make CPU percentages.
#[derive(Default)]
pub struct Sampler {
    last: Option<(Instant, Table)>,
}

impl Sampler {
    /// Read the machine's processes and measure every running stack's.
    pub fn sample(&mut self, stacks: &[Stack]) -> Vec<StackUsage> {
        let now = Instant::now();
        let table = read_table();
        let out = measure(
            stacks,
            &table,
            self.last.as_ref().map(|(t, tb)| (now - *t, tb)),
        );
        self.last = Some((now, table));
        out
    }
}

/// Usage of each live stack's processes, from `table`, with CPU against `before`.
pub fn measure(
    stacks: &[Stack],
    table: &Table,
    before: Option<(std::time::Duration, &Table)>,
) -> Vec<StackUsage> {
    let mut out = Vec::new();
    for s in stacks.iter().filter(|s| s.live) {
        let Some(runtime) = &s.runtime else { continue };
        let leaders = leaders(runtime);
        let mut procs = Vec::new();
        for p in &s.processes {
            let Some(&leader) = leaders.get(&p.name) else {
                continue;
            };
            let pids = tree(table, leader);
            if pids.is_empty() {
                continue;
            }
            let memory = pids
                .iter()
                .filter_map(|p| table.get(p))
                .map(|p| p.rss)
                .sum();
            let cpu = before.map(|(dt, prev)| {
                let used: f64 = pids
                    .iter()
                    .filter_map(|pid| {
                        let now = table.get(pid)?.cpu;
                        // A process born since the last reading counts from zero.
                        let was = prev.get(pid).map_or(0.0, |p| p.cpu);
                        Some((now - was).max(0.0))
                    })
                    .sum();
                100.0 * used / dt.as_secs_f64().max(0.001)
            });
            procs.push(Usage {
                process: p.name.clone(),
                cpu,
                memory,
                pids,
            });
        }
        let cpu = procs
            .iter()
            .map(|p| p.cpu)
            .try_fold(0.0, |acc, c| c.map(|c| acc + c));
        out.push(StackUsage {
            stack: s.id(),
            cpu: if procs.is_empty() { None } else { cpu },
            memory: procs.iter().map(|p| p.memory).sum(),
            processes: procs,
        });
    }
    out
}

/// 912K, 48M, 1.2G.
pub fn bytes(n: u64) -> String {
    const K: f64 = 1024.0;
    let n = n as f64;
    if n < K * K {
        format!("{:.0}K", n / K)
    } else if n < K * K * K {
        format!("{:.0}M", n / K / K)
    } else {
        format!("{:.1}G", n / K / K / K)
    }
}

pub fn percent(cpu: Option<f64>) -> String {
    match cpu {
        Some(c) if c >= 10.0 => format!("{c:.0}%"),
        Some(c) => format!("{c:.1}%"),
        None => "…".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Phase, ProcessInfo};

    #[test]
    fn parses_proc_stat_with_awkward_names() {
        let stat = "4087 (python3 (x) y) S 4085 4085 4085 0 -1 4194304 3948 0 126 0 6 4 0 0 20 0 1 0 138921 169172992 6185 18446744073709551615";
        let p = parse_proc_stat(stat, 100.0, 4096).unwrap();
        assert_eq!(p.ppid, 4085);
        assert_eq!(p.rss, 6185 * 4096);
        assert!((p.cpu - 0.10).abs() < 1e-9);
    }

    #[test]
    fn parses_ps_and_cpu_times() {
        let t = parse_ps("  10     1  2048 0:01.50\n  11    10   512 1-02:03:04\nbad line\n");
        assert_eq!(t[&10].rss, 2048 * 1024);
        assert!((t[&10].cpu - 1.5).abs() < 1e-9);
        assert!((t[&11].cpu - (86_400.0 + 2.0 * 3600.0 + 3.0 * 60.0 + 4.0)).abs() < 1e-9);
        assert_eq!(parse_cputime("05:07"), Some(307.0));
    }

    #[test]
    fn guardian_records_name_their_leader() {
        let rec = r#"{"name":"web","tree":{"backend":"unix_session","leader":{"pid":4085,"start_time":1}},"owner_pid":4077}"#;
        assert_eq!(parse_guardian(rec), Some(("web".into(), 4085)));
        assert_eq!(
            parse_guardian(r#"{"name":"old","session_id":77}"#),
            Some(("old".into(), 77))
        );
        assert_eq!(parse_guardian("{}"), None);
    }

    #[test]
    fn a_process_counts_its_whole_tree_and_cpu_is_a_rate() {
        let tmp = tempfile::tempdir().unwrap();
        let g = tmp.path().join("processes/guardians");
        std::fs::create_dir_all(&g).unwrap();
        std::fs::write(
            g.join("a.json"),
            r#"{"name":"web","tree":{"leader":{"pid":100}}}"#,
        )
        .unwrap();
        std::fs::write(g.join("a.lock"), "").unwrap();
        let stack = Stack {
            root: "/w/shop".into(),
            runtime: Some(tmp.path().to_path_buf()),
            live: true,
            processes: vec![ProcessInfo {
                name: "web".into(),
                phase: Phase::Ready,
                restart_count: 0,
                ports: vec![],
            }],
            ..Default::default()
        };
        let p = |ppid, rss, cpu| Proc { ppid, rss, cpu };
        let before: Table = [(100, p(1, 1000, 1.0)), (101, p(100, 2000, 2.0))].into();
        let after: Table = [
            (100, p(1, 1000, 1.5)),
            (101, p(100, 3000, 2.5)),
            (102, p(101, 500, 0.5)),
            (999, p(1, 99_999, 50.0)),
        ]
        .into();
        let u = measure(
            std::slice::from_ref(&stack),
            &after,
            Some((std::time::Duration::from_secs(2), &before)),
        );
        assert_eq!(u.len(), 1);
        let web = &u[0].processes[0];
        assert_eq!(web.pids, [100, 101, 102]);
        assert_eq!(web.memory, 4500);
        // 0.5 + 0.5 + 0.5 seconds of CPU over 2 seconds.
        assert!((web.cpu.unwrap() - 75.0).abs() < 1e-9);
        assert_eq!(u[0].memory, 4500);
        assert!(measure(&[stack], &after, None)[0].cpu.is_none());
        assert_eq!(bytes(4500), "4K");
        assert_eq!(bytes(48 * 1024 * 1024), "48M");
        assert_eq!(percent(Some(75.0)), "75%");
        assert_eq!(percent(Some(0.25)), "0.2%");
    }
}
