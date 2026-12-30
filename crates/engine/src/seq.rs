//! A sequence is a piece table over the block store: the audio is the pieces played one
//! after another. Cloning a sequence is cheap (it copies the list, not the audio), which is
//! what makes undo cheap.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::edit::CUT_CROSSFADE_SECS;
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

/// The places around one that is gone from an edited version, for [`Sequence::follow`]: before
/// and after it, in the old and in the new version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Near {
    pub old: (usize, usize),
    pub new: (usize, usize),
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

    /// Where the place just before frame `at` is in `edited`, an edited version of this audio.
    /// The two are laid side by side so that as much as possible of the same audio, in the same
    /// order, matches (a copy pasted elsewhere does not mislead it). Err: the nearest places
    /// that match, when what is between them was both changed and made longer or shorter.
    /// `begins`: something heard begins there (else it ends there); audio put in at the very
    /// place then counts as heard.
    pub fn follow(
        &self,
        edited: &Sequence,
        at: usize,
        begins: bool,
    ) -> std::result::Result<usize, Near> {
        // both cut up at the same places of each block, so that two parts are the same or
        // have nothing in common
        let mut marks: HashMap<BlockId, BTreeSet<u32>> = HashMap::new();
        for p in self.pieces.iter().chain(&edited.pieces) {
            marks
                .entry(p.block)
                .or_default()
                .extend([p.off, p.off + p.len]);
        }
        let mut pos = 0;
        for p in &self.pieces {
            if (pos..pos + p.len as usize).contains(&at) {
                let m = marks.entry(p.block).or_default();
                m.insert(p.off + (at - pos) as u32);
            }
            pos += p.len as usize;
        }
        let parts = |s: &Sequence| -> Vec<Piece> {
            let cut = |p: &Piece| {
                let ends = marks[&p.block].range(p.off + 1..=p.off + p.len);
                let (block, mut off) = (p.block, p.off);
                ends.map(|&end| {
                    let len = end - off;
                    off = end;
                    Piece {
                        block,
                        off: end - len,
                        len,
                    }
                })
                .collect::<Vec<_>>()
            };
            s.pieces.iter().flat_map(cut).collect()
        };
        let frames = |p: &[Piece]| p.iter().map(|p| p.len as usize).sum::<usize>();
        let (old, new) = (parts(self), parts(edited));
        let mut pos = 0;
        let k = old
            .iter()
            .take_while(|p| {
                pos += p.len as usize;
                pos <= at
            })
            .count();
        let back = |p: &[Piece]| p.iter().rev().copied().collect::<Vec<_>>();
        let (old_back, new_back) = (back(&old[k..]), back(&new));

        // the places in `new` that split it so that the two sides match best
        let (left, _) = matching(&old[..k], &new);
        let (right, _) = matching(&old_back, &new_back);
        let score = |j: usize| left[j] + right[new.len() - j];
        let best = (0..=new.len()).map(score).max().unwrap_or(0);
        let mut places = (0..=new.len()).filter(|&j| score(j) == best);
        let lo = places.next().unwrap_or(0);
        let hi = places.next_back().unwrap_or(lo);
        // how far from `at` the old audio matches
        let reach = |old: &[Piece], new: &[Piece]| {
            let (_, m) = matching(old, new);
            let i = m.iter().position(|v| Some(v) == m.last()).unwrap_or(0);
            frames(&old[..i])
        };
        let before = (reach(&old[..k], &new[..lo]), frames(&new[..lo]));
        let after = (
            self.len() - reach(&old_back, &new_back[..new.len() - hi]),
            frames(&new[..hi]),
        );

        let (gap, new_gap) = (after.0 - before.0, after.1 - before.1);
        // a cut leaves a crossfade at the join (a few, when cuts are next to each other)
        let join = (4.0 * CUT_CROSSFADE_SECS * self.sample_rate as f64) as usize;
        let near = if begins { before.1 } else { after.1 };
        if before.0 == at && after.0 == at {
            Ok(near)
        } else if before.0 == at {
            Ok(before.1)
        } else if after.0 == at {
            Ok(after.1)
        } else if gap == new_gap {
            Ok(before.1 + (at - before.0)) // changed in place
        } else if new_gap <= join {
            Ok(near)
        } else {
            Err(Near {
                old: (before.0, after.0),
                new: (before.1, after.1),
            })
        }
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

/// The most frames of `a` and `b` that match in the same order (longest common subsequence):
/// all of `a` with each beginning of `b`, and each beginning of `a` with all of `b`.
fn matching(a: &[Piece], b: &[Piece]) -> (Vec<usize>, Vec<usize>) {
    let mut row = vec![0; b.len() + 1];
    let mut ends = vec![0];
    for p in a {
        let mut diagonal = 0;
        for (j, q) in b.iter().enumerate() {
            let up = row[j + 1];
            row[j + 1] = if p == q {
                diagonal + p.len as usize
            } else {
                up.max(row[j])
            };
            diagonal = up;
        }
        ends.push(row[b.len()]);
    }
    (row, ends)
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
