//! Transcription: the clip open in the editor (as edited) to a text file.
//!
//! Downloading a model and transcribing take minutes, so each runs on its own thread as a
//! job; the page polls `trState` for progress and can cancel with `trCancel`. The audio is
//! taken from the clip when the job starts, so editing meanwhile changes nothing.

use crate::lang::txt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use cutnduck_engine::transcribe::{self, MODELS, VAD};
use serde_json::{Value, json};

use crate::api::{App, Res, arg};

/// Recognition on this computer still running, also after a cancel (until its window ends).
static LOCAL_BUSY: AtomicBool = AtomicBool::new(false);

/// A download or transcription going on (or just ended, until the page has seen the end).
pub(crate) struct Job {
    kind: &'static str,
    cancel: Arc<AtomicBool>,
    state: Arc<Mutex<JobState>>,
}

#[derive(Default)]
struct JobState {
    /// 0..=1.
    progress: f64,
    /// Set when the job ends: what it made, or the error (already in the language of the program).
    done: Option<Res<Value>>,
}

impl App {
    pub(crate) fn tr_call(&self, cmd: &str, args: &Value) -> Option<Res<Value>> {
        Some(match cmd {
            "trModels" => Ok(json!({
                "models": MODELS.iter().map(|m| json!({
                    "id": m.id, "bytes": m.bytes, "installed": m.is_installed(),
                })).collect::<Vec<_>>(),
                "speech": transcribe::SPEECH,
                "vadInstalled": VAD.is_installed(),
                "vadBytes": VAD.bytes,
                // whether this computer can transcribe by itself (see transcribe::cpu_ok)
                "cpuOk": transcribe::cpu_ok(),
            })),
            "trDownload" => self.tr_download(args),
            "trStart" => self.tr_start(args),
            "trState" => Ok(self.tr_state()),
            // answers within seconds: whether the server is there and ready
            "trServerCheck" => tr_server_check(args),
            "trCancel" => {
                if let Some(j) = self.lock().job.as_ref() {
                    j.cancel.store(true, Ordering::Relaxed);
                }
                Ok(Value::Null)
            }
            _ => return None,
        })
    }

    /// Starts a job unless one is running.
    fn tr_spawn(
        &self,
        kind: &'static str,
        work: impl FnOnce(&dyn Fn(f64), &AtomicBool) -> Res<Value> + Send + 'static,
    ) -> Res<Value> {
        let mut g = self.lock();
        if let Some(j) = g.job.as_ref()
            && j.state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .done
                .is_none()
        {
            return Err(match j.kind {
                "download" => txt("err.tr.downloading"),
                _ => txt("err.tr.running"),
            });
        }
        let job = Job {
            kind,
            cancel: Arc::new(AtomicBool::new(false)),
            state: Arc::new(Mutex::new(JobState::default())),
        };
        let (cancel, state) = (job.cancel.clone(), job.state.clone());
        g.job = Some(job);
        std::thread::spawn(move || {
            let st = state.clone();
            let progress = move |p: f64| {
                st.lock().unwrap_or_else(|p| p.into_inner()).progress = p.clamp(0.0, 1.0);
            };
            let r = work(&progress, &cancel);
            state.lock().unwrap_or_else(|p| p.into_inner()).done = Some(r);
        });
        Ok(Value::Null)
    }

    /// Downloads a model (and the voice detector the first time).
    fn tr_download(&self, args: &Value) -> Res<Value> {
        let id: String = arg(args, "model")?;
        let m = *transcribe::model(&id).ok_or_else(|| txt("err.tr.model"))?;
        self.tr_spawn("download", move |progress, cancel| {
            let need: Vec<_> = [VAD, m].into_iter().filter(|x| !x.is_installed()).collect();
            let total: u64 = need.iter().map(|x| x.bytes).sum::<u64>().max(1);
            let mut before = 0u64;
            for x in need {
                let ok = x
                    .download(&mut |done, _| {
                        progress((before + done) as f64 / total as f64);
                        !cancel.load(Ordering::Relaxed)
                    })
                    .map_err(crate::api::e)?;
                if !ok {
                    return Ok(json!({ "cancelled": true }));
                }
                before += x.bytes;
            }
            Ok(json!({ "model": id }))
        })
    }

    /// Transcribes the editor's clip as it is now into a text file.
    fn tr_start(&self, args: &Value) -> Res<Value> {
        let path: PathBuf = arg(args, "path")?;
        let speech: String = arg(args, "speech")?;
        let speech = *transcribe::SPEECH
            .iter()
            .find(|l| **l == speech)
            .ok_or_else(|| txt("err.tr.speech"))?;
        if let Some(addr) = args
            .get("server")
            .and_then(Value::as_str)
            .filter(|a| !a.trim().is_empty())
        {
            return self.tr_start_server(addr, path, speech);
        }
        let id: String = arg(args, "model")?;
        let m = *transcribe::model(&id).ok_or_else(|| txt("err.tr.model"))?;
        if !m.is_installed() || !VAD.is_installed() {
            return Err(txt("err.tr.noModel"));
        }
        let (seq, _) = self.ed_snapshot()?;
        let secs = seq.duration_secs();
        // the audio is read now (blocks may be cleaned up once the clip changes)
        let pcm = transcribe::prepare(&self.store(), &seq).map_err(crate::api::e)?;
        let (threads, layout) = transcribe::threads();
        if LOCAL_BUSY.load(Ordering::Relaxed) {
            return Err(txt("err.tr.stillEnding"));
        }
        self.tr_spawn("transcribe", move |progress, cancel| {
            let t = std::time::Instant::now();
            let stop = Arc::new(AtomicBool::new(false));
            let progress_cell = Arc::new(Mutex::new(0.0f64));
            let (tx, rx) = std::sync::mpsc::channel();
            // whisper.cpp looks at the cancel flag only between 30 s windows, and on a slow
            // laptop one window can take minutes. So the work runs on a thread of its own: on
            // cancel the app stops waiting at once, and the thread ends after its window.
            LOCAL_BUSY.store(true, Ordering::Relaxed);
            let (watch, pc) = (stop.clone(), progress_cell.clone());
            std::thread::spawn(move || {
                struct Done;
                impl Drop for Done {
                    fn drop(&mut self) {
                        LOCAL_BUSY.store(false, Ordering::Relaxed);
                    }
                }
                let _done = Done; // also when it panics
                let r = transcribe::transcribe(
                    &m.path(),
                    &VAD.path(),
                    &pcm,
                    speech,
                    threads,
                    move |p| *pc.lock().unwrap_or_else(|e| e.into_inner()) = p as f64 / 100.0,
                    watch,
                );
                let _ = tx.send(r);
            });
            let segs = loop {
                if cancel.load(Ordering::Relaxed) {
                    stop.store(true, Ordering::Relaxed);
                    crate::crash::log(
                        "INFO",
                        &format!(
                            "transcription cancelled after {:.0} s; {layout}",
                            t.elapsed().as_secs_f64()
                        ),
                    );
                    return Ok(json!({ "cancelled": true }));
                }
                progress(*progress_cell.lock().unwrap_or_else(|e| e.into_inner()));
                match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                    Ok(r) => break r.map_err(crate::api::e)?,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        return Err(txt("err.tr.broken"));
                    }
                }
            };
            if let Some(tr) = &segs {
                let took = t.elapsed().as_secs_f64();
                crate::crash::log(
                    "INFO",
                    &format!(
                        "transcribed {secs:.0} s ({:.0} s of speech) with {} in {took:.0} s, \
                         {:.1} s per minute of speech; {layout}",
                        tr.speech_secs,
                        m.id,
                        took / tr.speech_secs.max(1.0) * 60.0
                    ),
                );
            }
            finish(segs.map(|t| t.segments), &path, t, secs)
        })
    }

    /// The same on a transcription server. When the server does not answer, the job ends
    /// with `serverDown` (and the page offers this computer instead).
    fn tr_start_server(&self, addr: &str, path: PathBuf, speech: &'static str) -> Res<Value> {
        let server = transcribe::Server::parse(addr).ok_or_else(|| txt("err.server.address"))?;
        let (seq, _) = self.ed_snapshot()?;
        let secs = seq.duration_secs();
        let pcm = transcribe::prepare(&self.store(), &seq).map_err(crate::api::e)?;
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        self.tr_spawn("transcribe", move |_progress, cancel| {
            if let Err(err) = server.check() {
                return Ok(json!({ "serverDown": true, "why": crate::api::e(err) }));
            }
            let t = std::time::Instant::now();
            let stop = Arc::new(AtomicBool::new(false));
            let vad = VAD.is_installed().then(|| VAD.path());
            let segs = std::thread::scope(|sc| {
                let worker = sc.spawn(|| {
                    transcribe::transcribe_on(
                        &server,
                        vad.as_deref(),
                        &pcm,
                        speech,
                        threads,
                        stop.clone(),
                    )
                });
                while !worker.is_finished() {
                    if cancel.load(Ordering::Relaxed) {
                        stop.store(true, Ordering::Relaxed);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                worker.join()
            })
            .map_err(|_| txt("err.server.broken"))?
            .map_err(crate::api::e)?;
            finish(segs, &path, t, secs).map(|mut v| {
                v["server"] = json!(server.base());
                v
            })
        })
    }

    fn tr_state(&self) -> Value {
        let mut g = self.lock();
        let Some(j) = g.job.as_ref() else {
            return json!({ "running": false });
        };
        let mut s = j.state.lock().unwrap_or_else(|p| p.into_inner());
        let kind = j.kind;
        let progress = s.progress;
        match s.done.take() {
            None => json!({ "running": true, "kind": kind, "progress": progress }),
            Some(r) => {
                drop(s);
                g.job = None;
                match r {
                    Ok(v) => json!({ "running": false, "kind": kind, "result": v }),
                    Err(m) => json!({ "running": false, "kind": kind, "error": m }),
                }
            }
        }
    }
}

/// Writes the text file (unless cancelled) and says what was made.
fn finish(
    segs: Option<Vec<transcribe::Segment>>,
    path: &std::path::Path,
    t: std::time::Instant,
    secs: f64,
) -> Res<Value> {
    let Some(segs) = segs else {
        return Ok(json!({ "cancelled": true }));
    };
    let text = transcribe::to_text(&segs);
    std::fs::write(path, &text).map_err(|err| crate::api::e(err.into()))?;
    Ok(json!({
        "path": path, "words": text.split_whitespace().count(),
        "secs": t.elapsed().as_secs_f64(), "audio": secs,
    }))
}

fn tr_server_check(args: &Value) -> Res<Value> {
    let addr: String = arg(args, "server")?;
    let server = transcribe::Server::parse(&addr).ok_or_else(|| txt("err.server.addressShort"))?;
    server.check().map_err(crate::api::e)?;
    Ok(json!({ "server": server.base() }))
}
