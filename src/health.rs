//! A quick HTTP check on processes' web ports, so a server that is "ready" to devenv
//! but answering 500s (or not answering) stands out. Read-only: one `GET /` to
//! localhost with a short timeout.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Http {
    Status(u16),
    /// Connected but no HTTP status line came back in time.
    NoReply,
    /// Nothing accepted the connection.
    Refused,
}

impl Http {
    pub fn label(&self) -> String {
        match self {
            Http::Status(c) => c.to_string(),
            Http::NoReply => "no reply".into(),
            Http::Refused => "refused".into(),
        }
    }

    /// Server errors and dead ports are bad; 2xx-4xx means something is serving.
    pub fn is_bad(&self) -> bool {
        !matches!(self, Http::Status(c) if *c < 500)
    }
}

/// Connect to a port on this machine over IPv4, then IPv6: Node 17+ and Vite bind
/// `localhost` to ::1 only on many Macs, so 127.0.0.1 alone reports a healthy server
/// as refused.
pub fn connect_local(port: u16, timeout: Duration) -> Option<TcpStream> {
    [
        SocketAddr::from(([127, 0, 0, 1], port)),
        SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port)),
    ]
    .iter()
    .find_map(|a| TcpStream::connect_timeout(a, timeout).ok())
}

pub fn check(port: u16, path: &str, timeout: Duration) -> Http {
    let Some(mut stream) = connect_local(port, timeout) else {
        return Http::Refused;
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let req =
        format!("GET {path} HTTP/1.0\r\nHost: localhost:{port}\r\nUser-Agent: devdeck\r\n\r\n");
    if stream.write_all(req.as_bytes()).is_err() {
        return Http::NoReply;
    }
    let mut buf = [0u8; 64];
    let mut got = 0;
    while got < buf.len() {
        match stream.read(&mut buf[got..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => got += n,
        }
        if buf[..got].contains(&b'\n') {
            break;
        }
    }
    parse_status(&buf[..got]).map_or(Http::NoReply, Http::Status)
}

fn parse_status(head: &[u8]) -> Option<u16> {
    let line = std::str::from_utf8(head).ok()?.lines().next()?;
    let mut parts = line.split_whitespace();
    parts.next().filter(|p| p.starts_with("HTTP/"))?;
    parts.next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn parses_status_lines() {
        assert_eq!(
            parse_status(b"HTTP/1.1 503 Service Unavailable\r\n"),
            Some(503)
        );
        assert_eq!(parse_status(b"SSH-2.0-OpenSSH\r\n"), None);
    }

    #[test]
    fn checks_a_local_server() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let t = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut b = [0u8; 256];
            let _ = s.read(&mut b);
            s.write_all(b"HTTP/1.1 500 Internal Server Error\r\n\r\n")
                .unwrap();
        });
        let r = check(port, "/", Duration::from_millis(800));
        t.join().unwrap();
        assert_eq!(r, Http::Status(500));
        assert!(r.is_bad());
        assert!(!Http::Status(404).is_bad());
    }

    #[test]
    fn refused_port() {
        // A freed port can be taken at once by another test listening on ::1 (check tries
        // both), so allow a few fresh ports before calling it a failure.
        let refused = (0..5).any(|_| {
            let port = TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port();
            check(port, "/", Duration::from_millis(800)) == Http::Refused
        });
        assert!(refused);
    }

    #[test]
    fn a_server_listening_only_on_ipv6_localhost_is_seen() {
        use std::io::Write;
        let Ok(listener) = std::net::TcpListener::bind("[::1]:0") else {
            return; // no IPv6 loopback here
        };
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut c, _)) = listener.accept() {
                let mut buf = [0u8; 256];
                let _ = std::io::Read::read(&mut c, &mut buf);
                let _ = c.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            }
        });
        assert_eq!(check(port, "/", Duration::from_secs(2)), Http::Status(200));
    }
}
