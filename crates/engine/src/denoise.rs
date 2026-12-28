//! Noise reduction for speech, with RNNoise (the `nnnoiseless` port): a small neural network
//! trained to tell speech from steady noise (traffic, air conditioning, hum, hiss, a phone
//! line). It runs on 48 kHz audio in 10 ms frames; other rates are converted there and back.

use std::collections::VecDeque;

use nnnoiseless::DenoiseState;

use crate::seq::{BlockWriter, Sequence};
use crate::store::{BLOCK_FRAMES, BlockStore};
use crate::{Error, Result};

const RATE: u32 = 48_000;
const FRAME: usize = DenoiseState::FRAME_SIZE;
/// RNNoise works on 16-bit sample values.
const SCALE: f32 = 32_768.0;
/// How long the network listens before the range: it takes a few seconds to learn what the
/// noise sounds like (after 1 s it removes only a few dB, after 5 s tens of dB).
const PREROLL_SECS: f64 = 5.0;
/// At the edges of a range the effect fades in and out over this long, so the noise does not
/// switch on and off with a jump.
const EDGE_SECS: f64 = 0.02;

/// Reduces noise in frames `start..end`. `strength` 0..=1 is how much of the cleaned sound is
/// used (the rest is the original, which keeps the voice natural). The length and timing stay
/// exactly the same.
pub fn reduce_noise(
    store: &BlockStore,
    seq: &Sequence,
    start: usize,
    end: usize,
    strength: f64,
) -> Result<Sequence> {
    let n = seq.len();
    if start > end || end > n {
        return Err(Error::Range { start, end, len: n });
    }
    if start == end || strength <= 0.0 {
        return Ok(seq.clone());
    }
    let strength = strength.min(1.0) as f32;
    if seq.sample_rate == RATE {
        let pieces = denoise_range(store, seq, start, end, strength)?;
        return seq.splice(start, end, pieces);
    }
    // another rate: the range alone, there and back
    let part = Sequence {
        pieces: seq.slice(start, end)?,
        ..seq.clone()
    };
    let at48 = crate::decode::convert_rate(store, &part, RATE)?;
    let clean48 = Sequence {
        pieces: denoise_range(store, &at48, 0, at48.len(), strength)?,
        ..at48
    };
    let back = crate::decode::convert_rate(store, &clean48, seq.sample_rate)?;
    // the conversion may be a frame or two off: make it exactly the range's length
    let want = end - start;
    let mut pieces = back.slice(0, back.len().min(want))?;
    if back.len() < want {
        let pad = vec![vec![0f32; want - back.len()]; seq.channels as usize];
        let mut w = BlockWriter::new(store, pad.len());
        w.push(&pad)?;
        pieces.extend(w.finish()?);
    }
    seq.splice(start, end, pieces)
}

/// The cleaned audio for `start..end` of a 48 kHz sequence, as new blocks.
fn denoise_range(
    store: &BlockStore,
    seq: &Sequence,
    start: usize,
    end: usize,
    strength: f32,
) -> Result<Vec<crate::seq::Piece>> {
    let chans = seq.channels as usize;
    let len = end - start;
    let want_pre = (PREROLL_SECS * RATE as f64) as usize;
    // the audio before the range if there is enough; otherwise the start of the range played
    // backwards, which ends on the very sample the range starts with (no jump)
    let mirror = start < want_pre;
    let pre = if mirror {
        want_pre.min(seq.len() - start)
    } else {
        want_pre
    };
    let post = (seq.len() - end).min(FRAME);
    let edge_in = if start > 0 {
        (EDGE_SECS * RATE as f64) as usize
    } else {
        0
    };
    let edge_out = if end < seq.len() {
        (EDGE_SECS * RATE as f64) as usize
    } else {
        0
    };
    let mut states: Vec<Box<DenoiseState<'static>>> =
        (0..chans).map(|_| DenoiseState::new()).collect();
    let mut inbuf: Vec<Vec<f32>> = vec![Vec::with_capacity(FRAME); chans];
    let mut dry: Vec<VecDeque<f32>> = vec![VecDeque::new(); chans];
    let mut wet: Vec<VecDeque<f32>> = vec![VecDeque::new(); chans];
    let mut out = [0f32; FRAME];
    let mut frames_out = 0usize; // wet frames made (the first is dropped: it is one frame late)
    let mut pos = 0usize; // index of the next aligned pair, counted from start - pre
    let mut w = BlockWriter::new(store, chans);
    let mut chunk: Vec<Vec<f32>> = vec![Vec::with_capacity(BLOCK_FRAMES); chans];

    // pairs up dry and wet samples and writes the ones inside the range
    let drain = |dry: &mut Vec<VecDeque<f32>>,
                 wet: &mut Vec<VecDeque<f32>>,
                 chunk: &mut Vec<Vec<f32>>,
                 w: &mut BlockWriter,
                 pos: &mut usize|
     -> Result<()> {
        while !wet[0].is_empty() && !dry[0].is_empty() {
            let i = *pos;
            *pos += 1;
            let in_range = i >= pre && i < pre + len;
            let k = i.wrapping_sub(pre);
            let mut s = strength;
            if in_range {
                if k < edge_in {
                    s *= (k as f32 + 0.5) / edge_in as f32;
                }
                if len - k <= edge_out {
                    s *= (len - k) as f32 / (edge_out as f32 + 0.5);
                }
            }
            for c in 0..dry.len() {
                let d = dry[c].pop_front().unwrap_or(0.0);
                let v = wet[c].pop_front().unwrap_or(0.0) / SCALE;
                if in_range {
                    chunk[c].push(d + (v - d) * s);
                }
            }
            if chunk[0].len() == BLOCK_FRAMES {
                w.push(chunk)?;
                chunk.iter_mut().for_each(Vec::clear);
            }
        }
        Ok(())
    };

    let mut feed = |input: &[&[f32]],
                    dry: &mut Vec<VecDeque<f32>>,
                    wet: &mut Vec<VecDeque<f32>>,
                    inbuf: &mut Vec<Vec<f32>>,
                    frames_out: &mut usize| {
        let n = input.first().map_or(0, |c| c.len());
        let mut done = 0;
        while done < n {
            let take = (FRAME - inbuf[0].len()).min(n - done);
            for c in 0..inbuf.len() {
                let src = &input[c.min(input.len() - 1)][done..done + take];
                dry[c].extend(src.iter().copied());
                inbuf[c].extend(src.iter().map(|v| v * SCALE));
            }
            done += take;
            if inbuf[0].len() == FRAME {
                for (c, st) in states.iter_mut().enumerate() {
                    st.process_frame(&mut out, &inbuf[c]);
                    if *frames_out > 0 {
                        wet[c].extend(out.iter().copied());
                    }
                    inbuf[c].clear();
                }
                *frames_out += 1;
            }
        }
    };

    if mirror {
        let mut back = seq.read(store, start, start + pre)?;
        back.iter_mut().for_each(|c| c.reverse());
        let refs: Vec<&[f32]> = back.iter().map(|c| &c[..]).collect();
        feed(&refs, &mut dry, &mut wet, &mut inbuf, &mut frames_out);
        drain(&mut dry, &mut wet, &mut chunk, &mut w, &mut pos)?;
    }
    let from = if mirror { start } else { start - pre };
    seq.for_each_chunk(store, from, end + post, |_, ch| {
        feed(ch, &mut dry, &mut wet, &mut inbuf, &mut frames_out);
        drain(&mut dry, &mut wet, &mut chunk, &mut w, &mut pos)
    })?;
    // silence after the end pushes the last real samples through the one-frame delay
    let zeros = vec![0f32; FRAME];
    while pos < pre + len {
        let z: Vec<&[f32]> = (0..chans).map(|_| &zeros[..]).collect();
        feed(&z, &mut dry, &mut wet, &mut inbuf, &mut frames_out);
        drain(&mut dry, &mut wet, &mut chunk, &mut w, &mut pos)?;
    }
    if !chunk[0].is_empty() {
        w.push(&chunk)?;
    }
    w.finish()
}
