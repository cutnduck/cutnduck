//! Export to MP3/WAV (decoded again and checked) and copying to export locations.

use std::f64::consts::PI;
use std::path::Path;
use std::sync::Arc;

use cutnduck_engine::decode;
use cutnduck_engine::export::{self, CopyResult, Format, Target};
use cutnduck_engine::loudness;
use cutnduck_engine::mix::{Mix, TrackKind};
use cutnduck_engine::player::{MixSource, SequenceSource};
use cutnduck_engine::seq::Sequence;
use cutnduck_engine::store::BlockStore;

const SR: u32 = 48_000;

fn sine(secs: f64, channels: usize, freq: f64, amp: f64, sr: u32) -> Vec<Vec<f32>> {
    let n = (secs * sr as f64) as usize;
    (0..channels)
        .map(|c| {
            (0..n)
                .map(|i| {
                    (amp * (2.0 * PI * freq * (1.0 + c as f64) * i as f64 / sr as f64).sin()) as f32
                })
                .collect()
        })
        .collect()
}

fn setup() -> (tempfile::TempDir, Arc<BlockStore>) {
    let d = tempfile::tempdir().unwrap();
    let st = Arc::new(BlockStore::open(d.path().join("b")).unwrap());
    (d, st)
}

fn src(st: &Arc<BlockStore>, ch: &[Vec<f32>], sr: u32) -> SequenceSource {
    SequenceSource {
        store: st.clone(),
        seq: Sequence::from_samples(st, sr, ch).unwrap(),
    }
}

fn crossings(x: &[f32]) -> usize {
    x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count()
}

fn no_temp_files(dir: &Path) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        assert!(
            !n.contains("tmp") && !n.ends_with(".part"),
            "left behind: {n}"
        );
    }
}

#[test]
fn mp3_stereo_decodes_back_to_the_same_sound() {
    let (d, st) = setup();
    let mut s = src(&st, &sine(10.0, 2, 1000.0, 0.5, SR), SR);
    let path = d.path().join("wiadomości.mp3");
    let mut calls = 0;
    let r = export::export(
        &mut s,
        0,
        usize::MAX,
        Format::Mp3 { kbps: 320 },
        &path,
        &mut |p| {
            calls += 1;
            assert!((0.0..=1.0).contains(&p));
            true
        },
    )
    .unwrap()
    .unwrap();
    assert!(calls > 1, "progress reported");
    let expected = 320_000.0 / 8.0 * 10.0;
    assert!(
        (r.bytes as f64 - expected).abs() / expected < 0.03,
        "{} bytes for 10 s at 320 kbps",
        r.bytes
    );
    let back = decode::decode_file(&path).unwrap();
    assert_eq!((back.sample_rate, back.ch.len()), (SR, 2));
    assert_eq!(
        back.ch[0].len(),
        480_000,
        "the same length (the encoder's delay and padding trimmed exactly)"
    );
    let mid = |c: usize| &back.ch[c][96_000..384_000]; // 6 s from the middle
    assert!(
        (crossings(mid(0)) as i64 - 6000).abs() <= 2,
        "left still 1 kHz"
    );
    assert!(
        (crossings(mid(1)) as i64 - 12_000).abs() <= 2,
        "right still 2 kHz (channels not swapped or mixed)"
    );
    let peak = mid(0).iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!((peak - 0.5).abs() < 0.02, "level {peak}");
    no_temp_files(d.path());
}

/// A quiet tone with single-sample clicks near both ends: after MP3 and back they must be at
/// the same samples and the length must match, at both rates and in mono and stereo.
#[test]
fn mp3_keeps_the_length_and_the_timing_at_both_ends() {
    for (sr, chans, kbps) in [(48_000, 2, 320), (48_000, 1, 192), (44_100, 2, 128)] {
        let (d, st) = setup();
        let n = 2 * sr as usize + 123; // not a whole number of MP3 frames
        let clicks = [sr as usize / 10, n - sr as usize / 10, n - 1000];
        let mut ch = sine(n as f64 / sr as f64, chans, 300.0, 0.05, sr);
        for c in &mut ch {
            c.resize(n, 0.0);
            for &at in &clicks {
                c[at] += 0.9;
            }
        }
        let mut s = src(&st, &ch, sr);
        let path = d.path().join("klik.mp3");
        export::export(&mut s, 0, usize::MAX, Format::Mp3 { kbps }, &path, &mut |_| true)
            .unwrap()
            .unwrap();
        let back = decode::decode_file(&path).unwrap();
        let x = &back.ch[0];
        assert_eq!(x.len(), n, "{sr} Hz, {chans} ch: length");
        let found: Vec<usize> = (1..x.len() - 1)
            .filter(|&i| (x[i] - (x[i - 1] + x[i + 1]) / 2.0).abs() > 0.4)
            .collect();
        assert_eq!(found, clicks, "{sr} Hz, {chans} ch: clicks moved or lost");
    }
}

#[test]
fn mono_stays_mono_and_44k1_is_accepted() {
    let (d, st) = setup();
    let mut s = src(&st, &sine(3.0, 1, 440.0, 0.3, 44_100), 44_100);
    let path = d.path().join("mono.mp3");
    export::export(
        &mut s,
        0,
        usize::MAX,
        Format::Mp3 { kbps: 128 },
        &path,
        &mut |_| true,
    )
    .unwrap()
    .unwrap();
    let back = decode::decode_file(&path).unwrap();
    assert_eq!((back.sample_rate, back.ch.len()), (44_100, 1));
}

#[test]
fn mp3_refuses_rates_it_cannot_do() {
    let (d, st) = setup();
    let mut s = src(&st, &sine(1.0, 2, 440.0, 0.3, 22_050), 22_050);
    let path = d.path().join("x.mp3");
    assert!(
        export::export(
            &mut s,
            0,
            usize::MAX,
            Format::Mp3 { kbps: 320 },
            &path,
            &mut |_| true
        )
        .is_err()
    );
    assert!(!path.exists());
    no_temp_files(d.path());
}

#[test]
fn wav_exports_a_range_exactly() {
    let (d, st) = setup();
    let audio = sine(4.0, 2, 300.0, 0.6, SR);
    let mut s = src(&st, &audio, SR);
    for (fmt, tol) in [
        (Format::Wav16, 3.0 / 32768.0),
        (Format::Wav24, 1.0 / 8_000_000.0),
    ] {
        let path = d.path().join(format!("{fmt:?}.wav"));
        export::export(&mut s, 48_000, 144_000, fmt, &path, &mut |_| true)
            .unwrap()
            .unwrap();
        let back = decode::decode_file(&path).unwrap();
        assert_eq!(back.ch[0].len(), 96_000);
        let worst = back.ch[1]
            .iter()
            .zip(&audio[1][48_000..144_000])
            .map(|(a, b)| (a - b).abs())
            .fold(0f32, f32::max);
        assert!(worst <= tol, "{fmt:?}: {worst}");
    }
}

#[test]
fn cancel_leaves_nothing_behind_and_keeps_an_existing_file() {
    let (d, st) = setup();
    let mut s = src(&st, &sine(20.0, 2, 500.0, 0.5, SR), SR);
    let path = d.path().join("miks.mp3");
    std::fs::write(&path, b"previous export").unwrap();
    let r = export::export(
        &mut s,
        0,
        usize::MAX,
        Format::Mp3 { kbps: 192 },
        &path,
        &mut |p| p < 0.5,
    )
    .unwrap();
    assert!(r.is_none());
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"previous export",
        "untouched"
    );
    no_temp_files(d.path());
}

#[test]
fn the_mix_exports_at_minus_23_lufs() {
    let (d, st) = setup();
    let mut mix = Mix::new(SR);
    let v = mix.add_track(TrackKind::Voice, "Głos 1").unwrap();
    let m = mix.add_track(TrackKind::Music, "Muzyka 1").unwrap();
    mix.add_clip(
        v,
        Sequence::from_samples(&st, SR, &sine(8.0, 1, 250.0, 0.6, SR)).unwrap(),
        "v",
        None,
        0,
        None,
    )
    .unwrap();
    mix.add_clip(
        m,
        Sequence::from_samples(&st, SR, &sine(3.0, 2, 110.0, 0.4, SR)).unwrap(),
        "m",
        None,
        0,
        None,
    )
    .unwrap();
    let duck = mix.ducking(&st).unwrap();
    let level = mix.measure_output(&st, &duck).unwrap();
    let len = mix.len();
    let mut source = MixSource {
        store: st.clone(),
        mix: Arc::new(mix),
        ducking: Arc::new(duck),
        gain: level.gain,
    };
    let path = d.path().join(export::file_name(
        "Wiadomości 8:00",
        Format::Mp3 { kbps: 320 },
    ));
    assert!(path.ends_with("Wiadomości 8.00.mp3"));
    export::export(
        &mut source,
        0,
        len,
        Format::Mp3 { kbps: 320 },
        &path,
        &mut |_| true,
    )
    .unwrap()
    .unwrap();
    let back = decode::store_decoded(&st, decode::decode_file(&path).unwrap(), None).unwrap();
    let r = loudness::measure(&st, &back, 0, back.len()).unwrap();
    assert!(
        (r.integrated + 23.0).abs() < 0.2,
        "{} LUFS after MP3",
        r.integrated
    );
}

#[test]
fn copies_never_overwrite_and_report_each_location() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("Wiadomości 8.00.mp3");
    std::fs::write(&file, b"audio").unwrap();
    let a = d.path().join("emisja");
    let b = d.path().join("archiwum");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::write(a.join("Wiadomości 8.00.mp3"), b"someone else's").unwrap();
    let missing = d.path().join("niepodłączony dysk");

    let res = export::copy_to_all(&file, &[&a, &missing, &b]);
    assert_eq!(
        res[0],
        CopyResult::Copied(a.join("Wiadomości 8.00 (2).mp3"))
    );
    assert!(matches!(&res[1], CopyResult::Failed(m) if m.contains("not available")));
    assert_eq!(res[2], CopyResult::Copied(b.join("Wiadomości 8.00.mp3")));
    assert_eq!(
        std::fs::read(a.join("Wiadomości 8.00.mp3")).unwrap(),
        b"someone else's",
        "not overwritten"
    );
    assert_eq!(
        export::copy_to(&file, &a).unwrap(),
        a.join("Wiadomości 8.00 (3).mp3")
    );
    no_temp_files(&a);
    no_temp_files(&b);
}

#[test]
fn settings_round_trip() {
    let d = tempfile::tempdir().unwrap();
    assert!(export::load_targets_from(d.path()).is_empty());
    let t = vec![
        Target {
            name: "Emisja".into(),
            folder: "//serwer/emisja".into(),
            checked: true,
        },
        Target {
            name: "Archiwum".into(),
            folder: "/mnt/archiwum".into(),
            checked: false,
        },
    ];
    export::save_targets_to(d.path(), &t).unwrap();
    assert_eq!(export::load_targets_from(d.path()), t);
    assert_eq!(
        Format::from_setting("mp3-320"),
        Some(Format::Mp3 { kbps: 320 })
    );
    assert_eq!(Format::from_setting("wav24"), Some(Format::Wav24));
    assert_eq!(Format::from_setting("mp3-100"), None);
}
