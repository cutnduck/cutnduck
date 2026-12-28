//! Streaming processors. They receive the audio in consecutive chunks and keep their state
//! between chunks, so a long range can be processed block by block. The maths matches the
//! HTML prototype exactly.

use crate::db_to_lin;

pub trait Processor {
    /// Processes one chunk in place (`ch[channel][frame]`).
    fn process(&mut self, ch: &mut [Vec<f32>]);
}

/// Constant gain.
pub struct Gain(pub f32);

impl Processor for Gain {
    fn process(&mut self, ch: &mut [Vec<f32>]) {
        for c in ch {
            for v in c.iter_mut() {
                *v *= self.0;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CompressorParams {
    /// Threshold in dBFS.
    pub threshold_db: f64,
    /// Ratio, e.g. 3.0 for 3:1.
    pub ratio: f64,
    /// Soft knee width in dB.
    pub knee_db: f64,
    pub attack_ms: f64,
    pub release_ms: f64,
    pub makeup_db: f64,
}

impl Default for CompressorParams {
    /// The prototype's defaults.
    fn default() -> Self {
        Self {
            threshold_db: -20.0,
            ratio: 3.0,
            knee_db: 6.0,
            attack_ms: 10.0,
            release_ms: 150.0,
            makeup_db: 0.0,
        }
    }
}

/// Feed-forward compressor with a soft knee. The detector is the loudest channel (so the
/// stereo image stays put) and the gain is smoothed in the dB domain.
pub struct Compressor {
    att: f64,
    rel: f64,
    slope: f64,
    knee: f64,
    thr: f64,
    makeup: f64,
    env: f64,
}

impl Compressor {
    pub fn new(p: &CompressorParams, sample_rate: u32) -> Self {
        let sr = sample_rate as f64;
        Self {
            att: (-1.0 / (p.attack_ms.max(0.1) / 1000.0 * sr)).exp(),
            rel: (-1.0 / (p.release_ms.max(1.0) / 1000.0 * sr)).exp(),
            slope: 1.0 / p.ratio.max(1.0) - 1.0,
            knee: p.knee_db.max(0.0),
            thr: p.threshold_db,
            makeup: db_to_lin(p.makeup_db),
            env: 0.0,
        }
    }

    /// Gain reduction in dB for an input level in dB.
    fn curve(&self, x_db: f64) -> f64 {
        let over = x_db - self.thr;
        if 2.0 * over < -self.knee {
            0.0
        } else if self.knee > 0.0 && 2.0 * over.abs() <= self.knee {
            self.slope * (over + self.knee / 2.0).powi(2) / (2.0 * self.knee)
        } else {
            self.slope * over
        }
    }
}

impl Processor for Compressor {
    fn process(&mut self, ch: &mut [Vec<f32>]) {
        let n = ch.first().map_or(0, Vec::len);
        for i in 0..n {
            let x = ch.iter().fold(0f32, |m, c| m.max(c[i].abs())) as f64;
            let x_db = if x > 1e-9 { 20.0 * x.log10() } else { -180.0 };
            let gr = self.curve(x_db);
            let a = if gr < self.env { self.att } else { self.rel };
            self.env = a * self.env + (1.0 - a) * gr;
            let g = (10f64.powf(self.env / 20.0) * self.makeup) as f32;
            for c in ch.iter_mut() {
                c[i] *= g;
            }
        }
    }
}

/// One second-order filter section (RBJ cookbook), transposed direct form II.
#[derive(Clone, Copy, Debug)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
}

impl Biquad {
    fn highpass(freq: f64, q: f64, sample_rate: u32) -> Self {
        let w = 2.0 * std::f64::consts::PI * freq / sample_rate as f64;
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b: [(1.0 + c) / 2.0 / a0, -(1.0 + c) / a0, (1.0 + c) / 2.0 / a0],
            a: [-2.0 * c / a0, (1.0 - alpha) / a0],
        }
    }
}

/// Low-cut (high-pass) filter: a 4th-order Butterworth, 24 dB per octave below `freq`. Takes
/// out rumble, wind, mic handling and DC offset and leaves the voice as it is.
pub struct LowCut {
    sections: [Biquad; 2],
    /// Filter memory: [channel][section][2].
    z: Vec<[[f64; 2]; 2]>,
}

impl LowCut {
    pub fn new(freq: f64, sample_rate: u32) -> Self {
        let freq = freq.clamp(10.0, sample_rate as f64 * 0.45);
        // the two sections of a 4th-order Butterworth
        let q = [0.541_196_100_146_197, 1.306_562_964_876_376_5];
        Self {
            sections: q.map(|q| Biquad::highpass(freq, q, sample_rate)),
            z: Vec::new(),
        }
    }
}

impl Processor for LowCut {
    fn process(&mut self, ch: &mut [Vec<f32>]) {
        if self.z.len() < ch.len() {
            self.z.resize(ch.len(), [[0.0; 2]; 2]);
        }
        for (c, z) in ch.iter_mut().zip(&mut self.z) {
            for v in c.iter_mut() {
                let mut x = *v as f64;
                for (s, z) in self.sections.iter().zip(z.iter_mut()) {
                    let y = s.b[0] * x + z[0];
                    z[0] = s.b[1] * x - s.a[0] * y + z[1];
                    z[1] = s.b[2] * x - s.a[1] * y;
                    x = y;
                }
                *v = x as f32;
            }
        }
    }
}
