//! Saved projects: round trip, saving only what changed, the "opened by someone else" lock.

use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::path::Path;

use cutnduck_engine::edit;
use cutnduck_engine::mix::{Mix, OutputNormalization, TrackKind, Trim};
use cutnduck_engine::project::{self, Project};
use cutnduck_engine::seq::Sequence;
use cutnduck_engine::store::BlockStore;

const SR: u32 = 48_000;

fn tone(secs: f64, channels: usize, freq: f64, amp: f64) -> Vec<Vec<f32>> {
    let n = (secs * SR as f64) as usize;
    (0..channels)
        .map(|c| {
            (0..n)
                .map(|i| {
                    (amp * (2.0 * PI * freq * (1.0 + c as f64 * 0.5) * i as f64 / SR as f64).sin())
                        as f32
                })
                .collect()
        })
        .collect()
}

fn sample_mix(st: &BlockStore) -> Mix {
    let mut mix = Mix::new(SR);
    mix.params.duck_db = 12.0;
    mix.params.normalization = OutputNormalization::Peak;
    let v = mix.add_track(TrackKind::Voice, "Głos 1").unwrap();
    let m = mix.add_track(TrackKind::Music, "Muzyka 1").unwrap();
    let voice = Sequence::from_samples(st, SR, &tone(3.0, 1, 220.0, 0.5)).unwrap();
    // above full scale: must survive the round trip exactly (float WAV)
    let loud = Sequence::from_samples(st, SR, &tone(2.0, 2, 330.0, 1.4)).unwrap();
    let bed = Sequence::from_samples(st, SR, &tone(4.0, 2, 110.0, 0.3)).unwrap();
    mix.add_clip(
        v,
        voice.clone(),
        "zapowiedź.wav",
        None,
        0,
        Some("doc-1".into()),
    )
    .unwrap();
    let id = mix.add_clip(v, loud, "głośny", None, 0, None).unwrap();
    mix.clip_mut(id).unwrap().gain_db = -9.0;
    mix.add_clip(v, voice, "zapowiedź again", None, 0, None)
        .unwrap(); // same audio twice
    mix.add_clip(m, bed, "podkład.mp3", Some(-12_000), 0, None)
        .unwrap();
    mix.tracks[m].mute = true;
    mix
}

fn audio_files(dir: &Path) -> BTreeMap<String, std::time::SystemTime> {
    std::fs::read_dir(dir.join("audio"))
        .unwrap()
        .flatten()
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                e.metadata().unwrap().modified().unwrap(),
            )
        })
        .collect()
}

fn render_all(mix: &Mix, st: &BlockStore) -> Vec<Vec<f32>> {
    let mut m = mix.clone();
    for t in &mut m.tracks {
        t.mute = false;
    }
    let duck = m.ducking(st).unwrap();
    m.render(st, &duck, 1.0, 0, m.len()).unwrap()
}

#[test]
fn round_trip_keeps_everything_exactly() {
    let tmp = tempfile::tempdir().unwrap();
    let st = BlockStore::open(tmp.path().join("s1")).unwrap();
    let mix = sample_mix(&st);
    let dir = project::with_extension(tmp.path().join(project::safe_file_name("Wiadomości 8:00")));
    assert!(dir.to_string_lossy().ends_with("Wiadomości 8.00.cutnduck"));
    {
        let mut p = Project::create(&dir).unwrap();
        assert_eq!(p.name(), "Wiadomości 8.00");
        p.save(&st, &mix).unwrap();
    }
    assert_eq!(
        audio_files(&dir).len(),
        3,
        "the same audio used twice is stored once"
    );

    // open in a different session, as on another computer
    let st2 = BlockStore::open(tmp.path().join("s2")).unwrap();
    let (p, loaded) = Project::open(&dir, &st2).unwrap();
    assert!(!p.is_read_only());
    assert_eq!(loaded.params, mix.params);
    assert_eq!(loaded.tracks.len(), 2);
    for (a, b) in loaded.tracks.iter().zip(&mix.tracks) {
        assert_eq!(
            (
                a.id,
                &a.name,
                a.kind,
                a.gain_db,
                a.mute,
                a.solo,
                a.loop_last
            ),
            (
                b.id,
                &b.name,
                b.kind,
                b.gain_db,
                b.mute,
                b.solo,
                b.loop_last
            )
        );
        for (x, y) in a.clips.iter().zip(&b.clips) {
            assert_eq!(
                (x.id, &x.name, x.start, x.gain_db, &x.source),
                (y.id, &y.name, y.start, y.gain_db, &y.source)
            );
            assert_eq!(
                x.audio.read(&st2, 0, x.audio.len()).unwrap(),
                y.audio.read(&st, 0, y.audio.len()).unwrap(),
                "clip {}",
                x.name
            );
        }
    }
    assert_eq!(
        render_all(&loaded, &st2),
        render_all(&mix, &st),
        "the mix sounds the same"
    );
    // new ids continue after the saved ones
    let mut loaded = loaded;
    let t = loaded.add_track(TrackKind::Voice, "Głos 2").unwrap();
    assert!(loaded.tracks[t].id > mix.tracks.iter().map(|t| t.id).max().unwrap());
}

#[test]
fn trimmed_clips_are_saved_whole_and_only_they_need_the_newer_version() {
    let tmp = tempfile::tempdir().unwrap();
    let st = BlockStore::open(tmp.path().join("s1")).unwrap();
    let mut mix = sample_mix(&st);
    let dir = tmp.path().join("a.cutnduck");
    let mut p = Project::create(&dir).unwrap();
    let file = |dir: &Path| -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(dir.join("project.json")).unwrap()).unwrap()
    };
    p.save(&st, &mix).unwrap();
    assert_eq!(file(&dir)["version"], 1, "0.2.0 can open it");
    assert!(!file(&dir).to_string().contains("trim"));

    let bed = mix.tracks[1].clips[0].id;
    let t = Trim {
        skip: 5000,
        looped: Some(400_000),
        ..Trim::default()
    };
    mix.clip_mut(bed).unwrap().set_trim(t, true);
    p.save(&st, &mix).unwrap();
    assert_eq!(file(&dir)["version"], 2);
    drop(p);
    let st2 = BlockStore::open(tmp.path().join("s2")).unwrap();
    let (_p, loaded) = Project::open(&dir, &st2).unwrap();
    let c = &loaded.tracks[1].clips[0];
    assert_eq!((c.trim, c.audio.len()), (t, 4 * SR as usize));
    assert_eq!(render_all(&loaded, &st2), render_all(&mix, &st));
}

#[test]
fn only_changed_audio_is_written_and_unused_audio_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let st = BlockStore::open(tmp.path().join("s")).unwrap();
    let mut mix = sample_mix(&st);
    let dir = tmp.path().join("p.cutnduck");
    let mut p = Project::create(&dir).unwrap();
    p.save(&st, &mix).unwrap();
    let first = audio_files(&dir);

    std::thread::sleep(std::time::Duration::from_millis(20));
    mix.tracks[0].clips[1].start += 4800; // only a position changes
    p.save(&st, &mix).unwrap();
    assert_eq!(audio_files(&dir), first, "no audio rewritten");

    // edit one clip's audio (as when it comes back from the editor)
    let c = &mut mix.tracks[0].clips[1];
    c.audio = edit::cut(&st, &c.audio, 1000, 20_000).unwrap();
    p.save(&st, &mix).unwrap();
    let after = audio_files(&dir);
    assert_eq!(after.len(), 3, "the old version is removed");
    assert_eq!(
        after.keys().filter(|k| !first.contains_key(*k)).count(),
        1,
        "one new file"
    );
    drop(p);

    // reopen and save without changes: nothing is written
    let st2 = BlockStore::open(tmp.path().join("s2")).unwrap();
    let (mut p, loaded) = Project::open(&dir, &st2).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    p.save(&st2, &loaded).unwrap();
    assert_eq!(audio_files(&dir), after);
}

#[test]
fn second_open_is_read_only_until_the_first_closes() {
    let tmp = tempfile::tempdir().unwrap();
    let st = BlockStore::open(tmp.path().join("s")).unwrap();
    let mix = sample_mix(&st);
    let dir = tmp.path().join("p.cutnduck");
    let mut first = Project::create(&dir).unwrap();
    first.save(&st, &mix).unwrap();

    let (mut second, m2) = Project::open(&dir, &st).unwrap();
    let h = second.held_by().expect("someone has it open").clone();
    assert_eq!(h.user, cutnduck_engine::paths::user_name());
    assert!(second.save(&st, &m2).is_err(), "read-only");
    assert!(
        !second.take_over().unwrap(),
        "cannot take over while the first has it"
    );

    // the read-only copy can be saved under another name
    let copy = second
        .save_as(&st, &m2, tmp.path().join("kopia.cutnduck"))
        .map_err(|(e, _)| e)
        .unwrap();
    assert!(!copy.is_read_only());
    assert_eq!(audio_files(copy.dir()).len(), 3);
    drop(copy);

    let (mut third, m3) = Project::open(&dir, &st).unwrap();
    assert!(third.is_read_only());
    drop(first); // the first person closes it
    assert!(third.take_over().unwrap());
    third.save(&st, &m3).unwrap();
}

#[test]
fn errors_are_clear() {
    let tmp = tempfile::tempdir().unwrap();
    let st = BlockStore::open(tmp.path().join("s")).unwrap();
    let mix = sample_mix(&st);
    let dir = tmp.path().join("p.cutnduck");
    Project::create(&dir).unwrap().save(&st, &mix).unwrap();
    assert!(
        Project::create(&dir).is_err(),
        "will not overwrite an existing project"
    );

    let victim = audio_files(&dir).keys().next().unwrap().clone();
    std::fs::remove_file(dir.join("audio").join(&victim)).unwrap();
    let e = Project::open(&dir, &st).err().unwrap().to_string();
    assert!(e.contains("missing"), "{e}");
}

#[test]
fn titles_become_safe_file_names() {
    use project::safe_file_name as f;
    assert_eq!(f("Wiadomości 8:00"), "Wiadomości 8.00");
    assert_eq!(f("Pogoda / sport?"), "Pogoda - sport-");
    assert_eq!(f("koniec.  "), "koniec");
    assert_eq!(f("con"), "_con");
    assert_eq!(f("COM3.txt"), "_COM3.txt");
    assert_eq!(f("Comedy"), "Comedy");
    assert_eq!(f("  "), "projekt");
}

#[test]
fn a_project_is_named_after_its_folder() {
    use project::name_without_extension as n;
    assert_eq!(n("Wiadomości.cutnduck"), "Wiadomości");
    assert_eq!(n("Wiadomości 8.00"), "Wiadomości 8.00");
    // "Save as" over an existing project keeps one ending, not two
    let again = project::with_extension(Path::new(n("Wiadomości.cutnduck")).to_path_buf());
    assert_eq!(again, Path::new("Wiadomości.cutnduck"));
}
