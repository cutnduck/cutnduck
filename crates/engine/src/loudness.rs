//! Loudness measurement (ITU-R BS.1770-4 / EBU R128) using the `ebur128` crate, a port of
//! the libebur128 reference library.

use ebur128::{EbuR128, Mode};
use serde::Serialize;

use crate::seq::Sequence;
use crate::store::BlockStore;
use crate::{Error, Result, lin_to_db};

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Report {
    /// Integrated loudness in LUFS (-inf for silence).
    pub integrated: f64,
    /// Loudness range in LU.
    pub range: f64,
    /// Highest short-term (3 s) loudness in LUFS.
    pub max_short_term: f64,
    /// Highest momentary (0.4 s) loudness in LUFS.
    pub max_momentary: f64,
    /// True peak in dBTP.
    pub true_peak_db: f64,
    /// Sample peak in dBFS.
    pub sample_peak_db: f64,
}

/// Measures audio fed to it piece by piece.
pub struct Meter {
    m: EbuR128,
    channels: u32,
    step: usize,
    pending: usize,
    max_s: f64,
    max_m: f64,
}

fn err(e: ebur128::Error) -> Error {
    Error::Loudness(format!("{e:?}"))
}

impl Meter {
    pub fn new(channels: u32, sample_rate: u32) -> Result<Self> {
        let m = EbuR128::new(
            channels,
            sample_rate,
            Mode::I | Mode::LRA | Mode::TRUE_PEAK | Mode::SAMPLE_PEAK,
        )
        .map_err(err)?;
        Ok(Self {
            m,
            channels,
            step: (sample_rate / 10) as usize,
            pending: 0,
            max_s: f64::NEG_INFINITY,
            max_m: f64::NEG_INFINITY,
        })
    }

    /// Adds planar audio. The momentary and short-term maxima are sampled every 100 ms.
    pub fn push(&mut self, ch: &[&[f32]]) -> Result<()> {
        let n = ch.first().map_or(0, |c| c.len());
        let mut done = 0;
        while done < n {
            let take = (self.step - self.pending).min(n - done);
            let part: Vec<&[f32]> = ch.iter().map(|c| &c[done..done + take]).collect();
            self.m.add_frames_planar_f32(&part).map_err(err)?;
            done += take;
            self.pending += take;
            if self.pending == self.step {
                self.pending = 0;
                self.max_m = self.max_m.max(self.m.loudness_momentary().map_err(err)?);
                self.max_s = self.max_s.max(self.m.loudness_shortterm().map_err(err)?);
            }
        }
        Ok(())
    }

    pub fn report(&self) -> Result<Report> {
        let peak = |f: &dyn Fn(u32) -> std::result::Result<f64, ebur128::Error>| -> Result<f64> {
            let mut p: f64 = 0.0;
            for c in 0..self.channels {
                p = p.max(f(c).map_err(err)?);
            }
            Ok(lin_to_db(p))
        };
        Ok(Report {
            integrated: self.m.loudness_global().map_err(err)?,
            range: self.m.loudness_range().map_err(err)?,
            max_short_term: self.max_s,
            max_momentary: self.max_m,
            true_peak_db: peak(&|c| self.m.true_peak(c))?,
            sample_peak_db: peak(&|c| self.m.sample_peak(c))?,
        })
    }
}

/// Below this sample peak the audio is measured again, raised to full scale (see [`measure`]).
const QUIET_PEAK_DB: f64 = -20.0;

/// Measures frames `start..end`.
///
/// Very quiet recordings (e.g. 32-bit float from field recorders, peaks around -50 dBFS) are
/// measured a second time raised to full scale, and the gain is taken off again. Loudness
/// does not depend on the level, except that BS.1770 ignores everything below -70 LUFS: on
/// such a recording that hides most of the speech, so the integrated loudness came out from
/// the loudest scraps alone, and normalizing to it fell about 10 dB short.
pub fn measure(store: &BlockStore, seq: &Sequence, start: usize, end: usize) -> Result<Report> {
    let mut m = Meter::new(seq.channels as u32, seq.sample_rate)?;
    seq.for_each_chunk(store, start, end, |_, ch| m.push(ch))?;
    let r = m.report()?;
    if !(r.sample_peak_db.is_finite() && r.sample_peak_db < QUIET_PEAK_DB) {
        return Ok(r);
    }
    let gain_db = -r.sample_peak_db;
    let g = crate::db_to_lin(gain_db) as f32;
    let mut m = Meter::new(seq.channels as u32, seq.sample_rate)?;
    seq.for_each_chunk(store, start, end, |_, ch| {
        let raised: Vec<Vec<f32>> = ch
            .iter()
            .map(|c| c.iter().map(|x| x * g).collect())
            .collect();
        let refs: Vec<&[f32]> = raised.iter().map(Vec::as_slice).collect();
        m.push(&refs)
    })?;
    let up = m.report()?;
    Ok(Report {
        integrated: up.integrated - gain_db,
        range: up.range,
        max_short_term: up.max_short_term - gain_db,
        max_momentary: up.max_momentary - gain_db,
        ..r
    })
}
