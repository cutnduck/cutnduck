use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("cannot read {path}: {msg}")]
    Decode { path: PathBuf, msg: String },

    #[error("resampling failed: {0}")]
    Resample(String),

    #[error("damaged block file {path}: {msg}")]
    BadBlock { path: PathBuf, msg: String },

    #[error("damaged session file: {0}")]
    BadManifest(#[from] serde_json::Error),

    #[error("loudness measurement failed: {0}")]
    Loudness(String),

    #[error("range {start}..{end} is outside the audio (length {len})")]
    Range {
        start: usize,
        end: usize,
        len: usize,
    },

    #[error("sound output: {0}")]
    Audio(String),

    #[error("audio formats do not match: {0}")]
    Mismatch(String),

    /// Downloading a speech recognition model ("network: …" or "damaged: …").
    #[error("download failed: {0}")]
    Download(String),

    #[error("speech recognition failed: {0}")]
    Transcribe(String),

    /// A transcription server ("unreachable: …" when it does not answer at all).
    #[error("transcription server: {0}")]
    Server(String),

    /// Asking for the latest version ("network: …" or "unexpected answer: …").
    #[error("checking for updates: {0}")]
    Update(String),

    /// Saving a project someone else has open (it was opened read-only).
    #[error("opened by {user} on {host}; save it under another name")]
    Held { user: String, host: String },

    #[error("cannot open project {path}: {problem}")]
    BadProject {
        path: PathBuf,
        problem: ProjectProblem,
    },
}

/// What is wrong with a saved project.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProjectProblem {
    #[error("saved by a newer version of Cut'n'Duck")]
    Newer,
    #[error("audio of clip \"{0}\" is missing")]
    MissingAudio(String),
    #[error("wrong sample rate")]
    WrongRate,
}

pub type Result<T> = std::result::Result<T, Error>;
