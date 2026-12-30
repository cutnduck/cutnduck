//! Telling the person about a newer version: what they chose and what was found, in their
//! settings folder. The program looks by itself only after they agreed.

use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use cutnduck_engine::update::{self, Version};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api::{Res, arg, e};
use crate::lang::txt_with;

const DAY: u64 = 24 * 3600;

/// Held while the file is changed (never while asking GitHub).
static FILE: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// Look by itself? None until the person has answered.
    auto: Option<bool>,
    /// When GitHub last answered (seconds since 1970).
    checked: u64,
    /// What it answered.
    latest: Option<String>,
    /// The version the person does not want to hear about.
    skipped: Option<String>,
}

impl Saved {
    fn due(&self, now: u64) -> bool {
        // a time in the future: the clock was wrong
        self.auto == Some(true) && (self.checked > now || now - self.checked >= DAY)
    }

    /// The version to tell about by itself, which the person has to have agreed to: the
    /// button in the settings also leaves what it found here.
    fn notice(&self, current: Version) -> Option<Version> {
        if self.auto != Some(true) {
            return None;
        }
        let v = Version::parse(self.latest.as_deref()?)?;
        let skipped = self.skipped.as_deref().and_then(Version::parse);
        (v > current && Some(v) != skipped).then_some(v)
    }
}

fn file() -> PathBuf {
    cutnduck_engine::paths::config_dir().join("updates.json")
}

fn load() -> Saved {
    std::fs::read(file())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn change(f: impl FnOnce(&mut Saved)) -> Res<Saved> {
    let _held = FILE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut s = load();
    f(&mut s);
    let write = || {
        let file = file();
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(file, serde_json::to_vec(&s)?)
    };
    write().map_err(|err| e(err.into()))?;
    Ok(s)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn current() -> Version {
    Version::parse(crate::crash::version()).expect("the version is three numbers")
}

fn state(s: &Saved) -> Value {
    json!({ "auto": s.auto, "notice": s.notice(current()).map(|v| v.to_string()) })
}

fn ask() -> Res<Version> {
    let v = update::latest().map_err(|err| {
        // the person gets a plain sentence; the log keeps the reason
        crate::crash::log("INFO", &err.to_string());
        e(err)
    })?;
    change(|s| {
        s.checked = now();
        s.latest = Some(v.to_string());
    })?;
    Ok(v)
}

fn version(args: &Value) -> Res<Version> {
    let s: String = arg(args, "version")?;
    Version::parse(&s).ok_or_else(|| format!("not a version: '{s}'"))
}

/// The commands of the interface; None when it is not one of these.
pub(crate) fn call(cmd: &str, args: &Value) -> Option<Res<Value>> {
    Some(match cmd {
        // what is known; nothing is asked
        "updState" => Ok(state(&load())),
        "updAuto" => arg::<bool>(args, "on")
            .and_then(|on| change(|s| s.auto = Some(on)))
            .map(|s| state(&s)),
        // at start: once a day, if the person agreed; without the internet it says nothing
        "updQuiet" => {
            if load().due(now()) {
                let _ = ask(); // the reason is in the log
            }
            Ok(state(&load()))
        }
        // the button
        "updCheck" => ask().map(|v| json!({ "version": v.to_string(), "newer": v > current() })),
        "updSkip" => version(args)
            .and_then(|v| change(|s| s.skipped = Some(v.to_string())))
            .map(|s| state(&s)),
        "updOpen" => version(args).and_then(|v| {
            let url = v.page();
            browse(&url).map(|()| Value::Null).map_err(|err| {
                crate::crash::log("WARN", &format!("opening the browser: {err}"));
                txt_with("err.browser", &[("url", &url)])
            })
        }),
        _ => return None,
    })
}

/// Opens a page in the person's browser.
fn browse(url: &str) -> std::io::Result<()> {
    let program = if cfg!(windows) {
        // by its whole path: not some other file of that name
        let dir = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        PathBuf::from(dir).join("explorer.exe")
    } else if cfg!(target_os = "macos") {
        "/usr/bin/open".into()
    } else {
        "xdg-open".into()
    };
    let mut child = std::process::Command::new(program).arg(url).spawn()?;
    // its exit code says nothing on Windows; waiting only clears it away
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_looks_once_a_day_and_only_when_allowed() {
        let s = |auto, checked| Saved {
            auto,
            checked,
            ..Saved::default()
        };
        let t = 1_000_000;
        assert!(!s(None, 0).due(t), "not answered yet");
        assert!(!s(Some(false), 0).due(t));
        assert!(s(Some(true), 0).due(t));
        assert!(!s(Some(true), t - DAY + 1).due(t));
        assert!(s(Some(true), t - DAY).due(t));
        assert!(s(Some(true), t + 5).due(t), "the clock was wrong");
    }

    #[test]
    fn it_tells_about_newer_versions_that_were_not_skipped() {
        let cur = Version::parse("0.3.0").unwrap();
        let n = |latest: &str, skipped: Option<&str>| {
            Saved {
                auto: Some(true),
                latest: Some(latest.into()),
                skipped: skipped.map(String::from),
                ..Saved::default()
            }
            .notice(cur)
            .map(|v| v.to_string())
        };
        assert_eq!(n("0.3.1", None).as_deref(), Some("0.3.1"));
        assert_eq!(n("0.3.0", None), None);
        assert_eq!(n("0.2.0", None), None);
        assert_eq!(n("0.3.1", Some("0.3.1")), None);
        assert_eq!(n("0.3.2", Some("0.3.1")).as_deref(), Some("0.3.2"));
        assert_eq!(n("nonsense", None), None);
        assert_eq!(Saved::default().notice(cur), None);
        // found with the button by someone who does not want to be told
        for auto in [None, Some(false)] {
            let s = Saved {
                auto,
                latest: Some("0.3.1".into()),
                ..Saved::default()
            };
            assert_eq!(s.notice(cur), None, "{auto:?}");
        }
    }
}
