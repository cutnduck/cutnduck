//! Cleaning up a recording: low-cut and noise reduction.

use std::f64::consts::PI;

use cutnduck_engine::denoise::reduce_noise;
use cutnduck_engine::dsp::{LowCut, Processor};
use cutnduck_engine::edit;
use cutnduck_engine::seq::Sequence;
use cutnduck_engine::store::BlockStore;

const SR: u32 = 48_000;

fn store() -> (tempfile::TempDir, BlockStore) {
    let dir = tempfile::tempdir().unwrap();
    let s = BlockStore::open(dir.path().join("blocks")).unwrap();
    (dir, s)
}

fn tone(frames: usize, freq: f64, amp: f64, sr: u32) -> Vec<f32> {
    (0..frames)
        .map(|i| (amp * (2.0 * PI * freq * i as f64 / sr as f64).sin()) as f32)
        .collect()
}

fn rms_db(x: &[f32]) -> f64 {
    10.0 * (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).log10()
}

fn noise(frames: usize, amp: f32, seed: u32) -> Vec<f32> {
    let mut r = seed;
    (0..frames)
        .map(|_| {
            r = r.wrapping_mul(1664525).wrapping_add(1013904223);
            ((r >> 8) as f32 / (1 << 24) as f32 - 0.5) * 2.0 * amp
        })
        .collect()
}

/// Something the network takes for a voice: a pulse train at a gliding pitch, shaped by two
/// formants, in syllables of 0.2 s with short gaps, and every fourth one left out (a pause
/// between sentences).
fn voice(frames: usize) -> Vec<f32> {
    let mut out = vec![0f32; frames];
    let mut phase = 0.0;
    let (mut f1, mut f2) = ([0f64; 2], [0f64; 2]);
    let reson = |y: &mut [f64; 2], x: f64, f: f64, bw: f64| {
        let r = (-PI * bw / SR as f64).exp();
        let c = 2.0 * r * (2.0 * PI * f / SR as f64).cos();
        let v = x + c * y[0] - r * r * y[1];
        y[1] = y[0];
        y[0] = v;
        v
    };
    for (i, o) in out.iter_mut().enumerate() {
        let t = i as f64 / SR as f64;
        let pitch = 190.0 + 30.0 * (2.0 * PI * 1.3 * t).sin();
        phase += pitch / SR as f64;
        let pulse = if phase >= 1.0 {
            phase -= 1.0;
            1.0
        } else {
            0.0
        };
        let syl = (t * 4.0).fract();
        let pause = (t * 4.0).floor() as usize % 4 == 3;
        let env = if syl < 0.8 && !pause {
            (PI * syl / 0.8).sin()
        } else {
            0.0
        };
        let vowel = (t * 4.0).floor() as usize % 3;
        let (a, b) = [(700.0, 1200.0), (400.0, 2000.0), (300.0, 900.0)][vowel];
        let v = reson(&mut f1, pulse, a, 90.0) * 0.6 + reson(&mut f2, pulse, b, 120.0) * 0.4;
        *o = (v * env * 0.05) as f32;
    }
    out
}

#[test]
fn low_cut_takes_out_rumble_and_leaves_the_voice() {
    let (_d, st) = store();
    let n = SR as usize * 2;
    for (freq, want_db) in [(25.0, -30.0), (40.0, -20.0), (1000.0, 0.0), (5000.0, 0.0)] {
        let s = Sequence::from_samples(&st, SR, &[tone(n, freq, 0.5, SR)]).unwrap();
        let out = edit::process_range(&st, &s, 0, n, &mut LowCut::new(80.0, SR)).unwrap();
        let (a, b) = (
            &s.read(&st, SR as usize, n).unwrap()[0],
            &out.read(&st, SR as usize, n).unwrap()[0],
        );
        let change = rms_db(b) - rms_db(a);
        if want_db < 0.0 {
            assert!(change < want_db, "{freq} Hz down only {change:.1} dB");
        } else {
            assert!(change.abs() < 0.05, "{freq} Hz changed {change:.2} dB");
        }
    }
    // chunk by chunk gives the same as all at once (the filter keeps its state)
    let x = noise(10_000, 0.5, 1);
    let mut whole = vec![x.clone()];
    LowCut::new(80.0, SR).process(&mut whole);
    let mut f = LowCut::new(80.0, SR);
    let mut parts: Vec<f32> = Vec::new();
    for c in x.chunks(777) {
        let mut ch = vec![c.to_vec()];
        f.process(&mut ch);
        parts.extend(&ch[0]);
    }
    assert_eq!(parts, whole[0]);
}

#[test]
fn noise_reduction_lowers_steady_noise_and_keeps_the_length() {
    let (_d, st) = store();
    let n = SR as usize * 3;
    let hiss = noise(n, 0.03, 7);
    let s = Sequence::from_samples(&st, SR, std::slice::from_ref(&hiss)).unwrap();
    let full = reduce_noise(&st, &s, 0, n, 1.0).unwrap();
    assert_eq!(full.len(), n);
    let tail = |q: &Sequence| q.read(&st, SR as usize, n).unwrap()[0].clone();
    let before = rms_db(&tail(&s));
    let drop_full = before - rms_db(&tail(&full));
    assert!(drop_full > 15.0, "noise down only {drop_full:.1} dB");
    // half strength keeps half of the original: about 6 dB less
    let half = reduce_noise(&st, &s, 0, n, 0.5).unwrap();
    let drop_half = before - rms_db(&tail(&half));
    assert!(
        (4.0..8.0).contains(&drop_half),
        "half strength: {drop_half:.1} dB"
    );
    // nothing outside the range changes, and the length stays at another rate too
    let (a, b) = (SR as usize, 2 * SR as usize);
    let part = reduce_noise(&st, &s, a, b, 1.0).unwrap();
    let (o, i) = (part.read(&st, 0, n).unwrap(), s.read(&st, 0, n).unwrap());
    assert_eq!(o[0][..a], i[0][..a]);
    assert_eq!(o[0][b..], i[0][b..]);
    let r44 = Sequence::from_samples(
        &st,
        44_100,
        &[noise(44_100 * 2, 0.03, 3), noise(44_100 * 2, 0.03, 4)],
    )
    .unwrap();
    let c44 = reduce_noise(&st, &r44, 10_000, 70_000, 1.0).unwrap();
    assert_eq!(
        (c44.len(), c44.sample_rate, c44.channels),
        (r44.len(), 44_100, 2)
    );
}

#[test]
fn noise_reduction_keeps_a_voice_in_time_and_at_its_level() {
    let (_d, st) = store();
    let n = SR as usize * 4;
    let v = voice(n);
    let hiss = noise(n, 0.004, 9);
    let mixed: Vec<f32> = v.iter().zip(&hiss).map(|(a, b)| a + b).collect();
    let s = Sequence::from_samples(&st, SR, &[mixed]).unwrap();
    let out = reduce_noise(&st, &s, 0, n, 1.0)
        .unwrap()
        .read(&st, 0, n)
        .unwrap()[0]
        .clone();
    // the best match with the clean voice is with no shift at all
    let (a, b) = (SR as usize, 3 * SR as usize);
    let corr = |lag: i64| -> f64 {
        (a..b)
            .map(|i| v[i] as f64 * out[(i as i64 + lag) as usize] as f64)
            .sum()
    };
    let best = (-600..=600)
        .max_by(|x, y| corr(*x).total_cmp(&corr(*y)))
        .unwrap();
    // the filtering may move the peak by a sample; a wrong alignment would be a whole frame (480)
    assert!(
        best.abs() <= 2,
        "the cleaned voice is shifted by {best} samples"
    );
    // the voice keeps its level and the pauses between sentences get much quieter
    let level = rms_db(&out[a..b]) - rms_db(&v[a..b]);
    assert!(level.abs() < 3.0, "voice level changed {level:.1} dB");
    let gap = |x: &[f32]| {
        // the end of each left-out syllable (slots 3, 7, 11, 15): 0.15 s after the last one
        let mut g = Vec::new();
        for k in [3, 7, 11, 15] {
            let s0 = (k as f64 * 0.25 * SR as f64) as usize + (0.15 * SR as f64) as usize;
            g.extend_from_slice(&x[s0..s0 + (0.1 * SR as f64) as usize]);
        }
        rms_db(&g)
    };
    let noisy = s.read(&st, 0, n).unwrap()[0].clone();
    assert!(
        gap(&noisy) - gap(&out) > 10.0,
        "gaps: {:.1} -> {:.1} dB",
        gap(&noisy),
        gap(&out)
    );
}
