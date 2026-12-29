//! Saved mix projects.
//!
//! A project is a self-contained folder, so it can be moved, copied to a network drive or
//! opened on another computer, and the original recordings can be deleted:
//!
//! ```text
//! Wiadomości 8:00.cutnduck/
//!     project.json     tracks, clip positions and gains, settings
//!     audio/1.wav      each clip's audio as it is now (edits applied),
//!     audio/2.wav      32-bit float, so exactly what the editor had
//!     lock             held (OS file lock) while someone has the project open
//!     lock.json        who that is, for the "opened by …" notice
//! ```
//!
//! Saving is safe against crashes and full disks: new audio files are written first, then
//! `project.json` is replaced in one step, and only then are audio files nobody uses any
//! more deleted. Audio that has not changed since the last save or open is not written again.

use std::collections::HashMap;
use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::ProjectProblem;
use crate::mix::{Clip, Mix, MixParams, Track, TrackKind, Trim};
use crate::seq::Piece;
use crate::store::BlockStore;
use crate::wav::{self, WavFormat};
use crate::{Error, Result, decode, paths};

/// Folder name ending for projects.
pub const EXTENSION: &str = "cutnduck";

/// A project folder's name without its ending ("Wiadomości.cutnduck" → "Wiadomości").
pub fn name_without_extension(name: &str) -> &str {
    name.strip_suffix(EXTENSION)
        .and_then(|n| n.strip_suffix('.'))
        .unwrap_or(name)
}

/// Project file format version, raised when the layout changes.
/// (2: clips with trimmed edges or made longer by repeating.)
pub const VERSION: u32 = 2;

const FILE: &str = "project.json";
const AUDIO: &str = "audio";
const LOCK: &str = "lock";
const LOCK_INFO: &str = "lock.json";

#[derive(Serialize, Deserialize)]
struct ProjectFile {
    version: u32,
    sample_rate: u32,
    params: MixParams,
    tracks: Vec<TrackFile>,
    next_id: u64,
    saved_by: String,
    saved_on: String,
    saved_unix: u64,
}

#[derive(Serialize, Deserialize)]
struct TrackFile {
    id: u64,
    name: String,
    kind: TrackKind,
    gain_db: f64,
    mute: bool,
    solo: bool,
    #[serde(rename = "loop")]
    loop_last: bool,
    clips: Vec<ClipFile>,
}

#[derive(Serialize, Deserialize)]
struct ClipFile {
    id: u64,
    name: String,
    start: i64,
    gain_db: f64,
    #[serde(default)]
    source: Option<String>,
    /// File in `audio/`.
    audio: String,
    #[serde(default, skip_serializing_if = "is_whole")]
    trim: Trim,
}

fn is_whole(t: &Trim) -> bool {
    *t == Trim::default()
}

/// Who has a project open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    pub user: String,
    pub host: String,
    pub since_unix: u64,
}

/// An open project.
pub struct Project {
    dir: PathBuf,
    /// Audio already in the folder: the pieces it was loaded or saved as, and its file.
    known: HashMap<Vec<Piece>, String>,
    lock: Option<File>,
    /// Someone else has it open: it can be looked at and played, but not saved
    /// (until [`take_over`](Self::take_over), or "save as" elsewhere).
    held_by: Option<Holder>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn bad(path: &Path, problem: ProjectProblem) -> Error {
    Error::BadProject {
        path: path.to_path_buf(),
        problem,
    }
}

impl Project {
    /// Starts a new project in `dir` (which must not exist yet, or be empty).
    pub fn create(dir: impl Into<PathBuf>) -> Result<Self> {
        let dir = dir.into();
        if dir.exists() && fs::read_dir(&dir)?.next().is_some() {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("{} already exists and is not empty", dir.display()),
            )));
        }
        fs::create_dir_all(dir.join(AUDIO))?;
        let mut p = Self {
            dir,
            known: HashMap::new(),
            lock: None,
            held_by: None,
        };
        p.acquire()?;
        Ok(p)
    }

    /// Opens a project, loading its audio into `store`. If someone else has it open, the
    /// project opens read-only and [`held_by`](Self::held_by) says who.
    pub fn open(dir: impl Into<PathBuf>, store: &BlockStore) -> Result<(Self, Mix)> {
        let dir = dir.into();
        let f: ProjectFile = serde_json::from_reader(File::open(dir.join(FILE))?)?;
        if f.version > VERSION {
            return Err(bad(&dir, ProjectProblem::Newer));
        }
        let mut known = HashMap::new();
        let mut loaded: HashMap<String, crate::seq::Sequence> = HashMap::new();
        let mut tracks = Vec::new();
        for t in f.tracks {
            let mut clips = Vec::new();
            for c in t.clips {
                let audio = match loaded.get(&c.audio) {
                    Some(s) => s.clone(),
                    None => {
                        let path = dir.join(AUDIO).join(&c.audio);
                        if !path.exists() {
                            return Err(bad(&path, ProjectProblem::MissingAudio(c.name.clone())));
                        }
                        let seq = decode::import(store, &path, None)?;
                        if seq.sample_rate != f.sample_rate {
                            return Err(bad(&path, ProjectProblem::WrongRate));
                        }
                        known.insert(seq.pieces.clone(), c.audio.clone());
                        loaded.insert(c.audio.clone(), seq.clone());
                        seq
                    }
                };
                let mut clip = Clip {
                    id: c.id,
                    name: c.name,
                    audio,
                    start: c.start,
                    gain_db: c.gain_db,
                    source: c.source,
                    trim: Trim::default(),
                };
                clip.set_trim(c.trim, t.kind == TrackKind::Music);
                clips.push(clip);
            }
            tracks.push(Track {
                id: t.id,
                name: t.name,
                kind: t.kind,
                gain_db: t.gain_db,
                mute: t.mute,
                solo: t.solo,
                loop_last: t.loop_last,
                clips,
            });
        }
        let mut mix = Mix::new(f.sample_rate);
        mix.tracks = tracks;
        mix.params = f.params;
        mix.next_id = f.next_id;
        let mut p = Self {
            dir,
            known,
            lock: None,
            held_by: None,
        };
        p.acquire()?;
        Ok((p, mix))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The project name (its folder name without the ending).
    pub fn name(&self) -> String {
        let n = self
            .dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        name_without_extension(&n).to_string()
    }

    /// Someone else who has the project open (then it is read-only here).
    pub fn held_by(&self) -> Option<&Holder> {
        self.held_by.as_ref()
    }

    pub fn is_read_only(&self) -> bool {
        self.held_by.is_some()
    }

    /// Tries to become the one who has the project open.
    fn acquire(&mut self) -> Result<()> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join(LOCK))?;
        let info_path = self.dir.join(LOCK_INFO);
        let held = match lock.try_lock() {
            Ok(()) => None,
            Err(TryLockError::WouldBlock) => Some(read_holder(&info_path)),
            // some network drives do not support locks: go by lock.json alone
            Err(TryLockError::Error(_)) => read_holder_opt(&info_path).filter(|h| !is_me(h)),
        };
        match held {
            Some(h) => {
                self.held_by = Some(h);
                self.lock = None;
            }
            None => {
                let me = Holder {
                    user: paths::user_name(),
                    host: paths::host_name(),
                    since_unix: now(),
                };
                write_atomic(&info_path, &serde_json::to_vec_pretty(&me)?)?;
                self.held_by = None;
                self.lock = Some(lock);
            }
        }
        Ok(())
    }

    /// Opens it for editing anyway (the person was told who has it open and chose to
    /// continue, e.g. because that computer crashed). Works only if the other instance has
    /// really let go, or the drive has no locks.
    pub fn take_over(&mut self) -> Result<bool> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join(LOCK))?;
        match lock.try_lock() {
            Ok(()) | Err(TryLockError::Error(_)) => {
                self.held_by = None;
                let me = Holder {
                    user: paths::user_name(),
                    host: paths::host_name(),
                    since_unix: now(),
                };
                write_atomic(&self.dir.join(LOCK_INFO), &serde_json::to_vec_pretty(&me)?)?;
                self.lock = Some(lock);
                Ok(true)
            }
            Err(TryLockError::WouldBlock) => Ok(false),
        }
    }

    /// Saves the mix. Only changed audio is written.
    pub fn save(&mut self, store: &BlockStore, mix: &Mix) -> Result<()> {
        if let Some(h) = &self.held_by {
            return Err(Error::Held {
                user: h.user.clone(),
                host: h.host.clone(),
            });
        }
        let audio_dir = self.dir.join(AUDIO);
        fs::create_dir_all(&audio_dir)?;
        let mut next = next_audio_number(&audio_dir)?;
        let mut known = HashMap::new();
        let mut tracks = Vec::new();
        for t in &mix.tracks {
            let mut clips = Vec::new();
            for c in &t.clips {
                let key = &c.audio.pieces;
                let file = match known.get(key).or_else(|| self.known.get(key)) {
                    Some(f) if audio_dir.join(f).exists() => f.clone(),
                    _ => {
                        let f = format!("{next}.wav");
                        next += 1;
                        wav::write(store, &c.audio, &audio_dir.join(&f), WavFormat::Float32)?;
                        f
                    }
                };
                known.insert(key.clone(), file.clone());
                clips.push(ClipFile {
                    id: c.id,
                    name: c.name.clone(),
                    start: c.start,
                    gain_db: c.gain_db,
                    source: c.source.clone(),
                    audio: file,
                    trim: c.trim,
                });
            }
            tracks.push(TrackFile {
                id: t.id,
                name: t.name.clone(),
                kind: t.kind,
                gain_db: t.gain_db,
                mute: t.mute,
                solo: t.solo,
                loop_last: t.loop_last,
                clips,
            });
        }
        // a program that does not know trims would play all of every clip: only a project
        // without them is written as one it can open
        let mut clips = mix.tracks.iter().flat_map(|t| &t.clips);
        let whole = clips.all(|c| is_whole(&c.trim));
        let file = ProjectFile {
            version: if whole { 1 } else { VERSION },
            sample_rate: mix.sample_rate,
            params: mix.params,
            tracks,
            next_id: mix.next_id,
            saved_by: paths::user_name(),
            saved_on: paths::host_name(),
            saved_unix: now(),
        };
        write_atomic(&self.dir.join(FILE), &serde_json::to_vec_pretty(&file)?)?;
        // only now that the new project.json is in place: remove audio no clip uses any more
        let used: std::collections::HashSet<&String> = known.values().collect();
        for e in fs::read_dir(&audio_dir)?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !used.contains(&name) {
                let _ = fs::remove_file(e.path());
            }
        }
        self.known = known;
        Ok(())
    }

    /// Saves the mix as a new project in `dir` and switches to it (the old one is closed).
    /// On failure nothing is left in `dir` and the old project is handed back, still open.
    #[allow(clippy::result_large_err)]
    pub fn save_as(
        self,
        store: &BlockStore,
        mix: &Mix,
        dir: impl Into<PathBuf>,
    ) -> std::result::Result<Self, (Error, Self)> {
        let mut p = match Self::create(dir) {
            Ok(p) => p,
            Err(e) => return Err((e, self)),
        };
        // reuse what is already encoded: copy unchanged audio instead of writing it again
        for (pieces, f) in &self.known {
            if fs::copy(self.dir.join(AUDIO).join(f), p.dir.join(AUDIO).join(f)).is_ok() {
                p.known.insert(pieces.clone(), f.clone());
            }
        }
        match p.save(store, mix) {
            Ok(()) => Ok(p),
            Err(e) => {
                // a half-written folder would block trying again under the same name
                let new_dir = p.dir.clone();
                drop(p);
                let _ = fs::remove_dir_all(&new_dir);
                Err((e, self))
            }
        }
    }

    /// Closes the project (also done when it is dropped).
    pub fn close(self) {}
}

impl Drop for Project {
    fn drop(&mut self) {
        if self.lock.take().is_some() {
            let _ = fs::remove_file(self.dir.join(LOCK_INFO));
        }
    }
}

/// Makes a title usable as a file or folder name on every system: characters Windows does
/// not allow are replaced (`:` by `.`, so "8:00" becomes "8.00"), as are trailing dots and
/// spaces and names Windows reserves (CON, NUL, COM1, …).
pub fn safe_file_name(title: &str) -> String {
    let mut s: String = title
        .chars()
        .map(|c| match c {
            ':' => '.',
            '<' | '>' | '"' | '/' | '\\' | '|' | '?' | '*' => '-',
            c if (c as u32) < 32 => ' ',
            c => c,
        })
        .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    let s = s.trim_start().to_string();
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    match (s.is_empty(), reserved) {
        (true, _) => "projekt".into(),
        (false, true) => format!("_{s}"),
        _ => s,
    }
}

/// Adds the project ending (`.cutnduck`) to a path from a save dialog if it is missing.
pub fn with_extension(path: impl Into<PathBuf>) -> PathBuf {
    let p: PathBuf = path.into();
    if p.extension().is_some_and(|e| e == EXTENSION) {
        p
    } else {
        let mut s = p.into_os_string();
        s.push(format!(".{EXTENSION}"));
        s.into()
    }
}

fn is_me(h: &Holder) -> bool {
    h.user == paths::user_name() && h.host == paths::host_name()
}

fn read_holder_opt(p: &Path) -> Option<Holder> {
    fs::read(p)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
}

fn read_holder(p: &Path) -> Holder {
    read_holder_opt(p).unwrap_or(Holder {
        user: "?".into(),
        host: "?".into(),
        since_unix: 0,
    })
}

fn next_audio_number(dir: &Path) -> Result<u64> {
    let mut max = 0;
    for e in fs::read_dir(dir)?.flatten() {
        if let Some(n) = e
            .file_name()
            .to_string_lossy()
            .strip_suffix(".wav")
            .and_then(|s| s.parse::<u64>().ok())
        {
            max = max.max(n);
        }
    }
    Ok(max + 1)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    {
        use std::io::Write;
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(tmp, path)?;
    Ok(())
}
