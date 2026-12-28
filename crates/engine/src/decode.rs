//! Reading audio files (WAV, MP3, FLAC, OGG, AAC/M4A, AIFF, …) with Symphonia and storing
//! them as blocks at the session's sample rate.

use std::fs::File;
use std::path::Path;

use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Resampler};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;

use crate::seq::{BlockWriter, Sequence};
use crate::store::BlockStore;
use crate::{Error, Result};

/// The most channels kept from a source: mono stays mono, anything wider becomes its first
/// two channels.
pub const MAX_CHANNELS: usize = 2;

/// Decoded audio held in memory.
pub struct Decoded {
    pub sample_rate: u32,
    pub ch: Vec<Vec<f32>>,
}

/// Decodes a whole file into memory (for previews: storing a file goes through [`import`],
/// which never holds all of it).
pub fn decode_file(path: &Path) -> Result<Decoded> {
    let mut out: Vec<Vec<f32>> = Vec::new();
    let sample_rate = decode_stream(path, &mut |frames_hint, _, ch| {
        if out.is_empty() {
            // the length is usually known: one allocation instead of growing by doubling
            out = vec![Vec::with_capacity(frames_hint.unwrap_or(0)); ch.len()];
        }
        for (o, c) in out.iter_mut().zip(ch) {
            o.extend_from_slice(c);
        }
        Ok(())
    })?;
    Ok(Decoded {
        sample_rate,
        ch: out,
    })
}

/// Gets each decoded packet: (frames in the file if known, sample rate, audio).
type PacketFn<'a> = dyn FnMut(Option<usize>, u32, &[Vec<f32>]) -> Result<()> + 'a;

/// Decodes `path` packet by packet: `each` gets the frame count if the file states it, the
/// sample rate, and each packet's audio, always with the same channels (at most [`MAX_CHANNELS`]; a file that
/// switches between mono and stereo partway repeats its first channel). Returns the sample
/// rate.
fn decode_stream(path: &Path, each: &mut PacketFn) -> Result<u32> {
    let bad = |msg: String| Error::Decode {
        path: path.to_path_buf(),
        msg,
    };
    let sym = |e: SymError| bad(e.to_string());

    let mss = MediaSourceStream::new(
        Box::new(File::open(path)?),
        MediaSourceStreamOptions::default(),
    );
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut reader = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(sym)?;
    let track = reader
        .first_track_known_codec(TrackType::Audio)
        .ok_or_else(|| bad("no audio track".into()))?;
    let track_id = track.id;
    let frames_hint = track.num_frames.and_then(|n| usize::try_from(n).ok());
    let Some(CodecParameters::Audio(params)) = track.codec_params.clone() else {
        return Err(bad("no audio track".into()));
    };
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(sym)?;

    let mut sample_rate = params.sample_rate.unwrap_or(0);
    let mut channels = 0;
    let mut tmp: Vec<Vec<f32>> = Vec::new();
    let mut out: Vec<Vec<f32>> = Vec::new();
    loop {
        let packet = match reader.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(sym(e)),
        };
        if packet.track_id != track_id {
            continue;
        }
        let buf = match decoder.decode(&packet) {
            Ok(b) => b,
            Err(SymError::DecodeError(_)) => continue, // a damaged frame: skip it, keep going
            Err(e) => return Err(sym(e)),
        };
        if sample_rate == 0 {
            sample_rate = buf.spec().rate();
        }
        buf.copy_to_vecs_planar::<f32>(&mut tmp);
        if tmp.is_empty() || tmp[0].is_empty() {
            continue;
        }
        if channels == 0 {
            channels = tmp.len().min(MAX_CHANNELS);
            out = vec![Vec::new(); channels];
        }
        for (i, o) in out.iter_mut().enumerate() {
            o.clear();
            if let Some(t) = tmp.get(i).or(tmp.first()) {
                o.extend_from_slice(t);
            }
        }
        each(frames_hint, sample_rate, &out)?;
    }
    if channels == 0 || sample_rate == 0 {
        return Err(bad("the file contains no audio".into()));
    }
    Ok(sample_rate)
}

/// Converts a stream of planar audio to another sample rate, a piece at a time, so a long
/// recording never has to be in memory whole. The result has exactly the length the rate
/// change gives (the resampler's delay is removed and its tail flushed out).
pub struct StreamResampler {
    r: Option<Fft<f32>>,
    from: u32,
    to: u32,
    channels: usize,
    pending: Vec<Vec<f32>>,
    /// Output frames still to drop at the start (the resampler's delay).
    skip: usize,
    frames_in: u64,
    frames_out: u64,
}

/// Input frames the resampler takes per step.
const RESAMPLE_STEP: usize = 1024;

impl StreamResampler {
    pub fn new(from: u32, to: u32, channels: usize) -> Result<Self> {
        let r = if from == to {
            None
        } else {
            Some(
                Fft::<f32>::new(
                    from as usize,
                    to as usize,
                    RESAMPLE_STEP,
                    channels,
                    FixedSync::Input,
                )
                .map_err(|e| Error::Resample(e.to_string()))?,
            )
        };
        let skip = r.as_ref().map_or(0, |r| r.output_delay());
        Ok(Self {
            r,
            from,
            to,
            channels,
            pending: vec![Vec::new(); channels],
            skip,
            frames_in: 0,
            frames_out: 0,
        })
    }

    /// Adds audio; converted audio goes to `out` as it is ready.
    pub fn push(
        &mut self,
        ch: &[Vec<f32>],
        out: &mut dyn FnMut(&[Vec<f32>]) -> Result<()>,
    ) -> Result<()> {
        let n = ch.first().map_or(0, Vec::len);
        self.frames_in += n as u64;
        if self.r.is_none() {
            self.frames_out += n as u64;
            return out(ch);
        }
        for (p, c) in self.pending.iter_mut().zip(ch) {
            p.extend_from_slice(c);
        }
        while self.pending[0].len() >= RESAMPLE_STEP {
            let step: Vec<Vec<f32>> = self
                .pending
                .iter_mut()
                .map(|p| p.drain(..RESAMPLE_STEP).collect())
                .collect();
            self.step(&step, out)?;
        }
        Ok(())
    }

    /// Flushes the rest: the output then has the length the rate change gives.
    pub fn finish(mut self, out: &mut dyn FnMut(&[Vec<f32>]) -> Result<()>) -> Result<()> {
        if self.r.is_none() {
            return Ok(());
        }
        let want = (self.frames_in as f64 * self.to as f64 / self.from as f64).round() as u64;
        // silence after the end pushes the resampler's last frames out
        while self.frames_out < want {
            let mut step = std::mem::take(&mut self.pending);
            for c in &mut step {
                c.resize(RESAMPLE_STEP, 0.0);
            }
            self.pending = vec![Vec::new(); self.channels];
            let before = self.frames_out;
            self.step_limited(&step, want, out)?;
            if self.frames_out == before && self.skip == 0 {
                break; // never expected: the resampler gave nothing
            }
        }
        Ok(())
    }

    fn step(
        &mut self,
        input: &[Vec<f32>],
        out: &mut dyn FnMut(&[Vec<f32>]) -> Result<()>,
    ) -> Result<()> {
        self.step_limited(input, u64::MAX, out)
    }

    fn step_limited(
        &mut self,
        input: &[Vec<f32>],
        limit: u64,
        out: &mut dyn FnMut(&[Vec<f32>]) -> Result<()>,
    ) -> Result<()> {
        let err = |e: &dyn std::fmt::Display| Error::Resample(e.to_string());
        let r = self.r.as_mut().expect("only called when resampling");
        let adapter =
            SequentialSliceOfVecs::new(input, self.channels, RESAMPLE_STEP).map_err(|e| err(&e))?;
        let data = r.process(&adapter, None).map_err(|e| err(&e))?.take_data();
        let n = self.channels;
        let frames = data.len() / n;
        let drop = self.skip.min(frames);
        self.skip -= drop;
        let keep = ((frames - drop) as u64).min(limit.saturating_sub(self.frames_out)) as usize;
        if keep == 0 {
            return Ok(());
        }
        let planar: Vec<Vec<f32>> = (0..n)
            .map(|c| {
                data[drop * n..(drop + keep) * n]
                    .iter()
                    .skip(c)
                    .step_by(n)
                    .copied()
                    .collect()
            })
            .collect();
        self.frames_out += keep as u64;
        out(&planar)
    }
}

/// Reads a file and stores it as blocks, converted to `sample_rate` (or at its own rate),
/// a piece at a time. The original file is only read.
pub fn import(store: &BlockStore, path: &Path, sample_rate: Option<u32>) -> Result<Sequence> {
    let mut state: Option<(BlockWriter, StreamResampler, u32)> = None;
    decode_stream(path, &mut |_, from, ch| {
        if state.is_none() {
            let to = sample_rate.unwrap_or(from);
            state = Some((
                BlockWriter::new(store, ch.len()),
                StreamResampler::new(from, to, ch.len())?,
                to,
            ));
        }
        let (w, r, _) = state.as_mut().expect("set above");
        r.push(ch, &mut |c| w.push(c))
    })?;
    let (mut w, r, sr) = state.expect("decode_stream fails without audio");
    let channels = r.channels as u16;
    r.finish(&mut |c| w.push(c))?;
    Ok(Sequence {
        sample_rate: sr,
        channels,
        pieces: w.finish()?,
    })
}

/// Converts a stored recording to another sample rate, a piece at a time.
pub fn convert_rate(store: &BlockStore, seq: &Sequence, to: u32) -> Result<Sequence> {
    if seq.sample_rate == to {
        return Ok(seq.clone());
    }
    let channels = seq.channels as usize;
    let mut w = BlockWriter::new(store, channels);
    let mut r = StreamResampler::new(seq.sample_rate, to, channels)?;
    let len = seq.len();
    let mut pos = 0;
    while pos < len {
        let end = (pos + crate::store::BLOCK_FRAMES).min(len);
        r.push(&seq.read(store, pos, end)?, &mut |c| w.push(c))?;
        pos = end;
    }
    r.finish(&mut |c| w.push(c))?;
    Ok(Sequence {
        sample_rate: to,
        channels: seq.channels,
        pieces: w.finish()?,
    })
}

/// Converts planar audio to another sample rate (all in memory; see [`StreamResampler`] for
/// long recordings).
pub fn resample(ch: &[Vec<f32>], from: u32, to: u32) -> Result<Vec<Vec<f32>>> {
    if from == to || ch.is_empty() {
        return Ok(ch.to_vec());
    }
    let want = (ch[0].len() as f64 * to as f64 / from as f64).round() as usize;
    let mut out: Vec<Vec<f32>> = vec![Vec::with_capacity(want); ch.len()];
    let mut collect = |c: &[Vec<f32>]| {
        for (o, c) in out.iter_mut().zip(c) {
            o.extend_from_slice(c);
        }
        Ok(())
    };
    let mut r = StreamResampler::new(from, to, ch.len())?;
    r.push(ch, &mut collect)?;
    r.finish(&mut collect)?;
    Ok(out)
}

/// Reads a file and stores it as blocks at `sample_rate`. The original file is only read.
pub fn import_file(store: &BlockStore, path: &Path, sample_rate: u32) -> Result<Sequence> {
    import(store, path, Some(sample_rate))
}

/// Stores decoded audio as blocks, converted to `sample_rate` (or kept at its own rate).
pub fn store_decoded(store: &BlockStore, d: Decoded, sample_rate: Option<u32>) -> Result<Sequence> {
    let sr = sample_rate.unwrap_or(d.sample_rate);
    let ch = resample(&d.ch, d.sample_rate, sr)?;
    let mut w = BlockWriter::new(store, ch.len());
    w.push(&ch)?;
    Ok(Sequence {
        sample_rate: sr,
        channels: ch.len() as u16,
        pieces: w.finish()?,
    })
}
