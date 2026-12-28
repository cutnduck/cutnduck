//! A sequence is a piece table over the block store: the audio is the pieces played one
//! after another. Cloning a sequence is cheap (it copies the list, not the audio), which is
//! what makes undo cheap.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::store::{BLOCK_FRAMES, BlockId, BlockStore};
use crate::{Error, Result};

/// `len` frames starting at frame `off` of block `block`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Piece {
    pub block: BlockId,
    pub off: u32,
    pub len: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sequence {
    pub sample_rate: u32,
    pub channels: u16,
    pub pieces: Vec<Piece>,
}

impl Sequence {
    pub fn empty(sample_rate: u32, channels: u16) -> Self {
        Self {
            sample_rate,
            channels,
            pieces: Vec::new(),
        }
    }

    /// Stores `ch` (planar audio) as new blocks.
    pub fn from_samples(store: &BlockStore, sample_rate: u32, ch: &[Vec<f32>]) -> Result<Self> {
        let mut w = BlockWriter::new(store, ch.len());
        w.push(ch)?;
        Ok(Self {
            sample_rate,
            channels: ch.len() as u16,
            pieces: w.finish()?,
        })
    }

    /// Length in frames.
    pub fn len(&self) -> usize {
        self.pieces.iter().map(|p| p.len as usize).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }

    pub fn duration_secs(&self) -> f64 {
        self.len() as f64 / self.sample_rate as f64
    }

    /// Blocks this sequence uses.
    pub fn blocks(&self) -> impl Iterator<Item = BlockId> + '_ {
        self.pieces.iter().map(|p| p.block)
    }

    pub fn add_blocks_to(&self, set: &mut HashSet<BlockId>) {
        set.extend(self.blocks());
    }

    fn check(&self, start: usize, end: usize) -> Result<()> {
        let len = self.len();
        if start > end || end > len {
            return Err(Error::Range { start, end, len });
        }
        Ok(())
    }

    /// The pieces covering frames `start..end`.
    pub fn slice(&self, start: usize, end: usize) -> Result<Vec<Piece>> {
        self.check(start, end)?;
        let mut out = Vec::new();
        let mut pos = 0;
        for p in &self.pieces {
            let (ps, pe) = (pos, pos + p.len as usize);
            pos = pe;
            if pe <= start {
                continue;
            }
            if ps >= end {
                break;
            }
            let a = start.max(ps) - ps;
            let b = end.min(pe) - ps;
            out.push(Piece {
                block: p.block,
                off: p.off + a as u32,
                len: (b - a) as u32,
            });
        }
        Ok(out)
    }

    /// A copy with frames `start..end` replaced by `insert`.
    pub fn splice(&self, start: usize, end: usize, insert: Vec<Piece>) -> Result<Self> {
        let len = self.len();
        let mut pieces = self.slice(0, start)?;
        pieces.extend(insert);
        pieces.extend(self.slice(end, len)?);
        Ok(Self {
            pieces: merge(pieces),
            ..self.clone()
        })
    }

    /// Reads frames `start..end` as planar audio.
    pub fn read(&self, store: &BlockStore, start: usize, end: usize) -> Result<Vec<Vec<f32>>> {
        let mut out = vec![Vec::with_capacity(end.saturating_sub(start)); self.channels as usize];
        for p in self.slice(start, end)? {
            let b = store.get(p.block)?;
            let (a, e) = (p.off as usize, (p.off + p.len) as usize);
            for (o, src) in out.iter_mut().zip(&b.ch) {
                o.extend_from_slice(&src[a..e]);
            }
        }
        Ok(out)
    }

    /// Calls `f` with consecutive chunks of frames `start..end` (at most [`BLOCK_FRAMES`] each),
    /// so long audio can be scanned without holding it all in memory.
    pub fn for_each_chunk(
        &self,
        store: &BlockStore,
        start: usize,
        end: usize,
        mut f: impl FnMut(usize, &[&[f32]]) -> Result<()>,
    ) -> Result<()> {
        let mut pos = start;
        for p in self.slice(start, end)? {
            let b = store.get(p.block)?;
            let (a, e) = (p.off as usize, (p.off + p.len) as usize);
            let chans: Vec<&[f32]> = b.ch.iter().map(|c| &c[a..e]).collect();
            f(pos, &chans)?;
            pos += p.len as usize;
        }
        Ok(())
    }
}

/// Joins neighbouring pieces that continue each other inside the same block.
fn merge(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::with_capacity(pieces.len());
    for p in pieces.into_iter().filter(|p| p.len > 0) {
        if let Some(last) = out.last_mut()
            && last.block == p.block
            && last.off + last.len == p.off
        {
            last.len += p.len;
            continue;
        }
        out.push(p);
    }
    out
}

/// Collects audio and stores it as full-size blocks.
pub struct BlockWriter<'a> {
    store: &'a BlockStore,
    buf: Vec<Vec<f32>>,
    pieces: Vec<Piece>,
}

impl<'a> BlockWriter<'a> {
    pub fn new(store: &'a BlockStore, channels: usize) -> Self {
        Self {
            store,
            buf: vec![Vec::with_capacity(BLOCK_FRAMES); channels],
            pieces: Vec::new(),
        }
    }

    pub fn push<C: AsRef<[f32]>>(&mut self, ch: &[C]) -> Result<()> {
        if ch.len() != self.buf.len() {
            return Err(Error::Mismatch(format!(
                "{} channels, expected {}",
                ch.len(),
                self.buf.len()
            )));
        }
        let n = ch.first().map_or(0, |c| c.as_ref().len());
        let mut done = 0;
        while done < n {
            let room = BLOCK_FRAMES - self.buf[0].len();
            let take = room.min(n - done);
            for (b, c) in self.buf.iter_mut().zip(ch) {
                b.extend_from_slice(&c.as_ref()[done..done + take]);
            }
            done += take;
            if self.buf[0].len() == BLOCK_FRAMES {
                self.flush()?;
            }
        }
        Ok(())
    }

    /// Stores what is still filling. If that fails, [`pieces`](Self::pieces) are still good.
    pub(crate) fn flush(&mut self) -> Result<()> {
        let frames = self.buf[0].len();
        if frames == 0 {
            return Ok(());
        }
        let chans = self.buf.len();
        let full = std::mem::replace(&mut self.buf, vec![Vec::with_capacity(BLOCK_FRAMES); chans]);
        let block = self.store.write(full)?;
        self.pieces.push(Piece {
            block,
            off: 0,
            len: frames as u32,
        });
        Ok(())
    }

    /// The full blocks written so far (the one still filling is not among them).
    pub fn pieces(&self) -> &[Piece] {
        &self.pieces
    }

    pub fn finish(mut self) -> Result<Vec<Piece>> {
        self.flush()?;
        Ok(self.pieces)
    }
}
