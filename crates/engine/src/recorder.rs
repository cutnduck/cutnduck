//! Recording from a sound input (a microphone through an audio interface or a mixing desk)
//! straight into blocks on disk.
//!
//! The input runs as soon as a [`Recorder`] is opened, so its level can be shown before
//! recording starts (to set the gain). [`Recorder::start`] begins storing; the audio goes into
//! the block store as it arrives, a block (about 2.7 s) at a time, never all in memory.
//! [`Recorder::pieces`] tells at any moment which blocks hold the recording so far, so the
//! app can save that in its crash-recovery state: after a crash at most the last block is
//! lost. [`Recorder::stop`] ends the recording and hands it over as a [`Sequence`].
//!
//! The device's channels are picked: an interface often has the microphone on input 1 or 2
//! only, and recording both would give a stereo file with one side silent.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::seq::{BlockWriter, Piece, Sequence};
use crate::store::{BLOCK_FRAMES, BlockStore};
use crate::{Error, Result};

/// A sound input the person can choose.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct InputInfo {
    /// Identifies the device for [`Recorder::open`] (stable while it stays plugged in).
    pub id: String,
    pub name: String,
    /// Input channels it offers.
    pub channels: u16,
    pub is_default: bool,
}

/// Input levels since the last call to [`Recorder::levels`].
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub struct InputLevels {
    /// Highest absolute sample per recorded channel (a mono recording shows it on both).
    pub peak: [f32; 2],
    /// A sample reached full scale.
    pub clipped: bool,
}

/// Seconds of audio the ring between the sound card and the writer holds.
const RING_SECS: usize = 4;
/// How often the writer moves audio from the ring to the blocks.
const WRITER_WAKE: Duration = Duration::from_millis(20);
/// An input that sends nothing for this long has stopped working (an unplugged device does
/// not always report an error).
const INPUT_TIMEOUT: Duration = Duration::from_secs(2);
const NOT_AVAILABLE: &str = "sound input: the sound device is not available";

#[derive(Default)]
struct Shared {
    /// Storing (set by the writer once the ring holds only new audio).
    recording: AtomicBool,
    /// Nothing is stored for now, but the recording goes on (see [`Recorder::set_paused`]).
    paused: AtomicBool,
    peak: [AtomicU32; 2],
    clipped: AtomicBool,
    /// The input has delivered anything but exact silence (a blocked microphone delivers
    /// zeros on some systems).
    heard: AtomicBool,
    /// Audio callbacks so far.
    callbacks: AtomicU64,
    /// Callbacks whose audio did not fit in the ring (the disk could not keep up).
    overruns: AtomicU64,
    /// Frames stored so far.
    frames: AtomicU64,
    /// Blocks holding the recording so far.
    pieces: Mutex<Vec<Piece>>,
    /// The input stopped working (device unplugged, …).
    failed: AtomicBool,
    error: Mutex<Option<String>>,
}

impl Shared {
    fn fail(&self, msg: impl Into<String>) {
        // the message first: whoever sees `failed` finds it
        *self.error.lock().unwrap() = Some(msg.into());
        self.failed.store(true, Ordering::Release);
    }
}

/// Audio that did not fit in the ring: `frames` of it, lost just before frame `at` of the ring
/// (counted since the recorder was made). The writer puts silence there, so what follows
/// keeps its place in time.
struct Gap {
    at: u64,
    frames: u64,
}

/// Gaps the writer may be behind with (more join into one).
const GAPS: usize = 256;

/// The real-time half: gets the sound card's audio (interleaved, all device channels).
pub struct Capture {
    shared: Arc<Shared>,
    /// Device channels to keep, in order.
    pick: Vec<usize>,
    device_channels: usize,
    ring: Producer<f32>,
    gaps: Producer<Gap>,
    /// Frames put into the ring so far.
    written: u64,
    /// Frames lost since the last ones put into the ring.
    lost: u64,
    /// 1 while storing, 0 while paused; in between for a moment, so a pause does not click.
    gain: f32,
    /// How much `gain` changes per frame.
    fade: f32,
}

/// Length of the fade out before a pause and of the fade in after it.
const PAUSE_FADE_SECS: f32 = 0.003;

impl Capture {
    /// Called by the audio callback. Never blocks and never allocates.
    pub fn process(&mut self, data: &[f32]) {
        let sh = &self.shared;
        let frames = data.len() / self.device_channels.max(1);
        let mut peak = [0f32; 2];
        let mut nonzero = false;
        for f in 0..frames {
            let row = &data[f * self.device_channels..];
            for (k, &c) in self.pick.iter().enumerate() {
                let v = row[c];
                nonzero |= v != 0.0;
                let a = v.abs();
                let slot = &mut peak[k.min(1)];
                if a > *slot {
                    *slot = a;
                }
            }
        }
        if self.pick.len() == 1 {
            peak[1] = peak[0];
        }
        for (slot, p) in sh.peak.iter().zip(peak) {
            slot.fetch_max(p.to_bits(), Ordering::AcqRel); // positive floats order like their bits
        }
        if peak[0] >= 0.999 || peak[1] >= 0.999 {
            sh.clipped.store(true, Ordering::Release);
        }
        if nonzero {
            sh.heard.store(true, Ordering::Release);
        }
        if sh.recording.load(Ordering::Acquire) {
            // when paused, only the fade out is still stored
            let (frames, g0, step) = if sh.paused.load(Ordering::Acquire) {
                let left = (self.gain / self.fade).ceil() as usize;
                (frames.min(left), self.gain, -self.fade)
            } else {
                (frames, self.gain, self.fade)
            };
            let gain = |f: usize| (g0 + step * f as f32).clamp(0.0, 1.0);
            self.gain = gain(frames);
            let n = frames * self.pick.len();
            // the gap goes first: the writer must know of it when it sees the audio after it
            let room = self.ring.slots() >= n
                && (self.lost == 0
                    || self
                        .gaps
                        .push(Gap {
                            at: self.written,
                            frames: self.lost,
                        })
                        .is_ok());
            match room.then(|| self.ring.write_chunk_uninit(n)) {
                Some(Ok(chunk)) => {
                    self.lost = 0;
                    self.written += frames as u64;
                    let it = (0..frames)
                        .flat_map(|f| self.pick.iter().map(move |&c| (f, c)))
                        .map(|(f, c)| data[f * self.device_channels + c] * gain(f));
                    chunk.fill_from_iter(it);
                }
                _ => {
                    self.lost += frames as u64;
                    sh.overruns.fetch_add(1, Ordering::AcqRel);
                }
            }
        } else {
            self.lost = 0;
            self.gain = 1.0;
        }
        sh.callbacks.fetch_add(1, Ordering::AcqRel);
    }

    /// Called when the input fails.
    pub fn fail(&self, msg: impl Into<String>) {
        self.shared.fail(msg);
    }
}

enum Cmd {
    Start(SyncSender<Result<()>>),
    Stop(SyncSender<Sequence>),
}

/// The control half: start, stop, levels. Usable from any thread.
pub struct Recorder {
    shared: Arc<Shared>,
    sample_rate: u32,
    channels: u16,
    cmds: Mutex<Sender<Cmd>>,
    device_name: String,
    started: Mutex<Option<Instant>>,
    /// The thread keeping the sound input open, and the line that tells it to close.
    stream: Option<(SyncSender<()>, std::thread::JoinHandle<()>)>,
}

impl Drop for Recorder {
    /// Closes the input and waits until the device is free (opening it again at once, or
    /// another input of the same card, would otherwise find it still busy).
    fn drop(&mut self) {
        if let Some((stop, thread)) = self.stream.take() {
            drop(stop);
            let _ = thread.join();
        }
    }
}

impl Recorder {
    /// A recorder fed by hand through the returned [`Capture`] (the sound card does this
    /// for [`Recorder::open`]; tests do it themselves).
    pub fn new(
        store: Arc<BlockStore>,
        sample_rate: u32,
        device_channels: usize,
        pick: &[u16],
    ) -> Result<(Self, Capture)> {
        let pick = check_pick(pick, device_channels)?;
        let channels = pick.len();
        let (prod, cons) = RingBuffer::new(sample_rate as usize * RING_SECS * channels);
        let (gap_prod, gap_cons) = RingBuffer::new(GAPS);
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel();
        let writer = Writer {
            shared: shared.clone(),
            store,
            channels,
            ring: cons,
            gaps: gap_cons,
            taken: 0,
            sample_rate,
        };
        std::thread::Builder::new()
            .name("cutnduck-record".into())
            .spawn(move || writer.run(rx))
            .map_err(|e| Error::Audio(e.to_string()))?;
        Ok((
            Self {
                shared: shared.clone(),
                sample_rate,
                channels: channels as u16,
                cmds: Mutex::new(tx),
                device_name: String::new(),
                started: Mutex::new(None),
                stream: None,
            },
            Capture {
                shared,
                pick,
                device_channels,
                ring: prod,
                gaps: gap_prod,
                written: 0,
                lost: 0,
                gain: 1.0,
                fade: 1.0 / (sample_rate as f32 * PAUSE_FADE_SECS),
            },
        ))
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Starts storing the input. Fails if it is already recording.
    pub fn start(&self) -> Result<()> {
        if self.is_recording() {
            return Err(Error::Audio("already recording".into()));
        }
        self.set_paused(false);
        let (tx, rx) = mpsc::sync_channel(1);
        self.send(Cmd::Start(tx))?;
        rx.recv().map_err(|_| writer_gone())??;
        *self.started.lock().unwrap() = Some(Instant::now());
        Ok(())
    }

    /// Ends the recording and returns it (empty if nothing arrived). The input stays open.
    /// If the disk could not take all of it, this is the part that was stored, and
    /// [`failed`](Self::failed) and [`take_error`](Self::take_error) tell why.
    pub fn stop(&self) -> Result<Sequence> {
        let (tx, rx) = mpsc::sync_channel(1);
        let r = self
            .send(Cmd::Stop(tx))
            .and_then(|()| rx.recv().map_err(|_| writer_gone()));
        *self.started.lock().unwrap() = None;
        r
    }

    fn send(&self, c: Cmd) -> Result<()> {
        self.cmds.lock().unwrap().send(c).map_err(|_| writer_gone())
    }

    /// Pauses the recording (the input stays open and its level is measured) or goes on with
    /// it: what comes next follows right after what was stored before the pause.
    pub fn set_paused(&self, on: bool) {
        self.shared.paused.store(on, Ordering::Release);
    }

    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::Acquire)
    }

    pub fn is_recording(&self) -> bool {
        self.started.lock().unwrap().is_some()
    }

    /// Frames stored so far in this recording.
    pub fn frames(&self) -> u64 {
        self.shared.frames.load(Ordering::Acquire)
    }

    /// The blocks holding the recording so far (all but the newest, still filling, block):
    /// what crash recovery can bring back.
    pub fn pieces(&self) -> Vec<Piece> {
        self.shared.pieces.lock().unwrap().clone()
    }

    /// The recording so far as a sequence (see [`Recorder::pieces`]).
    pub fn so_far(&self) -> Sequence {
        Sequence {
            sample_rate: self.sample_rate,
            channels: self.channels,
            pieces: self.pieces(),
        }
    }

    /// Peaks since the last call.
    pub fn levels(&self) -> InputLevels {
        let sh = &self.shared;
        InputLevels {
            peak: [0, 1].map(|c| f32::from_bits(sh.peak[c].swap(0, Ordering::AcqRel))),
            clipped: sh.clipped.swap(false, Ordering::AcqRel),
        }
    }

    /// Anything but exact silence has come in since the input was opened.
    pub fn heard_anything(&self) -> bool {
        self.shared.heard.load(Ordering::Acquire)
    }

    /// Times audio was lost because the disk could not keep up (silence is in its place).
    pub fn overruns(&self) -> u64 {
        self.shared.overruns.load(Ordering::Acquire)
    }

    /// The input stopped working: what was recorded can still be taken with [`stop`](Self::stop).
    pub fn failed(&self) -> bool {
        self.shared.failed.load(Ordering::Acquire)
    }

    pub fn take_error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().take()
    }
}

fn writer_gone() -> Error {
    Error::Audio("the recording thread stopped".into())
}

fn check_pick(pick: &[u16], device_channels: usize) -> Result<Vec<usize>> {
    if pick.is_empty() || pick.len() > 2 {
        return Err(Error::Audio("choose one or two input channels".into()));
    }
    if let Some(&c) = pick.iter().find(|&&c| c as usize >= device_channels) {
        return Err(Error::Audio(format!(
            "the input has no channel {} (it has {device_channels})",
            c + 1
        )));
    }
    Ok(pick.iter().map(|&c| c as usize).collect())
}

/// Notices an input that no longer sends anything.
#[derive(Default)]
struct InputWatch {
    callbacks: u64,
    quiet: Duration,
    last: Option<Instant>,
}

impl InputWatch {
    /// Call on every wake with the callbacks so far. An input that has not sent anything yet
    /// may take its time to start, unless its audio is being recorded.
    fn stopped(&mut self, callbacks: u64, recording: bool) -> bool {
        let now = Instant::now();
        let step = self.last.map_or(Duration::ZERO, |t| now - t);
        self.last = Some(now);
        if callbacks != self.callbacks || (callbacks == 0 && !recording) {
            self.callbacks = callbacks;
            self.quiet = Duration::ZERO;
        } else {
            // a long step is this thread (or the computer) having slept, not the input
            self.quiet += step.min(WRITER_WAKE * 5);
        }
        self.quiet >= INPUT_TIMEOUT
    }
}

fn push_silence(w: &mut BlockWriter, channels: usize, mut frames: usize) -> Result<()> {
    let zeros = vec![0f32; frames.min(BLOCK_FRAMES)];
    while frames > 0 {
        let k = frames.min(BLOCK_FRAMES);
        w.push(&vec![&zeros[..k]; channels])?;
        frames -= k;
    }
    Ok(())
}

/// Moves audio from the ring into blocks.
struct Writer {
    shared: Arc<Shared>,
    store: Arc<BlockStore>,
    channels: usize,
    ring: Consumer<f32>,
    gaps: Consumer<Gap>,
    /// Frames taken from the ring so far.
    taken: u64,
    sample_rate: u32,
}

impl Writer {
    fn run(mut self, cmds: Receiver<Cmd>) {
        let store = self.store.clone();
        let mut w: Option<BlockWriter> = None;
        let mut planar: Vec<Vec<f32>> = vec![Vec::new(); self.channels];
        // a block could not be written: nothing more is stored (it would follow a gap)
        let mut broken = false;
        let mut watch = InputWatch::default();
        loop {
            if !self.shared.failed.load(Ordering::Acquire)
                && watch.stopped(self.shared.callbacks.load(Ordering::Acquire), w.is_some())
            {
                self.shared.fail(NOT_AVAILABLE);
            }
            match cmds.recv_timeout(WRITER_WAKE) {
                Ok(Cmd::Start(reply)) => {
                    self.discard_ring(); // audio from before the start
                    self.shared.frames.store(0, Ordering::Release);
                    self.shared.pieces.lock().unwrap().clear();
                    w = Some(BlockWriter::new(&store, self.channels));
                    broken = false;
                    watch = InputWatch::default();
                    self.shared.recording.store(true, Ordering::Release);
                    let _ = reply.send(Ok(()));
                }
                Ok(Cmd::Stop(reply)) => {
                    self.shared.recording.store(false, Ordering::Release);
                    self.wait_for_callbacks();
                    let mut seq = Sequence::empty(self.sample_rate, self.channels as u16);
                    if let Some(mut writer) = w.take() {
                        if !broken
                            && let Err(e) = self
                                .drain(&mut writer, &mut planar)
                                .and_then(|()| writer.flush())
                        {
                            self.cannot_write(&e);
                        }
                        seq.pieces = writer.pieces().to_vec();
                    }
                    let _ = reply.send(seq);
                }
                Err(RecvTimeoutError::Timeout) => {
                    if !broken
                        && let Some(writer) = w.as_mut()
                        && let Err(e) = self.drain(writer, &mut planar)
                    {
                        broken = true;
                        self.cannot_write(&e);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// The disk is full or gone: stop storing, keep what is stored.
    fn cannot_write(&self, e: &Error) {
        self.shared.recording.store(false, Ordering::Release);
        self.shared.fail(format!("recording: cannot write ({e})"));
    }

    /// Waits until audio that was on its way when storing stopped has arrived (two more
    /// callbacks), at most a moment (a stopped input sends none).
    fn wait_for_callbacks(&self) {
        let start = self.shared.callbacks.load(Ordering::Acquire);
        let t = Instant::now();
        while self.shared.callbacks.load(Ordering::Acquire) < start + 2
            && t.elapsed() < Duration::from_millis(300)
        {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn discard_ring(&mut self) {
        let n = self.ring.slots();
        if let Ok(c) = self.ring.read_chunk(n) {
            c.commit_all();
            self.taken += (n / self.channels) as u64;
        }
        while self.gaps.pop().is_ok() {}
    }

    fn drain(&mut self, w: &mut BlockWriter, planar: &mut [Vec<f32>]) -> Result<()> {
        let n = self.channels;
        let avail = self.ring.slots() / n * n;
        if avail == 0 {
            return Ok(());
        }
        let chunk = self.ring.read_chunk(avail).expect("slots counted above");
        for p in planar.iter_mut() {
            p.clear();
        }
        let (a, b) = chunk.as_slices();
        for (i, v) in a.iter().chain(b).enumerate() {
            planar[i % n].push(*v);
        }
        chunk.commit_all();
        let frames = avail / n;
        let start = self.taken;
        self.taken += frames as u64;
        let (mut from, mut stored) = (0, frames as u64);
        while from < frames {
            let gap = match self.gaps.peek() {
                Ok(g) if g.at < self.taken => self.gaps.pop().ok(),
                _ => None,
            };
            let to = gap.as_ref().map_or(frames, |g| (g.at - start) as usize);
            let part: Vec<&[f32]> = planar.iter().map(|p| &p[from..to]).collect();
            w.push(&part)?;
            from = to;
            if let Some(g) = gap {
                stored += g.frames;
                push_silence(w, n, g.frames as usize)?;
            }
        }
        self.shared.frames.fetch_add(stored, Ordering::AcqRel);
        let done = w.pieces();
        let mut pieces = self.shared.pieces.lock().unwrap();
        if pieces.len() != done.len() {
            *pieces = done.to_vec();
        }
        Ok(())
    }
}

// ---------- the sound card ----------

fn audio_err(e: impl std::fmt::Display) -> Error {
    Error::Audio(e.to_string())
}

/// The sound inputs, the system's default first.
pub fn inputs() -> Result<Vec<InputInfo>> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let host = cpal::default_host();
    let default_id = host.default_input_device().and_then(|d| d.id().ok());
    let mut out = Vec::new();
    for d in host.input_devices().map_err(input_err)? {
        let Ok(id) = d.id() else { continue };
        let channels = d
            .supported_input_configs()
            .map(|cs| cs.map(|c| c.channels()).max().unwrap_or(0))
            .unwrap_or(0);
        if channels == 0 {
            continue;
        }
        let name = d
            .description()
            .map(|x| x.name().to_string())
            .unwrap_or_else(|_| id.to_string());
        out.push(InputInfo {
            is_default: Some(&id) == default_id.as_ref(),
            id: id.to_string(),
            name,
            channels,
        });
    }
    out.sort_by_key(|i| !i.is_default);
    Ok(out)
}

/// A device error, with the cases the person can fix named plainly.
fn input_err(e: cpal::Error) -> Error {
    match e.kind() {
        cpal::ErrorKind::PermissionDenied => {
            Error::Audio("sound input: access to the microphone is blocked".into())
        }
        cpal::ErrorKind::DeviceBusy => {
            Error::Audio("sound input: the device is used by another program".into())
        }
        cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::HostUnavailable => {
            Error::Audio("sound input: the sound device is not available".into())
        }
        _ => audio_err(format!("sound input: {e}")),
    }
}

impl Recorder {
    /// Opens a sound input (`device`: an id from [`inputs`], or the default) and keeps only
    /// the `pick`ed channels (0-based, one or two). The input runs on its own thread until
    /// the recorder is dropped. `preferred_rate` is used if the device supports it,
    /// otherwise its own rate.
    pub fn open(
        store: Arc<BlockStore>,
        device: Option<&str>,
        pick: &[u16],
        preferred_rate: u32,
    ) -> Result<Self> {
        let (ready_tx, ready_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::sync_channel::<()>(0);
        let device = device.map(str::to_owned);
        let pick = pick.to_vec();
        let thread = std::thread::Builder::new()
            .name("cutnduck-input".into())
            .spawn(move || {
                match open_stream(store, device.as_deref(), &pick, preferred_rate) {
                    Ok((rec, stream)) => {
                        let _ = ready_tx.send(Ok(rec));
                        let _ = stop_rx.recv(); // returns when the Recorder is dropped
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(audio_err)?;
        let mut rec = ready_rx
            .recv()
            .map_err(|_| audio_err("the audio thread stopped"))??;
        rec.stream = Some((stop_tx, thread));
        Ok(rec)
    }
}

fn open_stream(
    store: Arc<BlockStore>,
    device: Option<&str>,
    pick: &[u16],
    preferred_rate: u32,
) -> Result<(Recorder, cpal::Stream)> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, SampleFormat, SizedSample};

    let host = cpal::default_host();
    let dev = match device {
        Some(id) => {
            let id: cpal::DeviceId = id
                .parse()
                .map_err(|_| audio_err("sound input: the sound device is not available"))?;
            host.device_by_id(&id)
                .ok_or_else(|| audio_err("sound input: the sound device is not available"))?
        }
        None => host
            .default_input_device()
            .ok_or_else(|| audio_err("sound input: no sound input found"))?,
    };
    let device_name = dev
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_default();
    let need = pick.iter().copied().max().unwrap_or(0) + 1;
    // the device's own number of channels, at the preferred rate if it offers it
    let score = |c: &cpal::SupportedStreamConfigRange| {
        (c.sample_format() == SampleFormat::F32) as u8 * 2 + (c.channels() == need.max(2)) as u8
    };
    let config = dev
        .supported_input_configs()
        .map_err(input_err)?
        .filter(|c| c.channels() >= need)
        .filter(|c| c.min_sample_rate() <= preferred_rate && preferred_rate <= c.max_sample_rate())
        .max_by_key(score)
        .map(|c| c.with_sample_rate(preferred_rate))
        .map_or_else(|| dev.default_input_config().map_err(input_err), Ok)?;
    let format = config.sample_format();
    let stream_config: cpal::StreamConfig = config.into();
    let (mut rec, capture) = Recorder::new(
        store,
        stream_config.sample_rate,
        stream_config.channels as usize,
        pick,
    )?;
    rec.device_name = device_name;

    fn build<T: SizedSample>(
        dev: &cpal::Device,
        config: cpal::StreamConfig,
        mut capture: Capture,
    ) -> Result<cpal::Stream>
    where
        f32: FromSample<T>,
    {
        let shared = capture.shared.clone();
        let mut scratch = vec![0f32; 1 << 16];
        dev.build_input_stream::<T, _, _>(
            config,
            move |data: &[T], _| {
                if scratch.len() < data.len() {
                    scratch.resize(data.len(), 0.0); // only if the device sends more than ever before
                }
                let buf = &mut scratch[..data.len()];
                for (s, d) in buf.iter_mut().zip(data) {
                    *s = cpal::Sample::to_sample::<f32>(*d);
                }
                capture.process(buf);
            },
            move |e| {
                eprintln!("audio input: {e}");
                if matches!(
                    e.kind(),
                    cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::HostUnavailable
                ) {
                    shared.fail(NOT_AVAILABLE);
                }
            },
            None,
        )
        .map_err(input_err)
    }
    let stream = match format {
        SampleFormat::F32 => build::<f32>(&dev, stream_config, capture)?,
        SampleFormat::I16 => build::<i16>(&dev, stream_config, capture)?,
        SampleFormat::I32 => build::<i32>(&dev, stream_config, capture)?,
        SampleFormat::U16 => build::<u16>(&dev, stream_config, capture)?,
        other => return Err(audio_err(format!("unsupported input format {other}"))),
    };
    stream.play().map_err(input_err)?;
    Ok((rec, stream))
}
