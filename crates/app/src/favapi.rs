//! Favourites: files and folders the person uses often (music beds, jingles).
//!
//! The page owns their layout (groups, names, order); the engine keeps it in the person's
//! settings folder, lists folders (so a folder always shows what is in it now) and plays
//! previews straight from the file, without storing it in the session.

use crate::lang::{txt, txt_with};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use cutnduck_engine::decode;
use cutnduck_engine::paths;
use cutnduck_engine::player::MemorySource;
use serde_json::{Value, json};

use crate::api::{App, Res, arg, e};

const FAV_FILE: &str = "favourites.json";

/// Files the engine can read, by their ending.
pub(crate) const AUDIO_EXT: &[&str] = &[
    "wav", "mp3", "ogg", "oga", "flac", "m4a", "aac", "opus", "aif", "aiff",
];

fn is_audio(p: &Path) -> bool {
    p.extension()
        .and_then(|x| x.to_str())
        .is_some_and(|x| AUDIO_EXT.contains(&x.to_ascii_lowercase().as_str()))
}

/// A settings file is a few kilobytes; anything much larger is some other file.
const SETTINGS_MAX_BYTES: usize = 1 << 20;

/// Adds `.json` to a settings file name from a save dialog if it is missing.
fn with_json_ending(path: PathBuf) -> PathBuf {
    if path
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("json"))
    {
        path
    } else {
        let mut s = path.into_os_string();
        s.push(".json");
        s.into()
    }
}

/// The last previewed file, decoded: playing it again starts at once.
pub(crate) struct Preview {
    path: PathBuf,
    modified: Option<SystemTime>,
    sample_rate: u32,
    ch: Arc<Vec<Vec<f32>>>,
}

/// A file or folder that cannot be read, in words for the person.
fn io_text(err: &std::io::Error) -> String {
    match err.kind() {
        std::io::ErrorKind::NotFound => txt("err.fav.notFound"),
        std::io::ErrorKind::PermissionDenied => txt("err.fav.denied"),
        _ => err.to_string(),
    }
}

impl App {
    pub(crate) fn fav_call(&self, cmd: &str, args: &Value) -> Option<Res<Value>> {
        Some(match cmd {
            "favList" => Ok(std::fs::read(paths::config_dir().join(FAV_FILE))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or(Value::Null)),
            "favSet" => (|| {
                let groups: Value = arg(args, "groups")?;
                let dir = paths::config_dir();
                let save = || -> std::io::Result<()> {
                    std::fs::create_dir_all(&dir)?;
                    let path = dir.join(FAV_FILE);
                    let tmp = path.with_extension("tmp");
                    std::fs::write(&tmp, serde_json::to_vec_pretty(&groups)?)?;
                    std::fs::rename(tmp, path)
                };
                save().map_err(|err| txt_with("err.fav.save", &[("msg", &err)]))?;
                Ok(Value::Null)
            })(),
            // a sound-settings file to share (the page decides what is in it)
            "settingsWrite" => (|| {
                let path: PathBuf = arg(args, "path")?;
                let settings: Value = arg(args, "settings")?;
                let path = with_json_ending(path);
                let save = || -> std::io::Result<()> {
                    let tmp = path.with_extension("tmp");
                    let mut text = serde_json::to_vec_pretty(&settings)?;
                    text.push(b'\n');
                    std::fs::write(&tmp, text)?;
                    std::fs::rename(tmp, &path)
                };
                save().map_err(|err| txt_with("err.set.save", &[("msg", &io_text(&err))]))?;
                Ok(json!(path))
            })(),
            "settingsRead" => (|| {
                let path: PathBuf = arg(args, "path")?;
                let bytes = std::fs::read(&path)
                    .map_err(|err| txt_with("err.set.read", &[("msg", &io_text(&err))]))?;
                if bytes.len() > SETTINGS_MAX_BYTES {
                    return Err(txt("err.set.tooBig"));
                }
                serde_json::from_slice::<Value>(&bytes).map_err(|_| txt("err.set.wrong"))
            })(),
            // the audio files in a folder, by name
            "listAudio" => (|| {
                let dir: PathBuf = arg(args, "dir")?;
                let mut names: Vec<String> = std::fs::read_dir(&dir)
                    .map_err(|err| io_text(&err))?
                    .flatten()
                    .filter(|d| d.file_type().is_ok_and(|t| !t.is_dir()) && is_audio(&d.path()))
                    .map(|d| d.file_name().to_string_lossy().into_owned())
                    .collect();
                names.sort_by_key(|n| n.to_lowercase());
                Ok(json!(names))
            })(),
            // what dropped paths are: "dir", "audio" or "other"
            "pathKinds" => (|| {
                let paths: Vec<PathBuf> = arg(args, "paths")?;
                Ok(json!(
                    paths
                        .iter()
                        .map(|p| if p.is_dir() {
                            "dir"
                        } else if is_audio(p) {
                            "audio"
                        } else {
                            "other"
                        })
                        .collect::<Vec<_>>()
                ))
            })(),
            _ => return None,
        })
    }

    /// A file to preview, decoded into memory (the last one is kept).
    pub(crate) fn fav_source(&self, path: &Path) -> Res<MemorySource> {
        let modified = std::fs::metadata(path)
            .map_err(|err| io_text(&err))?
            .modified()
            .ok();
        if let Some(p) = &self.lock().preview
            && p.path == path
            && p.modified == modified
        {
            return Ok(MemorySource {
                sample_rate: p.sample_rate,
                ch: p.ch.clone(),
            });
        }
        let _b = self.busy();
        let d = decode::decode_file(path).map_err(e)?;
        let ch = Arc::new(d.ch);
        self.lock().preview = Some(Preview {
            path: path.to_path_buf(),
            modified,
            sample_rate: d.sample_rate,
            ch: ch.clone(),
        });
        Ok(MemorySource {
            sample_rate: d.sample_rate,
            ch,
        })
    }
}
