//! The editing a newsroom needs beyond cutting: putting audio in (paste, insert a file,
//! re-record a sentence) and shortening pauses.

use std::f64::consts::PI;

use cutnduck_engine::edit;
use cutnduck_engine::marks::{self, Marks};
use cutnduck_engine::pauses::{self, Silence};
use cutnduck_engine::seq::Sequence;
use cutnduck_engine::store::BlockStore;

const SR: u32 = 48_000;

fn store() -> (tempfile::TempDir, BlockStore) {
    let dir = tempfile::tempdir().unwrap();
    let s = BlockStore::open(dir.path().join("blocks")).unwrap();
    (dir, s)
}

fn tone(frames: usize, channels: usize, freq: f64, amp: f64) -> Vec<Vec<f32>> {
    let c: Vec<f32> = (0..frames)
        .map(|i| (amp * (2.0 * PI * freq * i as f64 / SR as f64).sin()) as f32)
        .collect();
    vec![c; channels]
}

fn seq(st: &BlockStore, ch: &[Vec<f32>]) -> Sequence {
    Sequence::from_samples(st, SR, ch).unwrap()
}

fn read(st: &BlockStore, s: &Sequence) -> Vec<Vec<f32>> {
    s.read(st, 0, s.len()).unwrap()
}

/// The biggest jump between neighbouring samples: a click shows up as a big one.
fn biggest_step(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn insert_keeps_timing_and_does_not_click() {
    let (_d, st) = store();
    // a loud low tone, with a quieter higher one put into the middle of it
    let base = seq(&st, &tone(SR as usize * 2, 1, 200.0, 0.8));
    let ins = seq(&st, &tone(SR as usize / 2, 1, 900.0, 0.5));
    let at = SR as usize + 37; // anywhere in the wave, not at a zero crossing
    let out = edit::replace(&st, &base, at, at, &ins).unwrap();
    assert_eq!(out.len(), base.len() + ins.len(), "nothing overlaps");
    let a = read(&st, &base)[0].clone();
    let b = read(&st, &ins)[0].clone();
    let o = read(&st, &out)[0].clone();
    let xf = (SR as f64 * edit::JOIN_FADE_SECS).round() as usize;
    // untouched away from the joins, and the rest moved by exactly the inserted length
    assert_eq!(&o[..at - xf], &a[..at - xf]);
    assert_eq!(&o[at + xf..at + ins.len() - xf], &b[xf..ins.len() - xf]);
    assert_eq!(&o[at + ins.len() + xf..], &a[at + xf..]);
    // the joins are smooth: no jump bigger than the tones themselves make
    let natural = biggest_step(&a).max(biggest_step(&b));
    assert!(
        biggest_step(&o) <= natural * 1.05,
        "click at a join: {} vs {natural}",
        biggest_step(&o)
    );
    // without the fades the join would jump
    let raw: Vec<f32> = a[..at].iter().chain(&b).chain(&a[at..]).copied().collect();
    assert!(
        biggest_step(&raw) > natural * 2.0,
        "the test would catch a click"
    );
}

#[test]
fn replace_a_sentence_with_a_longer_or_shorter_take() {
    let (_d, st) = store();
    let base = seq(&st, &tone(SR as usize * 3, 2, 300.0, 0.5));
    for take in [SR as usize / 2, SR as usize * 2] {
        let new = seq(&st, &tone(take, 2, 500.0, 0.5));
        let (s, e) = (SR as usize, SR as usize * 2);
        let out = edit::replace(&st, &base, s, e, &new).unwrap();
        assert_eq!(out.len(), base.len() - (e - s) + take);
        let o = read(&st, &out);
        let a = read(&st, &base);
        let tail = base.len() - e;
        assert_eq!(
            o[1][out.len() - tail + 200..],
            a[1][e + 200..],
            "the rest unchanged"
        );
    }
    // at the very start and end: the clip's own edges get no fade
    let new = seq(&st, &tone(1000, 2, 500.0, 0.5));
    let out = edit::replace(&st, &base, 0, 0, &new).unwrap();
    assert_eq!(read(&st, &out)[0][..10], read(&st, &new)[0][..10]);
    let n = base.len();
    let out = edit::replace(&st, &base, n, n, &new).unwrap();
    assert_eq!(read(&st, &out)[0][n + 990..], read(&st, &new)[0][990..]);
}

#[test]
fn replace_refuses_other_formats_and_conform_converts_them() {
    let (_d, st) = store();
    let stereo = seq(&st, &tone(SR as usize, 2, 300.0, 0.5));
    let mono44 = Sequence::from_samples(&st, 44_100, &[vec![0.25f32; 44_100]]).unwrap();
    assert!(edit::replace(&st, &stereo, 0, 0, &mono44).is_err());
    let c = edit::conform(&st, &mono44, SR, 2).unwrap();
    assert_eq!((c.sample_rate, c.channels), (SR, 2));
    assert!(
        (c.len() as i64 - SR as i64).abs() <= 1,
        "1 s stays 1 s: {}",
        c.len()
    );
    let ch = read(&st, &c);
    assert!(
        (ch[0][SR as usize / 2] - 0.25).abs() < 1e-3 && ch[0] == ch[1],
        "mono copied to both"
    );
    let down = edit::conform(&st, &stereo, SR, 1).unwrap();
    assert_eq!(
        read(&st, &down)[0],
        read(&st, &stereo)[0],
        "the same in both: average is the same"
    );
    let out = edit::replace(&st, &stereo, 100, 100, &c).unwrap();
    assert_eq!(out.len(), stereo.len() + c.len());
}

#[test]
fn marks_move_with_the_audio_after_an_insert() {
    let m = Marks::from_ranges([(100, 200), (500, 600), (1000, 1100)]);
    let after = m.after_replace(520, 550, 40);
    assert_eq!(
        after.ranges(),
        &[(100, 200), (1010, 1110)],
        "the mark touched goes"
    );
    let ins = m.after_replace(300, 300, 50);
    assert_eq!(ins.ranges(), &[(100, 200), (550, 650), (1050, 1150)]);
}

/// "Speech": bursts of tone with pauses between them, over steady noise.
fn speech(st: &BlockStore, words: &[(f64, f64)], total: f64, noise_db: f64) -> Sequence {
    let n = (total * SR as f64) as usize;
    let mut x = vec![0f32; n];
    let mut r: u32 = 7;
    let amp = 10f64.powf(noise_db / 20.0) as f32 * 1.7;
    for v in x.iter_mut() {
        r = r.wrapping_mul(1664525).wrapping_add(1013904223);
        *v = ((r >> 8) as f32 / (1 << 24) as f32 - 0.5) * amp;
    }
    for &(a, b) in words {
        let (a, b) = ((a * SR as f64) as usize, (b * SR as f64) as usize);
        for (i, v) in x.iter_mut().enumerate().take(b).skip(a) {
            *v += (0.3 * (2.0 * PI * 180.0 * i as f64 / SR as f64).sin()) as f32;
        }
    }
    seq(st, &[x])
}

#[test]
fn long_pauses_are_shortened_in_quiet_and_noisy_recordings() {
    let words = [(0.40, 1.50), (1.70, 3.00), (4.20, 5.00), (6.50, 7.40)];
    // pauses: 0.2 s (within a sentence), 1.2 s and 1.5 s (too long), 0.4 s at the start
    for noise in [-70.0, -40.0] {
        let (_d, st) = store();
        let s = speech(&st, &words, 8.0, noise);
        let sil = Silence::analyse(&st, &s).unwrap();
        let max = SR as usize / 2;
        let cuts = pauses::shorten(&sil, 0, s.len(), max);
        assert_eq!(cuts.len(), 2, "noise {noise} dB: {cuts:?}");
        let removed: usize = cuts.iter().map(|(a, b)| b - a).sum();
        let want = (1.2 - 0.5 + 1.5 - 0.5) * SR as f64;
        assert!(
            (removed as f64 - want).abs() < 0.03 * SR as f64,
            "noise {noise} dB: removed {} s",
            removed as f64 / SR as f64
        );
        // every cut lies inside a pause, with time kept either side of it
        for &(a, b) in &cuts {
            let (a, b) = (a as f64 / SR as f64, b as f64 / SR as f64);
            assert!(
                words.iter().all(|&(wa, wb)| b < wa - 0.2 || a > wb + 0.2),
                "{a}..{b}"
            );
        }
        // only the selection: the second long pause alone
        let only = pauses::shorten(&sil, (5.0 * SR as f64) as usize, s.len(), max);
        assert_eq!(only.len(), 1);
        let (out, _, _) = marks::cut_ranges(&st, &s, &cuts, &Marks::default(), 0).unwrap();
        assert!((s.duration_secs() - out.duration_secs() - 1.7).abs() < 0.05);
    }
}

#[test]
fn trimming_the_ends_keeps_a_little_silence() {
    let (_d, st) = store();
    let s = speech(&st, &[(1.0, 2.0), (2.3, 3.0)], 5.0, -65.0);
    let sil = Silence::analyse(&st, &s).unwrap();
    let cuts = pauses::trim_ends(&sil, SR);
    assert_eq!(cuts.len(), 2);
    let sec = |f: usize| f as f64 / SR as f64;
    assert!(
        (sec(cuts[0].1) - (1.0 - pauses::KEEP_BEFORE_SECS)).abs() < 0.02,
        "{cuts:?}"
    );
    assert!(
        (sec(cuts[1].0) - (3.0 + pauses::KEEP_AFTER_SECS)).abs() < 0.02,
        "{cuts:?}"
    );
    assert_eq!(cuts[1].1, s.len());
    // all silence: nothing to cut (and nothing is thrown away)
    let quiet = speech(&st, &[], 2.0, -65.0);
    assert!(pauses::trim_ends(&Silence::analyse(&st, &quiet).unwrap(), SR).is_empty());
}

#[test]
fn the_clipboard_survives_cleanup_and_a_crash() {
    use cutnduck_engine::workspace::Workspace;
    let root = tempfile::tempdir().unwrap();
    let mut ws = Workspace::new(root.path()).unwrap();
    let s = Sequence::from_samples(ws.store(), SR, &tone(SR as usize, 1, 300.0, 0.5)).unwrap();
    let copied = Sequence {
        pieces: s.slice(1000, 9000).unwrap(),
        ..s.clone()
    };
    ws.state.clipboard = Some(copied.clone());
    ws.save_now().unwrap();
    ws.collect_garbage().unwrap(); // the clip it came from is not open anywhere
    let dir = ws.dir().to_path_buf();
    drop(ws); // a crash: nothing closed
    let back = Workspace::recover(&dir).unwrap();
    let clip = back.state.clipboard.clone().expect("clipboard kept");
    assert_eq!(clip, copied);
    assert_eq!(
        clip.read(back.store(), 0, clip.len()).unwrap()[0],
        tone(SR as usize, 1, 300.0, 0.5)[0][1000..9000]
    );
}

#[test]
fn audio_pasted_next_to_a_mark_is_not_marked() {
    let m = Marks::from_ranges([(100, 200), (500, 600)]);
    let at_end = m.after_replace(200, 200, 50);
    assert_eq!(at_end.ranges(), &[(100, 200), (550, 650)]);
    let at_start = m.after_replace(500, 500, 50);
    assert_eq!(
        at_start.ranges(),
        &[(100, 200), (550, 650)],
        "the mark stays"
    );
    let between = Marks::from_ranges([(100, 200)]).after_replace(200, 300, 50);
    assert_eq!(between.ranges(), &[(100, 200)]);
    let inside = m.after_replace(150, 150, 50);
    assert_eq!(
        inside.ranges(),
        &[(550, 650)],
        "a mark split by the paste goes"
    );
}
