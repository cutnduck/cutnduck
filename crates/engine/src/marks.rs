//! Ranges marked for removal. The editor lets the user mark several ranges and then cut them
//! all at once.

use serde::{Deserialize, Serialize};

use crate::Result;
use crate::edit::{self, CutMap};
use crate::seq::Sequence;
use crate::store::BlockStore;

/// Sorted, non-overlapping ranges `[start, end)` in frames.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marks(Vec<(usize, usize)>);

impl Marks {
    /// Builds a set from any ranges: empty ones are dropped, overlapping or touching ones joined.
    pub fn from_ranges(ranges: impl IntoIterator<Item = (usize, usize)>) -> Self {
        let mut v: Vec<(usize, usize)> = ranges.into_iter().filter(|(a, b)| b > a).collect();
        v.sort_unstable();
        let mut out: Vec<(usize, usize)> = Vec::with_capacity(v.len());
        for (a, b) in v {
            match out.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => out.push((a, b)),
            }
        }
        Self(out)
    }

    pub fn ranges(&self) -> &[(usize, usize)] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Total marked length in frames.
    pub fn total(&self) -> usize {
        self.0.iter().map(|(a, b)| b - a).sum()
    }

    /// Adds a range (joining it with any it overlaps).
    pub fn add(&mut self, start: usize, end: usize) {
        *self = Self::from_ranges(self.0.iter().copied().chain([(start, end)]));
    }

    /// Removes every mark that overlaps `start..end` (the prototype's "unmark").
    pub fn remove_overlapping(&mut self, start: usize, end: usize) {
        self.0.retain(|&(a, b)| b <= start || a >= end);
    }

    /// The marks after `start..end` was replaced by `inserted` frames ([`edit::replace`]):
    /// marks overlapping the replaced part (or with the insertion inside them) go, later ones
    /// move with the audio. The new audio is never marked, also right next to a mark.
    pub fn after_replace(&self, start: usize, end: usize, inserted: usize) -> Self {
        let shift = |p: usize| p - (end - start) + inserted;
        Self::from_ranges(self.0.iter().filter_map(|&(a, b)| {
            if b <= start {
                Some((a, b))
            } else if a >= end {
                Some((shift(a), shift(b)))
            } else {
                None
            }
        }))
    }

    /// The marks after a cut elsewhere in the clip.
    pub fn after_cut(&self, cut: &CutMap) -> Self {
        Self::from_ranges(self.0.iter().map(|&(a, b)| (cut.map(a), cut.map(b))))
    }
}

/// Cuts out every marked range (last first, so earlier positions stay valid) and returns
/// the new sequence and where `cursor` ends up.
pub fn cut_marks(
    store: &BlockStore,
    seq: &Sequence,
    marks: &Marks,
    mut cursor: usize,
) -> Result<(Sequence, usize)> {
    let mut out = seq.clone();
    for &(s, e) in marks.ranges().iter().rev() {
        let map = CutMap::new(out.sample_rate, out.len(), s, e);
        out = edit::cut(store, &out, s, e)?;
        cursor = map.map(cursor);
    }
    Ok((out, cursor))
}

/// Cuts out `ranges` (sorted, not overlapping), last first, carrying the marks and the cursor
/// along with the audio. Returns the new sequence, marks and cursor.
pub fn cut_ranges(
    store: &BlockStore,
    seq: &Sequence,
    ranges: &[(usize, usize)],
    marks: &Marks,
    mut cursor: usize,
) -> Result<(Sequence, Marks, usize)> {
    let mut out = seq.clone();
    let mut marks = marks.clone();
    for &(s, e) in ranges.iter().rev() {
        let map = CutMap::new(out.sample_rate, out.len(), s, e);
        out = edit::cut(store, &out, s, e)?;
        cursor = map.map(cursor);
        marks = marks.after_cut(&map);
    }
    Ok((out, marks, cursor))
}
