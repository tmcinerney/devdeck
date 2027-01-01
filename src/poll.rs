use std::io;
use std::time::Instant;

/// Wait for descriptor readiness without letting an interrupted call extend the deadline.
pub(crate) fn until(fds: &mut [libc::pollfd], deadline: Instant) -> io::Result<usize> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let millis = left.as_nanos().div_ceil(1_000_000);
        let timeout = i32::try_from(millis).unwrap_or(i32::MAX);
        // SAFETY: fds has exactly this many initialized pollfd entries for the call.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if ready >= 0 {
            return Ok(ready as usize);
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}
