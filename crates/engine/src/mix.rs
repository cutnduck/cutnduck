//! The multitrack mix: voice tracks and music tracks; the music is ducked under the voice.
//!
//! Unlike the prototype, which rendered the whole mix into memory after every change, the mix
//! is rendered on demand, a stretch at a time, so playback can start at once and nothing has to
//! fit in memory. Two things need a pass over the whole mix first:
//!
//! * [`Ducking`]: the duck curve, computed from the voice tracks only (cheap), and
//! * [`OutputLevel`]: the output gain for loudness or peak normalization, which needs the
//!   finished mix measured once ([`Mix::measure_output`]). Playback can start with the
//!   previous gain while this runs in the background.
//!
//! The maths follows the prototype's `mixRender` step by step (see the comments with numbers).

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::loudness::{self, Meter};
use crate::overview::{Overview, OverviewBuilder};
use crate::seq::Sequence;
use crate::store::{BlockId, BlockStore};
use crate::{Error, Result, db_to_lin};

/// Most tracks in a mix.
pub const MAX_TRACKS: usize = 10;
/// The mix is always stereo; mono clips play on both channels.
pub const CHANNELS: usize = 2;
/// Frames rendered at a time when a whole pass is needed.
const PASS_CHUNK: usize = 1 << 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackKind {
    /// Voice tracks are heard as they are and drive the ducking.
    Voice,
    /// Music tracks are ducked under the voice, faded in and out, and can loop.
    Music,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: u64,
    pub name: String,
    pub audio: Sequence,
    /// Position in frames. Music clips may start before 0 (their beginning is skipped).
    pub start: i64,
    pub gain_db: f64,
    /// Where the clip came from (e.g. the editor document or favourite), so sending an edited
    /// version again replaces it instead of adding a second copy.
    #[serde(default)]
    pub source: Option<String>,
}

impl Clip {
    pub fn end(&self) -> i64 {
        self.start + self.audio.len() as i64
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: u64,
    pub name: String,
    pub kind: TrackKind,
    pub gain_db: f64,
    /// Listening aids: not undo steps, and undo leaves them as they are.
    pub mute: bool,
    pub solo: bool,
    /// Music only: the last clip repeats to the end of the mix.
    #[serde(rename = "loop")]
    pub loop_last: bool,
    pub clips: Vec<Clip>,
}

impl Track {
    pub fn end(&self) -> i64 {
        self.clips.iter().map(Clip::end).max().unwrap_or(0).max(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum OutputNormalization {
    Off,
    /// Scale so the mix peaks at this many dBFS.
    Peak,
    /// Scale so the mix reaches this integrated loudness (EBU R128).
    Loudness,
}

/// The settings tab: timings, ducking, output. Defaults are the prototype's.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MixParams {
    /// Music before the first voice clip, seconds.
    pub intro_s: f64,
    /// Gap between voice clips added one after another, seconds.
    pub gap_s: f64,
    /// Music after the last voice clip, seconds.
    pub tail_s: f64,
    pub fade_in_s: f64,
    pub fade_out_s: f64,
    /// How far the music goes down under the voice, dB (positive).
    pub duck_db: f64,
    /// Voice level that counts as speaking, dBFS (per 10 ms, RMS).
    pub threshold_db: f64,
    pub attack_ms: f64,
    pub release_ms: f64,
    pub hold_ms: f64,
    pub lookahead_ms: f64,
    pub normalization: OutputNormalization,
    pub target_lufs: f64,
    pub target_peak_db: f64,
}

impl MixParams {
    /// The settings made safe to compute with: times and levels within sensible limits, and
    /// anything that is not a number replaced by the default. Settings come from the page, from
    /// saved projects and from crash-recovery files, so the mix never uses them unchecked (a
    /// negative "music after voice" made the length wrap around).
    pub fn sanitized(&self) -> Self {
        let d = Self::default();
        let fit =
            |v: f64, def: f64, lo: f64, hi: f64| if v.is_finite() { v.clamp(lo, hi) } else { def };
        // levels are always below zero: 23 LUFS can only mean -23 (taken as it stands, the mix
        // would be tens of dB too loud)
        let level = |v: f64, def: f64, lo: f64, hi: f64| fit(-v.abs(), def, lo, hi);
        Self {
            intro_s: fit(self.intro_s, d.intro_s, 0.0, 600.0),
            gap_s: fit(self.gap_s, d.gap_s, 0.0, 600.0),
            tail_s: fit(self.tail_s, d.tail_s, 0.0, 600.0),
            fade_in_s: fit(self.fade_in_s, d.fade_in_s, 0.0, 600.0),
            fade_out_s: fit(self.fade_out_s, d.fade_out_s, 0.0, 600.0),
            duck_db: fit(self.duck_db, d.duck_db, 0.0, 60.0),
            threshold_db: level(self.threshold_db, d.threshold_db, -100.0, 0.0),
            attack_ms: fit(self.attack_ms, d.attack_ms, 0.0, 10_000.0),
            release_ms: fit(self.release_ms, d.release_ms, 0.0, 10_000.0),
            hold_ms: fit(self.hold_ms, d.hold_ms, 0.0, 10_000.0),
            lookahead_ms: fit(self.lookahead_ms, d.lookahead_ms, 0.0, 10_000.0),
            normalization: self.normalization,
            target_lufs: level(self.target_lufs, d.target_lufs, -40.0, -9.0),
            target_peak_db: level(self.target_peak_db, d.target_peak_db, -30.0, 0.0),
        }
    }
}

impl Default for MixParams {
    fn default() -> Self {
        Self {
            intro_s: 4.0,
            gap_s: 0.5,
            tail_s: 4.0,
            fade_in_s: 0.5,
            fade_out_s: 3.0,
            duck_db: 15.0,
            threshold_db: -40.0,
            attack_ms: 300.0,
            release_ms: 800.0,
            hold_ms: 600.0,
            lookahead_ms: 250.0,
            normalization: OutputNormalization::Loudness,
            target_lufs: -23.0,
            target_peak_db: -1.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mix {
    pub sample_rate: u32,
    pub tracks: Vec<Track>,
    pub params: MixParams,
    pub(crate) next_id: u64,
}

/// The duck curve: music gain at the start of every 10 ms block (linear, `blocks + 1` values,
/// interpolated in between), plus the same in dB for drawing.
#[derive(Clone, Debug, PartialEq)]
pub struct Ducking {
    pub block: usize,
    pub gains: Vec<f32>,
    pub curve_db: Vec<f32>,
    /// There is both voice and music, so the curve is worth drawing.
    pub visible: bool,
}

impl Ducking {
    /// No ducking (all gains 1).
    pub fn none(mix: &Mix) -> Self {
        let block = mix.duck_block();
        let nb = mix.len().div_ceil(block);
        Self {
            block,
            gains: vec![1.0; nb + 1],
            curve_db: vec![0.0; nb],
            visible: false,
        }
    }
}

/// Result of measuring the finished mix.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct OutputLevel {
    /// Linear gain to apply to the mix.
    pub gain: f64,
    /// Peak before the gain.
    pub peak: f32,
    /// Loudness before the gain.
    pub loudness: loudness::Report,
    /// The mix still goes over 0 dBFS after the gain (the prototype warns: lower the target
    /// or compress the voice).
    pub clips: bool,
}

impl OutputLevel {
    /// Integrated loudness after the gain.
    pub fn integrated_after(&self) -> f64 {
        self.loudness.integrated + crate::lin_to_db(self.gain)
    }
}

impl Mix {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            tracks: Vec::new(),
            params: MixParams::default(),
            next_id: 1,
        }
    }

    /// A fresh id for a track or clip (unique within this mix).
    pub fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Adds a track (at 0 dB, not looping).
    /// Returns its index.
    pub fn add_track(&mut self, kind: TrackKind, name: impl Into<String>) -> Result<usize> {
        if self.tracks.len() >= MAX_TRACKS {
            return Err(Error::Mismatch(format!("at most {MAX_TRACKS} tracks")));
        }
        let id = self.next_id();
        self.tracks.push(Track {
            id,
            name: name.into(),
            kind,
            gain_db: 0.0,
            mute: false,
            solo: false,
            loop_last: false,
            clips: Vec::new(),
        });
        Ok(self.tracks.len() - 1)
    }

    pub fn remove_track(&mut self, index: usize) -> Option<Track> {
        (index < self.tracks.len()).then(|| self.tracks.remove(index))
    }

    pub fn move_track(&mut self, from: usize, to: usize) {
        if from < self.tracks.len() && to < self.tracks.len() && from != to {
            let t = self.tracks.remove(from);
            self.tracks.insert(to, t);
        }
    }

    /// End of the last voice clip, muted ones too (muting does not change the length).
    pub fn voice_end(&self) -> i64 {
        self.tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Voice)
            .map(Track::end)
            .max()
            .unwrap_or(0)
    }

    /// Length in frames: the last voice clip plus the music tail (or, with no voice, the last
    /// clip of any kind).
    pub fn len(&self) -> usize {
        let v = self.voice_end();
        if v > 0 {
            let has_music = self
                .tracks
                .iter()
                .any(|t| t.kind == TrackKind::Music && !t.clips.is_empty());
            let tail = if has_music {
                (self.params.sanitized().tail_s * self.sample_rate as f64).round() as i64
            } else {
                0
            };
            return (v + tail).max(0) as usize;
        }
        self.tracks
            .iter()
            .flat_map(|t| &t.clips)
            .map(Clip::end)
            .max()
            .unwrap_or(0)
            .max(1) as usize
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.iter().all(|t| t.clips.is_empty())
    }

    pub fn any_solo(&self) -> bool {
        self.tracks.iter().any(|t| t.solo)
    }

    /// Is the track heard (not muted, and soloed if anything is)?
    pub fn audible(&self, t: &Track) -> bool {
        !t.mute && (!self.any_solo() || t.solo)
    }

    /// Adds a clip to track `track`, placed as the prototype places it: at `at` if given,
    /// otherwise after the track's last clip (plus the gap on voice tracks), at 0 on an empty
    /// music track, and on an empty voice track at the cursor if there is already voice in the
    /// mix, else after the intro. Returns the clip id.
    pub fn add_clip(
        &mut self,
        track: usize,
        audio: Sequence,
        name: impl Into<String>,
        at: Option<i64>,
        cursor: usize,
        source: Option<String>,
    ) -> Result<u64> {
        if audio.sample_rate != self.sample_rate {
            return Err(Error::Mismatch(format!(
                "clip is {} Hz, the mix is {} Hz",
                audio.sample_rate, self.sample_rate
            )));
        }
        let sr = self.sample_rate as f64;
        let voice_end = self.voice_end();
        let (gap, intro) = (
            (self.params.sanitized().gap_s * sr).round() as i64,
            (self.params.sanitized().intro_s * sr).round() as i64,
        );
        let id = self.next_id();
        let t = self
            .tracks
            .get_mut(track)
            .ok_or(Error::Mismatch(format!("no track {track}")))?;
        let voice = t.kind == TrackKind::Voice;
        let start = match at {
            Some(at) if voice => at.max(0),
            Some(at) => at,
            None if !t.clips.is_empty() => t.end() + if voice { gap } else { 0 },
            None if !voice => 0,
            None if voice_end > 0 => cursor as i64,
            None => intro,
        };
        t.clips.push(Clip {
            id,
            name: name.into(),
            audio,
            start,
            gain_db: 0.0,
            source,
        });
        Ok(id)
    }

    /// Finds a clip by id: (track index, clip index).
    pub fn find_clip(&self, id: u64) -> Option<(usize, usize)> {
        self.tracks
            .iter()
            .enumerate()
            .find_map(|(ti, t)| t.clips.iter().position(|c| c.id == id).map(|ci| (ti, ci)))
    }

    /// Splits clip `id` at `at`, a position in the mix (frames), into two clips side by side on
    /// its track: the first keeps the id, the second gets a new one, which is returned. Both keep
    /// the name and volume; neither stays linked to where the clip came from (an edited version
    /// sent again would otherwise replace one half with the whole). None when the clip is gone or
    /// `at` is not inside it.
    pub fn split_clip(&mut self, id: u64, at: i64) -> Option<u64> {
        let (t, c) = self.find_clip(id)?;
        let clip = &self.tracks[t].clips[c];
        let len = clip.audio.len();
        let cut = usize::try_from(at - clip.start)
            .ok()
            .filter(|&k| k > 0 && k < len)?;
        let audio = |pieces| Sequence {
            pieces,
            ..clip.audio.clone()
        };
        let (head, tail) = (
            audio(clip.audio.slice(0, cut).ok()?),
            audio(clip.audio.slice(cut, len).ok()?),
        );
        let second = Clip {
            id: 0,
            name: clip.name.clone(),
            audio: tail,
            start: clip.start + cut as i64,
            gain_db: clip.gain_db,
            source: None,
        };
        let new_id = self.next_id();
        let clips = &mut self.tracks[t].clips;
        clips[c].audio = head;
        clips[c].source = None;
        clips.insert(
            c + 1,
            Clip {
                id: new_id,
                ..second
            },
        );
        Some(new_id)
    }

    pub fn clip_mut(&mut self, id: u64) -> Option<&mut Clip> {
        let (t, c) = self.find_clip(id)?;
        Some(&mut self.tracks[t].clips[c])
    }

    /// Every block the mix uses (for garbage collection).
    pub fn add_blocks_to(&self, set: &mut HashSet<BlockId>) {
        for c in self.tracks.iter().flat_map(|t| &t.clips) {
            c.audio.add_blocks_to(set);
        }
    }

    fn duck_block(&self) -> usize {
        ((self.sample_rate as f64 * 0.01).round() as usize).max(1)
    }

    /// Tracks that drive the ducking: unmuted voice tracks with clips (solo does not matter,
    /// so a soloed music track sounds exactly as in the full mix).
    fn keyed(&self) -> impl Iterator<Item = &Track> {
        self.tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Voice && !t.mute && !t.clips.is_empty())
    }

    /// Computes the duck curve (prototype steps 2-4).
    pub fn ducking(&self, store: &BlockStore) -> Result<Ducking> {
        let total = self.len();
        let p = &self.params.sanitized();
        let sr = self.sample_rate as f64;
        let blk = self.duck_block();
        let nb = total.div_ceil(blk);
        let keyed: Vec<&Track> = self.keyed().collect();

        // 2) voice activity per block, from all keyed voice tracks together
        let thr2 = db_to_lin(p.threshold_db).powi(2);
        let mut act = vec![false; nb];
        if !keyed.is_empty() {
            let chunk = blk * 128;
            let mut pos = 0;
            while pos < total {
                let end = (pos + chunk).min(total);
                let mut key = vec![vec![0f32; end - pos]; CHANNELS];
                for t in &keyed {
                    add_voice_track(store, t, pos, end, total, &mut key)?;
                }
                let mut b = pos / blk;
                while b * blk < end {
                    let (a, e) = (b * blk, ((b + 1) * blk).min(total));
                    let s2: f64 = key
                        .iter()
                        .map(|c| {
                            c[a - pos..e - pos]
                                .iter()
                                .map(|&v| (v as f64) * (v as f64))
                                .sum::<f64>()
                        })
                        .sum();
                    act[b] = s2 / ((e - a) * CHANNELS) as f64 > thr2;
                    b += 1;
                }
                pos = end;
            }
        }
        // 3) hold (after) and look-ahead (before), via prefix sums
        let hold = (p.hold_ms / 10.0).round() as usize;
        let look = (p.lookahead_ms / 10.0).round() as usize;
        let mut pre = vec![0u32; nb + 1];
        for b in 0..nb {
            pre[b + 1] = pre[b] + act[b] as u32;
        }
        // 4) the curve: level in dB at the start of every block, ramping linearly
        let duck = p.duck_db;
        let down = duck / (p.attack_ms * sr / 1000.0).max(1.0);
        let up = duck / (p.release_ms * sr / 1000.0).max(1.0);
        let mut curve_db = vec![0f32; nb];
        let mut gains = vec![0f32; nb + 1];
        let mut cur = 0f64;
        for b in 0..nb {
            curve_db[b] = cur as f32;
            gains[b] = 10f64.powf(cur / 20.0) as f32;
            let on = pre[(b + look + 1).min(nb)] - pre[b.saturating_sub(hold)] > 0;
            let target = if on { -duck } else { 0.0 };
            let steps = blk.min(total - b * blk) as f64;
            cur = if cur > target {
                (cur - down * steps).max(target)
            } else {
                (cur + up * steps).min(target)
            };
        }
        gains[nb] = 10f64.powf(cur / 20.0) as f32;
        let has_music = self
            .tracks
            .iter()
            .any(|t| t.kind == TrackKind::Music && !t.clips.is_empty() && self.audible(t));
        Ok(Ducking {
            block: blk,
            gains,
            curve_db,
            visible: !keyed.is_empty() && has_music,
        })
    }

    /// Renders frames `start..end` of the mix (stereo), times `gain`.
    pub fn render(
        &self,
        store: &BlockStore,
        duck: &Ducking,
        gain: f64,
        start: usize,
        end: usize,
    ) -> Result<Vec<Vec<f32>>> {
        self.render_tracks(store, duck, gain, start, end, None)
    }

    /// Like [`render`](Self::render), but only track `only` if given (for drawing a music
    /// track as it sounds, ducked and faded).
    pub fn render_tracks(
        &self,
        store: &BlockStore,
        duck: &Ducking,
        gain: f64,
        start: usize,
        end: usize,
        only: Option<usize>,
    ) -> Result<Vec<Vec<f32>>> {
        let total = self.len();
        let end = end.min(total);
        let start = start.min(end);
        let mut out = vec![vec![0f32; end - start]; CHANNELS];
        let pick = |i: usize, t: &Track| {
            only.is_none_or(|o| o == i) && self.audible(t) && !t.clips.is_empty()
        };
        // 1) voice tracks: summed as they are
        for (i, t) in self.tracks.iter().enumerate() {
            if t.kind == TrackKind::Voice && pick(i, t) {
                add_voice_track(store, t, start, end, total, &mut out)?;
            }
        }
        // 5) music tracks: ducked, faded in at their first clip and out at the end of the mix
        for (i, t) in self.tracks.iter().enumerate() {
            if t.kind == TrackKind::Music && pick(i, t) {
                self.add_music_track(store, t, duck, start, end, total, &mut out)?;
            }
        }
        // 6) output gain
        if gain != 1.0 {
            for c in &mut out {
                for v in c.iter_mut() {
                    *v = (*v as f64 * gain) as f32;
                }
            }
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn add_music_track(
        &self,
        store: &BlockStore,
        t: &Track,
        duck: &Ducking,
        start: usize,
        end: usize,
        total: usize,
        out: &mut [Vec<f32>],
    ) -> Result<()> {
        let sr = self.sample_rate as f64;
        let fi = (self.params.sanitized().fade_in_s * sr).round() as i64;
        let fo = (self.params.sanitized().fade_out_s * sr).round() as i64;
        let blk = duck.block;
        let mut tc: Vec<&Clip> = t.clips.iter().collect();
        tc.sort_by_key(|c| c.start);
        let first = tc[0].start.max(0);
        let last = tc.len() - 1;
        let total_i = total as i64;
        for (k, clip) in tc.iter().enumerate() {
            let n = clip.audio.len() as i64;
            if n == 0 {
                continue;
            }
            let g0 = db_to_lin(t.gain_db + clip.gain_db);
            let from = clip.start.max(0).max(start as i64);
            let to = if k == last && t.loop_last {
                total_i
            } else {
                total_i.min(clip.start + n)
            }
            .min(end as i64);
            if from >= to {
                continue;
            }
            let src = read_looped(
                store,
                &clip.audio,
                (from - clip.start) as usize,
                (to - from) as usize,
            )?;
            let mono = src.len() == 1;
            for i in from..to {
                let iu = i as usize;
                let b = iu / blk;
                let f = (iu - b * blk) as f64 / blk as f64;
                let (g_a, g_b) = (
                    duck.gains[b] as f64,
                    duck.gains[(b + 1).min(duck.gains.len() - 1)] as f64,
                );
                let mut g = g0 * (g_a + (g_b - g_a) * f);
                if i - first < fi {
                    g *= (i - first) as f64 / fi as f64;
                }
                if i > total_i - fo {
                    g *= (total_i - i) as f64 / fo as f64;
                }
                let si = (i - from) as usize;
                let o = iu - start;
                for (c, oc) in out.iter_mut().enumerate() {
                    let s = src[if mono { 0 } else { c }][si];
                    oc[o] = (oc[o] as f64 + s as f64 * g) as f32;
                }
            }
        }
        Ok(())
    }

    /// Renders the whole mix once to find the output gain (prototype step 6).
    pub fn measure_output(&self, store: &BlockStore, duck: &Ducking) -> Result<OutputLevel> {
        let total = self.len();
        // the loudness meter is the slowest part (true peak and loudness range); three render
        // threads keep it busy, and more only compete with it for the CPU
        let workers = std::thread::available_parallelism()
            .map_or(1, |n| n.get().saturating_sub(1))
            .clamp(1, 3);
        // pieces are rendered in parallel, a batch at a time, and measured in order on
        // a thread of their own (the loudness meter has to see the audio in sequence)
        let (peak, loudness) = std::thread::scope(|s| -> Result<(f32, loudness::Report)> {
            let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<Vec<f32>>>(workers * 2);
            let sr = self.sample_rate;
            let measurer = s.spawn(move || -> Result<(f32, loudness::Report)> {
                let mut meter = Meter::new(CHANNELS as u32, sr)?;
                let mut peak = 0f32;
                for ch in rx {
                    for c in &ch {
                        peak = c.iter().fold(peak, |m, v| m.max(v.abs()));
                    }
                    let refs: Vec<&[f32]> = ch.iter().map(Vec::as_slice).collect();
                    meter.push(&refs)?;
                }
                Ok((peak, meter.report()?))
            });
            let mut pos = 0;
            while pos < total {
                let batch: Vec<_> = (0..workers)
                    .map(|k| pos + k * PASS_CHUNK)
                    .take_while(|&a| a < total)
                    .map(|a| {
                        s.spawn(move || {
                            self.render(store, duck, 1.0, a, (a + PASS_CHUNK).min(total))
                        })
                    })
                    .collect();
                pos = (pos + workers * PASS_CHUNK).min(total);
                for h in batch {
                    let ch = h.join().expect("render thread panicked")?;
                    if tx.send(ch).is_err() {
                        break; // the meter failed; its error is reported below
                    }
                }
            }
            drop(tx);
            measurer.join().expect("loudness thread panicked")
        })?;
        let p = &self.params.sanitized();
        let mut gain = if peak > 1.0 { 1.0 / peak as f64 } else { 1.0 };
        match p.normalization {
            OutputNormalization::Peak if peak > 1e-9 => {
                gain = db_to_lin(p.target_peak_db) / peak as f64
            }
            OutputNormalization::Loudness if loudness.integrated.is_finite() => {
                gain = db_to_lin(p.target_lufs - loudness.integrated)
            }
            _ => {}
        }
        Ok(OutputLevel {
            gain,
            peak,
            loudness,
            clips: peak as f64 * gain > 1.0,
        })
    }

    /// Overview of one track as it sounds in the mix (ducked, faded, output gain applied).
    pub fn track_overview(
        &self,
        store: &BlockStore,
        duck: &Ducking,
        gain: f64,
        track: usize,
    ) -> Result<Overview> {
        let total = self.len();
        let mut b = OverviewBuilder::new(CHANNELS);
        let mut pos = 0;
        while pos < total {
            let end = (pos + PASS_CHUNK).min(total);
            let ch = self.render_tracks(store, duck, gain, pos, end, Some(track))?;
            b.push(&ch);
            pos = end;
        }
        Ok(b.finish())
    }
}

/// Adds the voice track's clips that fall in `start..end` to `out` (frame 0 of `out` = `start`).
fn add_voice_track(
    store: &BlockStore,
    t: &Track,
    start: usize,
    end: usize,
    total: usize,
    out: &mut [Vec<f32>],
) -> Result<()> {
    for clip in &t.clips {
        let g = db_to_lin(t.gain_db + clip.gain_db);
        let from = clip.start.max(0).max(start as i64);
        let to = clip.end().min(total as i64).min(end as i64);
        if from >= to {
            continue;
        }
        let a = (from - clip.start) as usize;
        let src = clip.audio.read(store, a, a + (to - from) as usize)?;
        let mono = src.len() == 1;
        let o = from as usize - start;
        for (c, oc) in out.iter_mut().enumerate() {
            let s = &src[if mono { 0 } else { c }];
            for (k, &v) in s.iter().enumerate() {
                oc[o + k] = (oc[o + k] as f64 + v as f64 * g) as f32;
            }
        }
    }
    Ok(())
}

/// Reads `frames` frames from `seq` starting at `from`, wrapping round to the start at the end.
fn read_looped(
    store: &BlockStore,
    seq: &Sequence,
    from: usize,
    frames: usize,
) -> Result<Vec<Vec<f32>>> {
    let n = seq.len();
    let mut out = vec![Vec::with_capacity(frames); seq.channels as usize];
    let mut pos = from % n;
    let mut left = frames;
    while left > 0 {
        let take = (n - pos).min(left);
        for (o, part) in out.iter_mut().zip(seq.read(store, pos, pos + take)?) {
            o.extend(part);
        }
        left -= take;
        pos = 0;
    }
    Ok(out)
}

/// Mix undo/redo. Every change is compared with the last recorded state; mute and solo are
/// listening aids, so they are neither undo steps nor changed by undo.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MixHistory {
    undo: Vec<Mix>,
    redo: Vec<Mix>,
    last: Option<Mix>,
}

/// Undo steps kept for the mix.
pub const MAX_MIX_UNDO: usize = 50;

fn same_ignoring_listening(a: &Mix, b: &Mix) -> bool {
    let strip = |m: &Mix| {
        let mut m = m.clone();
        for t in &mut m.tracks {
            t.mute = false;
            t.solo = false;
        }
        m
    };
    strip(a) == strip(b)
}

impl MixHistory {
    /// Call after every change; records an undo step if the mix differs from the last state.
    pub fn record(&mut self, mix: &Mix) {
        if let Some(last) = &self.last
            && !same_ignoring_listening(last, mix)
        {
            self.undo.push(last.clone());
            if self.undo.len() > MAX_MIX_UNDO {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
        self.last = Some(mix.clone());
    }

    pub fn undo(&mut self, mix: &mut Mix) -> bool {
        self.step(mix, true)
    }

    pub fn redo(&mut self, mix: &mut Mix) -> bool {
        self.step(mix, false)
    }

    fn step(&mut self, mix: &mut Mix, back: bool) -> bool {
        self.record(mix);
        let Some(mut target) = (if back {
            self.undo.pop()
        } else {
            self.redo.pop()
        }) else {
            return false;
        };
        for t in &mut target.tracks {
            if let Some(now) = mix.tracks.iter().find(|n| n.id == t.id) {
                t.mute = now.mute;
                t.solo = now.solo;
            }
        }
        let current = std::mem::replace(mix, target);
        if back { &mut self.redo } else { &mut self.undo }.push(current);
        self.last = Some(mix.clone());
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Blocks needed by the undo history (for garbage collection).
    pub fn add_blocks_to(&self, set: &mut HashSet<BlockId>) {
        for m in self.undo.iter().chain(&self.redo).chain(&self.last) {
            m.add_blocks_to(set);
        }
    }
}
