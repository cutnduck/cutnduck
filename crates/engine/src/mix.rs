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
    /// Which part of the audio is heard (all of it by default).
    #[serde(default)]
    pub trim: Trim,
}

/// The part of a clip's audio that is heard. The rest stays in the clip, hidden, so its edges
/// can be pulled out again. What is heard is `skip..n - cut` (`n` frames of audio), once, or
/// over and over when `looped` is set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Trim {
    /// Frames hidden at the beginning.
    pub skip: usize,
    /// Frames hidden at the end.
    pub cut: usize,
    /// The clip is longer than its audio, which repeats to fill this many frames.
    pub looped: Option<usize>,
    /// With `looped`: where in the repeating part the clip begins (a clip split inside it).
    pub phase: usize,
}

/// Length of the fades where a clip was cut and of the crossfades where it repeats: enough to
/// keep them from clicking.
const TRIM_FADE_SECS: f64 = 0.003;
/// Longest a clip can be made by repeating it, seconds.
const MAX_LOOPED_SECS: usize = 24 * 3600;

impl Clip {
    /// Length as heard, in frames.
    pub fn len(&self) -> usize {
        match (self.part(), self.trim.looped) {
            (0, _) => 0,
            (_, Some(n)) => n,
            (part, None) => part,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn end(&self) -> i64 {
        self.start + self.len() as i64
    }

    /// Length of the audio that is not hidden (one pass, when it repeats).
    fn part(&self) -> usize {
        let hidden = self.trim.skip.saturating_add(self.trim.cut);
        self.audio.len().saturating_sub(hidden)
    }

    /// Sets the trim, made to fit the audio. Only a clip that `may_loop` can be longer than
    /// its audio.
    pub fn set_trim(&mut self, trim: Trim, may_loop: bool) {
        let n = self.audio.len();
        if n == 0 {
            self.trim = Trim::default();
            return;
        }
        let mut skip = trim.skip.min(n - 1);
        let mut cut = trim.cut.min(n - 1 - skip);
        if let Some(len) = trim.looped.filter(|_| !may_loop) {
            // a piece that does not get to the second pass stays as it is
            let part = n - skip - cut;
            let phase = trim.phase % part;
            if (1..=part - phase).contains(&len) {
                skip += phase;
                cut = n - skip - len;
            }
        }
        self.trim = Trim {
            skip,
            cut,
            looped: None,
            phase: 0,
        };
        if let Some(len) = trim.looped.filter(|_| may_loop) {
            let max = MAX_LOOPED_SECS * self.audio.sample_rate as usize;
            let len = len.clamp(1, max);
            self.trim.phase = trim.phase % self.part();
            self.trim.looped = Some(len);
            self.trim = self.section(0, len);
        }
    }

    /// Frames before the end of a pass where what comes before the beginning is faded in.
    fn lead_in(&self) -> usize {
        if self.trim.cut > 0 {
            return 0;
        }
        self.trim.skip.min(self.part() / 2).min(self.fade())
    }

    fn fade(&self) -> usize {
        (self.audio.sample_rate as f64 * TRIM_FADE_SECS).round() as usize
    }

    /// The trim that gives `len` frames of what is heard, from `from` on.
    fn section(&self, from: usize, len: usize) -> Trim {
        let part = self.part();
        let pos = (self.trim.phase + from) % part;
        // a piece of a repeating clip that reaches into the crossfade before the next pass
        // still "repeats": a plain one would not know what is faded in there
        let plain_to = match self.trim.looped {
            Some(_) => part - self.lead_in(),
            None => part,
        };
        if pos + len <= plain_to {
            let skip = self.trim.skip + pos;
            Trim {
                skip,
                cut: self.audio.len() - skip - len,
                looped: None,
                phase: 0,
            }
        } else {
            Trim {
                looped: Some(len),
                phase: pos,
                ..self.trim
            }
        }
    }

    /// Puts an edited version of the audio in the clip's place. What was hidden stays hidden,
    /// wherever it is in the edited version, and a clip made longer by repeating keeps its
    /// length. Where an edge cannot be found again (the audio around it was both changed and
    /// shortened), everything is heard from the last place known, and the clip begins that much
    /// earlier, so that the rest keeps its place in the mix.
    ///
    /// `opened`: the clip the edited version was made from, as it was when the editor opened it
    /// (then the editor had only the part that was heard); None: the editor has all of it.
    pub fn replace_audio(&mut self, audio: Sequence, opened: Option<&Clip>) {
        self.trim = self.plain_trim();
        // from here on, `self.audio` is what the editor began with
        if let Some(o) = opened.filter(|o| o.audio == self.audio)
            && let Ok(heard) = o.heard_audio()
        {
            let (then, now) = (o.plain_trim(), self.trim);
            let n = self.audio.len();
            if now.skip >= n - then.cut || then.skip >= n - now.cut {
                // it plays another part of the audio by now: all of the edited version is heard
                self.audio = audio;
                return self.set_trim(Trim::default(), true);
            }
            // what was pulled out since is not in the edited version
            if now.looped.is_none() {
                self.start += then.skip.saturating_sub(now.skip) as i64;
            }
            self.audio = heard;
            self.set_trim(
                Trim {
                    skip: now.skip.saturating_sub(then.skip),
                    cut: now.cut.saturating_sub(then.cut),
                    ..now
                },
                true,
            );
        }
        let (old, trim) = (std::mem::replace(&mut self.audio, audio), self.trim);
        let (n, new_n) = (old.len(), self.audio.len());
        if n == new_n {
            return self.set_trim(trim, true);
        }
        let mut skip = 0;
        if trim.skip > 0 {
            skip = match old.follow(&self.audio, trim.skip, true) {
                Ok(at) => at,
                Err(near) => {
                    let mut at = near.new.0;
                    if trim.looped.is_none() {
                        // no earlier than the beginning of the mix: the rest stays hidden
                        let more = trim.skip - near.old.0;
                        let room = more.min(self.start.max(0) as usize);
                        self.start -= room as i64;
                        at += more - room;
                    }
                    at
                }
            };
        }
        let mut end = new_n;
        if trim.cut > 0 {
            end = old
                .follow(&self.audio, n - trim.cut, false)
                .unwrap_or_else(|near| near.new.1);
        }
        if skip >= end {
            // nothing of what was heard is left: all of the new version is
            (skip, end) = (0, new_n);
        }
        self.set_trim(
            Trim {
                skip,
                cut: new_n - end,
                ..trim
            },
            true,
        );
    }

    /// The trim without the repeats when it does not get to the second pass (a piece split off
    /// close to where the clip repeats).
    fn plain_trim(&self) -> Trim {
        if self.is_empty() || self.trim.phase + self.len() > self.part() {
            return self.trim;
        }
        Trim {
            skip: self.first_frame(),
            cut: self.audio.len() - self.last_frame(),
            looped: None,
            phase: 0,
        }
    }

    /// The audio that is heard, once if it repeats: what the editor opens.
    pub fn heard_audio(&self) -> Result<Sequence> {
        let t = self.plain_trim();
        Ok(Sequence {
            pieces: self.audio.slice(t.skip, self.audio.len() - t.cut)?,
            ..self.audio.clone()
        })
    }

    /// Frame of the audio the clip begins with.
    fn first_frame(&self) -> usize {
        self.trim.skip + self.trim.phase
    }

    /// Frame of the audio after the last one heard.
    fn last_frame(&self) -> usize {
        let part = self.part().max(1);
        self.trim.skip + (self.trim.phase + self.len().max(1) - 1) % part + 1
    }

    /// Reads `frames` frames of what is heard, from `from` on, with the fades at its cut edges
    /// and where it repeats. `on` repeats it without an end (a looping track); `joined` tells
    /// which edges go on in the clip next to it, as after a split, and so need no fade.
    fn read(
        &self,
        store: &BlockStore,
        from: usize,
        frames: usize,
        on: bool,
        joined: (bool, bool),
    ) -> Result<Vec<Vec<f32>>> {
        let (n, part, len) = (self.audio.len(), self.part(), self.len());
        let Trim {
            skip, cut, phase, ..
        } = self.trim;
        let mut out = vec![Vec::with_capacity(frames); self.audio.channels as usize];
        let mut pos = (phase + from) % part;
        while out[0].len() < frames {
            let take = (part - pos).min(frames - out[0].len());
            let src = self.audio.read(store, skip + pos, skip + pos + take)?;
            for (o, s) in out.iter_mut().zip(src) {
                o.extend(s);
            }
            pos = 0;
        }
        let fade = self.fade();
        let to = from + frames;

        // where it starts again, the hidden audio next to the edge is crossfaded in: what came
        // after the end, or else what came before the beginning. (All of the audio repeats as
        // it is: it may have been made to fit.)
        let (before, after) = if cut > 0 {
            (0, fade.min(cut).min(part / 2))
        } else {
            (self.lead_in(), 0)
        };
        if before + after > 0 {
            // the first seam whose crossfade ends after `from`
            let mut k = (from + phase).saturating_sub(after) / part;
            k = k.max(1);
            loop {
                let seam = k * part - phase;
                k += 1;
                if seam - before.min(seam) >= to || (!on && !joined.1 && seam >= len) {
                    break;
                }
                let hidden = if after > 0 { n - cut } else { skip - before };
                let src = self.audio.read(store, hidden, hidden + before + after)?;
                for j in 0..before + after {
                    let Some(i) = (seam + j)
                        .checked_sub(before)
                        .filter(|i| (from..to).contains(i))
                    else {
                        continue;
                    };
                    let t = (j + 1) as f32 / (before + after + 1) as f32;
                    // the hidden audio fades out after the seam, or in before it
                    let t = if after > 0 { 1.0 - t } else { t };
                    for (o, s) in out.iter_mut().zip(&src) {
                        let v = &mut o[i - from];
                        *v = *v * (1.0 - t) + s[j] * t;
                    }
                }
            }
        }
        let edge = fade.min(len / 2);
        if !joined.0 && self.first_frame() > 0 {
            for i in from..to.min(edge) {
                let g = (i + 1) as f32 / (edge + 1) as f32;
                out.iter_mut().for_each(|o| o[i - from] *= g);
            }
        }
        if !on && !joined.1 && self.last_frame() < n {
            for i in from.max(len - edge)..to {
                let g = (len - i) as f32 / (edge + 1) as f32;
                out.iter_mut().for_each(|o| o[i - from] *= g);
            }
        }
        Ok(out)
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

    /// Does the audio of `c` go on without a break in the clip before it and after it?
    fn joined(&self, c: &Clip) -> (bool, bool) {
        let follows = |a: &Clip, b: &Clip| {
            // `a` ends with a whole pass and `b` begins the next one
            let next_pass = || {
                a.trim.looped.is_some()
                    && a.trim.cut == 0
                    && a.last_frame() == a.audio.len()
                    && b.first_frame() == a.trim.skip
            };
            a.id != b.id
                && a.end() == b.start
                && (a.last_frame() == b.first_frame() || next_pass())
                && a.audio == b.audio
        };
        (
            self.clips.iter().any(|o| follows(o, c)),
            self.clips.iter().any(|o| follows(c, o)),
        )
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
            trim: Trim::default(),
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
    /// sent again would otherwise replace one half with the whole). Each keeps the other's audio
    /// hidden. None when the clip is gone or `at` is not inside it.
    pub fn split_clip(&mut self, id: u64, at: i64) -> Option<u64> {
        let (t, c) = self.find_clip(id)?;
        let clip = &self.tracks[t].clips[c];
        let len = clip.len();
        let cut = usize::try_from(at - clip.start)
            .ok()
            .filter(|&k| k > 0 && k < len)?;
        let (head, tail) = (clip.section(0, cut), clip.section(cut, len - cut));
        let second = Clip {
            id: 0,
            name: clip.name.clone(),
            audio: clip.audio.clone(),
            start: clip.start + cut as i64,
            gain_db: clip.gain_db,
            source: None,
            trim: tail,
        };
        let new_id = self.next_id();
        let clips = &mut self.tracks[t].clips;
        clips[c].trim = head;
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
            if clip.is_empty() {
                continue;
            }
            let on = k == last && t.loop_last;
            let g0 = db_to_lin(t.gain_db + clip.gain_db);
            let from = clip.start.max(0).max(start as i64);
            let to = if on { total_i } else { total_i.min(clip.end()) }.min(end as i64);
            if from >= to {
                continue;
            }
            let src = clip.read(
                store,
                (from - clip.start) as usize,
                (to - from) as usize,
                on,
                t.joined(clip),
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
        let src = clip.read(
            store,
            (from - clip.start) as usize,
            (to - from) as usize,
            false,
            t.joined(clip),
        )?;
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

    /// Notes where clip `id` of `mix` came from (it had no source yet) in the mix and in every
    /// recorded state that has the clip with the same audio, trimmed or not. Not where the clip
    /// is split, or not split yet: a part is not the whole. Not a change of the mix: nothing to
    /// undo, and undo or redo does not lose it.
    pub fn link_source(&mut self, mix: &mut Mix, id: u64, source: &str) {
        let Some(now) = mix.clip_mut(id).map(|c| c.clone()) else {
            return;
        };
        // the clips that have this audio: a split adds one
        let sharing = |m: &Mix| -> Vec<u64> {
            let clips = m.tracks.iter().flat_map(|t| &t.clips);
            let mut ids: Vec<u64> = clips
                .filter(|c| c.audio == now.audio)
                .map(|c| c.id)
                .collect();
            ids.sort_unstable();
            ids
        };
        let here = sharing(mix);
        let states = self.undo.iter_mut().chain(&mut self.redo);
        for m in states.chain(&mut self.last).chain([mix]) {
            if sharing(m) == here
                && let Some(c) = m.clip_mut(id)
                && c.source.is_none()
            {
                c.source = Some(source.to_string());
            }
        }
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
