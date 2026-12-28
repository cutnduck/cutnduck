//! Checks the engine against the HTML prototype's results (its functions are ported below as
//! plain in-memory reference implementations) and against the EBU loudness test cases.

use std::collections::HashSet;
use std::f64::consts::PI;

use cutnduck_engine::doc::Document;
use cutnduck_engine::dsp::{Compressor, CompressorParams, Processor};
use cutnduck_engine::seq::Sequence;
use cutnduck_engine::store::{BLOCK_FRAMES, BlockStore};
use cutnduck_engine::{decode, edit, loudness, session};

const SR: u32 = 48_000;

fn store() -> (tempfile::TempDir, BlockStore) {
    let dir = tempfile::tempdir().unwrap();
    let s = BlockStore::open(dir.path().join("blocks")).unwrap();
    (dir, s)
}

/// Deterministic noise-like test signal (different per channel).
fn signal(frames: usize, channels: usize) -> Vec<Vec<f32>> {
    (0..channels)
        .map(|c| {
            let mut x: u32 = 12345 + c as u32 * 999;
            (0..frames)
                .map(|i| {
                    x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                    let noise = (x >> 8) as f32 / (1 << 24) as f32 - 0.5;
                    0.5 * (2.0 * PI * 220.0 * i as f64 / SR as f64).sin() as f32 + 0.3 * noise
                })
                .collect()
        })
        .collect()
}

fn sine(frames: usize, channels: usize, freq: f64, amp: f64, sr: u32) -> Vec<Vec<f32>> {
    let c: Vec<f32> = (0..frames)
        .map(|i| (amp * (2.0 * PI * freq * i as f64 / sr as f64).sin()) as f32)
        .collect();
    vec![c; channels]
}

// ---- the prototype's functions, ported literally ----

fn proto_cut(ch: &[Vec<f32>], sr: u32, s: usize, e: usize) -> Vec<Vec<f32>> {
    let n = ch[0].len();
    let xf = ((sr as f64 * 0.005).round() as usize).min(s).min(n - e);
    ch.iter()
        .map(|a| {
            let mut o = a[..s - xf].to_vec();
            for i in 0..xf {
                let t = (i as f64 + 0.5) / xf as f64 * PI / 2.0;
                o.push((a[s - xf + i] as f64 * t.cos() + a[e + i] as f64 * t.sin()) as f32);
            }
            o.extend_from_slice(&a[e + xf..]);
            o
        })
        .collect()
}

fn proto_compress(ch: &[Vec<f32>], p: &CompressorParams, sr: f64) -> Vec<Vec<f32>> {
    let mut o = ch.to_vec();
    let a_a = (-1.0 / (p.attack_ms.max(0.1) / 1000.0 * sr)).exp();
    let a_r = (-1.0 / (p.release_ms.max(1.0) / 1000.0 * sr)).exp();
    let slope = 1.0 / p.ratio.max(1.0) - 1.0;
    let knee = p.knee_db.max(0.0);
    let mk = 10f64.powf(p.makeup_db / 20.0);
    let mut env = 0.0;
    for i in 0..o[0].len() {
        let x = o.iter().fold(0f64, |m, c| m.max(c[i].abs() as f64));
        let xdb = if x > 1e-9 { 20.0 * x.log10() } else { -180.0 };
        let over = xdb - p.threshold_db;
        let gr = if 2.0 * over < -knee {
            0.0
        } else if knee > 0.0 && 2.0 * over.abs() <= knee {
            slope * (over + knee / 2.0).powi(2) / (2.0 * knee)
        } else {
            slope * over
        };
        env = if gr < env {
            a_a * env + (1.0 - a_a) * gr
        } else {
            a_r * env + (1.0 - a_r) * gr
        };
        let g = 10f64.powf(env / 20.0) * mk;
        for c in o.iter_mut() {
            c[i] = (c[i] as f64 * g) as f32;
        }
    }
    o
}

fn assert_close(a: &[Vec<f32>], b: &[Vec<f32>], tol: f32) {
    assert_eq!(a.len(), b.len(), "channel count");
    for (x, y) in a.iter().zip(b) {
        assert_eq!(x.len(), y.len(), "length");
        let worst = x
            .iter()
            .zip(y)
            .map(|(p, q)| (p - q).abs())
            .fold(0f32, f32::max);
        assert!(worst <= tol, "max difference {worst} > {tol}");
    }
}

// ---- block store ----

#[test]
fn store_roundtrip_reopen_and_gc() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("b");
    let ids;
    {
        let s = BlockStore::open(&p).unwrap();
        ids = vec![
            s.write(vec![vec![1.0, 2.0], vec![3.0, 4.0]]).unwrap(),
            s.write(vec![vec![5.0]]).unwrap(),
        ];
    }
    let s = BlockStore::open(&p).unwrap(); // reopen, as after a crash
    assert_eq!(
        s.get(ids[0]).unwrap().ch,
        vec![vec![1.0, 2.0], vec![3.0, 4.0]]
    );
    let new = s.write(vec![vec![9.0]]).unwrap();
    assert!(new > ids[1], "ids continue after reopening");
    let live: HashSet<_> = [ids[0]].into();
    assert_eq!(s.collect_garbage(&live).unwrap(), 2);
    assert_eq!(s.ids().unwrap(), vec![ids[0]]);
}

#[test]
fn sequence_reads_back_exactly_across_blocks() {
    let (_d, st) = store();
    let n = BLOCK_FRAMES * 2 + 1234;
    let src = signal(n, 2);
    let seq = Sequence::from_samples(&st, SR, &src).unwrap();
    assert_eq!(seq.len(), n);
    assert_eq!(seq.pieces.len(), 3);
    assert_eq!(seq.read(&st, 0, n).unwrap(), src);
    let (a, b) = (BLOCK_FRAMES - 10, BLOCK_FRAMES * 2 + 5); // spans three blocks
    let part = seq.read(&st, a, b).unwrap();
    assert_eq!(part[1], src[1][a..b].to_vec());
}

// ---- cut ----

#[test]
fn cut_matches_prototype_and_writes_only_the_crossfade() {
    let (_d, st) = store();
    let n = BLOCK_FRAMES * 3;
    let src = signal(n, 2);
    let seq = Sequence::from_samples(&st, SR, &src).unwrap();
    let before = st.ids().unwrap().len();

    let (s, e) = (100_000, 250_000); // across a block boundary
    let out = edit::cut(&st, &seq, s, e).unwrap();
    let xf = 240; // 5 ms at 48 kHz
    assert_eq!(out.len(), n - (e - s) - xf);
    assert_close(
        &out.read(&st, 0, out.len()).unwrap(),
        &proto_cut(&src, SR, s, e),
        1e-6,
    );
    assert_eq!(
        st.ids().unwrap().len(),
        before + 1,
        "a cut adds only one small crossfade block"
    );
    assert_eq!(
        seq.read(&st, 0, n).unwrap(),
        src,
        "the original sequence is untouched"
    );
}

#[test]
fn cut_at_the_edges_and_repeated_cuts() {
    let (_d, st) = store();
    let n = 300_000;
    let mut reference = signal(n, 1);
    let mut seq = Sequence::from_samples(&st, SR, &reference).unwrap();
    // start of file (no audio before: no crossfade), end of file, and a series in the middle
    for (s, e) in [
        (0, 5_000),
        (280_000, 295_000),
        (10_000, 10_100),
        (50_000, 120_000),
        (1, 2),
    ] {
        let len = reference[0].len();
        let (s, e) = (s.min(len), e.min(len));
        reference = proto_cut(&reference, SR, s, e);
        seq = edit::cut(&st, &seq, s, e).unwrap();
        assert_close(&seq.read(&st, 0, seq.len()).unwrap(), &reference, 1e-6);
    }
}

// ---- processing ----

#[test]
fn normalize_peak_reaches_minus_1_dbfs() {
    let (_d, st) = store();
    let src = sine(SR as usize * 3, 2, 440.0, 0.25, SR);
    let seq = Sequence::from_samples(&st, SR, &src).unwrap();
    let out = edit::normalize_peak(&st, &seq, 0, seq.len(), -1.0).unwrap();
    let p = edit::peak(&st, &out, 0, out.len()).unwrap();
    assert!((p - 0.891_251).abs() < 1e-5, "peak {p}");
}

#[test]
fn normalize_only_touches_the_selected_range() {
    let (_d, st) = store();
    let src = sine(BLOCK_FRAMES * 3, 1, 440.0, 0.25, SR);
    let seq = Sequence::from_samples(&st, SR, &src).unwrap();
    let (s, e) = (BLOCK_FRAMES + 100, BLOCK_FRAMES + 50_000);
    let out = edit::normalize_peak(&st, &seq, s, e, -1.0).unwrap();
    let a = out.read(&st, 0, out.len()).unwrap();
    assert_eq!(a[0][..s], src[0][..s]);
    assert_eq!(a[0][e..], src[0][e..]);
    // untouched blocks are shared, not copied
    let shared = out
        .blocks()
        .filter(|b| seq.blocks().any(|x| x == *b))
        .count();
    assert!(shared >= 2, "unchanged blocks are reused");
}

#[test]
fn compressor_matches_prototype_across_chunks() {
    let (_d, st) = store();
    let src = signal(BLOCK_FRAMES * 2 + 777, 2);
    let seq = Sequence::from_samples(&st, SR, &src).unwrap();
    let p = CompressorParams::default();
    let out = edit::process_range(&st, &seq, 0, seq.len(), &mut Compressor::new(&p, SR)).unwrap();
    assert_close(
        &out.read(&st, 0, out.len()).unwrap(),
        &proto_compress(&src, &p, SR as f64),
        1e-6,
    );

    // processing in odd-sized chunks gives the same result (state carries over)
    let mut c = Compressor::new(&p, SR);
    let mut chunked: Vec<Vec<f32>> = vec![Vec::new(); 2];
    for start in (0..src[0].len()).step_by(1000) {
        let end = (start + 1000).min(src[0].len());
        let mut part: Vec<Vec<f32>> = src.iter().map(|ch| ch[start..end].to_vec()).collect();
        c.process(&mut part);
        for (o, x) in chunked.iter_mut().zip(part) {
            o.extend(x);
        }
    }
    assert_close(&chunked, &proto_compress(&src, &p, SR as f64), 1e-6);
}

// ---- undo ----

#[test]
fn undo_redo_restores_audio_and_garbage_collection_keeps_history() {
    let (_d, st) = store();
    let src = signal(200_000, 2);
    let mut doc = Document::new("test.wav", Sequence::from_samples(&st, SR, &src).unwrap());
    let original = doc.current.read(&st, 0, doc.current.len()).unwrap();

    doc.apply(edit::cut(&st, &doc.current, 10_000, 50_000).unwrap());
    let after_cut = doc.current.read(&st, 0, doc.current.len()).unwrap();
    doc.apply(edit::normalize_peak(&st, &doc.current, 0, doc.current.len(), -1.0).unwrap());

    // garbage collection must not delete anything the history still needs
    let mut live = HashSet::new();
    doc.live_blocks(&mut live);
    st.collect_garbage(&live).unwrap();

    assert!(doc.undo());
    assert_eq!(
        doc.current.read(&st, 0, doc.current.len()).unwrap(),
        after_cut
    );
    assert!(doc.undo());
    assert_eq!(
        doc.current.read(&st, 0, doc.current.len()).unwrap(),
        original
    );
    assert!(!doc.undo());
    assert!(doc.redo() && doc.redo());
    assert!(!doc.redo());
    let p = edit::peak(&st, &doc.current, 0, doc.current.len()).unwrap();
    assert!((p - 0.891_251).abs() < 1e-5);

    // a new edit clears redo
    assert!(doc.undo());
    doc.apply(edit::cut(&st, &doc.current, 0, 1000).unwrap());
    assert!(!doc.can_redo());
}

// ---- loudness (EBU Tech 3341 cases, as checked in the prototype) ----

/// A field recorder's float WAV can peak around -50 dBFS: most of it is then below the
/// -70 LUFS gate. It must measure as the same recording at a normal level, minus the gain.
#[test]
fn loudness_of_very_quiet_recordings() {
    let (_d, st) = store();
    let sr = 48_000;
    let make = |amp_db: f64| {
        // 1 s loud, 1 s 6 dB softer, like speech with quieter words
        let loud = 10f64.powf(amp_db / 20.0);
        let mut ch = sine(sr as usize * 20, 1, 440.0, loud, sr);
        for (i, x) in ch[0].iter_mut().enumerate() {
            if (i / sr as usize) % 2 == 1 {
                *x *= 0.5;
            }
        }
        Sequence::from_samples(&st, sr, &ch).unwrap()
    };
    let normal = make(-10.0);
    let quiet = make(-65.0); // the softer seconds fall below -70 LUFS
    let a = loudness::measure(&st, &normal, 0, normal.len()).unwrap();
    let b = loudness::measure(&st, &quiet, 0, quiet.len()).unwrap();
    assert!(
        (b.integrated - (a.integrated - 55.0)).abs() < 0.1,
        "{} vs {}",
        b.integrated,
        a.integrated
    );
    assert!((b.range - a.range).abs() < 0.1);
    assert!((b.sample_peak_db + 65.0).abs() < 0.01); // peaks are measured as they are
}

#[test]
fn loudness_ebu_reference_tones() {
    let (_d, st) = store();
    for sr in [48_000, 44_100] {
        // stereo 1 kHz sine at -23 dBFS for 20 s -> -23.0 LUFS
        let amp = 10f64.powf(-23.0 / 20.0);
        let seq =
            Sequence::from_samples(&st, sr, &sine(sr as usize * 20, 2, 1000.0, amp, sr)).unwrap();
        let r = loudness::measure(&st, &seq, 0, seq.len()).unwrap();
        assert!(
            (r.integrated + 23.0).abs() <= 0.1,
            "{sr} Hz: {} LUFS",
            r.integrated
        );
        assert!((r.sample_peak_db + 23.0).abs() < 0.01);

        // -33 dBFS -> -33.0 LUFS
        let amp = 10f64.powf(-33.0 / 20.0);
        let seq =
            Sequence::from_samples(&st, sr, &sine(sr as usize * 20, 2, 1000.0, amp, sr)).unwrap();
        let r = loudness::measure(&st, &seq, 0, seq.len()).unwrap();
        assert!(
            (r.integrated + 33.0).abs() <= 0.1,
            "{sr} Hz: {} LUFS",
            r.integrated
        );
    }
}

#[test]
fn loudness_range_ebu_3342_case1() {
    // 20 s at -20 dBFS then 20 s at -30 dBFS (1 kHz stereo) -> LRA 10 LU
    let (_d, st) = store();
    let mut a = sine(SR as usize * 20, 2, 1000.0, 10f64.powf(-20.0 / 20.0), SR);
    let b = sine(SR as usize * 20, 2, 1000.0, 10f64.powf(-30.0 / 20.0), SR);
    for (x, y) in a.iter_mut().zip(b) {
        x.extend(y);
    }
    let seq = Sequence::from_samples(&st, SR, &a).unwrap();
    let r = loudness::measure(&st, &seq, 0, seq.len()).unwrap();
    assert!((r.range - 10.0).abs() <= 1.0, "LRA {}", r.range);
}

#[test]
fn true_peak_exceeds_sample_peak_for_intersample_peaks() {
    // a sine at fs/4 sampled 45 degrees off its peaks: sample peak -3.01 dB below the true peak
    let (_d, st) = store();
    let c: Vec<f32> = (0..SR as usize * 2)
        .map(|i| (2.0 * PI * (i as f64 / 4.0 + 0.125)).sin() as f32)
        .collect();
    let seq = Sequence::from_samples(&st, SR, &[c.clone(), c]).unwrap();
    let r = loudness::measure(&st, &seq, 0, seq.len()).unwrap();
    assert!(
        (r.sample_peak_db + 3.01).abs() < 0.05,
        "sample peak {}",
        r.sample_peak_db
    );
    assert!(r.true_peak_db > -0.5, "true peak {}", r.true_peak_db);
}

#[test]
fn normalize_loudness_reaches_target() {
    let (_d, st) = store();
    let seq = Sequence::from_samples(&st, SR, &signal(SR as usize * 10, 2)).unwrap();
    let (out, before) = edit::normalize_loudness(&st, &seq, 0, seq.len(), -23.0).unwrap();
    assert!(before.integrated.is_finite());
    let after = loudness::measure(&st, &out, 0, out.len()).unwrap();
    assert!(
        (after.integrated + 23.0).abs() < 0.05,
        "{}",
        after.integrated
    );
}

// ---- decoding ----

fn write_wav(path: &std::path::Path, sr: u32, ch: &[Vec<f32>]) {
    let spec = hound::WavSpec {
        channels: ch.len() as u16,
        sample_rate: sr,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for i in 0..ch[0].len() {
        for c in ch {
            w.write_sample((c[i] * 32767.0).round() as i16).unwrap();
        }
    }
    w.finalize().unwrap();
}

#[test]
fn import_wav_same_rate_is_exact() {
    let (d, st) = store();
    let src = sine(SR as usize, 2, 440.0, 0.5, SR);
    let path = d.path().join("glos.wav");
    write_wav(&path, SR, &src);
    let seq = decode::import_file(&st, &path, SR).unwrap();
    assert_eq!((seq.len(), seq.channels), (SR as usize, 2));
    assert_close(
        &seq.read(&st, 0, seq.len()).unwrap(),
        &src,
        1.0 / 32767.0 + 1e-6,
    );
}

#[test]
fn import_resamples_44100_to_48000() {
    let (d, st) = store();
    let src = sine(44_100 * 2, 1, 1000.0, 0.5, 44_100);
    let path = d.path().join("podklad.wav");
    write_wav(&path, 44_100, &src);
    let seq = decode::import_file(&st, &path, SR).unwrap();
    assert_eq!(seq.channels, 1);
    assert!(
        (seq.len() as i64 - 96_000).abs() <= 2,
        "length {}",
        seq.len()
    );
    // still a 1 kHz tone: count rising zero crossings in the middle second
    let a = &seq.read(&st, 24_000, 72_000).unwrap()[0];
    let crossings = a.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    assert!(
        (crossings as i64 - 1000).abs() <= 1,
        "{crossings} crossings"
    );
    let peak = a.iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!((peak - 0.5).abs() < 0.01, "level kept: {peak}");
}

#[test]
fn streamed_import_matches_converting_the_whole_file() {
    // the file is stored a piece at a time (never whole in memory): it must come out as the
    // whole-file conversion does, over several blocks, with the exact length
    let (d, st) = store();
    let n = BLOCK_FRAMES * 3 + 12_345; // 44.1 kHz frames, several blocks
    let mut src = sine(n, 2, 523.25, 0.4, 44_100);
    for (i, v) in src[1].iter_mut().enumerate() {
        *v = 0.3 * (i as f32 * 0.0137).sin(); // a different right channel
    }
    let path = d.path().join("muzyka.wav");
    write_wav(&path, 44_100, &src);
    let streamed = decode::import_file(&st, &path, SR).unwrap();
    let whole = decode::resample(&decode::decode_file(&path).unwrap().ch, 44_100, SR).unwrap();
    let want = (n as f64 * SR as f64 / 44_100.0).round() as usize;
    assert_eq!(streamed.len(), want, "exact length");
    assert_eq!(whole[0].len(), want);
    let got = streamed.read(&st, 0, streamed.len()).unwrap();
    // compare away from the very ends, where the two converters may round differently
    let (a, b) = (1_000, want - 1_000);
    let cut = |ch: &[Vec<f32>]| ch.iter().map(|c| c[a..b].to_vec()).collect::<Vec<_>>();
    assert_close(&cut(&got), &cut(&whole), 1e-6);
    // and it is the tone it should be, in time (no shift from the resampler's delay)
    let ideal: Vec<f32> = (a..b)
        .map(|i| 0.4 * (2.0 * PI * 523.25 * i as f64 / SR as f64).sin() as f32)
        .collect();
    assert_close(&[got[0][a..b].to_vec()], &[ideal], 2e-4);
    // a stored clip converted to another rate gives the same
    let at_44 = decode::import(&st, &path, None).unwrap();
    assert_eq!(at_44.sample_rate, 44_100);
    let converted = decode::convert_rate(&st, &at_44, SR).unwrap();
    assert_eq!(converted.len(), want);
    assert_close(
        &cut(&converted.read(&st, 0, want).unwrap()),
        &cut(&got),
        1e-6,
    );
}

#[test]
fn import_rejects_non_audio() {
    let (d, st) = store();
    let path = d.path().join("notatka.mp3");
    std::fs::write(&path, b"this is not audio").unwrap();
    assert!(decode::import_file(&st, &path, SR).is_err());
}

// ---- sessions / crash recovery ----

#[test]
fn session_reopen_restores_document_and_discard_removes_it() {
    let root = tempfile::tempdir().unwrap();
    let src = signal(100_000, 2);
    let (dir, expected) = {
        let s = session::Session::create(root.path()).unwrap();
        let mut doc = Document::new(
            "glos.wav",
            Sequence::from_samples(s.store(), SR, &src).unwrap(),
        );
        doc.apply(edit::cut(s.store(), &doc.current, 1000, 2000).unwrap());
        s.save(&doc).unwrap();
        let expected = doc.current.read(s.store(), 0, doc.current.len()).unwrap();
        (s.dir().to_path_buf(), expected)
    }; // dropped without discard = the app quit or crashed: the folder stays

    let left = session::leftovers(root.path()).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].dir, dir);
    assert!(left[0].saved_unix.is_some() && left[0].size_bytes > 0);

    let s = session::Session::open_dir(dir.clone()).unwrap();
    let mut doc: Document = s.load().unwrap().unwrap();
    assert_eq!(
        doc.current.read(s.store(), 0, doc.current.len()).unwrap(),
        expected
    );
    assert!(doc.undo(), "undo history survives too");
    assert_eq!(doc.current.len(), 100_000);
    assert!(
        session::Session::open_dir(dir.clone()).is_err(),
        "cannot open twice"
    );
    s.discard().unwrap();
    assert!(!dir.exists());
}

#[test]
fn prune_removes_oldest_leftovers_first() {
    let root = tempfile::tempdir().unwrap();
    let mut dirs = Vec::new();
    for i in 0..3 {
        let s = session::Session::create(root.path()).unwrap();
        Sequence::from_samples(s.store(), SR, &signal(50_000, 2)).unwrap();
        s.save(&i).unwrap();
        dirs.push(s.dir().to_path_buf());
        std::thread::sleep(std::time::Duration::from_millis(1100)); // distinct save times
    }
    let one = session::leftovers(root.path()).unwrap()[0].size_bytes;
    let removed = session::prune(root.path(), one * 2).unwrap();
    assert_eq!(removed, vec![dirs[0].clone()]);
    assert!(dirs[1].exists() && dirs[2].exists());
}

// ---- step 2: marks, overview, WAV writing ----

use cutnduck_engine::edit::CutMap;
use cutnduck_engine::marks::{self, Marks};
use cutnduck_engine::overview::{BUCKET, Overview};
use cutnduck_engine::wav::{self, WavFormat};

/// The prototype's cutRange position map.
fn proto_map(sr: u32, n: usize, s: usize, e: usize, p: usize) -> usize {
    let xf = ((sr as f64 * 0.005).round() as usize).min(s).min(n - e);
    if p < s {
        p
    } else if p < e {
        s - xf
    } else {
        p - (e - s) - xf
    }
}

#[test]
fn cut_map_matches_prototype() {
    let n = 100_000;
    for (s, e) in [(0, 10), (50, 2000), (10_000, 20_000), (99_000, 100_000)] {
        let m = CutMap::new(SR, n, s, e);
        for p in [
            0, 1, 49, 50, 239, 240, 5000, 10_000, 15_000, 19_999, 20_000, 99_999, 100_000,
        ] {
            assert_eq!(
                m.map(p),
                proto_map(SR, n, s, e, p),
                "cut {s}..{e}, position {p}"
            );
        }
    }
}

#[test]
fn marks_merge_add_and_unmark_like_the_prototype() {
    let mut m = Marks::from_ranges([(50, 60), (10, 20), (15, 30), (40, 40), (30, 35)]);
    assert_eq!(m.ranges(), &[(10, 35), (50, 60)]); // overlapping and touching joined, empty dropped
    m.add(55, 70);
    assert_eq!(m.ranges(), &[(10, 35), (50, 70)]);
    assert_eq!(m.total(), 45);
    m.remove_overlapping(34, 36); // unmark removes every mark it touches, whole
    assert_eq!(m.ranges(), &[(50, 70)]);
    m.remove_overlapping(0, 50); // touching at the edge does not count
    assert_eq!(m.ranges(), &[(50, 70)]);
}

#[test]
fn cut_marks_matches_prototype_and_maps_the_cursor() {
    let (_d, st) = store();
    let n = 400_000;
    let src = signal(n, 2);
    let seq = Sequence::from_samples(&st, SR, &src).unwrap();
    let m = Marks::from_ranges([(1000, 5000), (100_000, 180_000), (300_000, 300_100)]);
    let cursor = 250_000;

    // prototype: cut marks last-first, mapping the cursor through each cut
    let (mut reference, mut cur) = (src.clone(), cursor);
    for &(s, e) in m.ranges().iter().rev() {
        cur = proto_map(SR, reference[0].len(), s, e, cur);
        reference = proto_cut(&reference, SR, s, e);
    }
    let (out, new_cursor) = marks::cut_marks(&st, &seq, &m, cursor).unwrap();
    assert_close(&out.read(&st, 0, out.len()).unwrap(), &reference, 1e-6);
    assert_eq!(new_cursor, cur);
}

#[test]
fn undo_restores_marks_and_cursor_but_marking_alone_is_not_a_step() {
    let (_d, st) = store();
    let mut doc = Document::new(
        "x.wav",
        Sequence::from_samples(&st, SR, &signal(100_000, 1)).unwrap(),
    );
    doc.marks.add(1000, 2000);
    doc.marks.add(50_000, 60_000);
    doc.cursor = 70_000;
    assert!(!doc.can_undo(), "marking is not an undo step");
    let saved_marks = doc.marks.clone();

    let (seq, cursor) = marks::cut_marks(&st, &doc.current, &doc.marks, doc.cursor).unwrap();
    doc.apply_with(seq, Marks::default(), cursor);
    assert!(doc.marks.is_empty());
    assert!(doc.undo());
    assert_eq!(doc.marks, saved_marks);
    assert_eq!(doc.cursor, 70_000);
    assert_eq!(doc.current.len(), 100_000);
    assert!(doc.redo());
    assert!(doc.marks.is_empty());
    assert_eq!(doc.cursor, cursor);
}

#[test]
fn overview_matches_prototype_make_peaks() {
    let (_d, st) = store();
    let n = BLOCK_FRAMES + 1000; // last bucket partial, crosses a block
    let src = signal(n, 2);
    let seq = Sequence::from_samples(&st, SR, &src).unwrap();
    let o = Overview::build(&st, &seq).unwrap();
    assert_eq!(o.len(), n.div_ceil(BUCKET));
    for b in [0, 1, 511, 512, o.len() - 1] {
        let (a, e) = (b * BUCKET, ((b + 1) * BUCKET).min(n));
        let (mut lo, mut hi, mut s2) = (0f32, 0f32, 0f64);
        for ch in &src {
            for &v in &ch[a..e] {
                lo = lo.min(v);
                hi = hi.max(v);
                s2 += (v * v) as f64;
            }
        }
        assert_eq!((o.min[b], o.max[b]), (lo, hi), "bucket {b}");
        assert!((o.mean_sq[b] as f64 - s2 / ((e - a) * 2) as f64).abs() < 1e-6);
    }
    // a zoomed-out column covers whole buckets: its max is the max of those buckets
    let col = o.column(0, 4 * BUCKET).unwrap();
    assert_eq!(col.max, o.max[..4].iter().copied().fold(0.0, f32::max));
    assert_eq!(o.columns(-1000.0, 256.0, 10)[0], None, "left of the audio");
}

fn read_wav(path: &std::path::Path) -> (hound::WavSpec, Vec<Vec<f32>>) {
    let mut r = hound::WavReader::open(path).unwrap();
    let spec = r.spec();
    let c = spec.channels as usize;
    let flat: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().map(Result::unwrap).collect(),
        hound::SampleFormat::Int => {
            let scale = (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>()
                .map(|s| s.unwrap() as f32 / scale)
                .collect()
        }
    };
    let ch = (0..c)
        .map(|k| flat.iter().skip(k).step_by(c).copied().collect())
        .collect();
    (spec, ch)
}

#[test]
fn wav_write_all_formats_and_replace_original_safely() {
    let (d, st) = store();
    let src = sine(SR as usize, 2, 440.0, 0.7, SR);
    let seq = Sequence::from_samples(&st, SR, &src).unwrap();
    for (fmt, bits, tol) in [
        (WavFormat::Pcm16, 16, 3.0 / 32768.0), // dither ±1 LSB + rounding + 32767/32768 scale
        (WavFormat::Pcm24, 24, 1.0 / 8_000_000.0),
        (WavFormat::Float32, 32, 0.0),
    ] {
        let p = d.path().join(format!("out{bits}.wav"));
        wav::write(&st, &seq, &p, fmt).unwrap();
        let (spec, ch) = read_wav(&p);
        assert_eq!(
            (spec.channels, spec.sample_rate, spec.bits_per_sample),
            (2, SR, bits)
        );
        assert_close(&ch, &src, tol);
    }
    // saving over the file the clip came from: blocks hold their own copy, so this is safe
    let orig = d.path().join("glos.wav");
    write_wav(&orig, SR, &src);
    let imported = decode::import_file(&st, &orig, SR).unwrap();
    let edited = edit::cut(&st, &imported, 1000, 20_000).unwrap();
    wav::write(&st, &edited, &orig, WavFormat::Pcm16).unwrap();
    let (_, ch) = read_wav(&orig);
    assert_eq!(ch[0].len(), edited.len());
    let leftovers: Vec<_> = std::fs::read_dir(d.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("tmp"))
        .collect();
    assert!(leftovers.is_empty(), "no temporary file left behind");
}

#[test]
fn loudness_plan_warns_about_true_peak() {
    let (_d, st) = store();
    // -30 dBFS sine: about -30 LUFS, true peak about -30 dBTP
    let seq = Sequence::from_samples(
        &st,
        SR,
        &sine(SR as usize * 5, 2, 1000.0, 10f64.powf(-30.0 / 20.0), SR),
    )
    .unwrap();
    let r = loudness::measure(&st, &seq, 0, seq.len()).unwrap();
    let ok = edit::plan_loudness(&r, -23.0, -1.0).unwrap();
    assert!((ok.gain_db - 7.0).abs() < 0.2 && !ok.exceeds_limit);
    let too_loud = edit::plan_loudness(&r, -0.5, -1.0).unwrap();
    assert!(too_loud.exceeds_limit);
    let silent = Sequence::from_samples(&st, SR, &[vec![0.0; 48_000]]).unwrap();
    let r = loudness::measure(&st, &silent, 0, silent.len()).unwrap();
    assert!(edit::plan_loudness(&r, -23.0, -1.0).is_none());
}
