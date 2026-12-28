//! A real transcription: needs the models, so it runs only when CUTNDUCK_WHISPER_MODELS names
//! a folder holding ggml-small-q5_1.bin and ggml-silero-v6.2.0.bin:
//!   CUTNDUCK_WHISPER_MODELS=/path cargo test --release -p cutnduck-engine --test transcribe -- --ignored

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use cutnduck_engine::seq::Sequence;
use cutnduck_engine::store::BlockStore;
use cutnduck_engine::transcribe::{self, VAD};

/// A tone burst stands for no speech: music-like sound and silence must give no text.
#[test]
#[ignore]
fn no_text_from_tones_and_silence() {
    let Some(dir) = std::env::var_os("CUTNDUCK_WHISPER_MODELS") else {
        eprintln!("CUTNDUCK_WHISPER_MODELS is not set: skipped");
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let tmp = tempfile::tempdir().unwrap();
    let store = BlockStore::open(tmp.path().join("b")).unwrap();
    let sr = 16_000usize;
    let pcm: Vec<f32> = (0..sr * 20)
        .map(|i| {
            let t = i as f32 / sr as f32;
            if (t as usize) % 4 < 2 {
                0.3 * (t * 440.0 * std::f32::consts::TAU).sin()
            } else {
                0.0
            }
        })
        .collect();
    let seq = Sequence::from_samples(&store, sr as u32, &[pcm]).unwrap();
    let pcm = transcribe::prepare(&store, &seq).unwrap();
    let segs = transcribe::transcribe(
        &dir.join("ggml-small-q5_1.bin"),
        &dir.join(VAD.file),
        &pcm,
        "pl",
        4,
        |_| {},
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap()
    .unwrap();
    assert!(segs.segments.is_empty(), "made up: {:?}", segs.segments);
}
