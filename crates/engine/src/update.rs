//! Is there a newer version? Asks GitHub which release is the latest; downloads nothing and
//! sends nothing about the person or the computer.

use std::fmt;
use std::time::Duration;

use ureq::ResponseExt;

use crate::{Error, Result};

const RELEASES: &str = "https://github.com/cutnduck/cutnduck/releases";

/// A released version: three numbers, as in "0.2.0".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u32; 3]);

impl Version {
    /// Reads "0.2.0" or a tag, "v0.2.0"; anything else (also "0.3.0-rc1") is None.
    pub fn parse(s: &str) -> Option<Self> {
        let mut out = [0; 3];
        let mut parts = s.strip_prefix('v').unwrap_or(s).split('.');
        for n in &mut out {
            let p = parts.next()?;
            if !p.bytes().all(|b| b.is_ascii_digit()) {
                return None; // parse() would take "+1"
            }
            *n = p.parse().ok()?;
        }
        parts.next().is_none().then_some(Self(out))
    }

    /// The page that says what is new in it and has the files.
    pub fn page(&self) -> String {
        format!("{RELEASES}/tag/v{self}")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let [a, b, c] = self.0;
        write!(f, "{a}.{b}.{c}")
    }
}

/// The latest published release (drafts and pre-releases do not count). Gives up after some
/// seconds.
pub fn latest() -> Result<Version> {
    // checks only: another server in place of GitHub
    if cfg!(debug_assertions)
        && let Ok(url) = std::env::var("CUTNDUCK_UPDATE_URL")
    {
        return latest_at(&url);
    }
    latest_at(&format!("{RELEASES}/latest"))
}

/// The address of the latest release leads to its page, ".../releases/tag/v0.2.0". That
/// needs no GitHub API, whose limit is shared by everyone behind one address.
fn latest_at(url: &str) -> Result<Version> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(crate::transcribe::tls())
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let resp = agent
        .get(url)
        .call()
        .map_err(|e| Error::Update(format!("network: {e}")))?;
    let path = resp.get_uri().path();
    path.rsplit_once("/releases/tag/")
        .and_then(|(_, tag)| Version::parse(tag))
        .ok_or_else(|| Error::Update(format!("unexpected answer: {path}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};

    #[test]
    fn versions_are_read_and_compared_as_numbers() {
        let v = |s| Version::parse(s).unwrap();
        assert_eq!(v("v0.2.0"), v("0.2.0"));
        assert!(v("0.10.0") > v("0.9.9"));
        assert!(v("1.0.0") > v("0.99.0"));
        assert_eq!(v("v1.2.3").to_string(), "1.2.3");
        assert!(v("0.3.0").page().ends_with("/releases/tag/v0.3.0"));
        for bad in [
            "",
            "v",
            "1.2",
            "1.2.3.4",
            "0.3.0-rc1",
            "1.+2.3",
            "1..3",
            "x",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    /// Answers like GitHub: a redirect from "/latest" to `to`, and a page there.
    fn server(to: &'static str) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/latest", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut c in l.incoming().flatten() {
                let mut lines = BufReader::new(c.try_clone().unwrap()).lines();
                let first = lines.next().unwrap().unwrap();
                lines.find(|l| l.as_ref().is_ok_and(|l| l.is_empty()));
                let head = if first.starts_with("GET /latest ") {
                    format!("302 Found\r\nLocation: {to}")
                } else {
                    "200 OK".into()
                };
                let _ = write!(
                    c,
                    "HTTP/1.1 {head}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
        });
        url
    }

    #[test]
    fn the_latest_release_is_where_the_address_leads() {
        assert_eq!(
            latest_at(&server("/a/b/releases/tag/v1.4.0")).unwrap(),
            Version([1, 4, 0])
        );
        // no release yet: GitHub leads to the empty list
        let err = latest_at(&server("/a/b/releases")).unwrap_err();
        assert!(matches!(&err, Error::Update(m) if m.starts_with("unexpected")));
        // nobody there
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = free.local_addr().unwrap();
        drop(free);
        let err = latest_at(&format!("http://{addr}/latest")).unwrap_err();
        assert!(matches!(&err, Error::Update(m) if m.starts_with("network")));
    }
}
