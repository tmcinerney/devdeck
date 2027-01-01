//! Client for a devenv native process manager's control socket.
//!
//! AIDEV-NOTE: This protocol is internal to devenv and unversioned. It was read from
//! `devenv-processes/src/manager.rs` at v2.4.0: newline-delimited JSON, requests tagged
//! by `command`, responses tagged by `status`, attach events tagged by `event`.
//! Keep the parsed surface small (name, phase, restart_count, ports) and tolerate
//! unknown phases and fields so a devenv upgrade degrades instead of breaking.

use std::io::{self, BufRead, BufReader, Read, Take, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub const SUPPORTED_DEVENV: &str = "2.4";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortBinding {
    pub name: String,
    pub port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    NotStarted,
    Stopped,
    Waiting,
    Starting,
    Ready,
    Stopping,
    Exited,
    GaveUp,
    #[serde(other)]
    Unknown,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::NotStarted => "not_started",
            Phase::Stopped => "stopped",
            Phase::Waiting => "waiting",
            Phase::Starting => "starting",
            Phase::Ready => "ready",
            Phase::Stopping => "stopping",
            Phase::Exited => "exited",
            Phase::GaveUp => "gave_up",
            Phase::Unknown => "unknown",
        }
    }

    /// The phase in words, for people: "not started", "gave up".
    pub fn words(self) -> &'static str {
        match self {
            Phase::NotStarted => "not started",
            Phase::GaveUp => "gave up",
            other => other.label(),
        }
    }

    /// Only `gave_up` is a known failure. `exited` covers one-shot jobs that finished
    /// cleanly too; the socket doesn't carry the exit code, so it is shown as a warning.
    pub fn is_failed(self) -> bool {
        matches!(self, Phase::GaveUp)
    }

    /// Phases a process should pass through quickly; a long stay here is worth flagging.
    pub fn is_transient(self) -> bool {
        matches!(self, Phase::Waiting | Phase::Starting | Phase::Stopping)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub name: String,
    pub phase: Phase,
    #[serde(default)]
    pub restart_count: usize,
    #[serde(default)]
    pub ports: Vec<PortBinding>,
}

impl ProcessInfo {
    /// The port to open: the first whose name comes earliest in `prefs` (config
    /// `open_ports`), else the first listed.
    pub fn preferred_port(&self, prefs: &[String]) -> Option<&PortBinding> {
        self.ports.iter().min_by_key(|b| {
            prefs
                .iter()
                .position(|n| *n == b.name)
                .unwrap_or(usize::MAX)
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Response {
    Error {
        message: String,
    },
    ProcessList {
        processes: Vec<ProcessInfo>,
    },
    Ok,
    /// Reply to `wait`: every process has settled (which includes gave_up and exited).
    Ready,
    ProcessLogs {
        #[serde(default)]
        stdout: String,
        #[serde(default)]
        stderr: String,
    },
    Start {
        outcome: StartOutcome,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Default, Deserialize)]
struct StartOutcome {
    #[serde(default)]
    scheduled: Vec<String>,
    #[serde(default)]
    skipped: Vec<String>,
    #[serde(default)]
    unknown: Vec<String>,
    #[serde(default)]
    failed: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogStream {
    Stdout,
    Stderr,
}

/// Which log streams to show: both, or one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Streams {
    Both,
    Stdout,
    Stderr,
}

impl Streams {
    pub fn admits(self, s: LogStream) -> bool {
        matches!(
            (self, s),
            (Streams::Both, _)
                | (Streams::Stdout, LogStream::Stdout)
                | (Streams::Stderr, LogStream::Stderr)
        )
    }
    /// The next in the cycle `L` steps through.
    pub fn next(self) -> Self {
        match self {
            Streams::Both => Streams::Stdout,
            Streams::Stdout => Streams::Stderr,
            Streams::Stderr => Streams::Both,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Streams::Both => "stdout+stderr",
            Streams::Stdout => "stdout",
            Streams::Stderr => "stderr",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AttachEvent {
    Snapshot {
        processes: Vec<ProcessInfo>,
    },
    Status {
        info: ProcessInfo,
    },
    Log {
        name: String,
        stream: LogStream,
        line: String,
    },
    #[serde(other)]
    Other,
}

fn connect(socket: &Path, timeout: Duration) -> Result<UnixStream> {
    let stream =
        UnixStream::connect(socket).with_context(|| format!("connect {}", socket.display()))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    Ok(stream)
}

/// Longest single reply line accepted from a manager.
const MAX_REPLY: u64 = 4 << 20;

/// Send one request and read one reply line, bounded in time and size.
fn request(socket: &Path, body: &serde_json::Value, timeout: Duration) -> Result<String> {
    let mut stream = connect(socket, timeout)?;
    stream.write_all(format!("{body}\n").as_bytes())?;
    let mut line = String::new();
    if let Err(e) = BufReader::new(stream.take(MAX_REPLY)).read_line(&mut line) {
        if matches!(
            e.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ) {
            bail!("no answer within {:.1}s", timeout.as_secs_f32());
        }
        return Err(e.into());
    }
    if line.trim().is_empty() {
        bail!("no answer from {}", socket.display());
    }
    Ok(line)
}

/// Ask a manager for its process list. Read-only.
pub fn list(socket: &Path) -> Result<Vec<ProcessInfo>> {
    let line = request(
        socket,
        &serde_json::json!({"command": "list"}),
        Duration::from_millis(1500),
    )?;
    parse_list(&line)
}

/// Probe all discovered managers against a single deadline, with one bounded reply
/// per socket and no threads. Results match the input order; `None` means no reply
/// by the deadline. A partial or silent reply cannot leave work behind on the next pass.
pub(crate) fn list_many(
    sockets: impl Iterator<Item = PathBuf>,
    timeout: Duration,
) -> Vec<Option<Result<Vec<ProcessInfo>>>> {
    let deadline = Instant::now() + timeout;
    let mut replies = Vec::new();
    let mut probes = Vec::new();
    let mut fds = Vec::new();
    for path in sockets {
        match ListProbe::connect(&path).with_context(|| format!("connect {}", path.display())) {
            Ok(probe) => {
                fds.push(libc::pollfd {
                    fd: probe.reader.get_ref().get_ref().as_raw_fd(),
                    events: libc::POLLOUT,
                    revents: 0,
                });
                probes.push((replies.len(), probe));
                replies.push(None);
            }
            Err(e) => replies.push(Some(Err(e))),
        }
    }
    while !probes.is_empty() && Instant::now() < deadline {
        match crate::poll::until(&mut fds, deadline) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                for (index, _) in probes {
                    replies[index] = Some(Err(io::Error::from_raw_os_error(
                        e.raw_os_error().unwrap_or(libc::EIO),
                    )
                    .into()));
                }
                break;
            }
        }
        let mut i = 0;
        while i < probes.len() {
            let fd = &mut fds[i];
            let (index, probe) = &mut probes[i];
            if fd.revents == 0 {
                i += 1;
                continue;
            }
            replies[*index] = match probe.advance(fd) {
                Ok(None) => {
                    i += 1;
                    continue;
                }
                Ok(Some(processes)) => Some(Ok(processes)),
                Err(e) => Some(Err(e)),
            };
            fds.swap_remove(i);
            probes.swap_remove(i);
        }
    }
    replies
}

struct ListProbe {
    reader: BufReader<Take<UnixStream>>,
    sent: usize,
    line: Vec<u8>,
}

impl ListProbe {
    fn connect(path: &Path) -> io::Result<Self> {
        use rustix::net::{self, AddressFamily, SocketAddrUnix, SocketType};
        let addr = SocketAddrUnix::new(path)?;
        #[cfg(target_os = "linux")]
        let fd = net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            net::SocketFlags::NONBLOCK | net::SocketFlags::CLOEXEC,
            None,
        )?;
        #[cfg(not(target_os = "linux"))]
        let fd = net::socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
        let stream = UnixStream::from(fd);
        #[cfg(not(target_os = "linux"))]
        {
            rustix::io::fcntl_setfd(&stream, rustix::io::FdFlags::CLOEXEC)?;
            stream.set_nonblocking(true)?;
        }
        match net::connect(&stream, &addr) {
            Ok(()) | Err(rustix::io::Errno::INPROGRESS) => {}
            Err(e) => return Err(e.into()),
        }
        Ok(Self {
            reader: BufReader::new(stream.take(MAX_REPLY)),
            sent: 0,
            line: Vec::new(),
        })
    }

    fn advance(&mut self, fd: &mut libc::pollfd) -> Result<Option<Vec<ProcessInfo>>> {
        const REQUEST: &[u8] = b"{\"command\":\"list\"}\n";
        if self.sent < REQUEST.len() {
            let stream = self.reader.get_mut().get_mut();
            if let Some(e) = stream.take_error()? {
                return Err(e.into());
            }
            match stream.write(&REQUEST[self.sent..]) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero).into()),
                Ok(n) => self.sent += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                    ) => {}
                Err(e) => return Err(e.into()),
            }
            if self.sent == REQUEST.len() {
                fd.events = libc::POLLIN;
            }
            return Ok(None);
        }
        match self.reader.read_until(b'\n', &mut self.line) {
            Ok(_) => {
                let line = std::str::from_utf8(&self.line).map_err(io::Error::other)?;
                if line.trim().is_empty() {
                    return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
                }
                Ok(Some(parse_list(line)?))
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

/// The last `lines` lines of a process's stdout and stderr, as the manager keeps them.
pub fn logs(socket: &Path, name: &str, lines: usize) -> Result<(String, String)> {
    let mut lines = lines;
    let line = loop {
        let line = request(
            socket,
            &serde_json::json!({"command": "logs", "name": name, "lines": lines}),
            Duration::from_secs(5),
        )?;
        // A reply cut off at MAX_REPLY is no JSON at all: ask for fewer lines rather
        // than lose the whole history (long lines, or a large `lines`).
        if !line.ends_with('\n') && line.len() as u64 >= MAX_REPLY && lines > 1 {
            lines /= 2;
            continue;
        }
        break line;
    };
    match serde_json::from_str::<Response>(&line).context("parse logs reply")? {
        Response::ProcessLogs { stdout, stderr } => Ok((stdout, stderr)),
        Response::Error { message } => bail!("{message}"),
        _ => bail!("unexpected reply to logs"),
    }
}

/// Block until every process has settled, up to `deadline`. "Settled" includes
/// gave_up, exited and stopped, so check the process list afterwards.
pub fn wait(socket: &Path, deadline: Duration) -> Result<()> {
    let line = request(socket, &serde_json::json!({"command": "wait"}), deadline)?;
    parse_control(&line).map(|_| ())
}

/// How long `devdeck wait` and the dashboard's wait give a stack to settle by default.
pub const SETTLE: Duration = Duration::from_secs(120);

/// Wait until every process settles, then list them: what both `devdeck wait` and the
/// dashboard report from.
pub fn settle(socket: &Path, deadline: Duration) -> Result<Vec<ProcessInfo>> {
    wait(socket, deadline)?;
    list(socket)
}

/// Stop, restart or start processes through the manager that owns `socket`. Talking to
/// the socket (rather than running `devenv processes ...` in the folder) guarantees the
/// action reaches the exact manager on screen, even when profiles share a folder.
pub fn control(socket: &Path, command: &str, names: &[String]) -> Result<String> {
    let body = match command {
        "start" => serde_json::json!({"command": "start", "names": names}),
        _ => serde_json::json!({"command": command, "name": names.first()}),
    };
    let line = request(socket, &body, Duration::from_secs(10))?;
    parse_control(&line)
}

pub fn parse_control(line: &str) -> Result<String> {
    match serde_json::from_str::<Response>(line).context("parse reply")? {
        Response::Ok | Response::Ready => Ok(String::new()),
        Response::Error { message } => bail!("{message}"),
        Response::Start { outcome } => {
            let mut parts = Vec::new();
            if !outcome.scheduled.is_empty() {
                parts.push(format!("started {}", outcome.scheduled.join(", ")));
            }
            if !outcome.skipped.is_empty() {
                parts.push(format!("already running {}", outcome.skipped.join(", ")));
            }
            if !outcome.unknown.is_empty() {
                parts.push(format!("unknown {}", outcome.unknown.join(", ")));
            }
            if !outcome.failed.is_empty() {
                bail!("start failed: {}", serde_json::to_string(&outcome.failed)?);
            }
            Ok(parts.join("; "))
        }
        _ => bail!("unexpected reply"),
    }
}

pub fn parse_list(line: &str) -> Result<Vec<ProcessInfo>> {
    match serde_json::from_str::<Response>(line).context("parse list response")? {
        Response::ProcessList { processes } => Ok(processes),
        Response::Error { message } => bail!("manager error: {message}"),
        _ => bail!("unexpected response to list"),
    }
}

/// Open a live attach stream: a snapshot, then status changes and log lines. Read-only.
/// The longest attach event devdeck reads; a longer one is skipped, so one huge line
/// can't grow memory without limit.
const MAX_EVENT: usize = 1 << 20;

pub fn attach(socket: &Path) -> Result<Attach> {
    let mut stream = connect(socket, Duration::from_millis(1500))?;
    stream.write_all(b"{\"command\":\"attach\"}\n")?;
    // The stream stays open for as long as the manager runs; block on reads.
    stream.set_read_timeout(None)?;
    Ok(Attach {
        reader: BufReader::new(stream),
        pending: Vec::new(),
        overlong: false,
        skipped: 0,
    })
}

/// A live attach stream. devenv sends a snapshot, then replays the last lines of each
/// log in one burst, then sends status changes and log lines as they happen.
pub struct Attach {
    reader: BufReader<UnixStream>,
    /// A line cut short by a timeout, finished by the next read. Bytes, not text, so a
    /// character split across two reads survives.
    pending: Vec<u8>,
    /// The line being read passed `MAX_EVENT` and is being skipped to its end.
    overlong: bool,
    /// Lines that didn't parse as an event and were skipped.
    pub skipped: usize,
}

impl Attach {
    /// The next event, or `None` when nothing arrives within `quiet` (with `Some`) or
    /// the stream ends. A line that doesn't parse (a devenv upgrade changed an event's
    /// shape) is skipped and counted, so one odd event can't stop live logs; only an
    /// I/O error is returned, and it ends the stream.
    pub fn next_within(&mut self, quiet: Option<Duration>) -> Option<Result<AttachEvent>> {
        // macOS refuses to set a timeout on a socket whose peer has closed (EINVAL), but
        // lines it already sent may still be buffered here: read them anyway. A closed
        // peer can't block the read; it returns end of stream once they're drained.
        let _ = self.reader.get_ref().set_read_timeout(quiet);
        loop {
            let buf = match self.reader.fill_buf() {
                Ok(buf) => buf,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return None;
                }
                Err(e) => return Some(Err(e.into())),
            };
            if buf.is_empty() {
                return None;
            }
            let Some(end) = buf.iter().position(|&b| b == b'\n') else {
                let n = buf.len();
                if !self.overlong {
                    if self.pending.len() + n > MAX_EVENT {
                        self.overlong = true;
                        self.pending.clear();
                    } else {
                        self.pending.extend_from_slice(buf);
                    }
                }
                self.reader.consume(n);
                continue;
            };
            if !self.overlong {
                self.pending.extend_from_slice(&buf[..end]);
            }
            self.reader.consume(end + 1);
            let line = std::mem::take(&mut self.pending);
            if std::mem::take(&mut self.overlong) || line.len() > MAX_EVENT {
                self.skipped += 1;
                continue;
            }
            match serde_json::from_slice::<AttachEvent>(&line) {
                Ok(ev) => return Some(Ok(ev)),
                Err(_) => self.skipped += 1,
            }
        }
    }
}

impl Iterator for Attach {
    type Item = Result<AttachEvent>;
    fn next(&mut self) -> Option<Self::Item> {
        self.next_within(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_real_list_response() {
        let line = r#"{"status":"process_list","processes":[{"name":"server","phase":"ready","restart_count":0,"ports":[{"name":"http","port":5000}]},{"name":"worker","phase":"gave_up","restart_count":5,"ports":[]}]}"#;
        let procs = parse_list(line).unwrap();
        assert_eq!(procs.len(), 2);
        assert_eq!(procs[0].ports[0].port, 5000);
        assert_eq!(procs[1].phase, Phase::GaveUp);
        assert!(procs[1].phase.is_failed());
        assert!(!Phase::Exited.is_failed());
    }

    #[test]
    fn parses_control_replies() {
        // Shapes captured from devenv 2.4's socket.
        assert_eq!(parse_control(r#"{"status":"ok"}"#).unwrap(), "");
        let start = r#"{"status":"start","outcome":{"scheduled":["web"],"skipped":[],"unknown":["nosuch"],"failed":[]}}"#;
        assert_eq!(parse_control(start).unwrap(), "started web; unknown nosuch");
        let err = r#"{"status":"error","message":"failed to stop process 'nosuch': Process nosuch not found"}"#;
        assert!(
            parse_control(err)
                .unwrap_err()
                .to_string()
                .contains("not found")
        );
    }

    #[test]
    fn unknown_phase_degrades() {
        let line = r#"{"status":"process_list","processes":[{"name":"x","phase":"hibernating"}]}"#;
        let procs = parse_list(line).unwrap();
        assert_eq!(procs[0].phase, Phase::Unknown);
    }

    #[test]
    fn error_response_is_an_error() {
        assert!(parse_list(r#"{"status":"error","message":"nope"}"#).is_err());
    }

    #[test]
    fn parses_attach_events() {
        let log = r#"{"event":"log","name":"admin","stream":"stdout","line":"ready"}"#;
        match serde_json::from_str::<AttachEvent>(log).unwrap() {
            AttachEvent::Log { name, stream, line } => {
                assert_eq!(
                    (name.as_str(), stream, line.as_str()),
                    ("admin", LogStream::Stdout, "ready")
                );
            }
            other => panic!("unexpected {other:?}"),
        }
        let snap = r#"{"event":"snapshot","processes":[]}"#;
        assert!(matches!(
            serde_json::from_str::<AttachEvent>(snap).unwrap(),
            AttachEvent::Snapshot { .. }
        ));
    }

    #[test]
    fn a_line_that_does_not_parse_is_skipped_not_the_end_of_the_stream() {
        use std::os::unix::net::UnixListener;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.sock");
        let listener = UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut req = String::new();
            BufReader::new(c.try_clone().unwrap())
                .read_line(&mut req)
                .unwrap();
            c.write_all(b"{\"event\":\"snapshot\",\"processes\":[]}\n")
                .unwrap();
            c.write_all(b"{\"event\":\"log\",\"name\":7}\n").unwrap();
            c.write_all(b"not json\n").unwrap();
            c.write_all(
                b"{\"event\":\"log\",\"name\":\"web\",\"stream\":\"stdout\",\"line\":\"after\"}\n",
            )
            .unwrap();
        });
        let mut events = attach(&path).unwrap();
        let got: Vec<AttachEvent> = events.by_ref().map(|e| e.unwrap()).collect();
        assert_eq!(got.len(), 2, "{got:?} skipped {}", events.skipped);
        assert!(matches!(&got[1], AttachEvent::Log { line, .. } if line == "after"));
        assert_eq!(events.skipped, 2);
    }

    #[test]
    fn a_log_reply_too_large_to_read_asks_again_for_fewer_lines() {
        use std::os::unix::net::UnixListener;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.sock");
        let listener = UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            for c in listener.incoming() {
                let mut c = c.unwrap();
                let mut req = String::new();
                BufReader::new(c.try_clone().unwrap())
                    .read_line(&mut req)
                    .unwrap();
                let asked: serde_json::Value = serde_json::from_str(&req).unwrap();
                let n = asked["lines"].as_u64().unwrap() as usize;
                // Each line is 1 KiB, so 10,000 lines overrun MAX_REPLY.
                let body = vec!["x".repeat(1023); n].join("\n");
                let reply = serde_json::json!({"status": "process_logs", "stdout": body});
                let _ = c.write_all(format!("{reply}\n").as_bytes());
            }
        });
        let (stdout, _) = logs(&path, "web", 10_000).unwrap();
        let got = stdout.lines().count();
        assert!(got > 1000 && got < 10_000, "{got} lines");
    }

    #[test]
    fn a_character_split_across_reads_survives_and_a_huge_line_is_skipped() {
        use std::os::unix::net::UnixListener;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.sock");
        let listener = UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut req = String::new();
            BufReader::new(c.try_clone().unwrap())
                .read_line(&mut req)
                .unwrap();
            let line = "{\"event\":\"log\",\"name\":\"web\",\"stream\":\"stdout\",\"line\":\"caf\u{e9}\"}\n";
            let bytes = line.as_bytes();
            let cut = line.find('\u{e9}').unwrap() + 1; // inside the two-byte é
            c.write_all(&bytes[..cut]).unwrap();
            std::thread::sleep(Duration::from_millis(150));
            c.write_all(&bytes[cut..]).unwrap();
            let huge = format!(
                "{{\"event\":\"log\",\"name\":\"web\",\"stream\":\"stdout\",\"line\":\"{}\"}}\n",
                "x".repeat(MAX_EVENT + 10)
            );
            c.write_all(huge.as_bytes()).unwrap();
            c.write_all(line.as_bytes()).unwrap();
        });
        let mut events = attach(&path).unwrap();
        // The first read times out mid-character; the line still arrives whole.
        let mut got = Vec::new();
        while got.len() < 2 {
            match events.next_within(Some(Duration::from_millis(50))) {
                Some(Ok(AttachEvent::Log { line, .. })) => got.push(line),
                Some(other) => panic!("{other:?}"),
                None => {}
            }
        }
        assert_eq!(got, ["caf\u{e9}", "caf\u{e9}"]);
        assert_eq!(events.skipped, 1, "the huge line is skipped");
    }
}
