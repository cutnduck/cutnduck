//! An edited clip with undo/redo. Every step is a [`Sequence`], which shares unchanged blocks
//! with the others, so a step costs only the blocks that actually changed. Each step also
//! remembers the marks and the cursor, so undo puts them back where they were.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::marks::Marks;
use crate::seq::Sequence;
use crate::store::BlockId;

/// Default number of undo steps kept.
pub const MAX_UNDO: usize = 100;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Document {
    /// Display name, usually the source file name.
    pub name: String,
    pub current: Sequence,
    /// Ranges marked for removal. Changing them alone is not an undo step (as in the prototype).
    #[serde(default)]
    pub marks: Marks,
    /// Play/edit position in frames.
    #[serde(default)]
    pub cursor: usize,
    undo: Vec<Step>,
    redo: Vec<Step>,
    #[serde(default = "default_max_undo")]
    max_undo: usize,
    /// Recorded in the app: the audio is in no file, so even unchanged it is work to keep.
    #[serde(default)]
    pub recorded: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Step {
    seq: Sequence,
    marks: Marks,
    cursor: usize,
}

fn default_max_undo() -> usize {
    MAX_UNDO
}

impl Document {
    pub fn new(name: impl Into<String>, seq: Sequence) -> Self {
        Self {
            name: name.into(),
            current: seq,
            marks: Marks::default(),
            cursor: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            max_undo: MAX_UNDO,
            recorded: false,
        }
    }

    /// A clip just recorded (see [`Document::recorded`]).
    pub fn recorded(name: impl Into<String>, seq: Sequence) -> Self {
        Self {
            recorded: true,
            ..Self::new(name, seq)
        }
    }

    /// Makes `next` the current state, keeping the marks and cursor; the previous state
    /// becomes an undo step.
    pub fn apply(&mut self, next: Sequence) {
        let (marks, cursor) = (self.marks.clone(), self.cursor);
        self.apply_with(next, marks, cursor);
    }

    /// Like [`apply`](Self::apply), also setting the marks and cursor (e.g. after a cut, which
    /// moves everything behind it).
    pub fn apply_with(&mut self, next: Sequence, marks: Marks, cursor: usize) {
        if next == self.current {
            self.marks = marks;
            self.cursor = cursor;
            return;
        }
        let prev = self.take(next, marks, cursor);
        self.undo.push(prev);
        if self.undo.len() > self.max_undo {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn take(&mut self, seq: Sequence, marks: Marks, cursor: usize) -> Step {
        Step {
            seq: std::mem::replace(&mut self.current, seq),
            marks: std::mem::replace(&mut self.marks, marks),
            cursor: std::mem::replace(&mut self.cursor, cursor),
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else {
            return false;
        };
        let cur = self.take(s.seq, s.marks, s.cursor);
        self.redo.push(cur);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else {
            return false;
        };
        let cur = self.take(s.seq, s.marks, s.cursor);
        self.undo.push(cur);
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Has the clip been changed since it was opened (as far as undo history reaches)?
    pub fn is_modified(&self) -> bool {
        self.can_undo()
    }

    /// Every block still needed by this document, including its undo and redo steps.
    pub fn live_blocks(&self, set: &mut HashSet<BlockId>) {
        self.current.add_blocks_to(set);
        for s in self.undo.iter().chain(&self.redo) {
            s.seq.add_blocks_to(set);
        }
    }
}
