//! Cut'n'Duck audio engine.
//!
//! Audio is never edited in place. Every source file is copied once into a session's
//! [block store](store::BlockStore) as immutable blocks of a few seconds each. A clip is a
//! [`Sequence`](seq::Sequence): a list of pieces, each pointing at a range inside one block.
//!
//! * Cutting only rewrites the list (plus one tiny block for the 5 ms crossfade).
//! * Processing (gain, normalize, compressor) writes new blocks for the affected range only.
//! * Undo keeps old lists, which share all unchanged blocks, so each step costs only what changed.
//! * The original files are never modified.

pub mod decode;
pub mod denoise;
pub mod doc;
pub mod dsp;
pub mod edit;
pub mod error;
pub mod export;
pub mod loudness;
pub mod marks;
pub mod mix;
pub mod overview;
pub mod paths;
pub mod pauses;
pub mod player;
pub mod project;
pub mod recorder;
pub mod seq;
pub mod session;
pub mod store;
pub mod transcribe;
pub mod update;
pub mod wav;
pub mod workspace;

pub use error::{Error, ProjectProblem, Result};

/// Converts decibels to a linear gain factor.
pub fn db_to_lin(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// Converts a linear gain factor to decibels (-inf for 0).
pub fn lin_to_db(lin: f64) -> f64 {
    20.0 * lin.log10()
}
