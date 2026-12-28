//! Recording into the editor.
//!
//! The page opens an input (`recOpen`) when the recording panel opens, so the level shows
//! before recording starts; `recStart` and `recStop` record; the result opens in the editor
//! as a new clip. While recording, [`App::tick`] notes the blocks stored so far in the
//! crash-recovery state, and cleanup waits (the newest blocks are not listed yet).

use crate::lang::txt;
use std::sync::Arc;

use cutnduck_engine::doc::Document;
use cutnduck_engine::recorder::{self, Recorder};
use cutnduck_engine::workspace::{Recording, SAMPLE_RATE};
use serde_json::{Value, json};

use crate::api::{App, Inner, Res, arg};

/// The open input and the recording going on.
pub(crate) struct RecState {
    pub(crate) rec: Arc<Recorder>,
    /// The name the recording gets (set at the start).
    name: String,
    /// Blocks last noted in the recovery state.
    noted: usize,
}

impl Inner {
    pub(crate) fn is_recording(&self) -> bool {
        self.rec.as_ref().is_some_and(|r| r.rec.is_recording())
    }
}

impl App {
    pub(crate) fn rec_call(&self, cmd: &str, args: &Value) -> Option<Res<Value>> {
        Some(match cmd {
            "recInputs" => recorder::inputs()
                .map(|l| json!(l))
                .map_err(|err| crate::msg::rec_error(&err)),
            "recOpen" => self.rec_open(args),
            "recState" => Ok(self.rec_state()),
            "recStart" => self.rec_start(args),
            "recPause" => arg(args, "on").and_then(|on| {
                let g = self.lock();
                let r = g.rec.as_ref().filter(|r| r.rec.is_recording());
                r.ok_or_else(|| txt("err.rec.notRunning"))?
                    .rec
                    .set_paused(on);
                Ok(Value::Null)
            }),
            "recStop" => self.rec_stop(args),
            "recClose" => {
                let mut g = self.lock();
                if g.is_recording() {
                    return Some(Err(txt("err.rec.stopFirst")));
                }
                g.rec = None;
                Ok(Value::Null)
            }
            _ => return None,
        })
    }

    fn rec_open(&self, args: &Value) -> Res<Value> {
        let device: Option<String> = arg(args, "device")?;
        let pick: Vec<u16> = arg(args, "channels")?;
        {
            let mut g = self.lock();
            if g.is_recording() {
                return Err(txt("err.rec.stopFirst"));
            }
            g.rec = None; // the previous input closes before the new one opens
        }
        let rec = Recorder::open(self.store(), device.as_deref(), &pick, SAMPLE_RATE)
            .map_err(|err| crate::msg::rec_error(&err))?;
        let info = json!({
            "device": rec.device_name(), "rate": rec.sample_rate(), "channels": rec.channels(),
        });
        self.lock().rec = Some(RecState {
            rec: Arc::new(rec),
            name: String::new(),
            noted: 0,
        });
        Ok(info)
    }

    fn rec_state(&self) -> Value {
        let g = self.lock();
        let Some(r) = g.rec.as_ref() else {
            return json!({ "open": false });
        };
        let rec = &r.rec;
        let lv = rec.levels();
        json!({
            "open": true, "recording": rec.is_recording(), "paused": rec.is_paused(),
            "secs": rec.frames() as f64 / rec.sample_rate() as f64,
            "peak": lv.peak, "clipped": lv.clipped, "heard": rec.heard_anything(),
            "failed": rec.failed(), "overruns": rec.overruns(),
            "error": rec.take_error().map(|m| crate::msg::recording(&m)),
        })
    }

    fn rec_start(&self, args: &Value) -> Res<Value> {
        let name: String = arg(args, "name")?;
        self.stop();
        let rec = {
            let mut g = self.lock();
            let r = g.rec.as_mut().ok_or_else(|| txt("err.rec.notOpen"))?;
            if r.rec.failed() {
                return Err(crate::msg::recording(
                    "sound input: the sound device is not available",
                ));
            }
            r.name = name;
            r.noted = 0;
            r.rec.clone()
        };
        rec.start().map_err(|err| crate::msg::rec_error(&err))?;
        let mut g = self.lock();
        let r = g.rec.as_ref().expect("checked above");
        let note = Recording {
            name: r.name.clone(),
            seq: r.rec.so_far(),
        };
        g.wsm().set_recording(Some(note));
        Ok(Value::Null)
    }

    /// Ends the recording and opens it in the editor, or, with `into` ({start, end, ver}),
    /// puts it in place of that part of the clip open there (an undo step).
    fn rec_stop(&self, args: &Value) -> Res<Value> {
        let into: Option<RecInto> = crate::api::opt(args, "into")?;
        let (rec, name) = {
            let g = self.lock();
            let r = g.rec.as_ref().ok_or_else(|| txt("err.rec.notOpen"))?;
            (r.rec.clone(), r.name.clone())
        };
        // cleanup waits: until the recording is in the editor, not all its blocks are listed
        let _b = self.busy();
        // what is stored is never given up: without an answer from the writer, the blocks it
        // had finished are the recording
        let (seq, stop_err) = match rec.stop() {
            Ok(seq) => (seq, None),
            Err(err) => (rec.so_far(), Some(crate::msg::rec_error(&err))),
        };
        // why the recording may be shorter than expected (disk full, device unplugged)
        let warning = rec
            .take_error()
            .map(|m| crate::msg::recording(&m))
            .or(stop_err);
        if seq.len() < rec.sample_rate() as usize / 10 {
            self.lock().wsm().set_recording(None);
            return Err(warning.unwrap_or_else(|| txt("err.rec.nothing")));
        }
        let mut out = json!({ "overruns": rec.overruns(), "warning": warning });
        let mut put = None;
        if let Some(i) = into {
            if self.lock().ed_ver == i.ver {
                let part = seq.clone();
                match self.ed_put(Some(i.ver), i.start, i.end, move |st, d| {
                    cutnduck_engine::edit::conform(
                        st,
                        &part,
                        d.current.sample_rate,
                        d.current.channels,
                    )
                }) {
                    Ok(crate::api::Reply::Json(v)) => put = Some(v),
                    Ok(crate::api::Reply::Bytes(_)) => put = Some(Value::Null),
                    Err(err) => out["putError"] = json!(err),
                }
            }
            // the clip changed meanwhile, or the recording could not go into it: it is not
            // lost, it opens on its own
            out["separate"] = json!(put.is_none());
        }
        out["editor"] = put.unwrap_or_else(|| self.ed_install(Document::recorded(name, seq), None));
        // only now is the recording safe without its recovery note
        self.lock().wsm().set_recording(None);
        Ok(out)
    }

    /// While recording, notes new blocks in the recovery state (called from `tick`).
    pub(crate) fn rec_note(g: &mut Inner) {
        let Some(r) = g.rec.as_mut() else { return };
        if !r.rec.is_recording() {
            return;
        }
        let seq = r.rec.so_far();
        if seq.pieces.len() == r.noted {
            return;
        }
        r.noted = seq.pieces.len();
        let name = r.name.clone();
        g.wsm().set_recording(Some(Recording { name, seq }));
    }

    /// At exit: a recording still going on is ended and kept for recovery.
    pub(crate) fn rec_shutdown(g: &mut Inner) {
        let Some(r) = g.rec.take() else { return };
        if r.rec.is_recording()
            && let Ok(seq) = r.rec.stop()
            && !seq.is_empty()
        {
            g.wsm().set_recording(Some(Recording { name: r.name, seq }));
        }
    }
}

/// Where a recording goes into the clip open in the editor.
#[derive(serde::Deserialize)]
struct RecInto {
    start: usize,
    end: usize,
    /// The clip's version when recording started.
    ver: u64,
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use cutnduck_engine::recorder::Capture;
    use cutnduck_engine::store::BLOCK_FRAMES;
    use cutnduck_engine::workspace::Workspace;

    use super::*;

    /// The app with a clip of `clip` frames in the editor and a recording of two stored
    /// blocks and a bit going on.
    fn recording(root: &Path, clip: usize) -> (App, Capture) {
        let app = App::with_workspace(Workspace::new(root).unwrap(), Default::default());
        let audio = vec![vec![0.1f32; clip]];
        let seq = cutnduck_engine::seq::Sequence::from_samples(&app.store(), SAMPLE_RATE, &audio);
        app.ed_install(Document::new("klip", seq.unwrap()), None);
        let (rec, mut cap) = Recorder::new(app.store(), SAMPLE_RATE, 1, &[0]).unwrap();
        app.lock().rec = Some(RecState {
            rec: Arc::new(rec),
            name: String::new(),
            noted: 0,
        });
        app.rec_start(&json!({ "name": "Nagranie" })).unwrap();
        for stored in 1..=2 {
            // a block at a time: more does not fit in the recorder's buffer
            cap.process(&vec![0.25; BLOCK_FRAMES]);
            let t = Instant::now();
            while app.lock().rec.as_ref().unwrap().rec.pieces().len() < stored {
                assert!(t.elapsed() < Duration::from_secs(10), "blocks stored");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        cap.process(&vec![0.25; 9600]);
        (app, cap)
    }

    /// What is in the editor: name, length, and that all its audio can be read.
    fn editor(app: &App) -> (String, usize) {
        app.lock().ws().collect_garbage().unwrap();
        let g = app.lock();
        let d = &g.ws().state.documents[0];
        let ch = d.current.read(g.ws().store(), 0, d.current.len()).unwrap();
        (d.name.clone(), ch[0].len())
    }

    fn with_full_disk<T>(app: &App, f: impl FnOnce() -> T) -> T {
        let dir = app.store().dir().to_path_buf();
        let aside = dir.with_extension("aside");
        std::fs::rename(&dir, &aside).unwrap();
        let r = f();
        std::fs::rename(&aside, &dir).unwrap();
        r
    }

    #[test]
    fn a_recording_goes_into_the_open_clip() {
        let d = tempfile::tempdir().unwrap();
        let (app, _cap) = recording(d.path(), 48_000);
        let ver = app.lock().ed_ver;
        let into = json!({ "into": { "start": 100, "end": 100, "ver": ver } });
        let r = app.rec_stop(&into).unwrap();
        assert_eq!(r["separate"], false);
        assert!(r["warning"].is_null() && !r["editor"]["put"].is_null());
        assert_eq!(
            editor(&app),
            ("klip".into(), 48_000 + 2 * BLOCK_FRAMES + 9600)
        );
        assert!(app.lock().ws().state.recording.is_none());
    }

    #[test]
    fn a_recording_never_goes_into_a_clip_that_changed() {
        let d = tempfile::tempdir().unwrap();
        let (app, _cap) = recording(d.path(), 48_000);
        let ver = app.lock().ed_ver;
        let other = app.lock().ws().state.documents[0].current.clone();
        app.ed_install(Document::new("inny", other.clone()), None);
        // changed between the check at the stop and the insert
        let r = app.ed_put(Some(ver), 100, 100, |_, _| Ok(other));
        assert!(r.is_err());
        let len = app.lock().ws().state.documents[0].current.len();
        assert_eq!(len, 48_000);
        // changed before the stop
        let into = json!({ "into": { "start": 100, "end": 100, "ver": ver } });
        let r = app.rec_stop(&into).unwrap();
        assert_eq!(r["separate"], true);
        assert_eq!(editor(&app).0, "Nagranie");
    }

    #[test]
    fn a_full_disk_at_the_stop_opens_what_is_stored() {
        let d = tempfile::tempdir().unwrap();
        let (app, _cap) = recording(d.path(), 48_000);
        let r = with_full_disk(&app, || app.rec_stop(&json!({}))).unwrap();
        assert!(
            r["warning"]
                .as_str()
                .unwrap()
                .contains("nie można zapisywać")
        );
        assert_eq!(
            r["editor"]["unsaved"], true,
            "a recording is in no file yet"
        );
        assert_eq!(editor(&app), ("Nagranie".into(), 2 * BLOCK_FRAMES));
    }

    #[test]
    fn a_recording_that_cannot_go_into_the_clip_opens_on_its_own() {
        let d = tempfile::tempdir().unwrap();
        let (app, _cap) = recording(d.path(), 48_000);
        let ver = app.lock().ed_ver;
        // a range the clip does not have: putting it there fails
        let into = json!({ "into": { "start": 90_000, "end": 95_000, "ver": ver } });
        let r = app.rec_stop(&into).unwrap();
        assert_eq!(r["separate"], true);
        assert!(r["putError"].is_string());
        assert_eq!(editor(&app), ("Nagranie".into(), 2 * BLOCK_FRAMES + 9600));
    }
}
