//! Everything the interface can ask of the engine, by name. The Tauri window and the debug
//! test bridge both go through [`App::call`], so they behave identically.
//!
//! Long operations (decoding, compressing a whole clip) run on a snapshot of the clip
//! without holding the lock, so playback polling and drawing keep going meanwhile; the
//! result is applied only if nothing changed the clip in between.

use crate::lang::txt;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use cutnduck_engine::decode;
use cutnduck_engine::denoise;
use cutnduck_engine::doc::Document;
use cutnduck_engine::dsp::{Compressor, CompressorParams, LowCut};
use cutnduck_engine::edit::{self, CutMap};
use cutnduck_engine::export::{self, Format};
use cutnduck_engine::loudness;
use cutnduck_engine::marks::{self, Marks};
use cutnduck_engine::mix::Clip;
use cutnduck_engine::overview::Overview;
use cutnduck_engine::pauses::{self, Silence};
use cutnduck_engine::player::{BackgroundPlayer, SequenceSource, Source};
use cutnduck_engine::seq::Sequence;
use cutnduck_engine::store::BlockStore;
use cutnduck_engine::workspace::{self, Workspace};
use serde::Deserialize;
use serde_json::{Value, json};

pub type Res<T> = std::result::Result<T, String>;

/// What a call returns: JSON for the interface, or raw bytes (waveforms, samples).
pub enum Reply {
    Json(Value),
    Bytes(Vec<u8>),
}

/// A new, empty temporary folder for one upload (uploads at the same time never share one).
pub(crate) fn upload_dir() -> Res<PathBuf> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("cutnduck-upload-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|err| e(err.into()))?;
    Ok(dir)
}

/// A name for what the editor holds, never used before: mixes keep these names in saved projects,
/// so one that comes again in a later run would replace a clip that has nothing to do with it.
pub(crate) fn new_source() -> String {
    // every RandomState has other keys, so this is random without a library for it
    let part = || RandomState::new().build_hasher().finish();
    format!("ed-{:016x}{:016x}", part(), part())
}

/// An engine error as the window shows it (in the language of the program).
pub(crate) fn e(err: cutnduck_engine::Error) -> String {
    crate::msg::local(&err)
}

pub struct App {
    inner: Mutex<Inner>,
    /// Operations writing blocks outside the lock: garbage collection waits for them.
    busy: AtomicUsize,
}

pub(crate) struct Inner {
    /// Taken at exit, when the session folder is closed.
    pub(crate) ws_slot: Option<Workspace>,
    /// Bumped on every change to the editor's audio, so the interface knows to refetch.
    pub(crate) ed_ver: u64,
    /// The file the editor's clip came from.
    pub(crate) ed_path: Option<PathBuf>,
    /// Identifies what the editor holds, so "send to mix" replaces the clip it came from.
    pub(crate) ed_source: String,
    /// The mix clip it was opened from, as it was then: the editor got the part that was heard.
    pub(crate) ed_opened: Option<Clip>,
    pub(crate) player: Option<BackgroundPlayer>,
    /// Who started the current playback ("ed", "mix", "fav").
    pub(crate) play_owner: String,
    /// Bumped on every change to the mix.
    pub(crate) mix_ver: u64,
    pub(crate) mix_cache: Option<crate::mixapi::MixCache>,
    /// Unfinished work from earlier runs, until restored or discarded.
    pub(crate) unfinished: Vec<cutnduck_engine::workspace::Unfinished>,
    /// The project the mix belongs to, while open (its lock).
    pub(crate) project: Option<cutnduck_engine::project::Project>,
    /// Versions exported or sent on: that work is done even if not in a project.
    pub(crate) ed_done_ver: Option<u64>,
    pub(crate) mix_done_ver: Option<u64>,
    pub(crate) preview: Option<crate::favapi::Preview>,
    /// The output gain of a mix playing before its analysis finished: (mix version, gain).
    pub(crate) play_gain: Option<(u64, std::sync::Arc<std::sync::atomic::AtomicU64>)>,
    /// Closing without keeping unsaved work (see [`App::discard_on_exit`]).
    pub(crate) discard: bool,
    /// A project save is running.
    pub(crate) saving: bool,
    /// The open sound input, while the recording panel is open.
    pub(crate) rec: Option<crate::recapi::RecState>,
    /// A model download or a transcription going on.
    pub(crate) job: Option<crate::trapi::Job>,
}

impl Inner {
    pub(crate) fn ws(&self) -> &Workspace {
        self.ws_slot.as_ref().expect("used after exit")
    }
    pub(crate) fn wsm(&mut self) -> &mut Workspace {
        self.ws_slot.as_mut().expect("used after exit")
    }
}

pub(crate) struct BusyGuard<'a>(&'a AtomicUsize);
impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) fn arg<T: for<'de> Deserialize<'de>>(args: &Value, name: &str) -> Res<T> {
    serde_json::from_value(args.get(name).cloned().unwrap_or(Value::Null))
        .map_err(|err| format!("argument '{name}': {err}"))
}

pub(crate) fn opt<T: for<'de> Deserialize<'de>>(args: &Value, name: &str) -> Res<Option<T>> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value(v.clone())
            .map(Some)
            .map_err(|err| format!("argument '{name}': {err}")),
    }
}

/// Floats that may be -inf (silence) go to the interface as null.
pub(crate) fn num(v: f64) -> Value {
    if v.is_finite() { json!(v) } else { Value::Null }
}

fn report_json(r: &loudness::Report) -> Value {
    json!({
        "I": num(r.integrated), "LRA": num(r.range), "maxS": num(r.max_short_term),
        "maxM": num(r.max_momentary), "TP": num(r.true_peak_db), "SP": num(r.sample_peak_db),
    })
}

pub(crate) fn f32_bytes(out: &mut Vec<u8>, v: &[f32]) {
    out.reserve(v.len() * 4);
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
}

impl App {
    pub fn new() -> Res<Self> {
        let unfinished = crate::projapi::find_unfinished();
        let ws = Workspace::new(&cutnduck_engine::paths::session_root()).map_err(e)?;
        Ok(Self::with_workspace(ws, unfinished))
    }

    pub(crate) fn with_workspace(
        ws: Workspace,
        unfinished: Vec<cutnduck_engine::workspace::Unfinished>,
    ) -> Self {
        Self {
            inner: Mutex::new(Inner {
                ws_slot: Some(ws),
                ed_ver: 0,
                ed_path: None,
                ed_source: String::new(),
                ed_opened: None,
                player: None,
                play_owner: String::new(),
                mix_ver: 0,
                mix_cache: None,
                unfinished,
                project: None,
                ed_done_ver: None,
                mix_done_ver: None,
                preview: None,
                play_gain: None,
                discard: false,
                saving: false,
                rec: None,
                job: None,
            }),
            busy: AtomicUsize::new(0),
        }
    }

    /// The current session's audio (it changes when unfinished work is recovered).
    pub(crate) fn store(&self) -> Arc<BlockStore> {
        self.lock().ws().store().clone()
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn busy(&self) -> BusyGuard<'_> {
        self.busy.fetch_add(1, Ordering::AcqRel);
        BusyGuard(&self.busy)
    }

    /// Autosave and cleanup; call twice a second.
    pub fn tick(&self) {
        let mut g = self.lock();
        if g.ws_slot.is_none() {
            return;
        }
        App::rec_note(&mut g);
        match g.wsm().tick() {
            Ok(true) => {
                let playing = g.player.as_ref().is_some_and(|p| p.is_playing());
                // while recording, the newest blocks are not listed yet: cleanup would take them
                if self.busy.load(Ordering::Acquire) == 0 && !playing && !g.is_recording() {
                    let _ = g.ws().collect_garbage();
                }
            }
            Ok(false) => {}
            Err(err) => eprintln!("autosave failed: {err}"),
        }
    }

    /// Normal exit: nothing open means nothing to recover, so the session folder goes.
    /// Otherwise it is saved and stays for the recovery dialog.
    /// Normal exit. Done work (see [`Inner::work_is_done`]) leaves nothing behind; otherwise
    /// the session folder is saved and offered at the next start.
    pub fn shutdown(&self) {
        let mut g = self.lock();
        g.player = None;
        g.project = None;
        if g.ws_slot.is_some() {
            App::rec_shutdown(&mut g);
        }
        if g.ws_slot.is_none() {
            return;
        }
        let done = g.discard || g.work_is_done();
        let ws = g.ws_slot.take().expect("checked above");
        if done {
            let _ = ws.close();
        } else {
            let mut ws = ws;
            if let Err(err) = ws.save_now() {
                eprintln!("could not save the work for recovery: {err}");
            }
        }
    }

    /// The person chose to abandon unsaved work when closing: [`Self::shutdown`] removes it
    /// instead of keeping it for recovery.
    pub fn discard_on_exit(&self) {
        self.lock().discard = true;
    }

    pub fn call(&self, cmd: &str, args: &Value) -> Res<Reply> {
        // before anything is held: it may wait for the network
        if let Some(r) = crate::updates::call(cmd, args) {
            return r.map(Reply::Json);
        }
        // many commands read recordings outside the lock (exports, measurements, peaks):
        // cleanup waits until no command runs, so it never removes blocks one is reading
        let _b = self.busy();
        let j = |v: Value| Ok(Reply::Json(v));
        if let Some(r) = self.proj_call(cmd, args) {
            return r.map(Reply::Json);
        }
        if let Some(r) = self.fav_call(cmd, args) {
            return r.map(Reply::Json);
        }
        if let Some(r) = self.mix_call(cmd, args) {
            return r.map(Reply::Json);
        }
        if let Some(r) = self.rec_call(cmd, args) {
            return r.map(Reply::Json);
        }
        if let Some(r) = self.tr_call(cmd, args) {
            return r.map(Reply::Json);
        }
        if let Some(r) = self.mix_bin(cmd, args) {
            return r.map(Reply::Bytes);
        }
        match cmd {
            "edState" => j(self.ed_state(&self.lock())),
            "edOpen" => {
                let path: PathBuf = arg(args, "path")?;
                self.ed_open_path(&path).map(Reply::Json)
            }
            "edClose" => {
                let mut g = self.lock();
                g.wsm().state.documents.clear();
                g.ed_path = None;
                g.ed_source.clear();
                g.ed_opened = None;
                g.ed_ver += 1;
                g.wsm().changed();
                j(self.ed_state(&g))
            }
            "edPeaks" => self.ed_peaks().map(Reply::Bytes),
            "edSamples" => self
                .ed_samples(arg(args, "start")?, arg(args, "end")?, None)
                .map(Reply::Bytes),
            // the whole clip at the mix's rate, for the mix tab until it uses the engine too
            "edSamplesAll" => self
                .ed_samples(0, usize::MAX, Some(arg(args, "rate")?))
                .map(Reply::Bytes),
            "edCursor" => {
                let mut g = self.lock();
                if let Some(d) = g.wsm().state.documents.first_mut() {
                    d.cursor = arg::<usize>(args, "pos")?.min(d.current.len());
                    g.wsm().touched();
                }
                j(Value::Null)
            }
            "edMark" | "edUnmark" => {
                let (s, en): (usize, usize) = (arg(args, "start")?, arg(args, "end")?);
                let mut g = self.lock();
                let Some(d) = g.wsm().state.documents.first_mut() else {
                    return Err(txt("err.ed.empty"));
                };
                if cmd == "edMark" {
                    d.marks.add(s, en)
                } else {
                    d.marks.remove_overlapping(s, en)
                }
                g.wsm().touched();
                j(self.ed_state(&g))
            }
            "edCut" => {
                let (s, en): (usize, usize) = (arg(args, "start")?, arg(args, "end")?);
                self.ed_edit(|st, d| {
                    let map = CutMap::new(d.current.sample_rate, d.current.len(), s, en);
                    let seq = edit::cut(st, &d.current, s, en)?;
                    Ok((seq, d.marks.after_cut(&map), map.map(s)))
                })
            }
            "edCutMarks" => self.ed_edit(|st, d| {
                let (seq, cursor) = marks::cut_marks(st, &d.current, &d.marks, d.cursor)?;
                Ok((seq, Marks::default(), cursor))
            }),
            "edGain" => {
                let (s, en, db): (usize, usize, f64) =
                    (arg(args, "start")?, arg(args, "end")?, arg(args, "db")?);
                self.ed_edit(|st, d| {
                    Ok((
                        edit::gain(st, &d.current, s, en, db)?,
                        d.marks.clone(),
                        d.cursor,
                    ))
                })
            }
            "edNormPeak" => {
                let (s, en, t): (usize, usize, f64) =
                    (arg(args, "start")?, arg(args, "end")?, arg(args, "target")?);
                self.ed_edit(|st, d| {
                    Ok((
                        edit::normalize_peak(st, &d.current, s, en, t)?,
                        d.marks.clone(),
                        d.cursor,
                    ))
                })
            }
            "edCompress" => {
                let (s, en): (usize, usize) = (arg(args, "start")?, arg(args, "end")?);
                let p: CompParams = arg(args, "params")?;
                let p = CompressorParams {
                    threshold_db: p.thr,
                    ratio: p.ratio,
                    knee_db: p.knee,
                    attack_ms: p.att,
                    release_ms: p.rel,
                    makeup_db: p.makeup,
                };
                self.ed_edit(|st, d| {
                    let mut c = Compressor::new(&p, d.current.sample_rate);
                    Ok((
                        edit::process_range(st, &d.current, s, en, &mut c)?,
                        d.marks.clone(),
                        d.cursor,
                    ))
                })
            }
            // pauses longer than `max` seconds (in the selection or all of it) shortened to it
            "edPauses" => {
                let (s, en, max): (usize, usize, f64) =
                    (arg(args, "start")?, arg(args, "end")?, arg(args, "max")?);
                self.ed_cut_found(|st, d| {
                    let sil = Silence::analyse(st, &d.current)?;
                    let frames = (max.max(0.05) * d.current.sample_rate as f64) as usize;
                    Ok(pauses::shorten(&sil, s, en, frames))
                })
            }
            "edTrim" => self.ed_cut_found(|st, d| {
                let sil = Silence::analyse(st, &d.current)?;
                Ok(pauses::trim_ends(&sil, d.current.sample_rate))
            }),
            "edCopy" => {
                let (s, en): (usize, usize) = (arg(args, "start")?, arg(args, "end")?);
                let (seq, _) = self.ed_snapshot()?;
                if en <= s || en > seq.len() {
                    return Err(txt("err.ed.selectToCopy"));
                }
                let clip = Sequence {
                    pieces: seq.slice(s, en).map_err(e)?,
                    ..seq
                };
                let mut g = self.lock();
                g.wsm().state.clipboard = Some(clip);
                g.wsm().touched();
                j(self.ed_state(&g))
            }
            // the copied audio in place of the selection (or at the cursor when start == end)
            "edPaste" => {
                let (s, en): (usize, usize) = (arg(args, "start")?, arg(args, "end")?);
                let clip = self
                    .lock()
                    .ws()
                    .state
                    .clipboard
                    .clone()
                    .ok_or_else(|| txt("err.ed.nothingCopied"))?;
                self.ed_put(None, s, en, move |st, d| {
                    edit::conform(st, &clip, d.current.sample_rate, d.current.channels)
                })
            }
            // a whole file in place of the selection (or at the cursor)
            "edInsertFile" => {
                let (s, en): (usize, usize) = (arg(args, "start")?, arg(args, "end")?);
                let path: PathBuf = arg(args, "path")?;
                self.ed_put(None, s, en, move |st, d| {
                    let seq = decode::import(st, &path, Some(d.current.sample_rate))?;
                    edit::conform(st, &seq, d.current.sample_rate, d.current.channels)
                })
            }
            "edLowCut" => {
                let (s, en, hz): (usize, usize, f64) =
                    (arg(args, "start")?, arg(args, "end")?, arg(args, "freq")?);
                self.ed_edit(|st, d| {
                    let mut f = LowCut::new(hz, d.current.sample_rate);
                    Ok((
                        edit::process_range(st, &d.current, s, en, &mut f)?,
                        d.marks.clone(),
                        d.cursor,
                    ))
                })
            }
            "edDenoise" => {
                let (s, en, strength): (usize, usize, f64) = (
                    arg(args, "start")?,
                    arg(args, "end")?,
                    arg(args, "strength")?,
                );
                self.ed_edit(|st, d| {
                    Ok((
                        denoise::reduce_noise(st, &d.current, s, en, strength)?,
                        d.marks.clone(),
                        d.cursor,
                    ))
                })
            }
            "edMeasure" => {
                let (s, en): (usize, usize) = (arg(args, "start")?, arg(args, "end")?);
                let (seq, _) = self.ed_snapshot()?;
                let r = loudness::measure(&self.store(), &seq, s, en).map_err(e)?;
                j(report_json(&r))
            }
            "edUndo" | "edRedo" => {
                self.stop();
                let mut g = self.lock();
                let Some(d) = g.wsm().state.documents.first_mut() else {
                    return Err(txt("err.ed.empty"));
                };
                let done = if cmd == "edUndo" { d.undo() } else { d.redo() };
                if done {
                    g.ed_ver += 1;
                    g.wsm().changed();
                }
                j(self.ed_state(&g))
            }
            "edExport" => {
                let path: PathBuf = arg(args, "path")?;
                let format = Format::from_setting(&arg::<String>(args, "format")?)
                    .ok_or_else(|| txt("err.format"))?;
                let (seq, ver) = self.ed_snapshot()?;
                let mut src = SequenceSource {
                    store: self.store(),
                    seq,
                };
                let len = src.seq.len();
                let r =
                    export::export(&mut src, 0, len, format, &path, &mut |_| true).map_err(e)?;
                self.lock().ed_done_ver = Some(ver);
                j(serde_json::to_value(r).unwrap_or_default())
            }
            "play" => {
                let owner: String = arg(args, "owner")?;
                let from: usize = arg(args, "from")?;
                let to: Option<usize> = opt(args, "to")?;
                let source = match owner.as_str() {
                    "ed" => Box::new(SequenceSource {
                        store: self.store(),
                        seq: self.ed_snapshot()?.0,
                    }) as Box<dyn Source>,
                    "mix" => self.mix_play_source()?,
                    "fav" => Box::new(self.fav_source(&arg::<PathBuf>(args, "path")?)?),
                    _ => return Err(format!("cannot play '{owner}' yet")),
                };
                let mut g = self.lock();
                // a sound output that stopped working (device unplugged) is opened anew; the
                // old one is let go outside the lock (its threads may take a moment to end)
                if g.player.as_ref().is_some_and(|p| p.failed()) {
                    let old = g.player.take();
                    drop(g);
                    drop(old);
                    g = self.lock();
                }
                if g.player.is_none() {
                    g.player =
                        Some(BackgroundPlayer::open_default(workspace::SAMPLE_RATE).map_err(e)?);
                }
                let p = g.player.as_ref().unwrap();
                p.take_error();
                p.play(source, from, to);
                g.play_owner = owner;
                j(Value::Null)
            }
            "stop" => {
                self.stop();
                j(Value::Null)
            }
            "playState" => {
                let g = self.lock();
                let Some(p) = g.player.as_ref() else {
                    return j(json!({ "playing": false }));
                };
                let lv = p.levels();
                // LUFS, null while there is not enough audio (or it is silent)
                let lufs = |v: f64| v.is_finite().then_some(v);
                let loud = p.loudness().map(|l| {
                    json!({ "m": lufs(l.momentary), "s": lufs(l.short_term), "i": lufs(l.integrated) })
                });
                j(json!({
                    "playing": p.is_playing(), "pos": p.position(), "owner": g.play_owner,
                    "peak": lv.peak, "rms": lv.rms, "clipped": lv.clipped, "error": p.take_error().map(|m| crate::msg::playback(&m)),
                    "loud": loud,
                }))
            }
            // export locations, kept in the person's own settings folder
            "tgtList" => j(serde_json::to_value(export::load_targets()).unwrap_or_default()),
            "tgtSet" => {
                let t: Vec<export::Target> = arg(args, "targets")?;
                export::save_targets(&t).map_err(e)?;
                j(Value::Null)
            }
            // never replaces a file there: the result says under which name it went
            "copyTo" => {
                let (file, folder): (PathBuf, PathBuf) = (arg(args, "file")?, arg(args, "folder")?);
                let to = export::copy_to(&file, &folder).map_err(|err| match err {
                    cutnduck_engine::Error::Io(io) if io.kind() == std::io::ErrorKind::NotFound => {
                        txt("err.copy.noFolder")
                    }
                    cutnduck_engine::Error::Io(io)
                        if io.kind() == std::io::ErrorKind::PermissionDenied =>
                    {
                        txt("err.copy.denied")
                    }
                    other => e(other),
                })?;
                j(json!(to))
            }
            // messages from the interface: to the log file (and the terminal in debug builds)
            "log" => {
                let level = match args.get("level").and_then(Value::as_str) {
                    Some("ERROR") => "ERROR",
                    Some("WARN") => "WARN",
                    _ => "INFO",
                };
                let msg = args.get("msg").and_then(Value::as_str).unwrap_or("");
                crate::crash::log(level, &format!("ui: {msg}"));
                j(Value::Null)
            }
            // crash reports: what is waiting, saving them as a zip, setting them aside
            // which build this is: shown in Settings
            "about" => {
                j(json!({ "version": crate::crash::version(), "commit": env!("CUTNDUCK_COMMIT") }))
            }
            // the interface loads itself again after this
            "langSet" => {
                crate::lang::choose(&arg::<String>(args, "code")?)?;
                j(Value::Null)
            }
            "crashPending" => j(json!(crate::crash::pending_kinds())),
            "crashSave" => {
                let path: PathBuf = arg(args, "path")?;
                let note = args.get("note").and_then(Value::as_str).unwrap_or("");
                crate::crash::save_report(&path, note).map_err(|err| e(err.into()))?;
                j(json!({ "path": path }))
            }
            // checks only (debug builds): a panic, a crash in native code, an abort
            #[cfg(debug_assertions)]
            "crashTest" => match args.get("kind").and_then(Value::as_str) {
                Some("segv") => unsafe {
                    std::ptr::null_mut::<u32>().write_volatile(1);
                    j(Value::Null)
                },
                Some("abort") => std::process::abort(),
                _ => {
                    let _held = self.lock(); // while holding the lock, as a real one might
                    panic!("crash test")
                }
            },
            "crashDismiss" => {
                crate::crash::dismiss();
                j(Value::Null)
            }
            "audioDevice" => {
                let g = self.lock();
                j(json!(
                    g.player.as_ref().map(|p| p.device_name().to_string())
                ))
            }
            _ => Err(format!("unknown command '{cmd}'")),
        }
    }

    /// Raw uploads: files the interface only has as bytes (picked or dropped in the page,
    /// favourites), for the editor or the mix.
    pub fn upload(&self, cmd: &str, name: &str, body: &[u8], args: &Value) -> Res<Value> {
        let _b = self.busy();
        match cmd {
            "mixAddBytes" => self.mix_add_bytes(name, body, args),
            "edOpenBytes" => {
                let _b = self.busy();
                let dir = upload_dir()?;
                let safe = cutnduck_engine::project::safe_file_name(name);
                let path = dir.join(if safe.is_empty() {
                    "audio".into()
                } else {
                    safe
                });
                std::fs::write(&path, body).map_err(|err| e(err.into()))?;
                let r = self.ed_open_at(&path, name, None);
                let _ = std::fs::remove_dir_all(&dir);
                r
            }
            _ => Err(format!("unknown upload '{cmd}'")),
        }
    }

    pub(crate) fn stop(&self) {
        if let Some(p) = self.lock().player.as_ref() {
            p.stop();
        }
    }

    pub(crate) fn ed_state(&self, g: &Inner) -> Value {
        match g.ws().state.documents.first() {
            None => json!({ "open": false, "ver": g.ed_ver }),
            Some(d) => json!({
                "open": true, "ver": g.ed_ver, "name": d.name, "path": g.ed_path, "source": g.ed_source,
                "sr": d.current.sample_rate, "n": d.current.len(), "chn": d.current.channels,
                "marks": d.marks.ranges(), "cursor": d.cursor,
                "canUndo": d.can_undo(), "canRedo": d.can_redo(), "unsaved": !g.editor_is_done(),
                "clip": g.ws().state.clipboard.as_ref().map(|c| c.duration_secs()),
            }),
        }
    }

    pub(crate) fn ed_snapshot(&self) -> Res<(Sequence, u64)> {
        let g = self.lock();
        let d = g
            .ws()
            .state
            .documents
            .first()
            .ok_or_else(|| txt("err.ed.empty"))?;
        Ok((d.current.clone(), g.ed_ver))
    }

    fn ed_open_path(&self, path: &Path) -> Res<Value> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.ed_open_at(path, &name, Some(path.to_path_buf()))
    }

    fn ed_open_at(&self, path: &Path, name: &str, keep_path: Option<PathBuf>) -> Res<Value> {
        self.stop();
        let _b = self.busy();
        // the file keeps its own sample rate: the editor changes the file, not a copy of it
        let seq = decode::import(&self.store(), path, None).map_err(e)?;
        Ok(self.ed_install(Document::new(name, seq), keep_path))
    }

    pub(crate) fn ed_install(&self, doc: Document, path: Option<PathBuf>) -> Value {
        self.ed_install_from(doc, path, None)
    }

    /// `from`: the mix clip it was opened from, and its source; otherwise it is new to the mix.
    pub(crate) fn ed_install_from(
        &self,
        doc: Document,
        path: Option<PathBuf>,
        from: Option<(Clip, String)>,
    ) -> Value {
        let mut g = self.lock();
        g.wsm().state.documents = vec![doc];
        g.ed_path = path;
        g.ed_ver += 1;
        let (clip, source) = from.unzip();
        g.ed_opened = clip;
        g.ed_source = source.unwrap_or_else(new_source);
        g.wsm().changed();
        self.ed_state(&g)
    }

    /// Runs an edit on a snapshot outside the lock, then makes it an undo step.
    fn ed_edit(
        &self,
        f: impl FnOnce(&BlockStore, &Document) -> cutnduck_engine::Result<(Sequence, Marks, usize)>,
    ) -> Res<Reply> {
        self.ed_edit_at(None, f)
    }

    /// [`Self::ed_edit`], refused unless the clip is at version `expect` (positions chosen
    /// earlier mean nothing in a changed clip).
    fn ed_edit_at(
        &self,
        expect: Option<u64>,
        f: impl FnOnce(&BlockStore, &Document) -> cutnduck_engine::Result<(Sequence, Marks, usize)>,
    ) -> Res<Reply> {
        self.stop();
        let _b = self.busy();
        let (doc, ver) = {
            let g = self.lock();
            (
                g.ws()
                    .state
                    .documents
                    .first()
                    .ok_or_else(|| txt("err.ed.empty"))?
                    .clone(),
                g.ed_ver,
            )
        };
        if expect.is_some_and(|v| v != ver) {
            return Err(txt("err.ed.changed"));
        }
        let (seq, marks, cursor) = f(&self.store(), &doc).map_err(e)?;
        let mut g = self.lock();
        if g.ed_ver != ver {
            return Err(txt("err.ed.changed"));
        }
        let d = g
            .wsm()
            .state
            .documents
            .first_mut()
            .ok_or_else(|| txt("err.ed.empty"))?;
        let cursor = cursor.min(seq.len());
        d.apply_with(seq, marks, cursor);
        g.ed_ver += 1;
        g.wsm().changed();
        Ok(Reply::Json(self.ed_state(&g)))
    }

    /// Cuts the ranges `find` returns (pauses, silence at the ends) as one undo step. The
    /// state says how many were cut and how many seconds that took off.
    fn ed_cut_found(
        &self,
        find: impl FnOnce(&BlockStore, &Document) -> cutnduck_engine::Result<Vec<(usize, usize)>>,
    ) -> Res<Reply> {
        let found = std::cell::Cell::new((0usize, 0f64));
        let r = self.ed_edit(|st, d| {
            let ranges = find(st, d)?;
            let before = d.current.duration_secs();
            let (seq, marks, cursor) =
                marks::cut_ranges(st, &d.current, &ranges, &d.marks, d.cursor)?;
            found.set((ranges.len(), before - seq.duration_secs()));
            Ok((seq, marks, cursor))
        })?;
        let (cuts, secs) = found.get();
        Ok(match r {
            Reply::Json(mut v) => {
                v["cuts"] = json!(cuts);
                v["removed"] = json!(secs);
                Reply::Json(v)
            }
            other => other,
        })
    }

    /// Puts the audio `make` returns in place of `start..end` (inserts when they are equal) as
    /// one undo step; the state gives the new part's range as `put`. `expect`: the clip
    /// version the range was chosen in, when that was not just now.
    pub(crate) fn ed_put(
        &self,
        expect: Option<u64>,
        start: usize,
        end: usize,
        make: impl FnOnce(&BlockStore, &Document) -> cutnduck_engine::Result<Sequence>,
    ) -> Res<Reply> {
        let len = std::cell::Cell::new(0usize);
        let r = self.ed_edit_at(expect, |st, d| {
            let insert = make(st, d)?;
            let seq = edit::replace(st, &d.current, start, end, &insert)?;
            len.set(insert.len());
            Ok((
                seq,
                d.marks.after_replace(start, end, insert.len()),
                start + insert.len(),
            ))
        })?;
        Ok(match r {
            Reply::Json(mut v) => {
                v["put"] = json!([start, start + len.get()]);
                Reply::Json(v)
            }
            other => other,
        })
    }

    /// The waveform summary: [buckets u32] then min, max and mean square, f32 each.
    fn ed_peaks(&self) -> Res<Vec<u8>> {
        let (seq, _) = self.ed_snapshot()?;
        let o = Overview::build(&self.store(), &seq).map_err(e)?;
        let mut out = Vec::with_capacity(4 + o.len() * 12);
        out.extend_from_slice(&(o.len() as u32).to_le_bytes());
        for v in [&o.min, &o.max, &o.mean_sq] {
            f32_bytes(&mut out, v);
        }
        Ok(out)
    }

    /// Samples for close zoom: [channels u32][frames u32] then each channel, f32.
    fn ed_samples(&self, start: usize, end: usize, rate: Option<u32>) -> Res<Vec<u8>> {
        let (seq, _) = self.ed_snapshot()?;
        let end = end.min(seq.len());
        let start = start.min(end);
        if rate.is_none() && end - start > 1 << 22 {
            return Err(txt("err.ed.tooMuch"));
        }
        let mut ch = seq.read(&self.store(), start, end).map_err(e)?;
        if let Some(r) = rate.filter(|&r| r != seq.sample_rate) {
            ch = decode::resample(&ch, seq.sample_rate, r).map_err(e)?;
        }
        let (start, end) = (0, ch.first().map_or(0, Vec::len));
        let mut out = Vec::with_capacity(8 + ch.len() * (end - start) * 4);
        out.extend_from_slice(&(ch.len() as u32).to_le_bytes());
        out.extend_from_slice(&((end - start) as u32).to_le_bytes());
        for c in &ch {
            f32_bytes(&mut out, c);
        }
        Ok(out)
    }
}

/// The compressor settings as the interface names them.
#[derive(Deserialize)]
struct CompParams {
    thr: f64,
    ratio: f64,
    knee: f64,
    att: f64,
    rel: f64,
    makeup: f64,
}
