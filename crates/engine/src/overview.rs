//! Waveform overview for drawing: for every bucket of [`BUCKET`] frames, the lowest and
//! highest sample and the mean square, over all channels together (the editor draws the
//! channels joined: peaks as the light outer layer, RMS as the solid inner one).

use serde::Serialize;

use crate::Result;
use crate::seq::Sequence;
use crate::store::BlockStore;

/// Frames per bucket (the prototype's `BLK`).
pub const BUCKET: usize = 256;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Overview {
    pub min: Vec<f32>,
    pub max: Vec<f32>,
    /// Mean of the squared samples (RMS = sqrt).
    pub mean_sq: Vec<f32>,
}

/// Summary of one column of pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Column {
    pub min: f32,
    pub max: f32,
    pub rms: f32,
}

impl Overview {
    /// Builds the overview of a whole sequence.
    pub fn build(store: &BlockStore, seq: &Sequence) -> Result<Self> {
        let mut b = OverviewBuilder::new(seq.channels as usize);
        seq.for_each_chunk(store, 0, seq.len(), |_, ch| {
            b.push(ch);
            Ok(())
        })?;
        Ok(b.finish())
    }

    pub fn len(&self) -> usize {
        self.min.len()
    }

    pub fn is_empty(&self) -> bool {
        self.min.is_empty()
    }

    /// Summarizes frames `start..end` (rounded out to whole buckets), e.g. one pixel column
    /// of a zoomed-out view. `None` outside the audio.
    pub fn column(&self, start: usize, end: usize) -> Option<Column> {
        let a = start / BUCKET;
        let b = end.div_ceil(BUCKET).max(a + 1).min(self.len());
        if a >= b {
            return None;
        }
        let (mut lo, mut hi, mut s2) = (0f32, 0f32, 0f64);
        for k in a..b {
            lo = lo.min(self.min[k]);
            hi = hi.max(self.max[k]);
            s2 += self.mean_sq[k] as f64;
        }
        Some(Column {
            min: lo,
            max: hi,
            rms: (s2 / (b - a) as f64).sqrt() as f32,
        })
    }

    /// One [`Column`] per pixel for a view starting at frame `first` with `frames_per_px`
    /// frames per pixel. Pixels outside the audio are `None`.
    pub fn columns(&self, first: f64, frames_per_px: f64, width: usize) -> Vec<Option<Column>> {
        (0..width)
            .map(|px| {
                let a = first + px as f64 * frames_per_px;
                let b = a + frames_per_px;
                if b <= 0.0 {
                    return None;
                }
                self.column(a.max(0.0) as usize, b.ceil() as usize)
            })
            .collect()
    }
}

/// Builds an [`Overview`] from audio fed to it in consecutive pieces of any size.
pub struct OverviewBuilder {
    channels: usize,
    frames: usize,
    o: Overview,
    sums: Vec<f64>,
}

impl OverviewBuilder {
    pub fn new(channels: usize) -> Self {
        Self {
            channels: channels.max(1),
            frames: 0,
            o: Overview::default(),
            sums: Vec::new(),
        }
    }

    pub fn push<C: AsRef<[f32]>>(&mut self, ch: &[C]) {
        let n = ch.first().map_or(0, |c| c.as_ref().len());
        let buckets = (self.frames + n).div_ceil(BUCKET);
        self.o.min.resize(buckets, 0.0);
        self.o.max.resize(buckets, 0.0);
        self.sums.resize(buckets, 0.0);
        for c in ch {
            for (i, &v) in c.as_ref().iter().enumerate() {
                let b = (self.frames + i) / BUCKET;
                self.o.min[b] = self.o.min[b].min(v);
                self.o.max[b] = self.o.max[b].max(v);
                self.sums[b] += (v * v) as f64;
            }
        }
        self.frames += n;
    }

    pub fn finish(mut self) -> Overview {
        let n = self.frames;
        self.o.mean_sq = self
            .sums
            .iter()
            .enumerate()
            .map(|(b, s)| (s / (BUCKET.min(n - b * BUCKET) * self.channels) as f64) as f32)
            .collect();
        self.o
    }
}
