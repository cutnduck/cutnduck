//! Speech to text, offline, with Whisper (whisper.cpp). The models are big, so they are not
//! in the installer: the app downloads the chosen one once, checks it against its SHA-256 and
//! keeps it in the local data folder.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperVadContext,
    WhisperVadContextParams, WhisperVadParams,
};

use crate::seq::Sequence;
use crate::store::BlockStore;
use crate::{Error, Result};

/// Whisper listens at 16 kHz, mono.
pub const RATE: u32 = 16_000;

/// A Whisper model the app can use.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct Model {
    /// The name the settings use.
    pub id: &'static str,
    pub file: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

/// "small": several times faster; "turbo": fewer mistakes, proper names spelled better.
/// (On an i3 laptop, roughly 25 s and 106 s for each minute of speech.)
pub const MODELS: [Model; 2] = [
    Model {
        id: "turbo",
        file: "ggml-large-v3-turbo-q5_0.bin",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
        bytes: 574_041_195,
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
    },
    Model {
        id: "small",
        file: "ggml-small-q5_1.bin",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin",
        bytes: 190_085_487,
        sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
    },
];

/// The voice detector (Silero VAD): only the parts where someone speaks go to Whisper, which
/// otherwise makes up lines ("Napisy …", "Dziękuję za uwagę.") over music and silence. It is
/// downloaded together with the first model.
pub const VAD: Model = Model {
    id: "vad",
    file: "ggml-silero-v6.2.0.bin",
    url: "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin",
    bytes: 885_098,
    sha256: "2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987",
};

pub fn model(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.id == id)
}

/// Where downloaded models are kept: beside the working sessions (local, not roaming).
pub fn models_dir() -> PathBuf {
    crate::paths::session_root().join("models")
}

impl Model {
    pub fn path(&self) -> PathBuf {
        models_dir().join(self.file)
    }

    /// Downloaded and complete. (Its contents were checked when it was downloaded; the file
    /// only appears under its own name after that check.)
    pub fn is_installed(&self) -> bool {
        std::fs::metadata(self.path()).is_ok_and(|m| m.len() == self.bytes)
    }

    /// Downloads the model, calling `progress(done, total)` as it goes; it returns false to
    /// cancel. Returns Ok(false) when cancelled. The file is written under a temporary name
    /// and kept only if its size and SHA-256 are right.
    pub fn download(&self, progress: &mut dyn FnMut(u64, u64) -> bool) -> Result<bool> {
        let dir = models_dir();
        std::fs::create_dir_all(&dir)?;
        let part = dir.join(format!("{}.part", self.file));
        let r = self.download_to(&part, progress);
        if !matches!(r, Ok(true)) {
            let _ = std::fs::remove_file(&part);
            return r;
        }
        std::fs::rename(&part, self.path())?;
        Ok(true)
    }

    fn download_to(
        &self,
        part: &std::path::Path,
        progress: &mut dyn FnMut(u64, u64) -> bool,
    ) -> Result<bool> {
        let net = |e: ureq::Error| Error::Download(format!("network: {e}"));
        let resp = agent().get(self.url).call().map_err(net)?;
        let mut body = resp.into_body();
        let mut reader = body.as_reader();
        let mut file = std::io::BufWriter::new(std::fs::File::create(part)?);
        let mut hash = Sha256::new();
        let mut buf = vec![0u8; 1 << 16];
        let mut done = 0u64;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| Error::Download(format!("network: {e}")))?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])?;
            hash.update(&buf[..n]);
            done += n as u64;
            if done > self.bytes {
                return Err(Error::Download("damaged: larger than expected".into()));
            }
            if !progress(done, self.bytes) {
                return Ok(false);
            }
        }
        file.flush()?;
        file.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if done != self.bytes || got != self.sha256 {
            return Err(Error::Download(format!(
                "damaged: {done} bytes, sha256 {got}"
            )));
        }
        Ok(true)
    }
}

/// An HTTPS client that gives up on a dead connection (rather than wait forever) but not on
/// a slow one.
// ring's TLS is "deprecated" only for lacking post-quantum key exchange: no matter for public
// files whose SHA-256 is checked anyway
#[allow(deprecated)]
pub(crate) fn tls() -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build()
}

fn agent() -> ureq::Agent {
    use std::time::Duration;
    ureq::Agent::config_builder()
        .tls_config(tls())
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .build()
        .into()
}

/// The audio as Whisper takes it: 16 kHz mono, raised to a normal level (see [`level`]).
pub fn prepare(store: &BlockStore, seq: &Sequence) -> Result<Vec<f32>> {
    let s = crate::edit::conform(store, seq, RATE, 1)?;
    let mut pcm = s.read(store, 0, s.len())?.remove(0);
    level(&mut pcm);
    Ok(pcm)
}

/// Raises quiet audio so its peak is at -1 dBFS (at most by 60 dB; loud audio is left as it
/// is). The voice detector misses quiet speech: on a field recorder's float WAV peaking at
/// -53 dBFS it found a third of the speech, and the text lost 60% of its words. Only this copy
/// for recognition is changed, never the recording.
fn level(pcm: &mut [f32]) {
    let peak = pcm.iter().fold(0.0f32, |p, x| p.max(x.abs()));
    if peak <= 0.0 {
        return;
    }
    let target = crate::db_to_lin(-1.0) as f32;
    let gain = (target / peak).min(1000.0); // 60 dB
    if gain > 1.0 {
        pcm.iter_mut().for_each(|x| *x *= gain);
    }
}

/// Whether this processor has what the released builds of whisper.cpp are made for (AVX2, FMA,
/// F16C; see .github/workflows/windows.yml). Without them it would stop with "illegal
/// instruction".
pub fn cpu_ok() -> bool {
    // checks only: act as on a processor without AVX2
    if cfg!(debug_assertions) && std::env::var_os("CUTNDUCK_FAKE_NO_AVX2").is_some() {
        return false;
    }
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("fma")
            && std::arch::is_x86_feature_detected!("f16c")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        true
    }
}

/// How many threads recognition should use, and why (for the log).
///
/// whisper.cpp splits each step among its threads and waits for the slowest. On processors
/// with fast and efficient cores (e.g. i5-1335U: 2 fast + 8 efficient, 12 threads) threads on
/// the efficient cores hold the fast ones back, and on Windows that made a 6-minute recording
/// take 40 minutes instead of 3. There only the fast cores' threads are used (4 on that i5).
pub fn threads() -> (usize, String) {
    let all = std::thread::available_parallelism().map_or(4, |n| n.get());
    // for trying other counts: CUTNDUCK_THREADS=8 (the log notes it)
    if let Some(n) = std::env::var("CUTNDUCK_THREADS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| (1..=16).contains(n))
    {
        return (n, format!("{n} of {all} threads: set by CUTNDUCK_THREADS"));
    }
    #[cfg(windows)]
    if let Some((fast, classes)) = win::fast_core_threads() {
        let n = fast.clamp(2, 8);
        return (
            n,
            format!("{n} of {all} threads: {fast} on the fastest of {classes} core types"),
        );
    }
    let n = all.min(8);
    (n, format!("{n} of {all} threads"))
}

/// Keeps Windows from slowing the app down (moving its work to efficient cores at low
/// clock, "EcoQoS") while recognition runs; gives the choice back to Windows when dropped.
pub struct FullSpeed(());

impl FullSpeed {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        #[cfg(windows)]
        win::throttle(false);
        Self(())
    }
}

impl Drop for FullSpeed {
    fn drop(&mut self) {
        #[cfg(windows)]
        win::throttle(true);
    }
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationProcessorCore,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
        ProcessPowerThrottling, SetProcessInformation,
    };

    /// Logical processors on the cores of the highest efficiency class, and how many
    /// classes there are; None when all cores are alike (or Windows does not say).
    pub(super) fn fast_core_threads() -> Option<(usize, usize)> {
        let mut len = 0u32;
        // SAFETY: the first call only asks for the size; the second fills a buffer that big
        unsafe {
            GetLogicalProcessorInformationEx(RelationProcessorCore, std::ptr::null_mut(), &mut len);
        }
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)]; // 8-byte aligned
        let ptr = buf.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX;
        if unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, ptr, &mut len) } == 0 {
            return None;
        }
        let bytes = buf.as_ptr() as *const u8;
        let mut per_class = std::collections::BTreeMap::<u8, usize>::new();
        let mut off = 0usize;
        while off + std::mem::size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>() <= len as usize {
            // SAFETY: Windows wrote `len` bytes of these records, each `Size` long
            let rec =
                unsafe { &*(bytes.add(off) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX) };
            if rec.Size == 0 {
                break;
            }
            if rec.Relationship == RelationProcessorCore {
                let p = unsafe { &rec.Anonymous.Processor };
                let logical = p.GroupMask[0].Mask.count_ones() as usize;
                *per_class.entry(p.EfficiencyClass).or_default() += logical.max(1);
            }
            off += rec.Size as usize;
        }
        if per_class.len() < 2 {
            return None;
        }
        per_class
            .last_key_value()
            .map(|(_, &n)| (n, per_class.len()))
    }

    /// `allow`: let Windows decide again; otherwise ask for full speed.
    pub(super) fn throttle(allow: bool) {
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: if allow {
                0
            } else {
                PROCESS_POWER_THROTTLING_EXECUTION_SPEED
            },
            StateMask: 0,
        };
        // SAFETY: a plain struct of the size given; failing only means no change
        unsafe {
            SetProcessInformation(
                GetCurrentProcess(),
                ProcessPowerThrottling,
                &state as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            );
        }
    }
}

/// The languages of speech offered to choose from, as whisper.cpp names them. It knows about a
/// hundred; these are the ones it does well enough in, written with spaces between words (as
/// [`to_text`] expects).
pub const SPEECH: &[&str] = &[
    "pl", "en", "be", "bg", "ca", "cs", "da", "de", "el", "es", "et", "fi", "fr", "hr", "hu", "it",
    "lt", "lv", "nl", "no", "pt", "ro", "ru", "sk", "sl", "sr", "sv", "tr", "uk",
];

/// What a recognition found, and how much speech the voice detector passed on (seconds).
#[derive(Clone, Debug)]
pub struct Transcript {
    pub segments: Vec<Segment>,
    pub speech_secs: f64,
}

/// One stretch of recognised speech; times in seconds.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// Recognises speech in `language` (one of [`SPEECH`]) in `pcm` (see [`prepare`]), listening only where the voice
/// detector at `vad_path` hears speech. `progress` gets 0..=100; setting
/// `cancel` stops it soon after, and the result is then `None`.
pub fn transcribe(
    model_path: &std::path::Path,
    vad_path: &std::path::Path,
    pcm: &[f32],
    language: &str,
    threads: usize,
    progress: impl FnMut(i32) + 'static,
    cancel: Arc<AtomicBool>,
) -> Result<Option<Transcript>> {
    let err = |e: whisper_rs::WhisperError| Error::Transcribe(e.to_string());
    let none = || {
        Ok(Some(Transcript {
            segments: Vec::new(),
            speech_secs: 0.0,
        }))
    };
    if pcm.len() < RATE as usize / 2 {
        return none(); // under half a second: nothing to say
    }
    if !cpu_ok() {
        return Err(Error::Transcribe("no AVX2".into()));
    }
    whisper_rs::install_logging_hooks(); // its messages go to the log, not the terminal
    let t0 = std::time::Instant::now();
    log::info!(
        "transcribe: {:.0} s of audio in {language}, {threads} threads, model {}; whisper.cpp: {}",
        pcm.len() as f64 / RATE as f64,
        model_path.file_name().unwrap_or_default().to_string_lossy(),
        whisper_rs::print_system_info().trim()
    );
    let vad = vad_path
        .to_str()
        .ok_or_else(|| Error::Transcribe("the voice detector's path is not text".into()))?;
    let speech = SpeechOnly::find(vad, pcm, threads)?;
    if speech.pcm.is_empty() {
        return none(); // nobody speaks: music or silence only
    }
    let pcm = &speech.pcm[..];
    let speech_secs = pcm.len() as f64 / RATE as f64;
    log::info!(
        "transcribe: voice detector kept {speech_secs:.0} s of speech in {:.1} s",
        t0.elapsed().as_secs_f64()
    );
    let _full_speed = FullSpeed::new();
    let ctx = WhisperContext::new_with_params(model_path, WhisperContextParameters::default())
        .map_err(err)?;
    let mut state = ctx.create_state().map_err(err)?;
    log::info!(
        "transcribe: model loaded at {:.1} s",
        t0.elapsed().as_secs_f64()
    );
    // each step's time, to see on a slow computer where the time goes
    let mut progress = progress;
    let progress = move |pct: i32| {
        log::info!("transcribe: {pct}% at {:.1} s", t0.elapsed().as_secs_f64());
        progress(pct)
    };
    let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    p.set_language(Some(language));
    p.set_n_threads(threads.clamp(1, 16) as i32);
    p.set_print_special(false);
    p.set_print_progress(false);
    p.set_print_realtime(false);
    p.set_print_timestamps(false);
    // each 30 s window on its own: a mistake cannot start repeating through the whole text
    p.set_no_context(true);
    p.set_suppress_nst(true);
    p.set_progress_callback_safe(progress);
    // whisper-rs's set_abort_callback_safe (0.16) reads its boxed closure as the closure
    // itself, so whisper.cpp got whatever bytes lay there: on Windows often "stop", which ends
    // the work with error -6 ("failed to encode"). The flag is passed directly instead; `cancel`
    // outlives `state.full` below.
    unsafe extern "C" fn stop_requested(flag: *mut std::ffi::c_void) -> bool {
        // SAFETY: `flag` is the AtomicBool inside `cancel`, alive for the whole call
        unsafe { (*(flag as *const AtomicBool)).load(Ordering::Relaxed) }
    }
    // SAFETY: the callback only reads the flag, which lives until after `state.full` returns
    unsafe {
        p.set_abort_callback(Some(stop_requested));
        p.set_abort_callback_user_data(Arc::as_ptr(&cancel) as *mut std::ffi::c_void);
    }
    let r = state.full(p, pcm);
    if cancel.load(Ordering::Relaxed) {
        log::info!(
            "transcribe: cancelled, stopped at {:.1} s",
            t0.elapsed().as_secs_f64()
        );
        return Ok(None);
    }
    log::info!("transcribe: done at {:.1} s", t0.elapsed().as_secs_f64());
    r.map_err(err)?;
    let mut out = Vec::new();
    for s in state.as_iter() {
        let text = s.to_str_lossy().map_err(err)?.trim().to_string();
        // "almost surely not speech" (silence, music): Whisper tends to make text up there
        if text.is_empty() || s.no_speech_probability() > 0.8 {
            continue;
        }
        out.push(Segment {
            start: speech.original(s.start_timestamp() as f64 / 100.0),
            end: speech.original(s.end_timestamp() as f64 / 100.0),
            text,
        });
    }
    Ok(Some(Transcript {
        segments: out,
        speech_secs,
    }))
}

/// Only the parts where someone speaks, joined with short silences, and where each part came
/// from: Whisper never hears music or long silence, where it makes text up.
struct SpeechOnly {
    pcm: Vec<f32>,
    /// (start in `pcm`, start in the original, length), in samples.
    parts: Vec<(usize, usize, usize)>,
}

impl SpeechOnly {
    /// Margin kept around each stretch of speech, and silence put between them.
    const PAD: usize = RATE as usize / 5;
    const GAP: usize = RATE as usize * 2 / 5;

    /// All of it, for when there is no voice detector.
    fn whole(pcm: &[f32]) -> Self {
        Self {
            pcm: pcm.to_vec(),
            parts: vec![(0, 0, pcm.len())],
        }
    }

    fn find(vad_model: &str, pcm: &[f32], threads: usize) -> Result<Self> {
        let err = |e: whisper_rs::WhisperError| Error::Transcribe(format!("voice detector: {e}"));
        let mut cp = WhisperVadContextParams::new();
        cp.set_n_threads(threads.clamp(1, 16) as i32);
        let mut ctx = WhisperVadContext::new(vad_model, cp).map_err(err)?;
        let found = ctx
            .segments_from_samples(WhisperVadParams::new(), pcm)
            .map_err(err)?;
        // centiseconds to samples, with a margin, joining stretches that then overlap
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        for seg in found {
            let a = ((seg.start as f64 / 100.0 * RATE as f64) as usize).saturating_sub(Self::PAD);
            let b = ((seg.end as f64 / 100.0 * RATE as f64) as usize + Self::PAD).min(pcm.len());
            match ranges.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ if b > a => ranges.push((a, b)),
                _ => {}
            }
        }
        let mut out = Self {
            pcm: Vec::new(),
            parts: Vec::new(),
        };
        for (a, b) in ranges {
            if !out.pcm.is_empty() {
                out.pcm.extend(std::iter::repeat_n(0.0, Self::GAP));
            }
            out.parts.push((out.pcm.len(), a, b - a));
            out.pcm.extend_from_slice(&pcm[a..b]);
        }
        Ok(out)
    }

    /// A time in the joined speech (seconds) as a time in the original.
    fn original(&self, t: f64) -> f64 {
        let x = (t * RATE as f64).max(0.0) as usize;
        let part = self
            .parts
            .iter()
            .rev()
            .find(|p| p.0 <= x)
            .or(self.parts.first());
        match part {
            Some(&(at, orig, len)) => (orig + (x - at.min(x)).min(len)) as f64 / RATE as f64,
            None => t,
        }
    }
}

/// A transcription server on the local network: whisper.cpp's `whisper-server` (started
/// e.g. with `-m ggml-large-v3-turbo-q5_0.bin -l pl --vad -vm ggml-silero-v6.2.0.bin
/// --host 0.0.0.0 --port 8080`; see docs/transcription-server.md).
#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    /// e.g. "http://192.168.1.20:8080" (no slash at the end).
    base: String,
}

impl Server {
    /// Reads an address as people type it: "192.168.1.20:8080", "http://serwer:8080/",
    /// or the whole ".../inference" address.
    pub fn parse(addr: &str) -> Option<Self> {
        let a = addr.trim().trim_end_matches('/');
        if a.is_empty() || a.chars().any(char::is_whitespace) {
            return None;
        }
        let a = a.strip_suffix("/inference").unwrap_or(a);
        let base = if a.starts_with("http://") || a.starts_with("https://") {
            a.to_string()
        } else if a.contains("://") {
            return None;
        } else {
            format!("http://{a}")
        };
        Some(Self { base })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// Whether the server is there and has its model loaded (answers within seconds).
    pub fn check(&self) -> Result<()> {
        use std::time::Duration;
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(tls())
            .timeout_connect(Some(Duration::from_secs(3)))
            .timeout_global(Some(Duration::from_secs(6)))
            .build()
            .into();
        let mut resp = agent
            .get(format!("{}/health", self.base))
            .call()
            .map_err(|e| Error::Server(format!("unreachable: {e}")))?;
        let body = resp.body_mut().read_to_string().unwrap_or_default();
        if body.contains("\"ok\"") {
            Ok(())
        } else {
            Err(Error::Server(format!("not ready: {body}")))
        }
    }

    /// Sends 16 kHz mono audio, waits for the text. Blocks for as long as the server works
    /// (it takes one request at a time, so others' requests come first).
    fn inference(&self, pcm: &[f32], language: &str) -> Result<Vec<(f64, f64, f32, String)>> {
        let boundary = format!("cutnduck{:016x}", pcm.len() as u64 ^ 0x9e37_79b9_7f4a_7c15);
        let mut body = Vec::with_capacity(pcm.len() * 2 + 1024);
        let field = |body: &mut Vec<u8>, name: &str, value: &str| {
            body.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                    .as_bytes(),
            );
        };
        field(&mut body, "language", language); // instead of the one it was started with
        field(&mut body, "response_format", "verbose_json");
        field(&mut body, "temperature", "0.0");
        field(&mut body, "max_context", "0"); // as on the laptop: no carrying mistakes over
        field(&mut body, "suppress_nst", "true");
        field(&mut body, "no_language_probabilities", "true");
        // with word timing on (its default for verbose_json) it cuts segments at 60 characters,
        // sometimes inside a word
        field(&mut body, "token_timestamps", "false");
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(&wav16(pcm));
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(tls())
            .timeout_connect(Some(std::time::Duration::from_secs(10)))
            .http_status_as_error(false)
            .build()
            .into();
        let mut resp = agent
            .post(format!("{}/inference", self.base))
            .header(
                "Content-Type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .send(&body[..])
            .map_err(|e| Error::Server(format!("connection: {e}")))?;
        let status = resp.status().as_u16();
        let text = resp
            .body_mut()
            .with_config()
            .limit(64 << 20)
            .read_to_string()
            .map_err(|e| Error::Server(format!("connection: {e}")))?;
        let v: serde_json::Value = serde_json::from_str(&text).map_err(|_| {
            Error::Server(format!(
                "answer {status}: {}",
                text.chars().take(200).collect::<String>()
            ))
        })?;
        if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
            return Err(Error::Server(format!("answer {status}: {e}")));
        }
        if status != 200 {
            return Err(Error::Server(format!("answer {status}")));
        }
        let segs = v
            .get("segments")
            .and_then(|s| s.as_array())
            .ok_or_else(|| {
                Error::Server("answer without segments: is it whisper-server?".into())
            })?;
        Ok(segs
            .iter()
            .map(|s| {
                let f = |k: &str| s.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
                let text = s.get("text").and_then(|t| t.as_str()).unwrap_or("");
                (
                    f("start"),
                    f("end"),
                    f("no_speech_prob") as f32,
                    text.trim().to_string(),
                )
            })
            .collect())
    }
}

/// Like [`transcribe`], on a [`Server`]. Only the speech is sent when the voice detector is
/// here (`vad_path`); otherwise all of it. Cancelling returns at once, but the server
/// finishes the request it is on (it cannot be stopped from outside).
pub fn transcribe_on(
    server: &Server,
    vad_path: Option<&std::path::Path>,
    pcm: &[f32],
    language: &str,
    threads: usize,
    cancel: Arc<AtomicBool>,
) -> Result<Option<Vec<Segment>>> {
    if pcm.len() < RATE as usize / 2 {
        return Ok(Some(Vec::new()));
    }
    let mut speech = match vad_path {
        Some(p) => {
            whisper_rs::install_logging_hooks();
            let p = p
                .to_str()
                .ok_or_else(|| Error::Transcribe("the voice detector's path is not text".into()))?;
            SpeechOnly::find(p, pcm, threads)?
        }
        None => SpeechOnly::whole(pcm),
    };
    if speech.pcm.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let (srv, audio) = (server.clone(), std::mem::take(&mut speech.pcm));
    let language = language.to_string();
    std::thread::spawn(move || {
        let _ = tx.send(srv.inference(&audio, &language));
    });
    let raw = loop {
        match rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(r) => break r?,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(None);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Error::Server("the connection stopped unexpectedly".into()));
            }
        }
    };
    Ok(Some(
        raw.into_iter()
            .filter(|(_, _, no_speech, text)| !text.is_empty() && *no_speech <= 0.8)
            .map(|(a, b, _, text)| Segment {
                start: speech.original(a),
                end: speech.original(b),
                text,
            })
            .collect(),
    ))
}

/// 16-bit PCM WAV, 16 kHz mono.
fn wav16(pcm: &[f32]) -> Vec<u8> {
    let data = (pcm.len() * 2) as u32;
    let mut w = Vec::with_capacity(44 + data as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // mono
    w.extend_from_slice(&RATE.to_le_bytes());
    w.extend_from_slice(&(RATE * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data.to_le_bytes());
    for &x in pcm {
        w.extend_from_slice(&((x.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
    }
    w
}

/// The segments as plain text: a new paragraph after a pause of more than 1.5 s, line ends
/// as Windows writes them there.
pub fn to_text(segments: &[Segment]) -> String {
    let nl = if cfg!(windows) { "\r\n" } else { "\n" };
    let mut out = String::new();
    let mut last_end: Option<f64> = None;
    for s in segments {
        match last_end {
            None => {}
            Some(e) if s.start - e > 1.5 => {
                out.push_str(nl);
                out.push_str(nl);
            }
            Some(_) => out.push(' '),
        }
        out.push_str(&s.text);
        last_end = Some(s.end);
    }
    if !out.is_empty() {
        out.push_str(nl);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(start: f64, end: f64, text: &str) -> Segment {
        Segment {
            start,
            end,
            text: text.into(),
        }
    }

    #[test]
    fn text_breaks_paragraphs_at_long_pauses() {
        let nl = if cfg!(windows) { "\r\n" } else { "\n" };
        let t = to_text(&[
            seg(0.0, 2.0, "Dzień dobry."),
            seg(2.3, 4.0, "Oto wiadomości."),
            seg(6.0, 8.0, "Pogoda."),
        ]);
        assert_eq!(
            t,
            format!("Dzień dobry. Oto wiadomości.{nl}{nl}Pogoda.{nl}")
        );
        assert_eq!(to_text(&[]), "");
    }

    #[test]
    fn whisper_knows_every_language_offered() {
        for l in SPEECH {
            assert!(whisper_rs::get_lang_id(l).is_some(), "{l}");
        }
    }

    #[test]
    fn the_server_is_told_the_language() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Server::parse(&listener.local_addr().unwrap().to_string()).unwrap();
        let asked = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let (mut got, mut buf) = (Vec::new(), [0u8; 4096]);
            // the closing boundary ends the request
            while !got.ends_with(b"--\r\n") {
                let n = s.read(&mut buf).unwrap();
                assert!(n > 0, "the request ended early");
                got.extend_from_slice(&buf[..n]);
            }
            let answer = r#"{"segments":[{"start":0.0,"end":1.0,"text":" Hallo."}]}"#;
            write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            )
            .unwrap();
            String::from_utf8_lossy(&got).into_owned()
        });
        let cancel = Arc::new(AtomicBool::new(false));
        let segs = transcribe_on(&server, None, &vec![0.1; RATE as usize], "de", 1, cancel)
            .unwrap()
            .unwrap();
        assert_eq!(segs, [seg(0.0, 1.0, "Hallo.")]);
        let asked = asked.join().unwrap();
        assert!(
            asked.contains("name=\"language\"\r\n\r\nde\r\n"),
            "{asked:.600}"
        );
    }

    #[test]
    fn times_map_back_to_the_original() {
        let r = RATE as usize;
        // speech at 1..3 s and 10..12 s, joined with a 0.4 s gap
        let s = SpeechOnly {
            pcm: vec![0.0; 2 * r + SpeechOnly::GAP + 2 * r],
            parts: vec![(0, r, 2 * r), (2 * r + SpeechOnly::GAP, 10 * r, 2 * r)],
        };
        assert_eq!(s.original(0.0), 1.0);
        assert_eq!(s.original(1.5), 2.5);
        assert_eq!(s.original(2.1), 3.0); // in the gap: the end of the part before
        assert_eq!(s.original(2.4), 10.0);
        assert_eq!(s.original(3.4), 11.0);
        assert_eq!(s.original(99.0), 12.0); // past the end: clamped
    }

    #[test]
    fn server_addresses_as_typed() {
        let b = |a: &str| Server::parse(a).map(|s| s.base().to_string());
        assert_eq!(
            b("192.168.1.20:8080").as_deref(),
            Some("http://192.168.1.20:8080")
        );
        assert_eq!(
            b(" http://serwer:8080/ ").as_deref(),
            Some("http://serwer:8080")
        );
        assert_eq!(
            b("http://serwer:8080/inference").as_deref(),
            Some("http://serwer:8080")
        );
        assert_eq!(b("https://x.lan").as_deref(), Some("https://x.lan"));
        assert_eq!(b(""), None);
        assert_eq!(b("ftp://x"), None);
        assert_eq!(b("a b"), None);
    }

    #[test]
    fn wav_for_the_server() {
        let w = wav16(&[0.0, 1.0, -1.0, 2.0]);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), RATE);
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()), 8);
        let s: Vec<i16> = w[44..]
            .chunks(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(s, [0, 32767, -32767, 32767]);
    }

    #[test]
    fn quiet_audio_is_raised_for_recognition() {
        let mut quiet = vec![0.002, -0.001, 0.0];
        level(&mut quiet);
        assert!((quiet[0] - 0.891).abs() < 0.001 && (quiet[1] + 0.4456).abs() < 0.001);
        let mut loud = vec![0.95, -0.5];
        level(&mut loud);
        assert_eq!(loud, [0.95, -0.5]); // never lowered
        let mut tiny = vec![1e-7, 0.0];
        level(&mut tiny);
        assert!((tiny[0] - 1e-4).abs() < 1e-9); // at most 60 dB
        let mut silent = vec![0.0; 4];
        level(&mut silent);
        assert_eq!(silent, [0.0; 4]);
    }

    #[test]
    fn models_are_listed_with_their_checks() {
        for m in MODELS.iter().chain([&VAD]) {
            assert!(m.url.ends_with(m.file) && m.url.starts_with("https://"));
            assert_eq!(m.sha256.len(), 64);
            assert!(m.bytes > 0);
        }
        assert_eq!(model("turbo").unwrap().file, MODELS[0].file);
        assert!(model("nope").is_none());
    }
}
