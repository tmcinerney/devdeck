//! The history a stack's log panes open with.
//!
//! devenv's attach stream replays only the last 50 lines, interleaved across processes
//! and streams in true order. Its `logs` request returns far more, but per process and
//! per stream, with no times. So: read `history` lines per stream first, then attach,
//! drop the part of the read that the replay repeats, merge each process's older stdout
//! and stderr by position, and end with the replay itself, which is exact.

use crate::protocol::LogStream;

/// Lines read with `logs` for one process: stdout, then stderr, oldest first.
pub struct Read {
    pub name: String,
    pub stdout: Vec<String>,
    pub stderr: Vec<String>,
}

/// One log line for a process.
pub type Entry = (String, LogStream, String);

/// The read history followed by the replay, with nothing shown twice.
pub fn merge(read: Vec<Read>, replay: Vec<Entry>) -> Vec<Entry> {
    let mut out = Vec::new();
    for r in read {
        let replayed = |stream: LogStream| -> Vec<&str> {
            replay
                .iter()
                .filter(|(n, s, _)| *n == r.name && *s == stream)
                .map(|(_, _, t)| t.as_str())
                .collect()
        };
        let out_old = older(&r.stdout, &replayed(LogStream::Stdout));
        let err_old = older(&r.stderr, &replayed(LogStream::Stderr));
        for (stream, text) in interleave(out_old, err_old) {
            out.push((r.name.clone(), stream, text.clone()));
        }
    }
    out.extend(replay);
    out
}

/// The lines of `read` from before `replay` starts: drop the longest tail of `read`
/// that the replay begins with.
fn older<'a>(read: &'a [String], replay: &[&str]) -> &'a [String] {
    let most = read.len().min(replay.len());
    for m in (1..=most).rev() {
        if read[read.len() - m..]
            .iter()
            .zip(&replay[..m])
            .all(|(a, b)| a == b)
        {
            return &read[..read.len() - m];
        }
    }
    read
}

/// Merge two streams with no times, keeping each in order and spreading them evenly:
/// a fair guess, since only the replay knows the true order.
fn interleave<'a>(out: &'a [String], err: &'a [String]) -> Vec<(LogStream, &'a String)> {
    let (n, k) = (out.len(), err.len());
    let (mut i, mut j) = (0, 0);
    let mut merged = Vec::with_capacity(n + k);
    while i < n || j < k {
        // Take stdout while its position so far is behind stderr's.
        let take_out = j == k || (i < n && (i + 1) * k <= (j + 1) * n);
        if take_out {
            merged.push((LogStream::Stdout, &out[i]));
            i += 1;
        } else {
            merged.push((LogStream::Stderr, &err[j]));
            j += 1;
        }
    }
    merged
}

/// Split a `logs` reply into lines.
pub fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

/// Collect devenv's replay burst after the attach snapshot: log lines until the stream
/// goes quiet for `quiet`, `longest` has passed, or `cap` lines are in, whichever comes
/// first. Other events seen meanwhile are held, in order, for the caller to deliver.
/// `next` reads one event, waiting at most the given time; `None` means nothing came.
pub fn collect_replay(
    mut next: impl FnMut(std::time::Duration) -> Option<crate::protocol::AttachEvent>,
    quiet: std::time::Duration,
    longest: std::time::Duration,
    cap: usize,
) -> (
    Vec<(String, crate::protocol::LogStream, String)>,
    Vec<crate::protocol::AttachEvent>,
) {
    use crate::protocol::AttachEvent;
    let end = std::time::Instant::now() + longest;
    let mut replay = Vec::new();
    let mut held = Vec::new();
    while replay.len() < cap {
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        match next(quiet.min(left)) {
            Some(AttachEvent::Log { name, stream, line }) => replay.push((name, stream, line)),
            Some(other) => held.push(other),
            None => break,
        }
    }
    (replay, held)
}

#[cfg(test)]
mod tests {
    use super::*;
    use LogStream::*;

    fn v(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|s| s.to_string()).collect()
    }

    fn e(name: &str, stream: LogStream, text: &str) -> Entry {
        (name.into(), stream, text.into())
    }

    #[test]
    fn the_replay_is_not_shown_twice() {
        let read = vec![Read {
            name: "api".into(),
            stdout: v(&["o1", "o2", "o3", "o4"]),
            stderr: v(&["e1", "e2"]),
        }];
        // The replay starts at o3 and e2 and has a newer line read missed.
        let replay = vec![
            e("api", Stdout, "o3"),
            e("api", Stderr, "e2"),
            e("api", Stdout, "o4"),
            e("api", Stdout, "o5"),
        ];
        let got: Vec<String> = merge(read, replay).into_iter().map(|(_, _, t)| t).collect();
        assert_eq!(got, ["o1", "o2", "e1", "o3", "e2", "o4", "o5"]);
    }

    #[test]
    fn without_overlap_everything_read_comes_first() {
        let read = vec![Read {
            name: "w".into(),
            stdout: v(&["a", "b"]),
            stderr: vec![],
        }];
        let got = merge(read, vec![e("w", Stdout, "c")]);
        let texts: Vec<&str> = got.iter().map(|(_, _, t)| t.as_str()).collect();
        assert_eq!(texts, ["a", "b", "c"]);
    }

    #[test]
    fn streams_interleave_evenly_and_keep_their_order() {
        let out = v(&["o1", "o2", "o3", "o4"]);
        let err = v(&["e1", "e2"]);
        let got: Vec<&str> = interleave(&out, &err)
            .into_iter()
            .map(|(_, t)| t.as_str())
            .collect();
        assert_eq!(got, ["o1", "o2", "e1", "o3", "o4", "e2"]);
    }

    #[test]
    fn other_processes_replays_do_not_trim_this_one() {
        let read = vec![Read {
            name: "api".into(),
            stdout: v(&["x"]),
            stderr: vec![],
        }];
        let got = merge(read, vec![e("web", Stdout, "x")]);
        assert_eq!(got.len(), 2, "api's x stays; web's x is the replay");
    }

    #[test]
    fn a_process_that_never_pauses_still_ends_the_replay() {
        use crate::protocol::{AttachEvent, LogStream};
        use std::time::{Duration, Instant};
        // A stream that never goes quiet for 250 ms.
        let tick = |pause: u64| {
            move |_| {
                std::thread::sleep(Duration::from_millis(pause));
                Some(AttachEvent::Log {
                    name: "api".into(),
                    stream: LogStream::Stdout,
                    line: "tick".into(),
                })
            }
        };
        // The cap ends it: exactly `cap` lines, long before the deadline.
        let (replay, _) = collect_replay(
            tick(0),
            Duration::from_millis(250),
            Duration::from_secs(60),
            100,
        );
        assert_eq!(replay.len(), 100, "stops at the cap");

        // The deadline ends it, however many lines are allowed. Generous bounds: CI
        // runners sleep longer than asked.
        let start = Instant::now();
        let (replay, _) = collect_replay(
            tick(5),
            Duration::from_millis(250),
            Duration::from_millis(200),
            usize::MAX,
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "stops at the deadline"
        );
        assert!(!replay.is_empty());
    }

    #[test]
    fn a_quiet_stream_ends_the_replay_and_other_events_are_held() {
        use crate::protocol::{AttachEvent, LogStream};
        use std::time::Duration;
        let mut script = vec![
            Some(AttachEvent::Log {
                name: "api".into(),
                stream: LogStream::Stderr,
                line: "a".into(),
            }),
            Some(AttachEvent::Other),
            Some(AttachEvent::Log {
                name: "api".into(),
                stream: LogStream::Stdout,
                line: "b".into(),
            }),
            None,
        ]
        .into_iter();
        let (replay, held) = collect_replay(
            |_| script.next().flatten(),
            Duration::from_millis(250),
            Duration::from_secs(1),
            100,
        );
        assert_eq!(
            replay.iter().map(|r| r.2.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(held.len(), 1);
    }
}
