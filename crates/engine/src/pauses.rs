//! Finding pauses in speech: for shortening long ones and trimming silence at the ends.
//!
//! The level is measured in 10 ms windows (the louder channel). What counts as silence is
//! worked out from the recording itself, so it suits a quiet studio take and a noisy street
//! recording alike: 30 dB below the speech, but at least 10 dB above the room noise.

use crate::Result;
use crate::seq::Sequence;
use crate::store::BlockStore;

const WINDOW_SECS: f64 = 0.010;
/// Sounds shorter than this inside a pause (a click, a lip smack) do not end it.
const BLIP_SECS: f64 = 0.040;
/// Silence kept before the first word and after the last when trimming the ends.
pub const KEEP_BEFORE_SECS: f64 = 0.10;
pub const KEEP_AFTER_SECS: f64 = 0.25;

/// The recording split into 10 ms windows, each marked silent or not.
pub struct Silence {
    /// Frames per window.
    win: usize,
    len: usize,
    silent: Vec<bool>,
}

impl Silence {
    pub fn analyse(store: &BlockStore, seq: &Sequence) -> Result<Self> {
        let win = ((seq.sample_rate as f64 * WINDOW_SECS).round() as usize).max(1);
        let len = seq.len();
        let mut levels: Vec<f64> = Vec::with_capacity(len / win + 1);
        let chans = seq.channels as usize;
        let mut acc = vec![0f64; chans];
        let mut filled = 0;
        let flush = |acc: &mut Vec<f64>, filled: usize, levels: &mut Vec<f64>| {
            let ms = acc.iter().fold(0f64, |m, v| m.max(*v)) / filled.max(1) as f64;
            levels.push(10.0 * ms.max(1e-12).log10());
            acc.iter_mut().for_each(|v| *v = 0.0);
        };
        seq.for_each_chunk(store, 0, len, |_, ch| {
            let n = ch.first().map_or(0, |c| c.len());
            for i in 0..n {
                for (a, c) in acc.iter_mut().zip(ch) {
                    let v = c[i] as f64;
                    *a += v * v;
                }
                filled += 1;
                if filled == win {
                    flush(&mut acc, filled, &mut levels);
                    filled = 0;
                }
            }
            Ok(())
        })?;
        if filled > 0 {
            flush(&mut acc, filled, &mut levels);
        }
        let threshold = threshold(&levels);
        let mut silent: Vec<bool> = levels.iter().map(|&l| l < threshold).collect();
        // a short sound between two silences is not speech
        let blip = (BLIP_SECS / WINDOW_SECS).round() as usize;
        let mut i = 0;
        while i < silent.len() {
            if silent[i] {
                i += 1;
                continue;
            }
            let s = i;
            while i < silent.len() && !silent[i] {
                i += 1;
            }
            if s > 0 && i < silent.len() && i - s < blip {
                silent[s..i].iter_mut().for_each(|v| *v = true);
            }
        }
        Ok(Self { win, len, silent })
    }

    /// Silent stretches inside `start..end` (in frames), each at least `min` frames long.
    pub fn runs(&self, start: usize, end: usize, min: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut i = start.div_ceil(self.win);
        let last = end / self.win;
        while i < last {
            if !self.silent[i] {
                i += 1;
                continue;
            }
            let s = i;
            while i < last && self.silent[i] {
                i += 1;
            }
            let (a, b) = (s * self.win, (i * self.win).min(self.len));
            if b - a >= min {
                out.push((a, b));
            }
        }
        out
    }

    /// Where the first sound starts and the last ends, `None` if all of it is silent.
    pub fn sound(&self) -> Option<(usize, usize)> {
        let first = self.silent.iter().position(|s| !s)?;
        let last = self.silent.iter().rposition(|s| !s)?;
        Some((first * self.win, ((last + 1) * self.win).min(self.len)))
    }
}

/// The level below which a window is silent: 30 dB under the speech (the 95th percentile),
/// at least 10 dB over the room noise (the 10th), and never closer than 12 dB to the speech.
fn threshold(levels: &[f64]) -> f64 {
    if levels.is_empty() {
        return f64::NEG_INFINITY;
    }
    let mut v: Vec<f64> = levels.to_vec();
    v.sort_by(f64::total_cmp);
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    let (speech, noise) = (at(0.95), at(0.10));
    (speech - 30.0).max(noise + 10.0).min(speech - 12.0)
}

/// The parts to cut so that no pause inside `start..end` is longer than `max` frames: the
/// middle of each longer pause, so the ends of words and the breath before the next stay.
/// Silence before the first sound and after the last is left to [`trim_ends`].
pub fn shorten(sil: &Silence, start: usize, end: usize, max: usize) -> Vec<(usize, usize)> {
    let Some((first, last)) = sil.sound() else {
        return Vec::new();
    };
    sil.runs(start.max(first), end.min(last), max + 1)
        .into_iter()
        .map(|(a, b)| {
            let keep_left = max / 2;
            (a + keep_left, b - (max - keep_left))
        })
        .filter(|(a, b)| b > a)
        .collect()
}

/// The parts to cut so the recording starts [`KEEP_BEFORE_SECS`] before its first sound and
/// ends [`KEEP_AFTER_SECS`] after its last. Nothing if it is all silent.
pub fn trim_ends(sil: &Silence, sample_rate: u32) -> Vec<(usize, usize)> {
    let Some((first, last)) = sil.sound() else {
        return Vec::new();
    };
    let before = (KEEP_BEFORE_SECS * sample_rate as f64) as usize;
    let after = (KEEP_AFTER_SECS * sample_rate as f64) as usize;
    let mut out = Vec::new();
    if first > before {
        out.push((0, first - before));
    }
    if last + after < sil.len {
        out.push((last + after, sil.len));
    }
    out
}
