//! Recording, fed by hand the way the sound card feeds it.

use std::sync::Arc;
use std::time::Duration;

use cutnduck_engine::recorder::Recorder;
use cutnduck_engine::store::{BLOCK_FRAMES, BlockStore};

const SR: u32 = 48_000;

fn store() -> (tempfile::TempDir, Arc<BlockStore>) {
    let d = tempfile::tempdir().unwrap();
    let st = Arc::new(BlockStore::open(d.path().join("blocks")).unwrap());
    (d, st)
}

/// Interleaved device audio: channel `c` of frame `f` is a value that names both.
fn device_audio(from: usize, frames: usize, channels: usize) -> Vec<f32> {
    let mut v = Vec::with_capacity(frames * channels);
    for f in from..from + frames {
        for c in 0..channels {
            v.push(
                ((f % 10_000) as f32 / 20_000.0) * if c.is_multiple_of(2) { 1.0 } else { -1.0 }
                    + c as f32 * 1e-3,
            );
        }
    }
    v
}

fn expected(from: usize, frames: usize, c: usize) -> Vec<f32> {
    (from..from + frames)
        .map(|f| {
            ((f % 10_000) as f32 / 20_000.0) * if c.is_multiple_of(2) { 1.0 } else { -1.0 }
                + c as f32 * 1e-3
        })
        .collect()
}

#[test]
fn records_the_chosen_channel_from_the_start_on_and_reports_blocks_as_it_goes() {
    let (_d, st) = store();
    // a 4-input interface with the microphone on input 2
    let (rec, mut cap) = Recorder::new(st.clone(), SR, 4, &[1]).unwrap();
    assert_eq!((rec.channels(), rec.sample_rate()), (1, SR));
    let chunk = 4_800;
    let mut f = 0;
    // before the start: only the level is measured
    for _ in 0..5 {
        cap.process(&device_audio(f, chunk, 4));
        f += chunk;
    }
    assert!(rec.levels().peak[0] > 0.0);
    assert_eq!(rec.frames(), 0);
    rec.start().unwrap();
    assert!(rec.is_recording());
    let start = f;
    let total = BLOCK_FRAMES * 2 + 33_333;
    let mut seen_pieces = 0;
    while f < start + total {
        let n = chunk.min(start + total - f);
        cap.process(&device_audio(f, n, 4));
        f += n;
        std::thread::sleep(Duration::from_millis(3));
        seen_pieces = seen_pieces.max(rec.pieces().len());
    }
    // the full blocks are known while recording goes on (for crash recovery); the writer saves
    // them in the background, which can take a while on a busy computer (CI)
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while rec.pieces().len() < 2 && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(rec.pieces().len(), 2, "two full blocks so far");
    assert!(seen_pieces >= 1);
    let so_far = rec.so_far();
    let seq = rec.stop().unwrap();
    assert!(!rec.is_recording());
    assert_eq!(seq.channels, 1);
    assert_eq!(
        seq.len(),
        total,
        "every frame kept, none from before the start"
    );
    assert_eq!(
        seq.pieces[..2],
        so_far.pieces[..],
        "what was saved so far is the start of it"
    );
    let got = seq.read(&st, 0, seq.len()).unwrap();
    assert_eq!(got[0], expected(start, total, 1));
    // after the stop, input is measured but not stored
    cap.process(&device_audio(f, chunk, 4));
    assert_eq!(rec.frames(), total as u64);
}

#[test]
fn a_second_recording_starts_empty_and_stereo_keeps_both_channels() {
    let (_d, st) = store();
    let (rec, mut cap) = Recorder::new(st.clone(), SR, 2, &[0, 1]).unwrap();
    rec.start().unwrap();
    cap.process(&device_audio(0, 10_000, 2));
    std::thread::sleep(Duration::from_millis(60));
    let first = rec.stop().unwrap();
    assert_eq!(first.len(), 10_000);
    rec.start().unwrap();
    assert!(rec.start().is_err(), "already recording");
    cap.process(&device_audio(50_000, 2_000, 2));
    let second = rec.stop().unwrap();
    assert_eq!(second.len(), 2_000);
    let got = second.read(&st, 0, 2_000).unwrap();
    assert_eq!(got[0], expected(50_000, 2_000, 0));
    assert_eq!(got[1], expected(50_000, 2_000, 1));
    // stopping with nothing recorded gives an empty recording, not an error
    let none = rec.stop().unwrap();
    assert!(none.is_empty());
}

#[test]
fn levels_clipping_and_silence_are_reported() {
    let (_d, st) = store();
    let (rec, mut cap) = Recorder::new(st, SR, 2, &[1]).unwrap();
    cap.process(&vec![0.0; 960]);
    assert!(
        !rec.heard_anything(),
        "only exact silence so far (a blocked microphone)"
    );
    let mut loud = vec![0.0; 960];
    loud[1] = -0.5; // channel 2
    loud[0] = 1.0; // channel 1 clips, but it is not the one recorded
    cap.process(&loud);
    assert!(rec.heard_anything());
    let lv = rec.levels();
    assert_eq!(lv.peak, [0.5, 0.5], "a mono recording shows on both bars");
    assert!(!lv.clipped);
    assert_eq!(rec.levels().peak, [0.0, 0.0], "peaks are reported once");
    loud[3] = 1.0;
    cap.process(&loud);
    assert!(rec.levels().clipped);
}

#[test]
fn channels_the_input_does_not_have_are_refused() {
    let (_d, st) = store();
    assert!(Recorder::new(st.clone(), SR, 2, &[2]).is_err());
    assert!(Recorder::new(st.clone(), SR, 2, &[]).is_err());
    assert!(Recorder::new(st, SR, 4, &[0, 1, 2]).is_err());
}

/// Feeds `n` whole blocks and waits until they are stored.
fn feed_blocks(rec: &Recorder, cap: &mut cutnduck_engine::recorder::Capture, n: usize) {
    for b in 0..n {
        cap.process(&device_audio(b * BLOCK_FRAMES, BLOCK_FRAMES, 1));
        let t = std::time::Instant::now();
        while rec.pieces().len() <= b && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert_eq!(rec.pieces().len(), n);
}

#[test]
fn a_full_disk_at_the_stop_keeps_what_is_stored() {
    let (d, st) = store();
    let (rec, mut cap) = Recorder::new(st.clone(), SR, 1, &[0]).unwrap();
    rec.start().unwrap();
    feed_blocks(&rec, &mut cap, 2);
    // the last, partial block has nowhere to go
    std::fs::rename(d.path().join("blocks"), d.path().join("gone")).unwrap();
    cap.process(&device_audio(2 * BLOCK_FRAMES, 1000, 1));
    let seq = rec.stop().unwrap();
    std::fs::rename(d.path().join("gone"), d.path().join("blocks")).unwrap();
    assert_eq!(seq.len(), 2 * BLOCK_FRAMES);
    assert!(rec.failed() && !rec.is_recording());
    assert!(rec.take_error().unwrap().contains("cannot write"));
    let got = seq.read(&st, 0, seq.len()).unwrap();
    assert_eq!(got[0], expected(0, 2 * BLOCK_FRAMES, 0));
}

#[test]
fn a_disk_that_fills_up_while_recording_ends_it_without_a_gap() {
    let (d, st) = store();
    let (rec, mut cap) = Recorder::new(st.clone(), SR, 1, &[0]).unwrap();
    rec.start().unwrap();
    feed_blocks(&rec, &mut cap, 1);
    std::fs::rename(d.path().join("blocks"), d.path().join("gone")).unwrap();
    cap.process(&device_audio(BLOCK_FRAMES, BLOCK_FRAMES, 1));
    let t = std::time::Instant::now();
    while !rec.failed() && t.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(rec.failed());
    // there is room again, but a block is missing: nothing may follow it
    std::fs::rename(d.path().join("gone"), d.path().join("blocks")).unwrap();
    cap.process(&device_audio(2 * BLOCK_FRAMES, 1000, 1));
    assert_eq!(rec.stop().unwrap().len(), BLOCK_FRAMES);
}

#[test]
fn an_input_that_goes_quiet_counts_as_failed_and_keeps_the_recording() {
    let (_d, st) = store();
    let (rec, mut cap) = Recorder::new(st, SR, 1, &[0]).unwrap();
    rec.start().unwrap();
    for i in 0..15 {
        cap.process(&device_audio(i * 480, 480, 1));
        std::thread::sleep(Duration::from_millis(200)); // slow, but alive for 3 s
    }
    assert!(!rec.failed(), "an input still sending is fine");
    let t = std::time::Instant::now();
    while !rec.failed() && t.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        rec.failed(),
        "no error from the device, but no audio either"
    );
    assert!(rec.take_error().unwrap().contains("not available"));
    assert_eq!(rec.stop().unwrap().len(), 15 * 480);
}

#[test]
fn audio_lost_to_a_slow_disk_leaves_silence_in_its_place() {
    let (_d, st) = store();
    let (rec, mut cap) = Recorder::new(st.clone(), SR, 2, &[0, 1]).unwrap();
    let five_secs = 5 * SR as usize; // more than the buffer holds: always lost
    rec.start().unwrap();
    cap.process(&device_audio(0, 1000, 2));
    cap.process(&device_audio(1000, five_secs, 2));
    cap.process(&device_audio(1000 + five_secs, five_secs, 2)); // twice in a row
    let after = 1000 + 2 * five_secs;
    cap.process(&device_audio(after, 500, 2));
    cap.process(&device_audio(after + 500, five_secs, 2)); // and once more
    let last = after + 500 + five_secs;
    cap.process(&device_audio(last, 700, 2));
    let seq = rec.stop().unwrap();
    assert_eq!(rec.overruns(), 3);
    assert_eq!(seq.len(), last + 700);
    assert_eq!(rec.frames(), seq.len() as u64);
    let got = seq.read(&st, 0, seq.len()).unwrap();
    for (c, ch) in got.iter().enumerate() {
        assert_eq!(ch[..1000], expected(0, 1000, c));
        assert!(ch[1000..after].iter().all(|v| *v == 0.0));
        assert_eq!(ch[after..after + 500], expected(after, 500, c));
        assert!(ch[after + 500..last].iter().all(|v| *v == 0.0));
        assert_eq!(ch[last..], expected(last, 700, c));
    }
    // a loss at the very end does not carry over into the next recording
    rec.start().unwrap();
    cap.process(&device_audio(0, five_secs, 2));
    assert!(rec.stop().unwrap().is_empty());
    cap.process(&device_audio(0, 480, 2)); // the input runs on between recordings
    rec.start().unwrap();
    cap.process(&device_audio(0, 480, 2));
    assert_eq!(rec.stop().unwrap().len(), 480);
}

#[test]
fn a_pause_leaves_out_the_audio_and_fades_at_the_join() {
    let (_d, st) = store();
    let (rec, mut cap) = Recorder::new(st.clone(), SR, 1, &[0]).unwrap();
    let level = |v: f32, n: usize| vec![v; n];
    rec.start().unwrap();
    cap.process(&level(0.5, 4800));
    rec.set_paused(true);
    cap.process(&level(0.5, 100)); // the fade out is longer than this buffer
    for _ in 0..5 {
        cap.process(&level(0.9, 4800)); // not recorded, but measured
    }
    assert!(rec.is_recording() && rec.is_paused());
    assert_eq!(rec.levels().peak[0], 0.9);
    rec.set_paused(false);
    cap.process(&level(0.25, 4800));
    let seq = rec.stop().unwrap();
    let got = &seq.read(&st, 0, seq.len()).unwrap()[0];
    let fade = (SR as f32 * 0.003) as usize;
    let extra = got.len() - 2 * 4800; // the fade out
    assert!(extra.abs_diff(fade) <= 1, "{extra}");
    assert!(got[..4800].iter().all(|v| *v == 0.5));
    let join = 4800 + extra;
    assert!(got[4800..4900].windows(2).all(|w| w[1] <= w[0]));
    assert!(
        got[join - 1] < 0.02 && got[join] < 0.02,
        "quiet at the join"
    );
    assert!(got[join + fade + 1..].iter().all(|v| *v == 0.25));

    // stopped while paused, and the next recording is not paused
    rec.start().unwrap();
    cap.process(&level(0.5, 1000));
    rec.set_paused(true);
    cap.process(&level(0.5, 4800));
    assert!(rec.stop().unwrap().len().abs_diff(1000 + fade) <= 1);
    cap.process(&level(0.5, 480));
    rec.start().unwrap();
    assert!(!rec.is_paused());
    cap.process(&level(0.5, 1000));
    assert_eq!(rec.stop().unwrap().len(), 1000);
}
