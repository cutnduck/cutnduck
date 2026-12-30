//! Unfinished work (crash recovery) and projects.
//!
//! The session folder holds the work in progress. At a normal exit it is deleted when the
//! work is done (saved to its project, exported, or sent from the editor to the mix); then
//! nothing is offered at the next start. Otherwise it stays, and the next start offers it.

use crate::lang::{txt, txt_with};
use std::path::PathBuf;

use cutnduck_engine::mix::{Mix, MixHistory};
use cutnduck_engine::project::{self, Project};
use cutnduck_engine::workspace::{self, Unfinished, Workspace};
use serde_json::{Value, json};

use crate::api::{App, Inner, Res, arg, e};

fn same_dir(a: &std::path::Path, b: &std::path::Path) -> bool {
    std::fs::canonicalize(a).ok() == std::fs::canonicalize(b).ok()
}

/// Unfinished work found at start-up, before this run's own session was created.
pub fn find_unfinished() -> Vec<Unfinished> {
    workspace::unfinished(
        &cutnduck_engine::paths::session_root(),
        workspace::DEFAULT_MAX_BYTES,
    )
    .unwrap_or_default()
}

impl Inner {
    /// Is there work that would be lost if the session folder went now?
    pub(crate) fn work_is_done(&self) -> bool {
        let st = &self.ws().state;
        let mix_done = st.mix.is_empty() || !st.unsaved || self.mix_done_ver == Some(self.mix_ver);
        mix_done && self.editor_is_done() && st.recording.is_none()
    }

    /// Another mix is open: what the editor holds is new to it, even if a clip there has the
    /// same source (projects saved from one another, or with an old version).
    fn unlink_editor(&mut self) {
        self.ed_source = crate::api::new_source();
        self.ed_opened = None;
    }

    /// Is the clip in the editor (if any) also somewhere else: a file or the mix?
    pub(crate) fn editor_is_done(&self) -> bool {
        // a recording is in no file until exported, so even unchanged it is unfinished work
        let docs = &self.ws().state.documents;
        docs.iter().all(|d| !d.is_modified() && !d.recorded)
            || self.ed_done_ver == Some(self.ed_ver)
    }
}

impl App {
    pub(crate) fn proj_call(&self, cmd: &str, args: &Value) -> Option<Res<Value>> {
        Some(match cmd {
            "recoverList" => Ok(self.recover_list()),
            "recover" => self.recover(arg(args, "dir")),
            "recoverDiscard" => (|| {
                let dir: PathBuf = arg(args, "dir")?;
                let mut g = self.lock();
                let i = g
                    .unfinished
                    .iter()
                    .position(|u| u.dir == dir)
                    .ok_or_else(|| txt("err.recover.gone"))?;
                // e.g. restored meanwhile in another Cut'n'Duck window
                if cutnduck_engine::session::is_held(&dir) {
                    return Err(txt("err.workOpen"));
                }
                std::fs::remove_dir_all(&dir).map_err(|err| e(err.into()))?;
                g.unfinished.remove(i);
                Ok(self.recover_list_of(&g))
            })(),
            "projState" => Ok(self.proj_state(&self.lock())),
            "projDefaultDir" => {
                let d = cutnduck_engine::paths::default_projects_dir();
                let _ = std::fs::create_dir_all(&d);
                Ok(json!(d))
            }
            "projNew" => {
                self.stop();
                let mut g = self.lock();
                g.project = None;
                let st = &mut g.wsm().state;
                let params = st.mix.params;
                st.mix = Mix::new(st.mix.sample_rate);
                st.mix.params = params;
                st.mix_history = MixHistory::default();
                st.project = None;
                st.unsaved = false;
                g.unlink_editor();
                g.mix_ver += 1;
                g.mix_cache = None;
                g.wsm().changed();
                Ok(self.proj_reply(&g))
            }
            "projOpen" => (|| {
                let dir: PathBuf = arg(args, "path")?;
                self.stop();
                let _b = self.busy();
                {
                    // opening the project that is already open here: let go of it first, or
                    // it would look as if someone else had it
                    let mut g = self.lock();
                    if g.project.as_ref().is_some_and(|p| same_dir(p.dir(), &dir)) {
                        g.project = None;
                    }
                }
                let (p, mix) = Project::open(&dir, &self.store()).map_err(e)?;
                let mut g = self.lock();
                if mix.sample_rate != g.ws().state.mix.sample_rate {
                    return Err(txt_with("err.project.rate", &[("rate", &mix.sample_rate)]));
                }
                let st = &mut g.wsm().state;
                st.mix = mix;
                st.mix_history = MixHistory::default();
                st.mix_history.record(&st.mix);
                g.project = Some(p);
                g.unlink_editor();
                g.mix_ver += 1;
                g.mix_cache = None;
                g.wsm().project_saved(&dir).map_err(e)?;
                Ok(self.proj_reply(&g))
            })(),
            "projSave" => self.proj_save(None),
            "projSaveAs" => (|| {
                // a name that works on every system ("8:00" becomes "8.00"), with the ending
                let path: PathBuf = arg(args, "path")?;
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let stem = project::name_without_extension(&name);
                let dir = path.with_file_name(project::safe_file_name(stem));
                self.proj_save(Some(project::with_extension(dir)))
            })(),
            "projTakeOver" => (|| {
                let mut g = self.lock();
                let p = g.project.as_mut().ok_or_else(|| txt("err.project.none"))?;
                if !p.take_over().map_err(e)? {
                    return Err(txt("err.project.stillHeld"));
                }
                Ok(self.proj_state(&g))
            })(),
            "canClose" => Ok(json!(self.lock().work_is_done())),
            _ => return None,
        })
    }

    fn recover_list(&self) -> Value {
        self.recover_list_of(&self.lock())
    }

    fn recover_list_of(&self, g: &Inner) -> Value {
        json!(g.unfinished.iter().map(|u| {
            let s = u.summary.clone().unwrap_or_default();
            json!({
                "dir": u.dir, "saved": u.saved_unix, "bytes": u.size_bytes, "title": s.title,
                "project": s.project, "unsaved": s.unsaved, "editorClips": s.editor_clips,
                "mixClips": s.mix_clips, "mixSecs": s.mix_secs, "readable": u.summary.is_some(),
            })
        }).collect::<Vec<_>>())
    }

    /// Continues unfinished work in place of the (still empty) fresh session.
    fn recover(&self, dir: Res<PathBuf>) -> Res<Value> {
        let dir = dir?;
        self.stop();
        let mut g = self.lock();
        let i = g
            .unfinished
            .iter()
            .position(|u| u.dir == dir)
            .ok_or_else(|| txt("err.recover.gone"))?;
        let st = &g.ws().state;
        if !st.documents.is_empty() || !st.mix.is_empty() {
            return Err(txt("err.recover.closeFirst"));
        }
        let ws = Workspace::recover(&dir).map_err(e)?;
        let old = g.ws_slot.replace(ws);
        if let Some(old) = old {
            let _ = old.close();
        }
        g.unfinished.remove(i);
        g.project = None; // opened again when saving
        g.ed_ver += 1;
        g.mix_ver += 1;
        g.mix_cache = None;
        g.ed_path = None;
        g.unlink_editor();
        g.ed_done_ver = None;
        g.mix_done_ver = None;
        let st = &mut g.wsm().state;
        st.mix_history.record(&st.mix);
        Ok(self.proj_reply(&g))
    }

    fn proj_state(&self, g: &Inner) -> Value {
        let st = &g.ws().state;
        let name = st.project.as_ref().map(|p| {
            let n = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            project::name_without_extension(&n).to_string()
        });
        let held = g.project.as_ref().and_then(|p| p.held_by());
        json!({
            "path": st.project, "name": name, "unsaved": st.unsaved,
            "heldBy": held.map(|h| json!({ "user": h.user, "host": h.host, "since": h.since_unix })),
        })
    }

    /// Everything the page needs after the whole state changed.
    fn proj_reply(&self, g: &Inner) -> Value {
        json!({ "project": self.proj_state(g), "mix": self.mix_state(g), "ed": self.ed_state(g) })
    }

    fn proj_save(&self, to: Option<PathBuf>) -> Res<Value> {
        self.stop();
        let _b = self.busy();
        let store = self.store();
        let (mix, cur, held) = {
            let mut g = self.lock();
            // a second save while one runs would find no project handle and open the
            // project again (read-only, as it is locked by the first)
            if g.saving {
                return Err(txt("err.project.saving"));
            }
            g.saving = true;
            (
                g.ws().state.mix.clone(),
                g.ws().state.project.clone(),
                g.project.take(),
            )
        };
        // a project handle: the one open, or (after recovery) opened again now; a failed
        // save keeps the one that was open
        type Fail = Box<(String, Option<Project>)>;
        let result = (|| -> Result<(Project, PathBuf), Fail> {
            match (to, held, cur) {
                (Some(dir), Some(p), _) => {
                    // on failure the old project is handed back, still open
                    match p.save_as(&store, &mix, &dir) {
                        Ok(p) => Ok((p, dir)),
                        Err((err, old)) => Err(Box::new((e(err), Some(old)))),
                    }
                }
                (Some(dir), None, _) => {
                    let mut p = Project::create(&dir).map_err(|err| Box::new((e(err), None)))?;
                    p.save(&store, &mix)
                        .map_err(|err| Box::new((e(err), None)))?;
                    Ok((p, dir))
                }
                (None, Some(mut p), _) => match p.save(&store, &mix) {
                    Ok(()) => {
                        let dir = p.dir().to_path_buf();
                        Ok((p, dir))
                    }
                    Err(err) => Err(Box::new((e(err), Some(p)))),
                },
                (None, None, Some(dir)) => {
                    let (mut p, _) =
                        Project::open(&dir, &store).map_err(|err| Box::new((e(err), None)))?;
                    match p.save(&store, &mix) {
                        Ok(()) => Ok((p, dir)),
                        Err(err) => Err(Box::new((e(err), Some(p)))),
                    }
                }
                (None, None, None) => Err(Box::new((txt("err.project.unsaved"), None))),
            }
        })();
        let mut g = self.lock();
        g.saving = false;
        match result {
            Ok((p, dir)) => {
                g.project = Some(p);
                // changes made while saving stay unsaved
                let same = g.ws().state.mix == mix;
                g.wsm().project_saved(&dir).map_err(e)?;
                if !same {
                    g.wsm().changed();
                }
                Ok(self.proj_reply(&g))
            }
            Err(fail) => {
                let (err, back) = *fail;
                if g.project.is_none() {
                    g.project = back;
                }
                Err(err)
            }
        }
    }
}
