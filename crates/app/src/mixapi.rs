//! The mix tab's commands. The interface owns the layout while it is being edited (dragging a
//! clip, typing a gain) and sends it whole after each change ([`App::mix_set`]); the engine
//! owns the audio, the undo history, the rendering and the playback.

use crate::lang::{txt, txt_with};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use cutnduck_engine::decode;
use cutnduck_engine::export::{self, Format};
use cutnduck_engine::mix::{
    Clip, Ducking, MAX_TRACKS, Mix, MixParams, OutputLevel, OutputNormalization, Track, TrackKind,
    Trim,
};
use cutnduck_engine::overview::Overview;
use cutnduck_engine::player::{MixSource, Source};
use cutnduck_engine::seq::Sequence;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::{App, Inner, Res, arg, e, f32_bytes, new_source, num, opt};

/// Rendering results for one version of the mix.
pub struct MixCache {
    pub ver: u64,
    pub duck: Arc<Ducking>,
    pub level: OutputLevel,
    /// Music tracks as they sound (ducked, faded, looped, output gain applied).
    pub waves: Vec<(u64, Overview)>,
}

#[derive(Deserialize)]
struct LayoutClip {
    id: u64,
    name: String,
    start: i64,
    gain: f64,
    #[serde(default)]
    trim: Trim,
}

#[derive(Deserialize)]
struct LayoutTrack {
    /// None for a track the interface has just added.
    id: Option<u64>,
    name: String,
    kind: String,
    gain: f64,
    mute: bool,
    solo: bool,
    #[serde(rename = "loop")]
    loop_last: bool,
    clips: Vec<LayoutClip>,
}

/// The settings tab, by the interface's field names.
#[derive(Deserialize)]
#[allow(non_snake_case)]
struct LayoutParams {
    pIntro: f64,
    pGap: f64,
    pTail: f64,
    pFadeIn: f64,
    pFadeOut: f64,
    pDuck: f64,
    pThr: f64,
    pAtt: f64,
    pRel: f64,
    pHold: f64,
    pLook: f64,
    pNormMode: String,
    pNormLufs: f64,
    pNormDb: f64,
}

impl LayoutParams {
    fn to_params(&self) -> MixParams {
        MixParams {
            intro_s: self.pIntro,
            gap_s: self.pGap,
            tail_s: self.pTail,
            fade_in_s: self.pFadeIn,
            fade_out_s: self.pFadeOut,
            duck_db: self.pDuck,
            threshold_db: self.pThr,
            attack_ms: self.pAtt,
            release_ms: self.pRel,
            hold_ms: self.pHold,
            lookahead_ms: self.pLook,
            normalization: match self.pNormMode.as_str() {
                "off" => OutputNormalization::Off,
                "peak" => OutputNormalization::Peak,
                _ => OutputNormalization::Loudness,
            },
            target_lufs: self.pNormLufs,
            target_peak_db: self.pNormDb,
        }
        .sanitized()
    }
}

fn params_json(p: &MixParams) -> Value {
    json!({
        "pIntro": p.intro_s, "pGap": p.gap_s, "pTail": p.tail_s, "pFadeIn": p.fade_in_s, "pFadeOut": p.fade_out_s,
        "pDuck": p.duck_db, "pThr": p.threshold_db, "pAtt": p.attack_ms, "pRel": p.release_ms, "pHold": p.hold_ms,
        "pLook": p.lookahead_ms,
        "pNormMode": match p.normalization { OutputNormalization::Off => "off", OutputNormalization::Peak => "peak", OutputNormalization::Loudness => "lufs" },
        "pNormLufs": p.target_lufs, "pNormDb": p.target_peak_db,
    })
}

/// Identifies a clip's audio, so the interface refetches its waveform only when it changes.
fn audio_key(seq: &Sequence) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    seq.pieces.hash(&mut h);
    seq.sample_rate.hash(&mut h);
    format!("{:x}", h.finish())
}

fn kind_name(k: TrackKind) -> &'static str {
    match k {
        TrackKind::Voice => "voice",
        TrackKind::Music => "music",
    }
}

/// Where a new clip goes, as the interface asks for it.
struct Placement {
    track: Option<usize>,
    selected: usize,
    at: Option<i64>,
    cursor: usize,
}

impl Placement {
    fn from_args(args: &Value) -> Res<Self> {
        Ok(Self {
            track: opt(args, "track")?,
            selected: opt(args, "selected")?.unwrap_or(0),
            at: opt(args, "at")?,
            cursor: opt(args, "cursor")?.unwrap_or(0),
        })
    }
}

impl App {
    pub(crate) fn mix_call(&self, cmd: &str, args: &Value) -> Option<Res<Value>> {
        Some(match cmd {
            "mixState" => Ok(self.mix_state(&self.lock())),
            "mixSet" => self.mix_set(args),
            "mixUndo" | "mixRedo" => {
                self.stop();
                let mut g = self.lock();
                let st = &mut g.wsm().state;
                let done = if cmd == "mixUndo" {
                    st.mix_history.undo(&mut st.mix)
                } else {
                    st.mix_history.redo(&mut st.mix)
                };
                if done {
                    g.mix_ver += 1;
                    g.wsm().changed();
                }
                Ok(self.mix_state(&g))
            }
            "mixAddFiles" => (|| {
                let paths: Vec<PathBuf> = arg(args, "paths")?;
                let place = Placement::from_args(args)?;
                let mut last = Value::Null;
                for p in &paths {
                    last = self.mix_add_file(p, &place)?;
                }
                Ok(last)
            })(),
            "mixAddEditor" => (|| {
                let name: String = arg(args, "name")?;
                let place = Placement::from_args(args)?;
                let (seq, _) = self.ed_snapshot()?;
                let (source, opened, ed_ver) = {
                    let g = self.lock();
                    (g.ed_source.clone(), g.ed_opened.clone(), g.ed_ver)
                };
                let _b = self.busy();
                let seq = self.to_mix_rate(seq)?;
                let r = self.mix_insert(seq, &name, Some((source, opened)), &place)?;
                self.lock().ed_done_ver = Some(ed_ver); // the edit lives on in the mix
                Ok(r)
            })(),
            // splits a clip at a position in the mix (frames): one undo step
            "mixSplit" => (|| {
                let id: u64 = arg(args, "id")?;
                let at: i64 = arg(args, "at")?;
                let mut g = self.lock();
                let st = &mut g.wsm().state;
                let (t, c) = st.mix.find_clip(id).ok_or_else(|| txt("err.mix.noClip"))?;
                let clip = &st.mix.tracks[t].clips[c];
                if at <= clip.start || at >= clip.end() {
                    return Err(txt("err.mix.splitWhere"));
                }
                let second = st
                    .mix
                    .split_clip(id, at)
                    .ok_or_else(|| txt("err.mix.split"))?;
                st.mix_history.record(&st.mix);
                g.mix_ver += 1;
                g.wsm().changed();
                let mut r = self.mix_state(&g);
                r["second"] = json!(second);
                Ok(r)
            })(),
            "mixAnalyze" => self.mix_analyze(),
            "mixExport" => (|| {
                let path: PathBuf = arg(args, "path")?;
                let format = Format::from_setting(&arg::<String>(args, "format")?)
                    .ok_or_else(|| txt("err.format"))?;
                // the blocks it reads stay out of the cleanup's reach until it is done
                let _b = self.busy();
                // the version exported: a change made meanwhile is not covered
                let ver = self.lock().mix_ver;
                let mut src = self.mix_source()?;
                let len = src.mix.len();
                let r =
                    export::export(&mut src, 0, len, format, &path, &mut |_| true).map_err(e)?;
                self.lock().mix_done_ver = Some(ver);
                Ok(serde_json::to_value(r).unwrap_or_default())
            })(),
            "edOpenClip" => (|| {
                let id: u64 = arg(args, "id")?;
                let name: String = arg(args, "name")?;
                let (heard, from) = {
                    let mut g = self.lock();
                    let st = &mut g.wsm().state;
                    let gone = || txt("err.mix.noClip");
                    // the link back to this clip (not an undo step of its own)
                    if st.mix.clip_mut(id).ok_or_else(gone)?.source.is_none() {
                        st.mix_history.link_source(&mut st.mix, id, &new_source());
                    }
                    let c = st.mix.clip_mut(id).ok_or_else(gone)?;
                    let source = c.source.clone().unwrap_or_default();
                    // what is heard: the trimmed part, once if it repeats
                    (c.heard_audio().map_err(e)?, (c.clone(), source))
                };
                Ok(self.ed_install_from(
                    cutnduck_engine::doc::Document::new(name, heard),
                    None,
                    Some(from),
                ))
            })(),
            _ => return None,
        })
    }

    pub(crate) fn mix_bin(&self, cmd: &str, args: &Value) -> Option<Res<Vec<u8>>> {
        Some(match cmd {
            "mixClipPeaks" => (|| {
                let id: u64 = arg(args, "id")?;
                let seq = {
                    let g = self.lock();
                    let m = &g.ws().state.mix;
                    let (t, c) = m.find_clip(id).ok_or_else(|| txt("err.mix.noClip"))?;
                    m.tracks[t].clips[c].audio.clone()
                };
                let o = Overview::build(&self.store(), &seq).map_err(e)?;
                let mut out = Vec::new();
                push_overview(&mut out, &o);
                Ok(out)
            })(),
            // [ver lo u32][ver hi u32][duck blocks u32][curve f32...][tracks u32] then per
            // track [id u32][overview]
            "mixWaves" => (|| {
                let g = self.lock();
                let c = g
                    .mix_cache
                    .as_ref()
                    .ok_or_else(|| txt("err.mix.notReady"))?;
                let mut out = Vec::new();
                out.extend_from_slice(&(c.ver as u32).to_le_bytes());
                out.extend_from_slice(&((c.ver >> 32) as u32).to_le_bytes());
                out.extend_from_slice(&(c.duck.curve_db.len() as u32).to_le_bytes());
                f32_bytes(&mut out, &c.duck.curve_db);
                out.extend_from_slice(&(c.waves.len() as u32).to_le_bytes());
                for (id, o) in &c.waves {
                    out.extend_from_slice(&(*id as u32).to_le_bytes());
                    push_overview(&mut out, o);
                }
                Ok(out)
            })(),
            _ => return None,
        })
    }

    /// Files added as bytes (picked or dropped in the page, favourites).
    pub(crate) fn mix_add_bytes(&self, name: &str, body: &[u8], args: &Value) -> Res<Value> {
        let dir = crate::api::upload_dir()?;
        let safe = cutnduck_engine::project::safe_file_name(name);
        let path = dir.join(if safe.is_empty() {
            "audio".into()
        } else {
            safe
        });
        let r = std::fs::write(&path, body)
            .map_err(|err| e(err.into()))
            .and_then(|()| self.mix_add_file_named(&path, name, &Placement::from_args(args)?));
        let _ = std::fs::remove_dir_all(&dir);
        r
    }

    pub(crate) fn mix_state(&self, g: &Inner) -> Value {
        let st = &g.ws().state;
        let m = &st.mix;
        let tracks: Vec<Value> = m
            .tracks
            .iter()
            .map(|t| {
                json!({
                    "id": t.id, "name": t.name, "kind": kind_name(t.kind), "gain": t.gain_db,
                    "mute": t.mute, "solo": t.solo, "loop": t.loop_last,
                    "clips": t.clips.iter().map(|c| json!({
                        "id": c.id, "name": c.name, "start": c.start, "gain": c.gain_db,
                        "n": c.audio.len(), "akey": audio_key(&c.audio), "src": c.source,
                        "trim": c.trim,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        json!({
            "ver": g.mix_ver, "sr": m.sample_rate, "tracks": tracks, "params": params_json(&m.params),
            "len": m.len(), "canUndo": st.mix_history.can_undo(), "canRedo": st.mix_history.can_redo(),
            "unsaved": st.unsaved,
        })
    }

    /// Takes the layout from the interface. Clips keep their audio by id; ones left out are
    /// removed, tracks without an id are new.
    fn mix_set(&self, args: &Value) -> Res<Value> {
        let layout: Vec<LayoutTrack> = arg(args, "tracks")?;
        let params: Option<LayoutParams> = opt(args, "params")?;
        if layout.len() > MAX_TRACKS {
            return Err(txt_with("err.maxTracks", &[("max", &MAX_TRACKS)]));
        }
        let mut g = self.lock();
        let old = g.ws().state.mix.clone();
        let mut audio: HashMap<u64, &Clip> = HashMap::new();
        for c in old.tracks.iter().flat_map(|t| &t.clips) {
            audio.insert(c.id, c);
        }
        let mut next = old.clone();
        next.tracks.clear();
        for lt in &layout {
            let kind = if lt.kind == "music" {
                TrackKind::Music
            } else {
                TrackKind::Voice
            };
            let id = match lt.id {
                Some(id) if old.tracks.iter().any(|t| t.id == id) => id,
                _ => next.next_id(),
            };
            let mut clips = Vec::new();
            for lc in &lt.clips {
                let Some(c) = audio.remove(&lc.id) else {
                    continue;
                };
                let mut clip = Clip {
                    name: lc.name.clone(),
                    gain_db: lc.gain,
                    ..c.clone()
                };
                clip.set_trim(lc.trim, kind == TrackKind::Music);
                clip.start = if kind == TrackKind::Voice {
                    lc.start.max(0)
                } else {
                    lc.start.max(1 - clip.len() as i64)
                };
                clips.push(clip);
            }
            next.tracks.push(Track {
                id,
                name: lt.name.clone(),
                kind,
                gain_db: lt.gain,
                mute: lt.mute,
                solo: lt.solo,
                loop_last: lt.loop_last,
                clips,
            });
        }
        if let Some(p) = params {
            next.params = p.to_params();
        }
        if next != old {
            let listening_only = {
                let strip = |m: &Mix| {
                    let mut m = m.clone();
                    m.tracks
                        .iter_mut()
                        .for_each(|t| (t.mute, t.solo) = (false, false));
                    m
                };
                strip(&next) == strip(&old)
            };
            let st = &mut g.wsm().state;
            st.mix = next;
            st.mix_history.record(&st.mix);
            g.mix_ver += 1;
            if listening_only {
                g.wsm().touched()
            } else {
                g.wsm().changed()
            }
        } else if g.ws().state.mix_history.can_undo() || !g.ws().state.mix.tracks.is_empty() {
            let st = &mut g.wsm().state;
            st.mix_history.record(&st.mix); // the first state becomes the base for undo
        }
        Ok(self.mix_state(&g))
    }

    fn to_mix_rate(&self, seq: Sequence) -> Res<Sequence> {
        let sr = self.lock().ws().state.mix.sample_rate;
        if seq.sample_rate == sr {
            return Ok(seq);
        }
        decode::convert_rate(&self.store(), &seq, sr).map_err(e)
    }

    fn mix_add_file(&self, path: &Path, place: &Placement) -> Res<Value> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.mix_add_file_named(path, &name, place)
    }

    fn mix_add_file_named(&self, path: &Path, name: &str, place: &Placement) -> Res<Value> {
        let _b = self.busy();
        let sr = self.lock().ws().state.mix.sample_rate;
        let seq =
            decode::import_file(&self.store(), path, sr).map_err(|err| format!("{name}: {err}"))?;
        self.mix_insert(seq, name, None, place)
    }

    /// Adds a clip, or replaces the audio of the clip that came from `source` (an edited
    /// version sent again keeps its place). The track is chosen as in the prototype: the given
    /// one, else the selected voice track, else the first voice track, else a new one.
    fn mix_insert(
        &self,
        seq: Sequence,
        name: &str,
        from_editor: Option<(String, Option<Clip>)>,
        place: &Placement,
    ) -> Res<Value> {
        self.stop();
        let (source, opened) = from_editor.unzip();
        let mut g = self.lock();
        let mix = &mut g.wsm().state.mix;
        let existing = source.as_ref().and_then(|s| {
            mix.tracks
                .iter()
                .flat_map(|t| &t.clips)
                .find(|c| c.source.as_ref() == Some(s))
                .map(|c| c.id)
        });
        let id = if let Some(id) = existing {
            let c = mix.clip_mut(id).expect("found above");
            c.replace_audio(seq, opened.flatten().as_ref());
            c.name = name.to_string();
            id
        } else {
            let voice =
                |m: &Mix, i: usize| m.tracks.get(i).is_some_and(|t| t.kind == TrackKind::Voice);
            let ti = match place.track {
                Some(t) if t < mix.tracks.len() => t,
                _ if voice(mix, place.selected) => place.selected,
                _ => match mix.tracks.iter().position(|t| t.kind == TrackKind::Voice) {
                    Some(t) => t,
                    None => {
                        let n = mix
                            .tracks
                            .iter()
                            .filter(|t| t.kind == TrackKind::Voice)
                            .count()
                            + 1;
                        mix.add_track(TrackKind::Voice, txt_with("mix.voiceTrack", &[("n", &n)]))
                            .map_err(e)?
                    }
                },
            };
            mix.add_clip(ti, seq, name, place.at, place.cursor, source)
                .map_err(e)?
        };
        let st = &mut g.wsm().state;
        st.mix_history.record(&st.mix);
        g.mix_ver += 1;
        g.wsm().changed();
        let mut v = self.mix_state(&g);
        v["added"] = json!(id);
        Ok(v)
    }

    /// Ducking, output level and the music waveforms for the current version (cached).
    fn mix_analyze(&self) -> Res<Value> {
        let (mix, ver) = {
            let g = self.lock();
            if let Some(c) = g.mix_cache.as_ref().filter(|c| c.ver == g.mix_ver) {
                return Ok(analysis_json(c, g.ws().state.mix.len()));
            }
            (g.ws().state.mix.clone(), g.mix_ver)
        };
        let cache = self.analyse(&mix, ver)?;
        let mut g = self.lock();
        let v = analysis_json(&cache, mix.len());
        if g.mix_ver == ver {
            if let Some((pv, cell)) = &g.play_gain
                && *pv == ver
            {
                cell.store(cache.level.gain.to_bits(), Ordering::Release);
            }
            g.mix_cache = Some(cache);
        }
        Ok(v)
    }

    fn analyse(&self, mix: &Mix, ver: u64) -> Res<MixCache> {
        if mix.is_empty() {
            return Err(txt("err.mix.empty"));
        }
        let duck = mix.ducking(&self.store()).map_err(e)?;
        let level = mix.measure_output(&self.store(), &duck).map_err(e)?;
        let mut waves = Vec::new();
        for (i, t) in mix.tracks.iter().enumerate() {
            if t.kind == TrackKind::Music && !t.clips.is_empty() && mix.audible(t) {
                waves.push((
                    t.id,
                    mix.track_overview(&self.store(), &duck, level.gain, i)
                        .map_err(e)?,
                ));
            }
        }
        Ok(MixCache {
            ver,
            duck: Arc::new(duck),
            level,
            waves,
        })
    }

    /// The current mix to listen to, without waiting for its output level: right after a
    /// change only the ducking is worked out (a fraction of the full analysis) and the mix
    /// plays with the output gain it had before; the background analysis then sets the new
    /// gain while it plays. Export waits for the exact level ([`Self::mix_source`]).
    pub(crate) fn mix_play_source(&self) -> Res<Box<dyn Source>> {
        let (mix, ver, before) = {
            let g = self.lock();
            if g.mix_cache.as_ref().is_some_and(|c| c.ver == g.mix_ver) {
                drop(g);
                return Ok(Box::new(self.mix_source()?));
            }
            let before = g.mix_cache.as_ref().map(|c| c.level.gain);
            (g.ws().state.mix.clone(), g.mix_ver, before)
        };
        // nothing measured yet (just opened): the level has to be worked out first
        let Some(before) = before else {
            return Ok(Box::new(self.mix_source()?));
        };
        if mix.is_empty() {
            return Err(txt("err.mix.empty"));
        }
        let ducking = Arc::new(mix.ducking(&self.store()).map_err(e)?);
        let cell = Arc::new(AtomicU64::new(before.to_bits()));
        {
            let mut g = self.lock();
            // the analysis may have finished meanwhile
            if let Some(c) = g.mix_cache.as_ref().filter(|c| c.ver == ver) {
                cell.store(c.level.gain.to_bits(), Ordering::Release);
            }
            g.play_gain = Some((ver, cell.clone()));
        }
        Ok(Box::new(LiveMix {
            mix: MixSource {
                store: self.store(),
                mix: Arc::new(mix),
                ducking,
                gain: before,
            },
            gain: cell,
        }))
    }

    /// The current mix ready to play or export (analysed first if needed).
    pub(crate) fn mix_source(&self) -> Res<MixSource> {
        let (mix, ver, cached) = {
            let g = self.lock();
            let c = g
                .mix_cache
                .as_ref()
                .filter(|c| c.ver == g.mix_ver)
                .map(|c| (c.duck.clone(), c.level.gain));
            (g.ws().state.mix.clone(), g.mix_ver, c)
        };
        let (duck, gain) = match cached {
            Some(c) => c,
            None => {
                let c = self.analyse(&mix, ver)?;
                let r = (c.duck.clone(), c.level.gain);
                let mut g = self.lock();
                if g.mix_ver == ver {
                    g.mix_cache = Some(c);
                }
                r
            }
        };
        Ok(MixSource {
            store: self.store(),
            mix: Arc::new(mix),
            ducking: duck,
            gain,
        })
    }
}

fn push_overview(out: &mut Vec<u8>, o: &Overview) {
    out.extend_from_slice(&(o.len() as u32).to_le_bytes());
    for v in [&o.min, &o.max, &o.mean_sq] {
        f32_bytes(out, v);
    }
}

/// What the interface shows about the rendered mix. Loudness figures are after the output
/// gain, as heard.
fn analysis_json(c: &MixCache, len: usize) -> Value {
    let gdb = 20.0 * c.level.gain.log10();
    let r = &c.level.loudness;
    json!({
        "ver": c.ver, "len": len, "gain": c.level.gain, "clips": c.level.clips,
        "duckBlock": c.duck.block, "duckVisible": c.duck.visible,
        "loud": {
            "I": num(r.integrated + gdb), "LRA": num(r.range), "maxS": num(r.max_short_term + gdb),
            "maxM": num(r.max_momentary + gdb), "TP": num(r.true_peak_db + gdb), "SP": num(r.sample_peak_db + gdb),
        },
    })
}

/// The mix with an output gain that can change while it plays (see
/// [`App::mix_play_source`]).
struct LiveMix {
    mix: MixSource,
    gain: Arc<AtomicU64>,
}

impl Source for LiveMix {
    fn sample_rate(&self) -> u32 {
        self.mix.sample_rate()
    }
    fn len(&self) -> usize {
        self.mix.len()
    }
    fn render(&mut self, start: usize, end: usize) -> cutnduck_engine::Result<Vec<Vec<f32>>> {
        self.mix.gain = f64::from_bits(self.gain.load(Ordering::Acquire));
        self.mix.render(start, end)
    }
}

#[cfg(test)]
mod tests {
    use cutnduck_engine::doc::Document;
    use cutnduck_engine::workspace::Workspace;

    use super::*;

    fn app(root: &Path) -> App {
        App::with_workspace(Workspace::new(root).unwrap(), Default::default())
    }

    /// Opens a clip of `n` frames, all of them `level`, in the editor.
    fn open(app: &App, name: &str, n: usize, level: f32) {
        let seq = Sequence::from_samples(&app.store(), 48_000, &[vec![level; n]]).unwrap();
        app.ed_install(Document::new(name, seq), None);
    }

    fn send(app: &App, name: &str) {
        let r = app.mix_call("mixAddEditor", &json!({ "name": name, "selected": 0 }));
        r.unwrap().unwrap();
    }

    fn clips(app: &App) -> Vec<Clip> {
        let g = app.lock();
        let m = &g.ws().state.mix;
        m.tracks.iter().flat_map(|t| t.clips.clone()).collect()
    }

    /// (name, start, length) of every clip.
    fn layout(app: &App) -> Vec<(String, i64, usize)> {
        let of = |c: Clip| (c.name.clone(), c.start, c.len());
        clips(app).into_iter().map(of).collect()
    }

    #[test]
    fn a_new_recording_never_replaces_a_clip_of_a_reopened_project() {
        // `old`: the names the clips had up to 0.3.0
        for old in [false, true] {
            let d = tempfile::tempdir().unwrap();
            let path = json!({ "path": d.path().join("audycja.cutnduck") });
            {
                let a = app(&d.path().join("one"));
                open(&a, "a", 10_000, 0.1);
                send(&a, "a");
                send(&a, "a2"); // the same content again: still one clip
                assert_eq!(clips(&a).len(), 1);
                if old {
                    a.lock().wsm().state.mix.tracks[0].clips[0].source = Some("doc1".into());
                }
                a.proj_call("projSaveAs", &path).unwrap().unwrap();
            }
            let b = app(&d.path().join("two"));
            b.proj_call("projOpen", &path).unwrap().unwrap();
            open(&b, "b", 20_000, 0.2);
            send(&b, "b");
            b.proj_call("projSave", &json!({})).unwrap().unwrap();

            let c = app(&d.path().join("three"));
            c.proj_call("projOpen", &path).unwrap().unwrap();
            let all = clips(&c);
            assert_eq!(all.len(), 2, "old names: {old}");
            for (clip, (name, n, level)) in
                all.iter().zip([("a2", 10_000, 0.1), ("b", 20_000, 0.2)])
            {
                let audio = clip.audio.read(&c.store(), 0, clip.audio.len()).unwrap();
                assert_eq!((clip.name.as_str(), &audio[0]), (name, &vec![level; n]));
            }
        }
    }

    #[test]
    fn a_trimmed_clip_opened_from_the_mix_comes_back_in_its_place() {
        let d = tempfile::tempdir().unwrap();
        let a = app(d.path());
        open(&a, "a", 50_000, 0.1);
        send(&a, "a");
        let (id, start) = {
            let mut g = a.lock();
            let c = &mut g.wsm().state.mix.tracks[0].clips[0];
            c.set_trim(
                Trim {
                    skip: 10_000,
                    cut: 5000,
                    ..Trim::default()
                },
                false,
            );
            (c.id, c.start)
        };
        a.mix_call("edOpenClip", &json!({ "id": id, "name": "a" }))
            .unwrap()
            .unwrap();
        // the end is hidden further in the mix meanwhile; the editor cuts the middle
        a.lock().wsm().state.mix.tracks[0].clips[0].trim.cut += 1000;
        {
            let mut g = a.lock();
            let doc = &mut g.wsm().state.documents[0];
            assert_eq!(doc.current.len(), 35_000);
            doc.current = doc.current.splice(5000, 15_000, Vec::new()).unwrap();
        }
        send(&a, "a, edited");
        assert_eq!(layout(&a), [("a, edited".to_string(), start, 24_000)]);
        assert_eq!(clips(&a)[0].trim.cut, 1000);
    }

    #[test]
    fn a_clip_opened_from_one_project_never_replaces_one_in_another() {
        let d = tempfile::tempdir().unwrap();
        let path = |n: &str| json!({ "path": d.path().join(n) });
        // two projects with the same source name in both, as after "Save as" or from 0.3.0
        for (dir, name, n) in [("one", "a", 10_000), ("two", "b", 20_000)] {
            let a = app(&d.path().join(dir));
            open(&a, name, n, 0.1);
            send(&a, name);
            a.lock().wsm().state.mix.tracks[0].clips[0].source = Some("doc1".into());
            a.proj_call("projSaveAs", &path(&format!("{name}.cutnduck")))
                .unwrap()
                .unwrap();
        }
        let a = app(&d.path().join("three"));
        for (cmd, args, left) in [
            ("projOpen", path("b.cutnduck"), vec!["b", "a"]),
            ("projNew", json!({}), vec!["a"]),
        ] {
            a.proj_call("projOpen", &path("a.cutnduck"))
                .unwrap()
                .unwrap();
            let id = clips(&a)[0].id;
            a.mix_call("edOpenClip", &json!({ "id": id, "name": "a" }))
                .unwrap()
                .unwrap();
            a.proj_call(cmd, &args).unwrap().unwrap();
            send(&a, "a");
            let names: Vec<_> = clips(&a).into_iter().map(|c| c.name).collect();
            assert_eq!(names, left, "{cmd}");
        }
    }

    #[test]
    fn one_part_of_a_split_clip_is_edited_without_the_other() {
        let d = tempfile::tempdir().unwrap();
        let a = app(d.path());
        open(&a, "a", 50_000, 0.1);
        send(&a, "a");
        let (id, start) = (clips(&a)[0].id, clips(&a)[0].start);
        let split = json!({ "id": id, "at": start + 30_000 });
        a.mix_call("mixSplit", &split).unwrap().unwrap();
        a.mix_call("edOpenClip", &json!({ "id": id, "name": "a" }))
            .unwrap()
            .unwrap();
        // the editor has the first part only; 10 000 frames are cut out of it
        let shorter = |s: &Sequence| s.splice(5000, 15_000, Vec::new()).unwrap();
        {
            let mut g = a.lock();
            let doc = &mut g.wsm().state.documents[0];
            assert_eq!(doc.current.len(), 30_000);
            doc.current = shorter(&doc.current);
        }
        send(&a, "a, edited");
        assert_eq!(
            layout(&a),
            [
                ("a, edited".to_string(), start, 20_000),
                ("a".to_string(), start + 30_000, 20_000)
            ]
        );
        // whatever is opened next has nothing to do with it
        open(&a, "b", 1000, 0.2);
        send(&a, "b");
        assert_eq!(clips(&a).len(), 3);
    }
}
