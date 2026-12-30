//! The mix and the player, checked against a literal port of the prototype's mixRender.

// the reference port keeps the prototype's index loops on purpose, to stay line-for-line
#![allow(clippy::needless_range_loop, clippy::chunks_exact_to_as_chunks)]

use std::f64::consts::PI;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cutnduck_engine::mix::{Mix, MixHistory, MixParams, OutputNormalization, TrackKind, Trim};
use cutnduck_engine::player::{Controller, MixSource, SequenceSource};
use cutnduck_engine::seq::Sequence;
use cutnduck_engine::store::BlockStore;

const SR: u32 = 48_000;

fn store() -> (tempfile::TempDir, Arc<BlockStore>) {
    let dir = tempfile::tempdir().unwrap();
    let s = Arc::new(BlockStore::open(dir.path().join("b")).unwrap());
    (dir, s)
}

/// "Speech": a tone switched on and off (so the ducking moves), mono or stereo.
fn speech(secs: f64, channels: usize, seed: u32) -> Vec<Vec<f32>> {
    let n = (secs * SR as f64) as usize;
    (0..channels)
        .map(|c| {
            (0..n)
                .map(|i| {
                    let t = i as f64 / SR as f64;
                    let on = ((t * 0.7 + seed as f64 * 0.31).sin() > -0.2) as u8 as f64;
                    (on * 0.4 * (2.0 * PI * (200.0 + 30.0 * c as f64 + seed as f64) * t).sin())
                        as f32
                })
                .collect()
        })
        .collect()
}

fn music(secs: f64, freq: f64) -> Vec<Vec<f32>> {
    let n = (secs * SR as f64) as usize;
    let l: Vec<f32> = (0..n)
        .map(|i| (0.3 * (2.0 * PI * freq * i as f64 / SR as f64).sin()) as f32)
        .collect();
    let r: Vec<f32> = (0..n)
        .map(|i| (0.3 * (2.0 * PI * freq * 1.5 * i as f64 / SR as f64).sin()) as f32)
        .collect();
    vec![l, r]
}

// ---- the prototype's mixRender (steps 1-5), ported literally ----

struct PClip {
    d: Vec<Vec<f32>>,
    start: i64,
    gain: f64,
}
struct PTrack {
    voice: bool,
    gain: f64,
    mute: bool,
    solo: bool,
    lp: bool,
    clips: Vec<PClip>,
}

fn db2lin(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

fn proto_mix(tracks: &[PTrack], p: &MixParams, sr: u32) -> Vec<Vec<f32>> {
    let srf = sr as f64;
    let clip_end = |c: &PClip| c.start + c.d[0].len() as i64;
    let track_end = |t: &PTrack| t.clips.iter().fold(0i64, |m, c| m.max(clip_end(c)));
    let voice_end = tracks
        .iter()
        .fold(0i64, |m, t| if t.voice { m.max(track_end(t)) } else { m });
    let total = if voice_end > 0 {
        voice_end
            + if tracks.iter().any(|t| !t.voice && !t.clips.is_empty()) {
                (p.tail_s * srf).round() as i64
            } else {
                0
            }
    } else {
        tracks
            .iter()
            .flat_map(|t| &t.clips)
            .map(clip_end)
            .fold(1, i64::max)
    } as usize;
    let solo = tracks.iter().any(|t| t.solo);
    let audible = |t: &PTrack| !t.mute && (!solo || t.solo);
    let keyed: Vec<&PTrack> = tracks
        .iter()
        .filter(|t| !t.mute && !t.clips.is_empty() && t.voice)
        .collect();
    let voice: Vec<&PTrack> = keyed.iter().copied().filter(|t| audible(t)).collect();
    let music: Vec<&PTrack> = tracks
        .iter()
        .filter(|t| !t.voice && !t.clips.is_empty() && audible(t))
        .collect();
    let c_n = 2;
    let mut out = vec![vec![0f32; total]; c_n];
    let mix_voice = |ts: &[&PTrack], dst: &mut Vec<Vec<f32>>| {
        for t in ts {
            for clip in &t.clips {
                let g = db2lin(t.gain + clip.gain);
                let n = clip.d[0].len() as i64;
                let a = 0i64.max(-clip.start);
                let e = n.min(total as i64 - clip.start);
                for c in 0..c_n {
                    let src = &clip.d[if c < clip.d.len() { c } else { 0 }];
                    for i in a..e {
                        let o = (clip.start + i) as usize;
                        dst[c][o] = (dst[c][o] as f64 + src[i as usize] as f64 * g) as f32;
                    }
                }
            }
        }
    };
    mix_voice(&voice, &mut out);
    let mut key = out.clone();
    if voice.len() < keyed.len() {
        let rest: Vec<&PTrack> = keyed.iter().copied().filter(|t| !audible(t)).collect();
        mix_voice(&rest, &mut key);
    }
    let blk = (srf * 0.01).round() as usize;
    let nb = total.div_ceil(blk);
    let thr2 = db2lin(p.threshold_db).powi(2);
    let mut act = vec![0u32; nb];
    if !keyed.is_empty() {
        for b in 0..nb {
            let (a, e) = (b * blk, (b * blk + blk).min(total));
            let mut s2 = 0f64;
            for ch in &key {
                for &v in &ch[a..e] {
                    s2 += v as f64 * v as f64;
                }
            }
            if s2 / ((e - a) * c_n) as f64 > thr2 {
                act[b] = 1;
            }
        }
    }
    let hold = (p.hold_ms / 10.0).round() as usize;
    let look = (p.lookahead_ms / 10.0).round() as usize;
    let mut pre = vec![0u32; nb + 1];
    for b in 0..nb {
        pre[b + 1] = pre[b] + act[b];
    }
    let duck = p.duck_db;
    let down = duck / (p.attack_ms * srf / 1000.0).max(1.0);
    let up = duck / (p.release_ms * srf / 1000.0).max(1.0);
    let mut duck_g = vec![0f32; nb + 1];
    let mut cur = 0f64;
    for b in 0..nb {
        duck_g[b] = 10f64.powf(cur / 20.0) as f32;
        let on = pre[(b + look + 1).min(nb)] - pre[b.saturating_sub(hold)] > 0;
        let target = if on { -duck } else { 0.0 };
        let steps = blk.min(total - b * blk) as f64;
        cur = if cur > target {
            (cur - down * steps).max(target)
        } else {
            (cur + up * steps).min(target)
        };
    }
    duck_g[nb] = 10f64.powf(cur / 20.0) as f32;
    let fi = (p.fade_in_s * srf).round() as i64;
    let fo = (p.fade_out_s * srf).round() as i64;
    for t in music {
        let mut tc: Vec<&PClip> = t.clips.iter().collect();
        tc.sort_by_key(|c| c.start);
        let first = tc[0].start.max(0);
        for (k, clip) in tc.iter().enumerate() {
            let n = clip.d[0].len() as i64;
            let g0 = db2lin(t.gain + clip.gain);
            let from = clip.start.max(0);
            let to = if k == tc.len() - 1 && t.lp {
                total as i64
            } else {
                (total as i64).min(clip.start + n)
            };
            for i in from..to {
                let b = i as usize / blk;
                let f = (i as usize - b * blk) as f64 / blk as f64;
                let mut g = g0 * (duck_g[b] as f64 + (duck_g[b + 1] as f64 - duck_g[b] as f64) * f);
                if i - first < fi {
                    g *= (i - first) as f64 / fi as f64;
                }
                if i > total as i64 - fo {
                    g *= (total as i64 - i) as f64 / fo as f64;
                }
                let si = ((i - clip.start) % n) as usize;
                for c in 0..c_n {
                    let v = clip.d[if c < clip.d.len() { c } else { 0 }][si] as f64 * g;
                    out[c][i as usize] = (out[c][i as usize] as f64 + v) as f32;
                }
            }
        }
    }
    out
}

/// Builds the same mix in the engine and in the prototype's terms.
fn scenario(st: &BlockStore, solo: &[usize]) -> (Mix, Vec<PTrack>) {
    let v1a = speech(6.0, 1, 1); // mono voice
    let v1b = speech(5.0, 2, 2);
    let v2 = speech(4.0, 2, 3); // muted voice track: must not duck
    let bed = music(3.0, 110.0); // loops, starts before 0
    let m2a = music(2.0, 330.0);
    let m2b = music(2.5, 440.0);

    let mut mix = Mix::new(SR);
    mix.params.normalization = OutputNormalization::Off;
    let seq = |d: &Vec<Vec<f32>>| Sequence::from_samples(st, SR, d).unwrap();
    let tv1 = mix.add_track(TrackKind::Voice, "Głos 1").unwrap();
    let tm1 = mix.add_track(TrackKind::Music, "Muzyka 1").unwrap();
    let tv2 = mix.add_track(TrackKind::Voice, "Głos 2").unwrap();
    let tm2 = mix.add_track(TrackKind::Music, "Muzyka 2").unwrap();
    mix.add_clip(tv1, seq(&v1a), "a", None, 0, None).unwrap(); // after the intro: 4 s
    let b = mix.add_clip(tv1, seq(&v1b), "b", None, 0, None).unwrap(); // after a + 0.5 s gap
    mix.clip_mut(b).unwrap().gain_db = -3.0;
    mix.tracks[tv1].gain_db = 1.5;
    mix.add_clip(tm1, seq(&bed), "bed", Some(-30_000), 0, None)
        .unwrap();
    mix.add_clip(tv2, seq(&v2), "v2", Some(48_000 * 3), 0, None)
        .unwrap();
    mix.tracks[tv2].mute = true;
    mix.add_clip(tm2, seq(&m2b), "m2b", Some(48_000 * 9), 0, None)
        .unwrap(); // added out of order
    mix.add_clip(tm2, seq(&m2a), "m2a", Some(48_000 * 2), 0, None)
        .unwrap();
    mix.tracks[tm2].loop_last = false;
    for &s in solo {
        mix.tracks[s].solo = true;
    }

    let pt = mix
        .tracks
        .iter()
        .map(|t| PTrack {
            voice: t.kind == TrackKind::Voice,
            gain: t.gain_db,
            mute: t.mute,
            solo: t.solo,
            lp: t.loop_last,
            clips: t
                .clips
                .iter()
                .map(|c| PClip {
                    d: c.audio.read(st, 0, c.audio.len()).unwrap(),
                    start: c.start,
                    gain: c.gain_db,
                })
                .collect(),
        })
        .collect();
    (mix, pt)
}

fn render_in_pieces(mix: &Mix, st: &BlockStore, piece: usize) -> Vec<Vec<f32>> {
    let duck = mix.ducking(st).unwrap();
    let mut out = vec![Vec::new(), Vec::new()];
    let mut pos = 0;
    while pos < mix.len() {
        let end = (pos + piece).min(mix.len());
        for (o, part) in out
            .iter_mut()
            .zip(mix.render(st, &duck, 1.0, pos, end).unwrap())
        {
            o.extend(part);
        }
        pos = end;
    }
    out
}

fn max_diff(a: &[Vec<f32>], b: &[Vec<f32>]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(x, y)| {
            assert_eq!(x.len(), y.len(), "length");
            x.iter()
                .zip(y)
                .map(|(p, q)| (p - q).abs())
                .fold(0f32, f32::max)
        })
        .fold(0f32, f32::max)
}

#[test]
fn placement_and_length_match_the_prototype() {
    let (_d, st) = store();
    let (mix, _) = scenario(&st, &[]);
    let v = &mix.tracks[0].clips;
    assert_eq!(
        v[0].start,
        4 * 48_000,
        "first voice clip after the 4 s intro"
    );
    assert_eq!(
        v[1].start,
        v[0].end() + 24_000,
        "next one after a 0.5 s gap"
    );
    // length = end of the last voice clip (the muted one counts too) + 4 s tail
    assert_eq!(mix.len() as i64, v[1].end() + 4 * 48_000);
}

#[test]
fn mix_matches_prototype_rendered_in_any_pieces() {
    let (_d, st) = store();
    for solo in [vec![], vec![1], vec![0], vec![0, 3]] {
        let (mix, pt) = scenario(&st, &solo);
        let reference = proto_mix(&pt, &mix.params, SR);
        for piece in [mix.len(), 1000, 4801, 65_536] {
            let got = render_in_pieces(&mix, &st, piece);
            let d = max_diff(&got, &reference);
            assert!(
                d < 2e-6,
                "solo {solo:?}, pieces of {piece}: max difference {d}"
            );
        }
    }
}

#[test]
fn splitting_clips_changes_nothing_that_is_heard() {
    let (_d, st) = store();
    let (mut mix, _) = scenario(&st, &[]);
    let before = render_in_pieces(&mix, &st, mix.len());
    let len = mix.len();
    let a = mix.tracks[0].clips[0].clone(); // voice
    mix.clip_mut(a.id).unwrap().source = Some("ed".into());
    let m2a = mix.tracks[3].clips[1].clone(); // music, the track does not loop

    // not inside the clip: refused, nothing changes
    let unchanged = mix.clone();
    for at in [a.start - 1, a.start, a.end(), a.end() + 5] {
        assert_eq!(mix.split_clip(a.id, at), None, "at {at}");
    }
    assert_eq!(mix.split_clip(12_345, a.start + 10), None, "no such clip");
    assert_eq!(mix, unchanged);

    let at = a.start + 100_001;
    let b = mix.split_clip(a.id, at).unwrap();
    let v = &mix.tracks[0].clips;
    assert_eq!(
        (v[0].id, v[1].id),
        (a.id, b),
        "side by side, the first keeps its id"
    );
    assert_eq!((v[0].start, v[0].end()), (a.start, at));
    assert_eq!((v[1].start, v[1].end()), (at, a.end()));
    assert_eq!(
        (v[1].name.as_str(), v[1].gain_db),
        (a.name.as_str(), a.gain_db)
    );
    assert_eq!(
        (&v[0].source, &v[1].source),
        (&None, &None),
        "no longer one editor document"
    );
    let m = mix.split_clip(m2a.id, m2a.start + 33_333).unwrap();
    mix.split_clip(m, m2a.start + 50_000).unwrap(); // a part splits again
    assert_eq!(mix.tracks[3].clips.len(), 4);

    assert_eq!(mix.len(), len);
    let d = max_diff(&render_in_pieces(&mix, &st, mix.len()), &before);
    assert_eq!(d, 0.0, "split clips sound exactly like the whole ones");
}

/// A mix with one music clip and no fades or ducking, so its audio is heard as it is.
fn one_clip(st: &BlockStore, d: &[Vec<f32>]) -> (Mix, u64) {
    let mut mix = Mix::new(SR);
    (mix.params.fade_in_s, mix.params.fade_out_s) = (0.0, 0.0);
    let t = mix.add_track(TrackKind::Music, "m").unwrap();
    let seq = Sequence::from_samples(st, SR, d).unwrap();
    let id = mix.add_clip(t, seq, "c", Some(0), 0, None).unwrap();
    (mix, id)
}

const FADE: usize = 144; // 3 ms

fn trim(skip: usize, cut: usize, looped: Option<usize>) -> Trim {
    Trim {
        skip,
        cut,
        looped,
        phase: 0,
    }
}

#[test]
fn trimmed_clips_play_only_what_is_left_and_fade_where_they_are_cut() {
    let (_d, st) = store();
    let d = music(2.0, 110.0);
    let (mut mix, id) = one_clip(&st, &d);
    mix.clip_mut(id)
        .unwrap()
        .set_trim(trim(20_000, 30_000, None), true);
    let len = 96_000 - 50_000;
    assert_eq!(mix.len(), len);
    let whole = render_in_pieces(&mix, &st, len);
    for piece in [777, 4801] {
        assert_eq!(max_diff(&render_in_pieces(&mix, &st, piece), &whole), 0.0);
    }
    for (o, s) in whole.iter().zip(&d) {
        assert_eq!(o[FADE..len - FADE], s[20_000 + FADE..20_000 + len - FADE]);
        assert!(o[0].abs() <= s[20_000].abs() * 0.01 && o[len - 1].abs() < 0.01);
    }
    // pulled out again: all of it, untouched
    mix.clip_mut(id).unwrap().set_trim(Trim::default(), true);
    assert_eq!(render_in_pieces(&mix, &st, 96_000), d);
}

#[test]
fn a_clip_longer_than_its_audio_repeats_it() {
    let (_d, st) = store();
    let d = music(1.0, 110.3);
    let (mut mix, id) = one_clip(&st, &d);
    // all of the audio: the repeats follow exactly, for audio made to loop
    mix.clip_mut(id)
        .unwrap()
        .set_trim(trim(0, 0, Some(120_000)), true);
    let out = render_in_pieces(&mix, &st, 7001);
    assert_eq!(out[0].len(), 120_000);
    for i in 0..120_000 - FADE {
        assert_eq!(out[0][i], d[0][i % 48_000], "{i}");
    }
    // without its beginning: only the rest repeats, and the join has no jump
    mix.clip_mut(id)
        .unwrap()
        .set_trim(trim(10_123, 0, Some(100_000)), true);
    let out = render_in_pieces(&mix, &st, 100_000);
    for piece in [100, 7001] {
        assert_eq!(max_diff(&render_in_pieces(&mix, &st, piece), &out), 0.0);
    }
    let part = 48_000 - 10_123;
    let step = |v: &[f32]| v.windows(2).fold(0f32, |m, w| m.max((w[1] - w[0]).abs()));
    let usual = step(&d[0]);
    for seam in [part, 2 * part] {
        assert_eq!(out[0][seam..seam + 1000], d[0][10_123..11_123]);
        let s = step(&out[0][seam - FADE - 5..seam + 5]);
        assert!(s < usual * 1.6, "a jump of {s} at {seam}, usually {usual}");
    }
    // a voice track never repeats
    let c = mix.clip_mut(id).unwrap();
    c.set_trim(trim(10_123, 0, Some(100_000)), false);
    assert_eq!(c.len(), part);
}

#[test]
fn a_looping_track_repeats_the_trimmed_part() {
    let (_d, st) = store();
    let d = music(1.0, 110.3);
    let (mut mix, id) = one_clip(&st, &d);
    let v = mix.add_track(TrackKind::Voice, "v").unwrap();
    let quiet = Sequence::from_samples(&st, SR, &[vec![0.0; 96_000]]).unwrap();
    mix.add_clip(v, quiet, "v", Some(0), 0, None).unwrap();
    mix.params.tail_s = 0.0;
    mix.tracks[0].loop_last = true;
    mix.clip_mut(id)
        .unwrap()
        .set_trim(trim(0, 18_000, None), true);
    let out = render_in_pieces(&mix, &st, 5000);
    for k in 1..3 {
        let a = k * 30_000 + FADE;
        assert_eq!(out[0][a..a + 20_000], d[0][FADE..FADE + 20_000], "pass {k}");
    }
    let step = |v: &[f32]| v.windows(2).fold(0f32, |m, w| m.max((w[1] - w[0]).abs()));
    assert!(
        step(&out[0]) < step(&d[0]) * 1.6,
        "no jump where it repeats"
    );
}

#[test]
fn splitting_trimmed_and_repeated_clips_changes_nothing_that_is_heard() {
    let (_d, st) = store();
    let d = music(1.0, 110.3);
    for (t, cuts) in [
        (trim(5000, 7000, None), vec![10_000, 20_000]),
        (trim(0, 0, Some(130_000)), vec![20_000, 60_000, 110_000]),
        (trim(9000, 0, Some(130_000)), vec![20_000, 60_000, 110_000]),
        // at, just before and just after the places where it repeats (every 39 000 frames)
        (trim(9000, 0, Some(130_000)), vec![39_000]),
        (trim(9000, 0, Some(130_000)), vec![38_999, 39_000, 39_001]),
        (trim(9000, 0, Some(130_000)), vec![38_800, 38_900, 38_950]),
        (trim(9000, 0, Some(130_000)), vec![39_050, 77_990, 78_000]),
        (trim(9000, 0, Some(78_000)), vec![39_000]),
        (trim(60, 0, Some(130_000)), vec![47_900, 47_940]),
        (trim(0, 0, Some(130_000)), vec![47_999, 48_000, 48_001]),
    ] {
        let (mut mix, id) = one_clip(&st, &d);
        mix.clip_mut(id).unwrap().set_trim(t, true);
        let before = render_in_pieces(&mix, &st, 4801);
        let mut last = id;
        for at in cuts {
            last = mix.split_clip(last, at).unwrap();
        }
        assert_eq!(
            max_diff(&render_in_pieces(&mix, &st, 4801), &before),
            0.0,
            "{t:?}"
        );
        // the page sends every trim back: they stay as they are
        for c in &mut mix.tracks[0].clips {
            let t = c.trim;
            c.set_trim(t, true);
            assert_eq!(c.trim, t);
            // the editor opens what is heard, once
            let part = 48_000 - t.skip - t.cut;
            let once = if t.phase + c.len() > part {
                part
            } else {
                c.len()
            };
            assert_eq!(c.heard_audio().unwrap().len(), once);
        }
        // moved away from its neighbour, a part fades at the cut instead of clicking
        mix.clip_mut(last).unwrap().start += 100;
        let at = mix.clip_mut(last).unwrap().start as usize;
        assert!(render_in_pieces(&mix, &st, 4801)[0][at].abs() < 0.01);
        // and the hidden audio can be pulled out again
        mix.clip_mut(last).unwrap().set_trim(Trim::default(), true);
        assert_eq!(mix.clip_mut(last).unwrap().len(), 48_000);
    }
}

#[test]
fn impossible_trims_are_made_to_fit() {
    let (_d, st) = store();
    let (mut mix, id) = one_clip(&st, &music(1.0, 110.0));
    let big = usize::MAX;
    for t in [
        trim(big, big, None),
        trim(big, 0, Some(big)),
        trim(47_999, 5, Some(0)),
        Trim {
            phase: big,
            ..trim(0, 0, Some(60_000))
        },
    ] {
        let c = mix.clip_mut(id).unwrap();
        c.set_trim(t, true);
        assert!(
            !c.is_empty() && c.trim.skip + c.trim.cut < 48_000,
            "{:?}",
            c.trim
        );
        let duck = mix.ducking(&st).map(|_| ());
        if mix.len() < 100_000 {
            duck.unwrap();
            render_in_pieces(&mix, &st, 9000);
        }
    }
    // "longer" than the audio by nothing is just the audio
    let c = mix.clip_mut(id).unwrap();
    c.set_trim(trim(0, 0, Some(48_000)), true);
    assert_eq!(c.trim, Trim::default());
}

#[test]
fn what_was_hidden_stays_hidden_in_an_edited_version() {
    let (_d, st) = store();
    let d = speech(1.0, 1, 7);
    let cut = |s: &Sequence, a: usize, b: usize| s.splice(a, b, Vec::new()).unwrap();
    let made =
        |n: usize| Sequence::from_samples(&st, SR, &speech(n as f64 / SR as f64, 1, 9)).unwrap();
    let t = trim(10_000, 5000, None);
    let clip = {
        let mut mix = Mix::new(SR);
        let k = mix.add_track(TrackKind::Voice, "v").unwrap();
        let seq = Sequence::from_samples(&st, SR, &d).unwrap();
        let id = mix.add_clip(k, seq, "c", Some(20_000), 0, None).unwrap();
        let c = mix.clip_mut(id).unwrap();
        c.set_trim(t, false);
        c.clone()
    };
    assert_eq!(clip.start, 20_000);
    let whole = clip.audio.clone();
    // (edited, what is heard then, where it begins)
    for (what, edited, heard, start) in [
        (
            "a word cut out",
            cut(&whole, 20_000, 23_000),
            (10_000, 5000),
            20_000,
        ),
        (
            "the hidden beginning too",
            cut(&cut(&whole, 20_000, 23_000), 0, 4000),
            (6000, 5000),
            20_000,
        ),
        (
            "across the edge",
            cut(&whole, 8000, 12_000),
            (8000, 5000),
            20_000,
        ),
        (
            "across the end",
            cut(&whole, 42_000, 44_000),
            (10_000, 4000),
            20_000,
        ),
        (
            "put in at the edge",
            whole.splice(10_000, 10_000, made(500).pieces).unwrap(),
            (10_000, 5000),
            20_000,
        ),
        (
            "put in at the end",
            whole.splice(43_000, 43_000, made(500).pieces).unwrap(),
            (10_000, 5000),
            20_000,
        ),
        (
            "changed in place around the edge",
            cut(
                &whole.splice(9000, 15_000, made(6000).pieces).unwrap(),
                20_000,
                21_000,
            ),
            (10_000, 5000),
            20_000,
        ),
        ("same length", made(48_000), (10_000, 5000), 20_000),
        // nothing to go by: all is heard, and what was heard before keeps its place
        ("all changed and shorter", made(40_000), (0, 0), 10_000),
    ] {
        let mut c = clip.clone();
        c.replace_audio(edited.clone(), None);
        assert_eq!(
            (c.trim, c.start),
            (trim(heard.0, heard.1, None), start),
            "{what}"
        );
        assert_eq!(c.audio, edited);
    }
    // it cannot begin before the mix: the rest of the beginning stays hidden
    let mut c = clip.clone();
    c.start = 3000;
    c.replace_audio(made(40_000), None);
    assert_eq!((c.trim, c.start), (trim(7000, 0, None), 0));
    // all that was heard is gone
    let mut c = clip.clone();
    c.replace_audio(cut(&whole, 9000, 44_000), None);
    assert_eq!(c.trim, Trim::default());
}

#[test]
fn trimmed_edges_follow_what_the_editor_really_does() {
    use cutnduck_engine::edit;
    let (_d, st) = store();
    const S: usize = SR as usize;
    let d = speech(30.0, 1, 7);
    let whole = Sequence::from_samples(&st, SR, &d).unwrap();
    let clip = |t: Trim, audio: &Sequence| {
        let mut mix = Mix::new(SR);
        let k = mix.add_track(TrackKind::Voice, "v").unwrap();
        let id = mix
            .add_clip(k, audio.clone(), "c", Some(20 * S as i64), 0, None)
            .unwrap();
        let c = mix.clip_mut(id).unwrap();
        c.set_trim(t, false);
        c.clone()
    };
    let paste = |s: &Sequence, from: usize, to: usize, at: usize| {
        s.splice(at, at, s.slice(from, to).unwrap()).unwrap()
    };
    let xf = 240; // a cut's crossfade

    // a copy pasted before the hidden end, which it also has
    for at in [0, 10 * S] {
        let mut c = clip(trim(0, 5 * S, None), &whole);
        c.replace_audio(paste(&whole, 20 * S, 30 * S, at), None);
        assert_eq!((c.trim, c.start), (trim(0, 5 * S, None), 20 * S as i64));
    }
    // a copy at the end, part of it hidden, and a cut in the middle
    let longer = paste(&whole, 2 * S, 6 * S, 30 * S);
    let mut c = clip(trim(0, S, None), &longer);
    c.replace_audio(edit::cut(&st, &longer, 15 * S, 16 * S).unwrap(), None);
    assert_eq!((c.trim, c.len()), (trim(0, S, None), 32 * S - xf));
    // a cut across either edge: the clip stays where it is
    let mut c = clip(trim(5 * S, 0, None), &whole);
    c.replace_audio(edit::cut(&st, &whole, 3 * S, 6 * S).unwrap(), None);
    assert_eq!(
        (c.trim, c.start),
        (trim(3 * S - xf, 0, None), 20 * S as i64)
    );
    let mut c = clip(trim(0, 5 * S, None), &whole);
    c.replace_audio(edit::cut(&st, &whole, 24 * S, 27 * S).unwrap(), None);
    assert_eq!(
        (c.trim, c.start),
        (trim(0, 3 * S - xf, None), 20 * S as i64)
    );
    // many cuts, as when pauses are shortened, one of them across the edge
    let mut e = whole.clone();
    for k in (1..29).rev() {
        e = edit::cut(&st, &e, k * S + 100, k * S + 9100).unwrap();
    }
    let mut c = clip(trim(5 * S + 4000, 0, None), &whole);
    c.replace_audio(e, None);
    let gone = 4 * (9000 + xf) + xf; // four whole cuts before it, and it is in the fifth
    assert_eq!(c.trim.skip, 5 * S + 100 - gone);
    assert_eq!(c.start, 20 * S as i64);
}

#[test]
fn a_piece_of_repeated_music_stays_the_same_on_a_voice_track() {
    let (_d, st) = store();
    let (mut mix, id) = one_clip(&st, &music(1.0, 110.3));
    mix.clip_mut(id)
        .unwrap()
        .set_trim(trim(9000, 0, Some(130_000)), true);
    let piece = mix.split_clip(id, 30_000).unwrap();
    mix.split_clip(piece, 39_000).unwrap(); // where it repeats
    let c = mix.clip_mut(piece).unwrap();
    let t = c.trim;
    c.set_trim(t, false);
    assert_eq!((c.trim, c.len()), (trim(39_000, 0, None), 9000));
}

#[test]
fn the_link_to_the_editor_survives_undoing_a_trim_but_not_a_split() {
    let (_d, st) = store();
    let (mut mix, id) = one_clip(&st, &music(1.0, 110.0));
    let mut h = MixHistory::default();
    h.record(&mix);
    mix.clip_mut(id)
        .unwrap()
        .set_trim(trim(9000, 0, None), true);
    h.record(&mix);
    mix.split_clip(id, 20_000).unwrap();
    h.record(&mix);
    assert!(h.undo(&mut mix)); // trimmed, not split
    h.link_source(&mut mix, id, "ed-1");
    let source = |mix: &mut Mix| mix.clip_mut(id).unwrap().source.clone();
    assert!(h.undo(&mut mix)); // not trimmed
    assert_eq!(source(&mut mix).as_deref(), Some("ed-1"));
    assert!(h.redo(&mut mix)); // trimmed
    assert_eq!(source(&mut mix).as_deref(), Some("ed-1"));
    assert!(h.redo(&mut mix)); // split: a part is not what the editor has
    assert_eq!(source(&mut mix), None);
}

#[test]
fn opening_a_clip_does_not_touch_the_undo_steps() {
    let (_d, st) = store();
    let (mut mix, id) = one_clip(&st, &music(1.0, 110.0));
    let mut h = MixHistory::default();
    h.record(&mix);
    let seq = Sequence::from_samples(&st, SR, &music(0.5, 220.0)).unwrap();
    mix.add_clip(0, seq, "b", None, 0, None).unwrap();
    h.record(&mix);
    assert!(h.undo(&mut mix));
    h.link_source(&mut mix, id, "ed-1");
    h.record(&mix);
    assert!(!h.can_undo() && h.can_redo());
    assert!(h.redo(&mut mix));
    assert_eq!(mix.tracks[0].clips.len(), 2);
    assert_eq!(mix.clip_mut(id).unwrap().source.as_deref(), Some("ed-1"));
    assert!(h.undo(&mut mix));
    assert_eq!(mix.clip_mut(id).unwrap().source.as_deref(), Some("ed-1"));
}

#[test]
fn an_edited_version_of_what_was_heard_takes_its_place() {
    let (_d, st) = store();
    let (mut mix, id) = one_clip(&st, &music(1.0, 110.0));
    let c = mix.clip_mut(id).unwrap();
    c.start = 20_000;
    c.set_trim(trim(10_000, 5000, None), true);
    // the editor opens a trimmed clip: it gets only the part that is heard
    let opened = c.clone();
    let heard = c.heard_audio().unwrap();
    assert_eq!(heard.len(), 33_000);
    let edited = heard.splice(8000, 9000, Vec::new()).unwrap();
    c.replace_audio(edited.clone(), Some(&opened));
    assert_eq!(
        (c.trim, c.start, c.len()),
        (Trim::default(), 20_000, 32_000)
    );
    // trimmed in the mix, edited further and sent again: the edges stay
    c.set_trim(trim(1000, 0, None), true);
    c.start = 21_000;
    c.replace_audio(
        edited.splice(20_000, 21_000, Vec::new()).unwrap(),
        Some(&opened),
    );
    assert_eq!((c.trim, c.start), (trim(1000, 0, None), 21_000));
    // the edges moved in the mix after it was opened, before it was sent
    for (now, start, hidden, then) in [
        (
            trim(12_000, 6000, None),
            22_000,
            trim(2000, 1000, None),
            22_000,
        ),
        (trim(4000, 0, None), 14_000, Trim::default(), 20_000),
    ] {
        let mut c = opened.clone();
        c.set_trim(now, true);
        c.start = start;
        c.replace_audio(edited.clone(), Some(&opened));
        assert_eq!((c.trim, c.start), (hidden, then), "{now:?}");
    }
    // by then it plays another part of the audio: the edited version is heard whole
    for now in [trim(43_000, 0, None), trim(0, 38_000, None)] {
        let mut c = opened.clone();
        c.set_trim(now, true);
        c.replace_audio(edited.clone(), Some(&opened));
        assert_eq!((c.trim, c.start), (Trim::default(), 20_000), "{now:?}");
    }
    // a repeating clip keeps its length
    let mut c = opened.clone();
    c.set_trim(trim(100, 0, Some(90_000)), true);
    let opened = c.clone();
    c.replace_audio(edited, Some(&opened));
    assert_eq!((c.trim, c.len()), (trim(0, 0, Some(90_000)), 90_000));
}

#[test]
fn music_is_ducked_under_voice_and_muted_voice_does_not_duck() {
    let (_d, st) = store();
    let (mut mix, _) = scenario(&st, &[]);
    let duck = mix.ducking(&st).unwrap();
    assert!(duck.visible);
    let min_db = duck.curve_db.iter().copied().fold(0f32, f32::min);
    assert!((min_db + 15.0).abs() < 1e-3, "reaches -15 dB: {min_db}");
    // before the first voice clip (minus look-ahead and attack) the music is not ducked
    let early = duck.curve_db[..100].iter().copied().fold(0f32, f32::min);
    assert_eq!(early, 0.0);
    // with all voice muted there is no ducking at all
    mix.tracks[0].mute = true;
    let none = mix.ducking(&st).unwrap();
    assert!(none.gains.iter().all(|&g| g == 1.0));
}

#[test]
fn settings_out_of_range_are_made_safe() {
    // a negative "music after voice" used to make the length wrap around and the analysis
    // abort the program while allocating
    let (_d, st) = store();
    let (mut mix, _) = scenario(&st, &[]);
    let voice_end = mix.voice_end() as usize;
    for p in [
        &mut mix.params.tail_s,
        &mut mix.params.intro_s,
        &mut mix.params.gap_s,
        &mut mix.params.fade_in_s,
        &mut mix.params.fade_out_s,
        &mut mix.params.attack_ms,
        &mut mix.params.lookahead_ms,
    ] {
        *p = -1000.0;
    }
    mix.params.duck_db = f64::NAN;
    assert_eq!(mix.len(), voice_end, "no tail below zero");
    let duck = mix.ducking(&st).unwrap();
    mix.render(&st, &duck, 1.0, 0, mix.len()).unwrap();
    let p = mix.params.sanitized();
    assert_eq!((p.tail_s, p.gap_s, p.attack_ms), (0.0, 0.0, 0.0));
    assert_eq!(p.duck_db, MixParams::default().duck_db);
}

#[test]
fn output_normalization_modes() {
    let (_d, st) = store();
    let (mut mix, _) = scenario(&st, &[]);
    let duck = mix.ducking(&st).unwrap();
    mix.params.normalization = OutputNormalization::Peak;
    let lvl = mix.measure_output(&st, &duck).unwrap();
    assert!((lvl.peak as f64 * lvl.gain - 0.891_25).abs() < 1e-4);
    mix.params.normalization = OutputNormalization::Loudness;
    let lvl = mix.measure_output(&st, &duck).unwrap();
    assert!((lvl.integrated_after() + 23.0).abs() < 1e-9);
    // check by measuring the rendered result
    let out = mix.render(&st, &duck, lvl.gain, 0, mix.len()).unwrap();
    let seq = Sequence::from_samples(&st, SR, &out).unwrap();
    let r = cutnduck_engine::loudness::measure(&st, &seq, 0, seq.len()).unwrap();
    assert!((r.integrated + 23.0).abs() < 0.05, "{}", r.integrated);
}

#[test]
fn mix_undo_ignores_mute_and_solo() {
    let (_d, st) = store();
    let (mut mix, _) = scenario(&st, &[]);
    let mut h = MixHistory::default();
    h.record(&mix);
    mix.tracks[1].mute = true;
    h.record(&mix);
    assert!(!h.can_undo(), "muting is not an undo step");
    let id = mix.tracks[0].clips[0].id;
    mix.clip_mut(id).unwrap().start += 4800;
    h.record(&mix);
    mix.move_track(3, 0);
    h.record(&mix);
    mix.tracks[2].solo = true; // listening changes after the edits
    assert!(h.undo(&mut mix)); // undo the move
    assert_eq!(mix.tracks[0].name, "Głos 1");
    assert!(
        mix.tracks[1].mute && mix.tracks[1].solo,
        "undo keeps mute and solo as they are now"
    );
    assert!(h.undo(&mut mix));
    assert_eq!(mix.tracks[0].clips[0].start, 4 * 48_000);
    assert!(!h.undo(&mut mix));
    assert!(h.redo(&mut mix) && h.redo(&mut mix));
    assert_eq!(mix.tracks[0].name, "Muzyka 2");
}

// ---- player (without a sound card: the test plays the part of the audio callback) ----

/// How long a test waits for the feeder thread: long, because the computer may be busy.
const PATIENCE: Duration = Duration::from_secs(30);

/// Plays the part of the sound card until playback ends, and returns what was delivered.
/// A real sound card plays silence when the feeder thread is late, which happens on a busy
/// computer. That silence is left out here: the position says how much of a block is audio.
fn pull(
    ctl: &Controller,
    out: &mut cutnduck_engine::player::Output,
    channels: usize,
    source_rate: u32,
) -> Vec<f32> {
    let from = ctl.position();
    let ratio = source_rate as f64 / ctl.device_rate() as f64;
    let mut all = Vec::new();
    let mut buf = vec![0f32; 512 * channels];
    let t = Instant::now();
    while ctl.is_playing() {
        assert!(t.elapsed() < PATIENCE, "playback does not end");
        out.fill(&mut buf);
        let played = ((ctl.position() - from) as f64 / ratio).round() as usize * channels;
        let new = played - all.len();
        if all.is_empty() && new > 0 {
            assert_eq!(new, buf.len(), "playback starts without a gap");
        }
        assert!(buf[new..].iter().all(|&v| v == 0.0), "silence when late");
        all.extend_from_slice(&buf[..new]);
        std::thread::sleep(Duration::from_millis(3));
    }
    all
}

/// Asks for audio until playback has moved past `from`.
fn fill_until_past(
    ctl: &Controller,
    out: &mut cutnduck_engine::player::Output,
    buf: &mut [f32],
    from: usize,
) {
    let t = Instant::now();
    while ctl.position() <= from {
        assert!(t.elapsed() < PATIENCE, "playback does not start");
        out.fill(buf);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn player_same_rate_is_bit_exact() {
    let (_d, st) = store();
    let src = music(0.5, 440.0);
    let seq = Sequence::from_samples(&st, SR, &src).unwrap();
    let (ctl, mut out) = Controller::new(SR, 2);
    ctl.play(
        Box::new(SequenceSource {
            store: st.clone(),
            seq,
        }),
        0,
        None,
    );
    let got = pull(&ctl, &mut out, 2, SR);
    assert!(!ctl.is_playing());
    assert_eq!(ctl.position(), src[0].len());
    let frames: Vec<[f32; 2]> = got.chunks_exact(2).map(|f| [f[0], f[1]]).collect();
    assert_eq!(frames.len(), src[0].len());
    for (i, f) in frames.iter().enumerate() {
        assert_eq!(*f, [src[0][i], src[1][i]], "frame {i}");
    }
    let lv = ctl.levels();
    assert!(lv.peak[0] > 0.0 && !lv.clipped);
}

#[test]
fn player_reports_a_new_playback_as_playing_before_the_sound_card_takes_it() {
    // stopping late and then playing a short range near the start used to read "stopped"
    // until the sound card picked up the new audio (the page then reset its play button)
    let (_d, st) = store();
    let seq = Sequence::from_samples(&st, SR, &music(5.0, 440.0)).unwrap();
    let src = || {
        Box::new(SequenceSource {
            store: st.clone(),
            seq: seq.clone(),
        })
    };
    let (ctl, mut out) = Controller::new(SR, 2);
    ctl.play(src(), 4 * SR as usize, None);
    let mut buf = vec![0f32; 1024];
    fill_until_past(&ctl, &mut out, &mut buf, 4 * SR as usize);
    ctl.stop();
    std::thread::sleep(Duration::from_millis(50));
    out.fill(&mut buf);
    assert!(!ctl.is_playing(), "stopped");
    assert!(ctl.position() > 4 * SR as usize);
    // the new range ends before where playback stopped; no callback has run yet
    ctl.play(src(), SR as usize / 2, Some(SR as usize));
    assert!(ctl.is_playing(), "playing at once");
    assert_eq!(ctl.position(), SR as usize / 2);
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        ctl.is_playing(),
        "still playing before the sound card takes it"
    );
    let got = pull(&ctl, &mut out, 2, SR);
    assert!(!got.is_empty() && !ctl.is_playing());
    assert_eq!(ctl.position(), SR as usize);
}

#[test]
fn player_gives_up_when_the_sound_card_stops_taking_audio() {
    // with no callback running (device unplugged), starting must not wait forever, and the
    // player must say it failed so the app can open a new one
    let (_d, st) = store();
    let seq = Sequence::from_samples(&st, SR, &music(1.0, 440.0)).unwrap();
    let (ctl, _out) = Controller::new(SR, 2);
    for _ in 0..12 {
        ctl.play(
            Box::new(SequenceSource {
                store: st.clone(),
                seq: seq.clone(),
            }),
            0,
            None,
        );
        ctl.stop();
    }
    let t = Instant::now();
    while !ctl.failed() && t.elapsed() < PATIENCE {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(ctl.failed(), "failure reported");
    assert!(!ctl.is_playing());
    assert!(ctl.take_error().is_some());
    let t = Instant::now();
    drop(ctl); // must not hang
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn player_resamples_to_the_device_rate() {
    let (_d, st) = store();
    let src = vec![
        (0..SR as usize)
            .map(|i| (0.5 * (2.0 * PI * 1000.0 * i as f64 / SR as f64).sin()) as f32)
            .collect::<Vec<_>>(),
    ];
    let seq = Sequence::from_samples(&st, SR, &src).unwrap(); // mono 48 kHz
    let (ctl, mut out) = Controller::new(44_100, 2);
    ctl.play(
        Box::new(SequenceSource {
            store: st.clone(),
            seq,
        }),
        0,
        None,
    );
    let got = pull(&ctl, &mut out, 2, SR);
    let left: Vec<f32> = got.chunks_exact(2).map(|f| f[0]).collect();
    let first = left.iter().position(|v| v.abs() > 0.01).unwrap();
    assert!(first <= 2, "no delay at the start: {first}");
    let audible = left.iter().rposition(|v| v.abs() > 0.01).unwrap() + 1;
    assert!(
        (audible as i64 - 44_100).abs() < 50,
        "length at 44.1 kHz: {audible}"
    );
    let mid = &left[11_025..33_075]; // half a second
    let crossings = mid.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    assert!(
        (crossings as i64 - 500).abs() <= 1,
        "still 1 kHz: {crossings} crossings"
    );
    let peak = mid.iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!((peak - 0.5).abs() < 0.01, "level {peak}");
    assert!(
        got.chunks_exact(2).all(|f| f[0] == f[1]),
        "mono on both channels"
    );
}

#[test]
fn player_plays_the_mix_live_from_a_position_and_stops() {
    let (_d, st) = store();
    let (mix, pt) = scenario(&st, &[]);
    let reference = proto_mix(&pt, &mix.params, SR);
    let duck = Arc::new(mix.ducking(&st).unwrap());
    let from = 48_000 * 5;
    let (ctl, mut out) = Controller::new(SR, 2);
    let source = MixSource {
        store: st.clone(),
        mix: Arc::new(mix),
        ducking: duck,
        gain: 1.0,
    };
    ctl.play(Box::new(source), from, Some(from + 48_000));
    let got = pull(&ctl, &mut out, 2, SR);
    assert_eq!(got.len(), 2 * 48_000);
    for (i, f) in got.chunks_exact(2).enumerate() {
        assert!((f[0] - reference[0][from + i]).abs() < 2e-6, "frame {i}");
    }
    assert_eq!(ctl.position(), from + 48_000);

    // stop in the middle
    let (mix2, _) = scenario(&st, &[]);
    let duck2 = Arc::new(mix2.ducking(&st).unwrap());
    let end = mix2.len();
    ctl.play(
        Box::new(MixSource {
            store: st.clone(),
            mix: Arc::new(mix2),
            ducking: duck2,
            gain: 1.0,
        }),
        0,
        None,
    );
    let mut buf = vec![0f32; 1024];
    fill_until_past(&ctl, &mut out, &mut buf, 0);
    ctl.stop();
    assert!(!ctl.is_playing());
    // the feeder needs a moment to take the audio away; from then on nothing more is played
    let (t, mut still) = (Instant::now(), 0);
    while still < 20 {
        assert!(t.elapsed() < PATIENCE, "still playing after stop");
        let at = ctl.position();
        out.fill(&mut buf);
        let silent = ctl.position() == at && buf.iter().all(|&v| v == 0.0);
        still = if silent { still + 1 } else { 0 };
        std::thread::sleep(Duration::from_millis(3));
    }
    assert!(ctl.position() < end, "stopped, not played to the end");
}

/// Run with: cargo test --release --test mix bench -- --ignored --nocapture
#[test]
#[ignore]
fn bench_15_minutes_10_tracks() {
    let (_d, st) = store();
    let mins = 15.0;
    let mut mix = Mix::new(SR);
    let t = Instant::now();
    for k in 0..10 {
        let kind = if k < 5 {
            TrackKind::Voice
        } else {
            TrackKind::Music
        };
        let ti = mix.add_track(kind, format!("t{k}")).unwrap();
        let d = if kind == TrackKind::Voice {
            speech(mins * 60.0, 2, k as u32)
        } else {
            music(mins * 60.0, 100.0 + k as f64 * 37.0)
        };
        mix.add_clip(
            ti,
            Sequence::from_samples(&st, SR, &d).unwrap(),
            "x",
            Some(0),
            0,
            None,
        )
        .unwrap();
    }
    println!(
        "setup (generate + store 10 x {mins} min): {:.1} s",
        t.elapsed().as_secs_f64()
    );
    let t = Instant::now();
    let duck = mix.ducking(&st).unwrap();
    println!(
        "ducking:                 {:.2} s",
        t.elapsed().as_secs_f64()
    );
    let t = Instant::now();
    let lvl = mix.measure_output(&st, &duck).unwrap();
    println!(
        "measure output (full render + loudness): {:.2} s",
        t.elapsed().as_secs_f64()
    );
    let t = Instant::now();
    let mut pos = 0;
    while pos < mix.len() {
        let end = (pos + (1 << 16)).min(mix.len());
        std::hint::black_box(mix.render(&st, &duck, 1.0, pos, end).unwrap());
        pos = end;
    }
    println!(
        "render only:             {:.2} s",
        t.elapsed().as_secs_f64()
    );
    let t = Instant::now();
    let _ = mix
        .render(
            &st,
            &duck,
            lvl.gain,
            SR as usize * 400,
            SR as usize * 400 + 1024,
        )
        .unwrap();
    println!(
        "render 1024 frames for playback (21 ms of audio): {:.3} ms",
        t.elapsed().as_secs_f64() * 1000.0
    );
    println!(
        "store on disk: {:.0} MB",
        st.disk_usage().unwrap() as f64 / 1e6
    );
}

#[test]
fn player_notices_a_sound_card_that_stops_asking_for_audio() {
    // one playback, taken or not: without callbacks it must not stay "playing" for ever
    for taken in [false, true] {
        let (_d, st) = store();
        let seq = Sequence::from_samples(&st, SR, &music(5.0, 440.0)).unwrap();
        let (ctl, mut out) = Controller::new(SR, 2);
        ctl.play(Box::new(SequenceSource { store: st, seq }), 0, None);
        if taken {
            fill_until_past(&ctl, &mut out, &mut [0f32; 1024], 0);
        }
        assert!(ctl.is_playing());
        let t = Instant::now();
        while !ctl.failed() && t.elapsed() < PATIENCE {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(ctl.failed() && !ctl.is_playing(), "taken: {taken}");
        assert!(ctl.take_error().unwrap().contains("does not respond"));
    }
}

#[test]
fn a_loudness_without_its_minus_is_not_taken_as_it_stands() {
    let p = cutnduck_engine::mix::MixParams {
        target_lufs: 23.0,
        target_peak_db: 1.0,
        threshold_db: 40.0,
        ..Default::default()
    }
    .sanitized();
    assert_eq!(
        (p.target_lufs, p.target_peak_db, p.threshold_db),
        (-23.0, -1.0, -40.0)
    );
    let zero = cutnduck_engine::mix::MixParams {
        target_lufs: 0.0,
        ..Default::default()
    };
    assert_eq!(zero.sanitized().target_lufs, -9.0);
}
