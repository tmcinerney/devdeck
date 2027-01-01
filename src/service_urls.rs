//! Literal, untrusted display metadata beside a stack's devenv config.

use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use serde::Deserialize;
use url::Url;

pub(super) const FILE: &str = "devdeck.targets.toml";
const MAX_BYTES: usize = 16 * 1024;

#[derive(Debug, Default)]
pub(super) struct ServiceUrls {
    pub rows: Vec<ServiceUrl>,
    pub skipped: usize,
}

#[derive(Debug)]
pub(super) struct ServiceUrl {
    pub label: String,
    pub url: Url,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    targets: Vec<toml::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    label: String,
    url: String,
}

pub(super) fn present(root: &Path) -> bool {
    fs::symlink_metadata(root.join(FILE)).is_ok()
}

pub(super) fn read(root: &Path) -> Result<ServiceUrls, &'static str> {
    let path = root.join(FILE);
    let regular = |m: &fs::Metadata| m.is_file() && m.nlink() == 1;
    match fs::symlink_metadata(&path) {
        Ok(m) if regular(&m) => {}
        Ok(_) => return Err("Not a standalone regular file."),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(ServiceUrls::default()),
        Err(_) => return Err("Could not read the file."),
    }
    // Don't follow a symlink or block on a FIFO if the entry is swapped after the check.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "Could not open the file.")?;
    if !file.metadata().is_ok_and(|m| regular(&m)) {
        return Err("Not a standalone regular file.");
    }
    let mut text = String::new();
    file.take((MAX_BYTES + 1) as u64)
        .read_to_string(&mut text)
        .map_err(|_| "Could not read the file as text.")?;
    if text.len() > MAX_BYTES {
        return Err("File exceeds 16 KiB.");
    }
    parse(&text)
}

pub(super) fn parse(text: &str) -> Result<ServiceUrls, &'static str> {
    // Parser errors can quote arbitrary file contents. Don't show them in the dashboard.
    let file =
        toml::from_str::<File>(text).map_err(|_| "Expected TOML with [[targets]] entries.")?;
    let mut urls = ServiceUrls::default();
    for value in file.targets {
        if let Ok(Entry { label, url }) = value.try_into()
            && !label.trim().is_empty()
            && !label.chars().any(unsafe_text)
            && let Some(url) = web_url(&url)
        {
            urls.rows.push(ServiceUrl { label, url });
        } else {
            urls.skipped += 1;
        }
    }
    Ok(urls)
}

fn unsafe_text(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn web_url(text: &str) -> Option<Url> {
    let (scheme, rest) = text.split_once("://")?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return None;
    }
    // Reject inputs the URL parser might otherwise repair, and places credentials can
    // be embedded. Only the parser's canonical serialization is displayed or opened.
    let authority = rest.split('/').next()?;
    if authority.is_empty()
        || authority.ends_with(':')
        || authority.contains('@')
        || text.contains(['\\', '?', '#'])
        || text.chars().any(|c| c.is_whitespace() || unsafe_text(c))
    {
        return None;
    }
    let url = Url::parse(text).ok()?;
    url.has_host().then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_literal_web_destinations_and_skips_bad_rows_in_order() {
        let urls = parse(
            r#"
[[targets]]
label = "Backend"
url = "HTTP://LOCALHOST:8000/api"

[[targets]]
label = "Unexpected command"
url = "https://example.test"
command = "anything"

[[targets]]
label = "Missing URL"

[[targets]]
label = 42
url = "https://example.test"

[[targets]]
label = "  "
url = "https://example.test"

[[targets]]
label = "Terminal\u001Bcontrol"
url = "https://example.test"

[[targets]]
label = "Bidi\u202Econtrol"
url = "https://example.test"

[[targets]]
label = "Sign-in"
url = "https://login.example.test/sign-in"

[[targets]]
label = "Local IPv6"
url = "http://[::1]:9000"
"#,
        )
        .unwrap();
        assert_eq!(urls.skipped, 6);
        assert_eq!(
            urls.rows
                .iter()
                .map(|row| (row.label.as_str(), row.url.as_str()))
                .collect::<Vec<_>>(),
            [
                ("Backend", "http://localhost:8000/api"),
                ("Sign-in", "https://login.example.test/sign-in"),
                ("Local IPv6", "http://[::1]:9000/"),
            ]
        );
    }

    #[test]
    fn rejects_non_web_ambiguous_and_credential_bearing_urls() {
        for url in [
            "/sign-in",
            "//example.test/api",
            "javascript://example.test",
            "file:///etc/passwd",
            "ssh://example.test",
            "--help",
            "https:example.test",
            "https:///example.test",
            "https://",
            "https://[::1",
            "https://example.test:",
            "https://example.test:65536",
            "https://user:fake-secret@example.test",
            "https://@example.test",
            "https://%40example.test",
            "https://example.test/a?token=fake-secret",
            "https://example.test/#access_token=fake-secret",
            "https://example.test\\@other.test",
            "https://example.test/white space",
            " https://example.test/",
            "https://example.test/\nopen",
        ] {
            assert!(web_url(url).is_none(), "accepted {url:?}");
        }
    }

    #[test]
    fn reads_only_the_named_file_in_the_stack_folder() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let stack = root.join("api");
        fs::create_dir(&stack).unwrap();
        let parent = root.join(FILE);
        let file = stack.join(FILE);
        let text = "[[targets]]\nlabel = 'Sign-in'\nurl = 'https://login.example.test/'\n";
        fs::write(&parent, text).unwrap();
        assert!(
            read(&stack).unwrap().rows.is_empty(),
            "read from the parent"
        );
        std::os::unix::fs::symlink(&parent, &file).unwrap();
        assert!(read(&stack).is_err(), "followed a symlink");
        fs::remove_file(&file).unwrap();
        fs::hard_link(&parent, &file).unwrap();
        assert!(read(&stack).is_err(), "followed a hard link");
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(read(&stack).is_err(), "accepted a directory");
        fs::remove_dir(&file).unwrap();
        fs::write(&file, format!("{text}#{}", "x".repeat(MAX_BYTES))).unwrap();
        assert_eq!(read(&stack).unwrap_err(), "File exceeds 16 KiB.");
        fs::write(&file, "[[targets]]\nurl = 'fake-secret").unwrap();
        assert!(!read(&stack).unwrap_err().contains("fake-secret"));
        fs::write(&file, text).unwrap();
        assert_eq!(read(&stack).unwrap().rows[0].label, "Sign-in");
    }
}
