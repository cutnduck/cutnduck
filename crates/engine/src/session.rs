//! Working sessions on disk, for crash recovery.
//!
//! ```text
//! <root>/sessions/<id>/
//!     blocks/          immutable audio blocks
//!     manifest.json    current state (documents, mix), rewritten atomically after each change
//!     session.lock     held (OS file lock) while an app instance has the session open
//! ```
//!
//! `<root>` is the per-user local data directory (e.g. `%LOCALAPPDATA%\CutnDuck`), never the
//! temp directory (which the system may empty) or a roaming profile. A session folder that
//! still exists but whose lock is free was left behind by a crash and can be offered for
//! recovery.

use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::Result;
use crate::store::BlockStore;

const SESSIONS: &str = "sessions";
const MANIFEST: &str = "manifest.json";
const LOCK: &str = "session.lock";
/// Manifest format version, raised when the layout changes.
pub const MANIFEST_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Envelope<T> {
    version: u32,
    saved_unix: u64,
    state: T,
}

pub struct Session {
    dir: PathBuf,
    store: Arc<BlockStore>,
    _lock: File,
}

/// A session left behind (no running instance holds it).
#[derive(Clone, Debug)]
pub struct Leftover {
    pub dir: PathBuf,
    /// When its manifest was last saved (Unix seconds); `None` if it never got one.
    pub saved_unix: Option<u64>,
    pub size_bytes: u64,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Session {
    /// Starts a new, empty session under `root`.
    pub fn create(root: &Path) -> Result<Self> {
        let base = root.join(SESSIONS);
        fs::create_dir_all(&base)?;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let mut dir = base.join(format!("{nanos:x}"));
        let mut k = 0;
        while dir.exists() {
            k += 1;
            dir = base.join(format!("{nanos:x}-{k}"));
        }
        fs::create_dir_all(&dir)?;
        Self::open_dir(dir)
    }

    /// Reopens an existing session folder (e.g. to recover it). Fails if another running
    /// instance holds it.
    pub fn open_dir(dir: PathBuf) -> Result<Self> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(LOCK))?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "session is open in another window",
            ),
            TryLockError::Error(e) => e,
        })?;
        let store = Arc::new(BlockStore::open(dir.join("blocks"))?);
        Ok(Self {
            dir,
            store,
            _lock: lock,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn store(&self) -> &Arc<BlockStore> {
        &self.store
    }

    /// Saves the current state. Written to a temporary file first and then renamed, so a
    /// crash during the save keeps the previous manifest intact.
    pub fn save<T: Serialize>(&self, state: &T) -> Result<()> {
        let env = Envelope {
            version: MANIFEST_VERSION,
            saved_unix: now(),
            state,
        };
        let tmp = self.dir.join("manifest.json.tmp");
        {
            let f = File::create(&tmp)?;
            serde_json::to_writer(&f, &env)?;
            f.sync_data()?;
        }
        fs::rename(tmp, self.dir.join(MANIFEST))?;
        Ok(())
    }

    /// Loads the last saved state, if any.
    pub fn load<T: DeserializeOwned>(&self) -> Result<Option<T>> {
        let p = self.dir.join(MANIFEST);
        if !p.exists() {
            return Ok(None);
        }
        let env: Envelope<T> = serde_json::from_reader(File::open(p)?)?;
        Ok(Some(env.state))
    }

    /// Ends the session and deletes its folder (after a successful export, or when the user
    /// discards the work).
    pub fn discard(self) -> Result<()> {
        let dir = self.dir.clone();
        drop(self);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}

/// Reads the state saved in a session folder without opening the session (e.g. to describe
/// unfinished work before the person decides to recover it). `T` may be a subset of the
/// saved state: fields it does not name are skipped.
pub fn peek<T: DeserializeOwned>(dir: &Path) -> Option<T> {
    let bytes = fs::read(dir.join(MANIFEST)).ok()?;
    serde_json::from_slice::<Envelope<T>>(&bytes)
        .ok()
        .map(|e| e.state)
}

/// Sessions under `root` that no running instance holds: candidates for recovery.
/// Newest first.
pub fn leftovers(root: &Path) -> Result<Vec<Leftover>> {
    let base = root.join(SESSIONS);
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(&base) else {
        return Ok(out);
    };
    for e in rd {
        let dir = e?.path();
        if !dir.is_dir() || is_held(&dir) {
            continue;
        }
        let saved_unix = fs::read(dir.join(MANIFEST))
            .ok()
            .and_then(|b| serde_json::from_slice::<Envelope<serde::de::IgnoredAny>>(&b).ok())
            .map(|e| e.saved_unix);
        out.push(Leftover {
            size_bytes: dir_size(&dir),
            saved_unix,
            dir,
        });
    }
    out.sort_by_key(|l| std::cmp::Reverse(l.saved_unix));
    Ok(out)
}

/// Deletes the oldest leftover sessions until all leftovers together use at most `max_bytes`.
/// Returns the folders removed.
pub fn prune(root: &Path, max_bytes: u64) -> Result<Vec<PathBuf>> {
    let mut list = leftovers(root)?; // newest first
    let mut total: u64 = list.iter().map(|l| l.size_bytes).sum();
    let mut removed = Vec::new();
    while total > max_bytes {
        let Some(old) = list.pop() else { break };
        if is_held(&old.dir) {
            continue;
        }
        fs::remove_dir_all(&old.dir)?;
        total -= old.size_bytes;
        removed.push(old.dir);
    }
    Ok(removed)
}

/// Whether the folder holds any file besides its lock (a description or audio blocks; empty
/// subfolders do not count).
pub fn has_content(dir: &Path) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    rd.flatten().any(|e| match e.file_type() {
        Ok(t) if t.is_dir() => has_content(&e.path()),
        Ok(_) => e.file_name() != LOCK,
        Err(_) => true, // unknown: keep it
    })
}

/// Whether a running instance (this one or another) has the session open.
pub fn is_held(dir: &Path) -> bool {
    let Ok(f) = File::options().write(true).open(dir.join(LOCK)) else {
        return false;
    };
    matches!(f.try_lock(), Err(TryLockError::WouldBlock))
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(rd) = fs::read_dir(dir) else { return 0 };
    rd.flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}
