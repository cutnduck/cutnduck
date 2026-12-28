//! Crash recovery, including a real crash: a child process is killed with abort().

use std::f64::consts::PI;
use std::path::Path;
use std::time::Duration;

use cutnduck_engine::doc::Document;
use cutnduck_engine::edit;
use cutnduck_engine::mix::TrackKind;
use cutnduck_engine::seq::Sequence;
use cutnduck_engine::workspace::{self, DEFAULT_MAX_BYTES, SAMPLE_RATE as SR, Workspace};

fn tone(secs: f64, freq: f64) -> Vec<Vec<f32>> {
    let n = (secs * SR as f64) as usize;
    let c: Vec<f32> = (0..n)
        .map(|i| (0.4 * (2.0 * PI * freq * i as f64 / SR as f64).sin()) as f32)
        .collect();
    vec![c.clone(), c]
}

/// The work the child does before it crashes.
fn build_work(root: &Path) -> Workspace {
    let mut ws = Workspace::new(root).unwrap();
    let st = ws.store().clone();
    let seq = Sequence::from_samples(&st, SR, &tone(10.0, 220.0)).unwrap();
    let mut doc = Document::new("zapowiedź.wav", seq);
    doc.apply(edit::cut(&st, &doc.current, 48_000, 96_000).unwrap());
    doc.marks.add(200_000, 210_000);
    ws.state.documents.push(doc);
    let mix = &mut ws.state.mix;
    let v = mix.add_track(TrackKind::Voice, "Głos 1").unwrap();
    let m = mix.add_track(TrackKind::Music, "Muzyka 1").unwrap();
    ws.state.mix_history.record(&ws.state.mix);
    let voice = ws.state.documents[0].current.clone();
    ws.state
        .mix
        .add_clip(v, voice, "zapowiedź.wav", None, 0, Some("doc-0".into()))
        .unwrap();
    ws.state.mix_history.record(&ws.state.mix);
    let bed = Sequence::from_samples(&st, SR, &tone(5.0, 110.0)).unwrap();
    ws.state
        .mix
        .add_clip(m, bed, "podkład", None, 0, None)
        .unwrap();
    ws.state.mix_history.record(&ws.state.mix);
    ws.changed();
    ws.save_now().unwrap();
    ws
}

const CHILD: &str = "CUTNDUCK_CRASH_CHILD";

/// Runs only inside the child process.
#[test]
fn crash_child() {
    let Ok(root) = std::env::var(CHILD) else {
        return;
    };
    let mut ws = build_work(Path::new(&root));
    // work in progress at the moment of the crash: blocks written but not saved in the state
    let st = ws.store().clone();
    Sequence::from_samples(&st, SR, &tone(3.0, 880.0)).unwrap();
    ws.state.mix.tracks[0].gain_db = -20.0; // a change not saved yet (it is lost; that is fine)
    ws.changed();
    std::process::abort();
}

#[test]
fn real_crash_is_found_and_recovered_with_undo() {
    let root = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_child", "--nocapture", "--test-threads=1"])
        .env(CHILD, root.path())
        .stderr(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success(), "the child crashed");

    let found = workspace::unfinished(root.path(), DEFAULT_MAX_BYTES).unwrap();
    assert_eq!(found.len(), 1);
    let s = found[0].summary.clone().unwrap();
    assert_eq!(
        (s.title.as_str(), s.editor_clips, s.mix_clips, s.unsaved),
        ("zapowiedź.wav", 1, 2, true)
    );
    assert!(s.mix_secs > 10.0);

    let mut ws = Workspace::recover(&found[0].dir).unwrap();
    let st = ws.store().clone();
    // the editor clip, its marks and its undo history are back
    let doc = &mut ws.state.documents[0];
    assert_eq!(doc.current.len(), 480_000 - 48_000 - 240);
    assert_eq!(doc.marks.ranges(), &[(200_000, 210_000)]);
    assert!(doc.undo());
    assert_eq!(
        doc.current.read(&st, 0, doc.current.len()).unwrap(),
        tone(10.0, 220.0)
    );
    // the mix and its undo history
    assert_eq!(
        ws.state.mix.tracks[0].gain_db, 0.0,
        "the change after the last save is not there"
    );
    assert_eq!(ws.state.mix.tracks[1].clips.len(), 1);
    let mut mix = ws.state.mix.clone();
    assert!(ws.state.mix_history.undo(&mut mix));
    assert!(mix.tracks[1].clips.is_empty());
    // the half-finished import's blocks were cleaned up: only blocks something uses remain
    let live = ws.state.live_blocks();
    assert_eq!(
        st.ids()
            .unwrap()
            .into_iter()
            .collect::<std::collections::HashSet<_>>(),
        live
    );

    // while recovered and open it is not offered again; closing removes it for good
    assert!(
        workspace::unfinished(root.path(), DEFAULT_MAX_BYTES)
            .unwrap()
            .is_empty()
    );
    let dir = ws.dir().to_path_buf();
    ws.close().unwrap();
    assert!(!dir.exists());
}

#[test]
fn saves_are_delayed_until_changes_settle() {
    let root = tempfile::tempdir().unwrap();
    let mut ws = build_work(root.path());
    ws.state.mix.tracks[0].gain_db = 3.0;
    ws.changed();
    assert!(!ws.tick().unwrap(), "not at once");
    assert!(ws.has_pending_save());
    std::thread::sleep(Duration::from_millis(1100));
    assert!(ws.tick().unwrap());
    assert!(!ws.has_pending_save());
    assert!(!ws.tick().unwrap(), "nothing more to save");
    let dir = ws.dir().to_path_buf();
    drop(ws); // the app quits without closing: the work is kept
    let back = Workspace::recover(&dir).unwrap();
    assert_eq!(back.state.mix.tracks[0].gain_db, 3.0);
}

#[test]
fn project_save_clears_unsaved_and_title_follows_the_project() {
    let root = tempfile::tempdir().unwrap();
    let mut ws = build_work(root.path());
    ws.project_saved(Path::new("/projekty/Wiadomości 8.00.cutnduck"))
        .unwrap();
    let dir = ws.dir().to_path_buf();
    drop(ws);
    let found = workspace::unfinished(root.path(), DEFAULT_MAX_BYTES).unwrap();
    let s = found
        .iter()
        .find(|u| u.dir == dir)
        .unwrap()
        .summary
        .clone()
        .unwrap();
    assert_eq!(s.title, "Wiadomości 8.00");
    assert!(!s.unsaved);
}

#[test]
fn empty_leftovers_are_removed_and_the_size_limit_drops_the_oldest() {
    let root = tempfile::tempdir().unwrap();
    // crashed before anything was saved: nothing to offer, folder removed
    let empty = Workspace::new(root.path()).unwrap();
    let empty_dir = empty.dir().to_path_buf();
    drop(empty);
    let mut dirs = Vec::new();
    for _ in 0..3 {
        let ws = build_work(root.path());
        dirs.push(ws.dir().to_path_buf());
        drop(ws);
        std::thread::sleep(Duration::from_millis(1100)); // distinct save times
    }
    // a description that cannot be read is kept, with its audio, for the person to decide
    let broken = build_work(root.path());
    let broken_dir = broken.dir().to_path_buf();
    drop(broken);
    std::fs::write(broken_dir.join("manifest.json"), b"{ not json").unwrap();
    let all = workspace::unfinished(root.path(), DEFAULT_MAX_BYTES).unwrap();
    assert!(!empty_dir.exists());
    let unreadable: Vec<_> = all.iter().filter(|u| u.summary.is_none()).collect();
    assert_eq!(unreadable.len(), 1, "kept and listed");
    assert_eq!(unreadable[0].dir, broken_dir);
    std::fs::remove_dir_all(&broken_dir).unwrap();
    let all = workspace::unfinished(root.path(), DEFAULT_MAX_BYTES).unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].dir, dirs[2], "newest first");
    let one = all[0].size_bytes;
    let kept = workspace::unfinished(root.path(), one * 2 + one / 2).unwrap();
    assert_eq!(kept.len(), 2);
    assert!(!dirs[0].exists(), "the oldest went");
}

#[test]
fn a_recording_cut_short_by_a_crash_comes_back_in_the_editor() {
    use cutnduck_engine::recorder::Recorder;
    use cutnduck_engine::store::BLOCK_FRAMES;
    use cutnduck_engine::workspace::Recording;
    let root = tempfile::tempdir().unwrap();
    let mut ws = Workspace::new(root.path()).unwrap();
    let (rec, mut cap) = Recorder::new(ws.store().clone(), SR, 2, &[0]).unwrap();
    rec.start().unwrap();
    let frames = BLOCK_FRAMES * 2 + 5_000;
    let audio: Vec<f32> = (0..frames * 2)
        .map(|i| ((i / 2) % 1000) as f32 / 2000.0)
        .collect();
    for c in audio.chunks(9_600) {
        cap.process(c);
        std::thread::sleep(Duration::from_millis(3));
    }
    // the writer saves full blocks in the background: slow on a busy computer (CI)
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while rec.pieces().len() < 2 && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    // the app notes the progress twice a second; cleanup must not remove what it noted
    ws.set_recording(Some(Recording {
        name: "Nagranie 22.12 08.15".into(),
        seq: rec.so_far(),
    }));
    ws.save_now().unwrap();
    ws.collect_garbage().unwrap();
    let dir = ws.dir().to_path_buf();
    drop(rec); // the program dies mid-recording
    drop(ws);
    let found = workspace::unfinished(root.path(), DEFAULT_MAX_BYTES).unwrap();
    assert_eq!(found.len(), 1, "offered for recovery");
    assert_eq!(found[0].summary.as_ref().unwrap().editor_clips, 1);
    let back = Workspace::recover(&dir).unwrap();
    assert!(back.state.recording.is_none());
    let doc = &back.state.documents[0];
    assert_eq!(doc.name, "Nagranie 22.12 08.15 (przerwane)");
    assert!(doc.recorded, "in no file: work to keep even unchanged");
    assert_eq!(
        doc.current.len(),
        BLOCK_FRAMES * 2,
        "everything up to the last full block"
    );
    let got = doc.current.read(back.store(), 0, 1000).unwrap();
    assert_eq!(got[0][999], 999.0 / 2000.0);
}
