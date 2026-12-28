//! Editing operations. Each one returns a new [`Sequence`]; the input stays valid, so the
//! caller can keep it for undo.

use crate::dsp::{Gain, Processor};
use crate::loudness;
use crate::seq::{BlockWriter, Piece, Sequence};
use crate::store::{BLOCK_FRAMES, BlockStore};
use crate::{Error, Result, db_to_lin};

/// Crossfade length used by [`cut`], in seconds.
pub const CUT_CROSSFADE_SECS: f64 = 0.005;

/// Where positions end up after a cut (same rule as the prototype): positions before the
/// cut stay, positions inside it move to the join, positions after it move back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CutMap {
    pub start: usize,
    pub end: usize,
    pub crossfade: usize,
}

impl CutMap {
    /// The crossfade [`cut`] will use for `start..end` in a sequence of `len` frames.
    pub fn new(sample_rate: u32, len: usize, start: usize, end: usize) -> Self {
        let crossfade = ((sample_rate as f64 * CUT_CROSSFADE_SECS).round() as usize)
            .min(start)
            .min(len.saturating_sub(end));
        Self {
            start,
            end,
            crossfade,
        }
    }

    pub fn map(&self, p: usize) -> usize {
        if p < self.start {
            p
        } else if p < self.end {
            self.start - self.crossfade
        } else {
            p - (self.end - self.start) - self.crossfade
        }
    }
}

/// Removes frames `start..end`. The audio either side of the cut is joined with a 5 ms
/// equal-power crossfade so the cut does not click. Only the crossfade is written as a new
/// (tiny) block; everything else keeps pointing at the existing blocks.
///
/// Result length: `len - (end - start) - crossfade`, where the crossfade is shortened if
/// there is not enough audio before `start` or after `end` (same as the prototype).
pub fn cut(store: &BlockStore, seq: &Sequence, start: usize, end: usize) -> Result<Sequence> {
    let n = seq.len();
    if start > end || end > n {
        return Err(Error::Range { start, end, len: n });
    }
    if start == end {
        return Ok(seq.clone());
    }
    let xf = CutMap::new(seq.sample_rate, n, start, end).crossfade;
    let mut insert = Vec::new();
    if xf > 0 {
        let a = seq.read(store, start - xf, start)?;
        let b = seq.read(store, end, end + xf)?;
        let mixed: Vec<Vec<f32>> = a
            .iter()
            .zip(&b)
            .map(|(a, b)| {
                (0..xf)
                    .map(|i| {
                        let t = (i as f64 + 0.5) / xf as f64 * std::f64::consts::FRAC_PI_2;
                        (a[i] as f64 * t.cos() + b[i] as f64 * t.sin()) as f32
                    })
                    .collect()
            })
            .collect();
        let mut w = BlockWriter::new(store, mixed.len());
        w.push(&mixed)?;
        insert = w.finish()?;
    }
    seq.splice(start - xf, end + xf, insert)
}

/// Runs `proc` over frames `start..end`, chunk by chunk, and stores the result as new blocks.
/// Audio outside the range keeps its existing blocks.
pub fn process_range(
    store: &BlockStore,
    seq: &Sequence,
    start: usize,
    end: usize,
    proc: &mut dyn Processor,
) -> Result<Sequence> {
    let mut w = BlockWriter::new(store, seq.channels as usize);
    let mut pos = start;
    while pos < end {
        let to = (pos + BLOCK_FRAMES).min(end);
        let mut chunk = seq.read(store, pos, to)?;
        proc.process(&mut chunk);
        w.push(&chunk)?;
        pos = to;
    }
    seq.splice(start, end, w.finish()?)
}

/// Highest absolute sample value in `start..end`.
pub fn peak(store: &BlockStore, seq: &Sequence, start: usize, end: usize) -> Result<f32> {
    let mut m = 0f32;
    seq.for_each_chunk(store, start, end, |_, ch| {
        for c in ch {
            for v in c.iter() {
                m = m.max(v.abs());
            }
        }
        Ok(())
    })?;
    Ok(m)
}

/// Scales `start..end` so its peak reaches `target_db` dBFS. Silence is left unchanged.
pub fn normalize_peak(
    store: &BlockStore,
    seq: &Sequence,
    start: usize,
    end: usize,
    target_db: f64,
) -> Result<Sequence> {
    let p = peak(store, seq, start, end)?;
    if p < 1e-9 {
        return Ok(seq.clone());
    }
    let g = db_to_lin(target_db) / p as f64;
    process_range(store, seq, start, end, &mut Gain(g as f32))
}

/// Scales `start..end` so its integrated loudness (EBU R128) reaches `target_lufs`.
/// Returns the new sequence and the measured loudness before the change; audio too quiet
/// to measure is left unchanged.
pub fn normalize_loudness(
    store: &BlockStore,
    seq: &Sequence,
    start: usize,
    end: usize,
    target_lufs: f64,
) -> Result<(Sequence, loudness::Report)> {
    let before = loudness::measure(store, seq, start, end)?;
    if !before.integrated.is_finite() {
        return Ok((seq.clone(), before));
    }
    let g = db_to_lin(target_lufs - before.integrated);
    Ok((
        process_range(store, seq, start, end, &mut Gain(g as f32))?,
        before,
    ))
}

/// What loudness normalization would do, so the user can be warned before applying it.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct LoudnessPlan {
    /// Gain to apply in dB (`target - measured`).
    pub gain_db: f64,
    /// True peak after the change, in dBTP.
    pub true_peak_after_db: f64,
    /// The true peak would go over the limit (the prototype asks before applying; a
    /// compressor first is the usual fix).
    pub exceeds_limit: bool,
}

/// Plans loudness normalization from a measurement. `None` if the audio is too quiet or too
/// short to measure (needs at least 0.4 s above -70 LUFS).
pub fn plan_loudness(
    before: &loudness::Report,
    target_lufs: f64,
    true_peak_limit_db: f64,
) -> Option<LoudnessPlan> {
    if !before.integrated.is_finite() {
        return None;
    }
    let gain_db = target_lufs - before.integrated;
    let true_peak_after_db = before.true_peak_db + gain_db;
    Some(LoudnessPlan {
        gain_db,
        true_peak_after_db,
        exceeds_limit: true_peak_after_db > true_peak_limit_db,
    })
}

/// Applies a gain in dB to `start..end`.
pub fn gain(
    store: &BlockStore,
    seq: &Sequence,
    start: usize,
    end: usize,
    gain_db: f64,
) -> Result<Sequence> {
    process_range(store, seq, start, end, &mut Gain(db_to_lin(gain_db) as f32))
}

/// Fade length at each join made by [`replace`], in seconds.
pub const JOIN_FADE_SECS: f64 = 0.003;

/// Frames `a..b` of `seq` with a fade over them (in from silence when `rising`, otherwise out
/// to silence), stored as a new block.
fn faded(
    store: &BlockStore,
    seq: &Sequence,
    a: usize,
    b: usize,
    rising: bool,
) -> Result<Vec<Piece>> {
    if a == b {
        return Ok(Vec::new());
    }
    let n = b - a;
    let mut ch = seq.read(store, a, b)?;
    for c in &mut ch {
        for (i, v) in c.iter_mut().enumerate() {
            let t = (i as f64 + 0.5) / n as f64;
            let t = if rising { t } else { 1.0 - t };
            *v = (*v as f64 * (t * std::f64::consts::FRAC_PI_2).sin().powi(2)) as f32;
        }
    }
    let mut w = BlockWriter::new(store, ch.len());
    w.push(&ch)?;
    w.finish()
}

/// Replaces frames `start..end` of `seq` with `insert` (`start == end` inserts). Unlike
/// [`cut`], nothing overlaps: the result is exactly `len - (end - start) + insert.len()`
/// frames long and everything after the join keeps its timing. Each join gets a 3 ms fade out
/// and in, so it does not click. `insert` must have the same rate and channels (see
/// [`conform`]).
pub fn replace(
    store: &BlockStore,
    seq: &Sequence,
    start: usize,
    end: usize,
    insert: &Sequence,
) -> Result<Sequence> {
    let n = seq.len();
    if start > end || end > n {
        return Err(Error::Range { start, end, len: n });
    }
    if insert.sample_rate != seq.sample_rate || insert.channels != seq.channels {
        return Err(Error::Mismatch(format!(
            "{} Hz, {} channels inserted into {} Hz, {} channels",
            insert.sample_rate, insert.channels, seq.sample_rate, seq.channels
        )));
    }
    let xf = (seq.sample_rate as f64 * JOIN_FADE_SECS).round() as usize;
    let m = insert.len();
    // a fade only where two pieces meet: the clip's own start and end stay as they are
    let (jl, jr) = if m > 0 {
        (start > 0, end < n)
    } else {
        let both = start > 0 && end < n;
        (both, both)
    };
    let fl = if jl { xf.min(start) } else { 0 };
    let fr = if jr { xf.min(n - end) } else { 0 };
    let mut fi = if jl && m > 0 { xf } else { 0 };
    let mut fo = if jr && m > 0 { xf } else { 0 };
    if fi + fo > m {
        fi = fi.min(m / 2);
        fo = fo.min(m - fi);
    }
    let mut pieces = seq.slice(0, start - fl)?;
    pieces.extend(faded(store, seq, start - fl, start, false)?);
    pieces.extend(faded(store, insert, 0, fi, true)?);
    pieces.extend(insert.slice(fi, m - fo)?);
    pieces.extend(faded(store, insert, m - fo, m, false)?);
    pieces.extend(faded(store, seq, end, end + fr, true)?);
    pieces.extend(seq.slice(end + fr, n)?);
    seq.splice(0, n, pieces)
}

/// `seq` converted to `sample_rate` and `channels`, for putting into another clip: mono is
/// copied to every channel, more channels are averaged down to mono, otherwise channels are
/// taken in order (the first repeated if there are too few).
pub fn conform(
    store: &BlockStore,
    seq: &Sequence,
    sample_rate: u32,
    channels: u16,
) -> Result<Sequence> {
    let mut s = seq.clone();
    if s.channels != channels {
        let (from, to) = (s.channels as usize, channels as usize);
        let mut w = BlockWriter::new(store, to);
        s.for_each_chunk(store, 0, s.len(), |_, ch| {
            let n = ch.first().map_or(0, |c| c.len());
            let out: Vec<Vec<f32>> = if to == 1 {
                vec![
                    (0..n)
                        .map(|i| ch.iter().map(|c| c[i]).sum::<f32>() / from as f32)
                        .collect(),
                ]
            } else if from == 1 {
                vec![ch[0].to_vec(); to]
            } else {
                (0..to)
                    .map(|k| ch.get(k).unwrap_or(&ch[0]).to_vec())
                    .collect()
            };
            w.push(&out)
        })?;
        s = Sequence {
            sample_rate: s.sample_rate,
            channels,
            pieces: w.finish()?,
        };
    }
    crate::decode::convert_rate(store, &s, sample_rate)
}
