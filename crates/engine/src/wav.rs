//! Writing WAV files. The file is written under a temporary name in the same folder and then
//! renamed over the target, so saving over the original never leaves a half-written file
//! behind (the original is only replaced once the new one is complete).

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::seq::Sequence;
use crate::store::BlockStore;
use crate::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WavFormat {
    /// 16-bit PCM with TPDF dither (as the prototype).
    Pcm16,
    /// 24-bit PCM.
    Pcm24,
    /// 32-bit float (lossless for the engine's own samples).
    Float32,
}

impl WavFormat {
    fn bytes(self) -> usize {
        match self {
            Self::Pcm16 => 2,
            Self::Pcm24 => 3,
            Self::Float32 => 4,
        }
    }
}

/// Small, fast generator for dither noise (xorshift).
struct Noise(u64);

impl Noise {
    fn uniform(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Triangular noise of ±1 LSB at 16 bits.
    fn tpdf16(&mut self) -> f32 {
        (self.uniform() - self.uniform()) / 32768.0
    }
}

/// Writes `seq` as a WAV file at `path`, replacing it if it exists.
pub fn write(store: &BlockStore, seq: &Sequence, path: &Path, format: WavFormat) -> Result<()> {
    let tmp = temp_path(path);
    let res = write_to(store, seq, &tmp, format).and_then(|_| Ok(fs::rename(&tmp, path)?));
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

pub(crate) fn temp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!(".{name}.cutnduck-tmp"))
}

fn write_to(store: &BlockStore, seq: &Sequence, path: &Path, format: WavFormat) -> Result<()> {
    let mut w = WavWriter::create(
        path,
        seq.sample_rate,
        seq.channels as usize,
        seq.len(),
        format,
    )?;
    seq.for_each_chunk(store, 0, seq.len(), |_, ch| w.push(ch))?;
    w.finish()
}

/// Writes a WAV file piece by piece. The length must be known up front (it goes in the
/// header), and exactly that many frames must be pushed.
pub struct WavWriter {
    w: BufWriter<File>,
    format: WavFormat,
    channels: usize,
    left: usize,
    noise: Noise,
    buf: Vec<u8>,
}

impl WavWriter {
    pub fn create(
        path: &Path,
        sample_rate: u32,
        channels: usize,
        frames: usize,
        format: WavFormat,
    ) -> Result<Self> {
        let bps = format.bytes();
        let data_len = frames as u64 * (channels * bps) as u64;
        if data_len + 36 > u32::MAX as u64 {
            return Err(Error::Mismatch(
                "too long for a WAV file (over 4 GB)".into(),
            ));
        }
        let mut w = BufWriter::with_capacity(1 << 20, File::create(path)?);
        let (fmt_tag, bits): (u16, u16) = match format {
            WavFormat::Float32 => (3, 32),
            _ => (1, bps as u16 * 8),
        };
        w.write_all(b"RIFF")?;
        w.write_all(&(36 + data_len as u32).to_le_bytes())?;
        w.write_all(b"WAVEfmt ")?;
        w.write_all(&16u32.to_le_bytes())?;
        w.write_all(&fmt_tag.to_le_bytes())?;
        w.write_all(&(channels as u16).to_le_bytes())?;
        w.write_all(&sample_rate.to_le_bytes())?;
        w.write_all(&(sample_rate * (channels * bps) as u32).to_le_bytes())?;
        w.write_all(&((channels * bps) as u16).to_le_bytes())?;
        w.write_all(&bits.to_le_bytes())?;
        w.write_all(b"data")?;
        w.write_all(&(data_len as u32).to_le_bytes())?;
        Ok(Self {
            w,
            format,
            channels,
            left: frames,
            noise: Noise(0x9E37_79B9_7F4A_7C15),
            buf: Vec::new(),
        })
    }

    /// Adds planar audio (`channels` channels).
    pub fn push<C: AsRef<[f32]>>(&mut self, ch: &[C]) -> Result<()> {
        if ch.len() != self.channels {
            return Err(Error::Mismatch(format!(
                "{} channels, expected {}",
                ch.len(),
                self.channels
            )));
        }
        let n = ch.first().map_or(0, |c| c.as_ref().len());
        if n > self.left {
            return Err(Error::Mismatch(
                "more audio than the WAV header announced".into(),
            ));
        }
        self.left -= n;
        self.buf.clear();
        for i in 0..n {
            for c in ch {
                let v = c.as_ref()[i];
                match self.format {
                    WavFormat::Pcm16 => {
                        let x =
                            ((v + self.noise.tpdf16()).clamp(-1.0, 1.0) * 32767.0).round() as i16;
                        self.buf.extend_from_slice(&x.to_le_bytes());
                    }
                    WavFormat::Pcm24 => {
                        let x = (v.clamp(-1.0, 1.0) as f64 * 8_388_607.0).round() as i32;
                        self.buf.extend_from_slice(&x.to_le_bytes()[..3]);
                    }
                    WavFormat::Float32 => self.buf.extend_from_slice(&v.to_le_bytes()),
                }
            }
        }
        self.w.write_all(&self.buf)?;
        Ok(())
    }

    /// Finishes the file and makes sure it is on disk.
    pub fn finish(self) -> Result<()> {
        if self.left != 0 {
            return Err(Error::Mismatch(format!("{} frames missing", self.left)));
        }
        self.w
            .into_inner()
            .map_err(|e| e.into_error())?
            .sync_all()?;
        Ok(())
    }
}
