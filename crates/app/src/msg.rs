//! Engine errors in the language of the program, as the window shows them.
//!
//! The engine keeps its messages in English (they also serve the command-line tool and the
//! logs); everything the person sees goes through [`local`].

use crate::lang::{txt, txt_with};
use std::io::ErrorKind;
use std::path::Path;

use cutnduck_engine::{Error, ProjectProblem};

fn name(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// A file system error, by its kind (the system's own text is in English or the system's
/// language, and says less to the person).
fn io(err: &std::io::Error) -> String {
    match err.kind() {
        ErrorKind::NotFound => txt("err.io.notFound"),
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => txt("err.io.denied"),
        ErrorKind::AlreadyExists | ErrorKind::DirectoryNotEmpty => txt("err.io.exists"),
        ErrorKind::WouldBlock => txt("err.workOpen"),
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => txt("err.io.full"),
        ErrorKind::IsADirectory => txt("err.io.isFolder"),
        ErrorKind::NotADirectory => txt("err.io.isFile"),
        ErrorKind::InvalidFilename => txt("err.io.badName"),
        ErrorKind::TimedOut
        | ErrorKind::NetworkDown
        | ErrorKind::NetworkUnreachable
        | ErrorKind::HostUnreachable
        | ErrorKind::ConnectionReset
        | ErrorKind::ConnectionAborted
        | ErrorKind::StaleNetworkFileHandle => txt("err.io.network"),
        ErrorKind::UnexpectedEof => txt("err.io.incomplete"),
        _ => txt_with("err.io.other", &[("msg", &err)]),
    }
}

pub(crate) fn local(err: &Error) -> String {
    match err {
        Error::Io(e) => io(e),
        Error::Decode { path, msg } => {
            if msg.contains("no audio") {
                txt_with("err.decode.noAudio", &[("name", &name(path))])
            } else {
                txt_with("err.decode", &[("name", &name(path))])
            }
        }
        Error::Resample(m) => txt_with("err.resample", &[("msg", &m)]),
        Error::BadBlock { .. } => txt("err.badBlock"),
        Error::BadManifest(_) => txt("err.badManifest"),
        Error::Loudness(m) => txt_with("err.loudness", &[("msg", &m)]),
        Error::Range { .. } => txt("err.range"),
        Error::Audio(m) => txt_with("err.output", &[("msg", &m)]),
        Error::Mismatch(m) => mismatch(m),
        Error::Update(_) => txt("err.update"),
        Error::Download(m) if m.starts_with("damaged") => txt("err.download.damaged"),
        Error::Download(_) => txt("err.download"),
        Error::Transcribe(m) if m == "no AVX2" => txt("err.tr.oldCpu"),
        Error::Transcribe(m) => txt_with("err.tr", &[("msg", &m)]),
        Error::Server(m) if m.starts_with("not ready") => txt("err.server.starting"),
        Error::Server(m) if m.starts_with("unreachable") => txt("err.server.down"),
        Error::Server(m) => txt_with("err.server", &[("msg", &m)]),
        Error::Held { user, host } => txt_with("err.held", &[("user", &user), ("host", &host)]),
        Error::BadProject { path, problem } => match problem {
            ProjectProblem::Newer => txt("err.project.newer"),
            ProjectProblem::MissingAudio(clip) => {
                txt_with("err.project.missingClip", &[("name", &clip)])
            }
            ProjectProblem::WrongRate => txt_with("err.project.clipRate", &[("name", &name(path))]),
        },
    }
}

fn mismatch(m: &str) -> String {
    if let Some(n) = m
        .strip_prefix("at most ")
        .and_then(|r| r.strip_suffix(" tracks"))
    {
        txt_with("err.maxTracks", &[("max", &n)])
    } else if m == "too many files with this name" {
        txt("err.copy.names")
    } else if m == "no file name" {
        txt("err.copy.noName")
    } else {
        txt_with("err.mismatch", &[("msg", &m)])
    }
}

/// A playback error, which the player keeps as text.
pub(crate) fn playback(m: &str) -> String {
    match m.strip_prefix("sound output: ") {
        Some("the sound output does not respond" | "the sound device is not available") => {
            txt("err.play.noDevice")
        }
        Some("the sound output changed") => txt("err.play.changed"),
        Some(rest) => txt_with("err.output", &[("msg", &rest)]),
        None => m.to_string(),
    }
}

/// A recording error (the recorder's own words, without the "sound output" prefix).
pub(crate) fn recording(m: &str) -> String {
    match m {
        "sound input: access to the microphone is blocked" => txt("err.rec.blocked"),
        "sound input: the device is used by another program" => txt("err.rec.inUse"),
        "sound input: the sound device is not available" => txt("err.rec.noDevice"),
        "sound input: no sound input found" => txt("err.rec.noInputs"),
        "already recording" => txt("err.rec.already"),
        "choose one or two input channels" => txt("err.rec.channels"),
        m if m.starts_with("the input has no channel") => txt("err.rec.noChannel"),
        m if m.starts_with("recording: cannot write") => txt("err.rec.write"),
        m => match m.strip_prefix("sound input: ") {
            Some(rest) => txt_with("err.rec.input", &[("msg", &rest)]),
            None => txt_with("err.rec", &[("msg", &m)]),
        },
    }
}

/// An engine error from recording, in the language of the program.
pub(crate) fn rec_error(err: &cutnduck_engine::Error) -> String {
    match err {
        cutnduck_engine::Error::Audio(m) => recording(m),
        other => local(other),
    }
}
