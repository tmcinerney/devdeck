//! The read-only snapshot feed for desktop clients. Keep only the last snapshot;
//! clients get the current state, not a replay of intervening changes.

use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use crate::cli::StackRow;

const INTERVAL: Duration = Duration::from_secs(2);

#[derive(serde::Serialize)]
struct Snapshot<'a> {
    version: u8,
    #[serde(rename = "type")]
    kind: &'static str,
    stacks: &'a [StackRow],
}

/// Emit an initial snapshot, then poll discovery and emit only changed snapshots.
pub fn run() -> anyhow::Result<()> {
    let mut out = io::stdout().lock();
    let mut last = None;
    let file_type = rustix::fs::FileType::from_raw_mode(rustix::fs::fstat(&out)?.st_mode);
    let is_pipe = matches!(
        file_type,
        rustix::fs::FileType::Fifo | rustix::fs::FileType::Socket
    );
    let mut fd = [libc::pollfd {
        // An ignored entry makes poll just wait when stdout is a file or terminal.
        fd: if is_pipe { out.as_raw_fd() } else { -1 },
        // Darwin won't report a pipe hangup with an empty event mask. POLLPRI
        // arms the check without waking on normal writes or on a writable pipe.
        events: if cfg!(target_os = "macos") {
            libc::POLLPRI
        } else {
            0
        },
        revents: 0,
    }];
    loop {
        let stacks: Vec<_> = crate::discovery::discover()
            .into_iter()
            .map(|mut s| {
                // A manager can return the same processes and port bindings in another order.
                s.processes.sort_unstable_by(|a, b| a.name.cmp(&b.name));
                for p in &mut s.processes {
                    p.ports
                        .sort_unstable_by(|a, b| a.name.cmp(&b.name).then(a.port.cmp(&b.port)));
                }
                StackRow::from(s)
            })
            .collect();
        if last.as_ref() != Some(&stacks) {
            serde_json::to_writer(
                &mut out,
                &Snapshot {
                    version: 1,
                    kind: "snapshot",
                    stacks: &stacks,
                },
            )
            .map_err(io::Error::from)?;
            out.write_all(b"\n")?;
            out.flush()?;
            last = Some(stacks);
        }
        // A reader can disconnect without another state change to trigger a write.
        let next = Instant::now() + INTERVAL;
        if crate::poll::until(&mut fd, next)? != 0 {
            let events = fd[0].revents;
            if events & libc::POLLNVAL != 0 {
                return Err(io::Error::from_raw_os_error(libc::EBADF).into());
            }
            if events & (libc::POLLERR | libc::POLLHUP) != 0 {
                return Err(io::Error::from(io::ErrorKind::BrokenPipe).into());
            }
            // Socket priority data isn't a disconnect and must not make discovery spin.
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    }
}
