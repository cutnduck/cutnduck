//! Export: the finished mix (or a single clip) to MP3 or WAV, then copies to the export
//! locations (e.g. network drives the playout system reads from).
//!
//! Files are written under a temporary name and renamed when complete, both the export
//! itself and every copy, so a program watching a folder never picks up a half-written file.
//! Copies never replace an existing file: a name already taken gets " (2)", " (3)", ….

use std::fs::{self, File};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use mp3lame_encoder::{Bitrate, Builder, DualPcm, FlushGap, MonoPcm, Quality};
use serde::{Deserialize, Serialize};

use crate::player::Source;
use crate::wav::{WavFormat, WavWriter, temp_path};
use crate::{Error, Result, paths};

/// Export formats offered in the settings (the prototype's list). MP3 is what goes on air;
/// WAV is there for when someone needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    Mp3 { kbps: u16 },
    Wav16,
    Wav24,
}

impl Default for Format {
    fn default() -> Self {
        Self::Mp3 { kbps: 320 }
    }
}

impl Format {
    /// The prototype's setting values: "mp3-128", "mp3-192", "mp3-256", "mp3-320", "wav16", "wav24".
    pub fn from_setting(s: &str) -> Option<Self> {
        match s {
            "wav16" => Some(Self::Wav16),
            "wav24" => Some(Self::Wav24),
            _ => {
                let kbps: u16 = s.strip_prefix("mp3-")?.parse().ok()?;
                bitrate(kbps).map(|_| Self::Mp3 { kbps })
            }
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp3 { .. } => "mp3",
            _ => "wav",
        }
    }
}

fn bitrate(kbps: u16) -> Option<Bitrate> {
    Some(match kbps {
        128 => Bitrate::Kbps128,
        160 => Bitrate::Kbps160,
        192 => Bitrate::Kbps192,
        224 => Bitrate::Kbps224,
        256 => Bitrate::Kbps256,
        320 => Bitrate::Kbps320,
        _ => return None,
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct Exported {
    pub path: PathBuf,
    pub bytes: u64,
    pub seconds_of_audio: f64,
    pub took_secs: f64,
}

/// Frames rendered and encoded at a time.
const CHUNK: usize = 1 << 15;

fn lame(e: impl std::fmt::Debug) -> Error {
    Error::Audio(format!("MP3 encoder: {e:?}"))
}

/// Exports frames `start..end` of `source` to `path` (replacing it if it exists: the save
/// dialog has already asked). `progress` gets 0.0–1.0 and returns false to cancel, in which
/// case nothing is left behind and `Ok(None)` is returned.
pub fn export(
    source: &mut dyn Source,
    start: usize,
    end: usize,
    format: Format,
    path: &Path,
    progress: &mut dyn FnMut(f64) -> bool,
) -> Result<Option<Exported>> {
    let t = Instant::now();
    let end = end.min(source.len());
    let start = start.min(end);
    let tmp = temp_path(path);
    let res = match format {
        Format::Mp3 { kbps } => write_mp3(source, start, end, kbps, &tmp, progress),
        Format::Wav16 => write_wav(source, start, end, WavFormat::Pcm16, &tmp, progress),
        Format::Wav24 => write_wav(source, start, end, WavFormat::Pcm24, &tmp, progress),
    };
    match res {
        Ok(true) => {
            // e.g. on Windows the old file is open in a player: leave nothing behind
            if let Err(e) = fs::rename(&tmp, path) {
                let _ = fs::remove_file(&tmp);
                return Err(e.into());
            }
            Ok(Some(Exported {
                path: path.to_path_buf(),
                bytes: fs::metadata(path)?.len(),
                seconds_of_audio: (end - start) as f64 / source.sample_rate() as f64,
                took_secs: t.elapsed().as_secs_f64(),
            }))
        }
        Ok(false) => {
            let _ = fs::remove_file(&tmp);
            Ok(None)
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Mono stays mono; anything else is written as stereo.
fn channels_of(source: &mut dyn Source, start: usize, end: usize) -> Result<usize> {
    let probe = source.render(start, (start + 1).min(end))?;
    Ok(if probe.len() == 1 { 1 } else { 2 })
}

fn write_wav(
    source: &mut dyn Source,
    start: usize,
    end: usize,
    format: WavFormat,
    path: &Path,
    progress: &mut dyn FnMut(f64) -> bool,
) -> Result<bool> {
    let chans = channels_of(source, start, end)?;
    let mut w = WavWriter::create(path, source.sample_rate(), chans, end - start, format)?;
    let mut pos = start;
    while pos < end {
        let to = (pos + CHUNK).min(end);
        let mut ch = source.render(pos, to)?;
        ch.truncate(chans);
        w.push(&ch)?;
        pos = to;
        if !progress((pos - start) as f64 / (end - start).max(1) as f64) {
            return Ok(false);
        }
    }
    w.finish()?;
    Ok(true)
}

fn write_mp3(
    source: &mut dyn Source,
    start: usize,
    end: usize,
    kbps: u16,
    path: &Path,
    progress: &mut dyn FnMut(f64) -> bool,
) -> Result<bool> {
    let sr = source.sample_rate();
    if ![32_000, 44_100, 48_000].contains(&sr) {
        return Err(Error::Mismatch(format!(
            "MP3 needs 32, 44.1 or 48 kHz audio, not {sr} Hz"
        )));
    }
    let chans = channels_of(source, start, end)?;
    let mut b = Builder::new().ok_or_else(|| lame("cannot start"))?;
    b.set_num_channels(chans as u8).map_err(lame)?;
    b.set_sample_rate(sr).map_err(lame)?;
    b.set_brate(bitrate(kbps).ok_or_else(|| lame(format!("unsupported bitrate {kbps}")))?)
        .map_err(lame)?;
    b.set_mode(if chans == 1 {
        mp3lame_encoder::Mode::Mono
    } else {
        mp3lame_encoder::Mode::JointStereo
    })
    .map_err(lame)?;
    b.set_quality(Quality::NearBest).map_err(lame)?; // LAME's recommended high quality (-q 2)
    b.set_to_write_vbr_tag(true).map_err(lame)?; // the info frame: exact length for players
    let mut enc = b.build().map_err(lame)?;

    let mut file = BufWriter::new(File::create(path)?);
    let mut out = Vec::new();
    let mut pos = start;
    while pos < end {
        let to = (pos + CHUNK).min(end);
        let ch = source.render(pos, to)?;
        let n = to - pos;
        out.clear();
        out.reserve(mp3lame_encoder::max_required_buffer_size(n));
        if chans == 1 {
            enc.encode_to_vec(MonoPcm(&ch[0][..]), &mut out)
                .map_err(lame)?;
        } else {
            let right = ch.get(1).unwrap_or(&ch[0]);
            enc.encode_to_vec(
                DualPcm {
                    left: &ch[0][..],
                    right: &right[..],
                },
                &mut out,
            )
            .map_err(lame)?;
        }
        file.write_all(&out)?;
        pos = to;
        if !progress((pos - start) as f64 / (end - start).max(1) as f64) {
            return Ok(false);
        }
    }
    out.clear();
    out.reserve(7200);
    // LAME's normal end of file: encodes what is still buffered, padding the last frame with
    // silence that the info frame records, so players drop exactly that. (The "no gap"
    // flush is for joining tracks: it leaves the last part of the audio unencoded, which cut
    // 30-50 ms off the end of every export.)
    enc.flush_to_vec::<FlushGap>(&mut out).map_err(lame)?;
    file.write_all(&out)?;
    let mut file = file.into_inner().map_err(|e| e.into_error())?;
    // fill in the info frame at the start now that the length is known
    let mut tag = Vec::with_capacity(enc.lame_tag_size().max(1));
    if enc.lame_tag_encode_to_vec(&mut tag).is_some() {
        file.seek(SeekFrom::Start(enc.id3v2_tag_size() as u64))?;
        file.write_all(&tag)?;
    }
    file.sync_all()?;
    Ok(true)
}

// ---- export locations ----

/// A folder the finished file can be copied to, e.g. a playout system's network drive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub name: String,
    pub folder: PathBuf,
    /// Ticked by default in the copy dialog.
    #[serde(default = "yes")]
    pub checked: bool,
}

fn yes() -> bool {
    true
}

const TARGETS_FILE: &str = "export-targets.json";

/// The person's export locations (stored in their own settings folder).
pub fn load_targets() -> Vec<Target> {
    load_targets_from(&paths::config_dir())
}

pub fn save_targets(targets: &[Target]) -> Result<()> {
    save_targets_to(&paths::config_dir(), targets)
}

pub fn load_targets_from(dir: &Path) -> Vec<Target> {
    fs::read(dir.join(TARGETS_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save_targets_to(dir: &Path, targets: &[Target]) -> Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join(TARGETS_FILE);
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(targets)?)?;
    fs::rename(tmp, path)?;
    Ok(())
}

/// Result of copying to one location.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub enum CopyResult {
    /// Copied, under this name (it may have " (2)" added).
    Copied(PathBuf),
    /// Failed (drive not connected, no permission, disk full …): the message to show.
    Failed(String),
}

/// Copies `file` into each folder; one failure does not stop the others.
pub fn copy_to_all(file: &Path, folders: &[&Path]) -> Vec<CopyResult> {
    folders
        .iter()
        .map(|f| match copy_to(file, f) {
            Ok(p) => CopyResult::Copied(p),
            Err(e) => CopyResult::Failed(e.to_string()),
        })
        .collect()
}

/// Copies `file` into `folder` without replacing anything there.
pub fn copy_to(file: &Path, folder: &Path) -> Result<PathBuf> {
    if !folder.is_dir() {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("folder {} is not available", folder.display()),
        )));
    }
    let name = file
        .file_name()
        .ok_or_else(|| Error::Mismatch("no file name".into()))?;
    // ".part" until complete: a watched folder never sees a half-copied .mp3
    let part = folder.join(format!("{}.part", name.to_string_lossy()));
    let res = (|| {
        fs::copy(file, &part)?;
        // flushing needs write access on Windows (FlushFileBuffers)
        File::options().write(true).open(&part)?.sync_all()?;
        let stem = Path::new(name)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ext = Path::new(name)
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        for k in 1..1000 {
            let target = if k == 1 {
                folder.join(name)
            } else {
                folder.join(format!("{stem} ({k}){ext}"))
            };
            match place_new(&part, &target) {
                Ok(()) => return Ok(target),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Err(Error::Mismatch("too many files with this name".into()))
    })();
    let _ = fs::remove_file(&part);
    res
}

/// Moves `from` to `to` only if `to` does not exist. A hard link fails atomically if the name
/// is taken; on drives without hard links, check and rename.
fn place_new(from: &Path, to: &Path) -> std::io::Result<()> {
    match fs::hard_link(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
        Err(_) => {
            if to.exists() {
                return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
            }
            fs::rename(from, to)
        }
    }
}

/// A file name for an export: the project or clip title made safe, plus the format's ending.
pub fn file_name(title: &str, format: Format) -> String {
    format!(
        "{}.{}",
        crate::project::safe_file_name(title),
        format.extension()
    )
}
