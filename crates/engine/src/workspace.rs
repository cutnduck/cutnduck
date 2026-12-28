//! Everything one app window is working on, kept safe against crashes.
//!
//! A [`Workspace`] owns a [`Session`] (its folder of audio blocks) and the state built on it:
//! the clips open in the editor with their undo history, the mix with its undo history, and
//! the project the mix belongs to. After every change the app calls
//! [`changed`](Workspace::changed); the state is then written to the session folder within a
//! second ([`tick`](Workspace::tick)), or at once with [`save_now`](Workspace::save_now).
//! The audio itself is already on disk (blocks are written as they are made), so a save only
//! writes the small description of what uses which blocks.
//!
//! If the app or the computer crashes, the folder stays. At the next start
//! [`unfinished`] lists it, and [`Workspace::recover`] brings everything back, undo included.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::Result;
use crate::doc::Document;
use crate::mix::{Mix, MixHistory};
use crate::seq::Sequence;
use crate::session::{self, Leftover, Session};
use crate::store::BlockStore;

/// Session rate used for new work.
pub const SAMPLE_RATE: u32 = 48_000;
/// Default limit for unfinished work kept on disk; the oldest is removed first.
pub const DEFAULT_MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// How long [`Workspace::tick`] waits after a change before saving.
const SAVE_DELAY: Duration = Duration::from_secs(1);

/// What the recovery dialog shows about a piece of unfinished work.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    /// Project name, or the name of the first clip if the mix was never saved.
    pub title: String,
    /// The project folder the mix was last saved to.
    pub project: Option<PathBuf>,
    /// There are changes not saved to the project (or no project at all).
    pub unsaved: bool,
    pub editor_clips: usize,
    pub mix_clips: usize,
    /// Mix length in seconds.
    pub mix_secs: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct State {
    pub summary: Summary,
    /// Clips open in the editor (the prototype edits one at a time; this allows more).
    pub documents: Vec<Document>,
    pub mix: Mix,
    #[serde(default)]
    pub mix_history: MixHistory,
    /// The project the mix belongs to, if it has been saved or opened from one.
    pub project: Option<PathBuf>,
    /// Changed since the last project save.
    pub unsaved: bool,
    /// A recording in progress: the blocks stored so far, so a crash does not lose it.
    #[serde(default)]
    pub recording: Option<Recording>,
    /// Audio copied in the editor, kept when another clip is opened (and across a crash).
    #[serde(default)]
    pub clipboard: Option<Sequence>,
}

/// A recording still going on.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Recording {
    /// The name it gets in the editor.
    pub name: String,
    pub seq: Sequence,
}

impl State {
    fn new() -> Self {
        Self {
            summary: Summary::default(),
            documents: Vec::new(),
            mix: Mix::new(SAMPLE_RATE),
            mix_history: MixHistory::default(),
            project: None,
            unsaved: false,
            recording: None,
            clipboard: None,
        }
    }

    fn summarize(&self) -> Summary {
        let title = self
            .project
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .or_else(|| {
                self.mix
                    .tracks
                    .iter()
                    .flat_map(|t| &t.clips)
                    .map(|c| c.name.clone())
                    .next()
            })
            .or_else(|| self.documents.first().map(|d| d.name.clone()))
            .unwrap_or_default();
        Summary {
            title,
            project: self.project.clone(),
            unsaved: self.unsaved || self.project.is_none(),
            editor_clips: self.documents.len() + self.recording.is_some() as usize,
            mix_clips: self.mix.tracks.iter().map(|t| t.clips.len()).sum(),
            mix_secs: if self.mix.is_empty() {
                0.0
            } else {
                self.mix.len() as f64 / self.mix.sample_rate as f64
            },
        }
    }

    /// Every block still needed: current audio and everything undo can bring back.
    pub fn live_blocks(&self) -> HashSet<u64> {
        let mut set = HashSet::new();
        for d in &self.documents {
            d.live_blocks(&mut set);
        }
        self.mix.add_blocks_to(&mut set);
        self.mix_history.add_blocks_to(&mut set);
        if let Some(r) = &self.recording {
            set.extend(r.seq.blocks());
        }
        if let Some(c) = &self.clipboard {
            set.extend(c.blocks());
        }
        set
    }
}

pub struct Workspace {
    session: Session,
    pub state: State,
    dirty_since: Option<Instant>,
}

/// A piece of unfinished work found at start-up.
#[derive(Clone, Debug)]
pub struct Unfinished {
    pub dir: PathBuf,
    pub saved_unix: Option<u64>,
    pub size_bytes: u64,
    /// `None` if the work crashed before anything was saved (nothing to recover).
    pub summary: Option<Summary>,
}

#[derive(Deserialize)]
struct SummaryOnly {
    summary: Summary,
}

/// Unfinished work under `root` (newest first), after removing the oldest leftovers beyond
/// `max_bytes` and folders that hold nothing worth recovering.
pub fn unfinished(root: &Path, max_bytes: u64) -> Result<Vec<Unfinished>> {
    session::prune(root, max_bytes)?;
    let mut out = Vec::new();
    for Leftover {
        dir,
        saved_unix,
        size_bytes,
    } in session::leftovers(root)?
    {
        let summary = session::peek::<SummaryOnly>(&dir).map(|s| s.summary);
        // removed without asking only when there is surely nothing to lose: it says it was
        // empty, or it has neither a description nor audio (crashed right at the start); a
        // description that cannot be read is not a reason to delete the audio with it
        let worthless = match &summary {
            Some(s) => s.editor_clips == 0 && s.mix_clips == 0,
            None => !session::has_content(&dir),
        };
        if worthless {
            let _ = std::fs::remove_dir_all(&dir);
            continue;
        }
        out.push(Unfinished {
            dir,
            saved_unix,
            size_bytes,
            summary,
        });
    }
    Ok(out)
}

impl Workspace {
    /// Starts fresh work under `root` (see [`crate::paths::session_root`]).
    pub fn new(root: &Path) -> Result<Self> {
        Ok(Self {
            session: Session::create(root)?,
            state: State::new(),
            dirty_since: None,
        })
    }

    /// Brings back unfinished work found by [`unfinished`]. Blocks written after the last
    /// save (work in progress at the moment of the crash) are removed.
    pub fn recover(dir: &Path) -> Result<Self> {
        let session = Session::open_dir(dir.to_path_buf())?;
        let mut state = session.load::<State>()?.unwrap_or_else(State::new);
        // a recording cut short by the crash comes back as a clip in the editor
        if let Some(r) = state.recording.take()
            && !r.seq.is_empty()
        {
            state
                .documents
                .push(Document::recorded(format!("{} (przerwane)", r.name), r.seq));
        }
        let ws = Self {
            session,
            state,
            dirty_since: None,
        };
        ws.collect_garbage()?;
        Ok(ws)
    }

    pub fn store(&self) -> &std::sync::Arc<BlockStore> {
        self.session.store()
    }

    pub fn dir(&self) -> &Path {
        self.session.dir()
    }

    /// Call after every change. Also marks the mix as not saved to its project.
    pub fn changed(&mut self) {
        self.state.unsaved = true;
        self.dirty_since.get_or_insert_with(Instant::now);
    }

    /// Call after a change that only concerns crash safety (e.g. mute, a mark), not the project.
    pub fn touched(&mut self) {
        self.dirty_since.get_or_insert_with(Instant::now);
    }

    /// Call regularly (e.g. every half second): saves if there were changes a while ago.
    /// Waiting a moment keeps a burst of changes (dragging a clip) from saving every time.
    pub fn tick(&mut self) -> Result<bool> {
        match self.dirty_since {
            Some(t) if t.elapsed() >= SAVE_DELAY => self.save_now().map(|_| true),
            _ => Ok(false),
        }
    }

    pub fn has_pending_save(&self) -> bool {
        self.dirty_since.is_some()
    }

    /// Saves the state to the session folder now.
    pub fn save_now(&mut self) -> Result<()> {
        self.state.summary = self.state.summarize();
        self.session.save(&self.state)?;
        self.dirty_since = None;
        Ok(())
    }

    /// Notes how far a recording has got (the blocks stored so far), to be saved with the
    /// state; `None` when it ended. Never collect garbage while recording: the blocks being
    /// written are not listed yet.
    pub fn set_recording(&mut self, r: Option<Recording>) {
        self.state.recording = r;
        self.touched();
    }

    /// Records that the mix was saved to (or opened from) `project`.
    pub fn project_saved(&mut self, project: &Path) -> Result<()> {
        self.state.project = Some(project.to_path_buf());
        self.state.unsaved = false;
        self.save_now()
    }

    /// Deletes blocks nothing uses any more (not even undo). Call between operations, never
    /// while one is writing blocks it has not handed over yet.
    pub fn collect_garbage(&self) -> Result<usize> {
        self.session
            .store()
            .collect_garbage(&self.state.live_blocks())
    }

    /// Size of the session folder in bytes.
    pub fn disk_usage(&self) -> Result<u64> {
        self.session.store().disk_usage()
    }

    /// Normal end: the work is saved to a project, exported, or the person chose to discard
    /// it. The session folder is deleted.
    pub fn close(self) -> Result<()> {
        self.session.discard()
    }
}
