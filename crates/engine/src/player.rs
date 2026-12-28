//! Live playback.
//!
//! ```text
//!  Source (a clip or the mix) --render--> feeder thread --ring buffer--> audio callback --> sound card
//! ```
//!
//! The audio callback runs on the system's real-time audio thread, so it never blocks,
//! locks or reads from disk: it only copies from a lock-free ring buffer. A feeder thread
//! renders the source a little ahead (resampling if the sound card runs at another rate).
//! Starting, seeking or changing the mix hands the callback a fresh ring buffer, so stale
//! audio is never played. The callback also measures peak and RMS levels for the meter;
//! the feeder measures loudness (EBU R128 M, S and I) as it renders, and keeps each result
//! with its position until the callback has played up to it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rtrb::{Consumer, Producer, RingBuffer};
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Resampler};

use crate::mix::{Ducking, Mix};
use crate::seq::Sequence;
use crate::store::BlockStore;
use crate::{Error, Result};

/// Something that can be played.
pub trait Source: Send {
    fn sample_rate(&self) -> u32;
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Frames `start..end`, mono or stereo.
    fn render(&mut self, start: usize, end: usize) -> Result<Vec<Vec<f32>>>;
}

/// Plays audio held in memory (e.g. previewing a file without storing it).
pub struct MemorySource {
    pub sample_rate: u32,
    /// One or two channels of equal length.
    pub ch: Arc<Vec<Vec<f32>>>,
}

impl Source for MemorySource {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    fn len(&self) -> usize {
        self.ch.first().map_or(0, Vec::len)
    }
    fn render(&mut self, start: usize, end: usize) -> Result<Vec<Vec<f32>>> {
        let end = end.min(self.len());
        let start = start.min(end);
        Ok(self.ch.iter().map(|c| c[start..end].to_vec()).collect())
    }
}

/// Plays one clip (the editor).
pub struct SequenceSource {
    pub store: Arc<BlockStore>,
    pub seq: Sequence,
}

impl Source for SequenceSource {
    fn sample_rate(&self) -> u32 {
        self.seq.sample_rate
    }
    fn len(&self) -> usize {
        self.seq.len()
    }
    fn render(&mut self, start: usize, end: usize) -> Result<Vec<Vec<f32>>> {
        self.seq.read(&self.store, start, end)
    }
}

/// Plays the mix, rendered live.
pub struct MixSource {
    pub store: Arc<BlockStore>,
    pub mix: Arc<Mix>,
    pub ducking: Arc<Ducking>,
    /// Output gain (from [`Mix::measure_output`]).
    pub gain: f64,
}

impl Source for MixSource {
    fn sample_rate(&self) -> u32 {
        self.mix.sample_rate
    }
    fn len(&self) -> usize {
        self.mix.len()
    }
    fn render(&mut self, start: usize, end: usize) -> Result<Vec<Vec<f32>>> {
        self.mix
            .render(&self.store, &self.ducking, self.gain, start, end)
    }
}

/// Output levels since the last call to [`Controller::levels`], per channel (left, right).
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub struct Levels {
    /// Highest absolute sample (linear).
    pub peak: [f32; 2],
    /// RMS of the most recent audio callback (linear).
    pub rms: [f32; 2],
    /// A sample reached full scale.
    pub clipped: bool,
}

#[derive(Default)]
struct Shared {
    /// Source frame where the current ring buffer starts.
    base: AtomicU64,
    /// Device frames taken from the current ring buffer.
    played: AtomicU64,
    /// Source frames per device frame (f64 bits).
    ratio: AtomicU64,
    /// Source frame where playback stops.
    end: AtomicU64,
    playing: AtomicBool,
    /// The feeder has written everything; when the ring runs dry, playback is over.
    fed_all: AtomicBool,
    peak: [AtomicU32; 2],
    rms: [AtomicU32; 2],
    clipped: AtomicBool,
    error: Mutex<Option<String>>,
    /// Loudness measured by the feeder: (source frame it was measured up to, M, S, I).
    loud: Mutex<VecDeque<(u64, Loudness)>>,
    /// Play requests made so far (each gets the next number) and where the last one starts.
    requested: AtomicU64,
    requested_from: AtomicU64,
    /// The request whose audio the callback plays now: until it catches up with `requested`,
    /// the new playback is on its way and the old position means nothing.
    taken: AtomicU64,
    /// Playing was asked for (play) or not (stop).
    wanted: AtomicBool,
    /// The sound output stopped working (device unplugged, …): the player must be reopened.
    failed: AtomicBool,
    /// Audio callbacks so far.
    callbacks: AtomicU64,
}

/// Loudness so far in the playback, in LUFS (`-inf` until there is enough audio).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Loudness {
    /// Momentary: the last 0.4 s.
    pub momentary: f64,
    /// Short-term: the last 3 s.
    pub short_term: f64,
    /// Integrated: since playback started (gated, as in a full measurement).
    pub integrated: f64,
}

impl Shared {
    fn fail(&self, msg: &str) {
        // the message first: whoever sees `failed` finds it
        *self.error.lock().unwrap() = Some(msg.into());
        self.failed.store(true, Ordering::Release);
    }

    fn position(&self) -> usize {
        let ratio = f64::from_bits(self.ratio.load(Ordering::Acquire));
        let pos = self.base.load(Ordering::Acquire) as f64
            + self.played.load(Ordering::Acquire) as f64 * ratio;
        (pos.round() as u64).min(self.end.load(Ordering::Acquire)) as usize
    }
}

/// A new ring buffer for the callback, starting at source frame `.1`.
/// A new ring for the callback: (ring, source frame it starts at, play request it belongs to).
type Handover = (Consumer<f32>, u64, u64);

/// The real-time half: called by the audio callback to fill the device buffer.
pub struct Output {
    channels: usize,
    current: Option<Consumer<f32>>,
    incoming: Consumer<Handover>,
    trash: Producer<Consumer<f32>>,
    shared: Arc<Shared>,
}

impl Output {
    /// Fills `data` (interleaved, `channels` per frame). Never blocks or allocates.
    pub fn fill(&mut self, data: &mut [f32]) {
        self.shared.callbacks.fetch_add(1, Ordering::AcqRel);
        while let Ok((ring, base, request)) = self.incoming.pop() {
            self.shared.played.store(0, Ordering::Release);
            self.shared.base.store(base, Ordering::Release);
            self.shared.taken.store(request, Ordering::Release);
            if let Some(old) = self.current.replace(ring) {
                let _ = self.trash.push(old); // freed by the feeder, not here
            }
        }
        data.fill(0.0);
        let Some(ring) = &mut self.current else {
            return;
        };
        let frames = data.len() / self.channels;
        let avail = (ring.slots() / 2).min(frames);
        let mut peak = [0f32; 2];
        let mut sq = [0f64; 2];
        if avail > 0
            && let Ok(chunk) = ring.read_chunk(avail * 2)
        {
            let (a, b) = chunk.as_slices();
            for (k, pair) in a
                .iter()
                .chain(b)
                .copied()
                .collect_pairs()
                .enumerate()
                .take(avail)
            {
                let frame = &mut data[k * self.channels..(k + 1) * self.channels];
                if self.channels == 1 {
                    frame[0] = (pair[0] + pair[1]) * 0.5;
                } else {
                    frame[0] = pair[0];
                    frame[1] = pair[1];
                }
                for c in 0..2 {
                    peak[c] = peak[c].max(pair[c].abs());
                    sq[c] += (pair[c] as f64).powi(2);
                }
            }
            chunk.commit_all();
            self.shared.played.fetch_add(avail as u64, Ordering::AcqRel);
        }
        if avail < frames && self.shared.fed_all.load(Ordering::Acquire) {
            self.shared.playing.store(false, Ordering::Release);
        }
        for c in 0..2 {
            // positive floats compare like their bit patterns, so fetch_max works on the bits
            self.shared.peak[c].fetch_max(peak[c].to_bits(), Ordering::AcqRel);
            let rms = if avail > 0 {
                (sq[c] / avail as f64).sqrt() as f32
            } else {
                0.0
            };
            self.shared.rms[c].store(rms.to_bits(), Ordering::Release);
        }
        if peak[0] >= 0.999 || peak[1] >= 0.999 {
            self.shared.clipped.store(true, Ordering::Release);
        }
    }
}

/// Groups an iterator of samples into `[left, right]` pairs without allocating.
trait CollectPairs: Iterator<Item = f32> + Sized {
    fn collect_pairs(self) -> Pairs<Self> {
        Pairs(self)
    }
}
impl<I: Iterator<Item = f32>> CollectPairs for I {}
struct Pairs<I>(I);
impl<I: Iterator<Item = f32>> Iterator for Pairs<I> {
    type Item = [f32; 2];
    fn next(&mut self) -> Option<[f32; 2]> {
        Some([self.0.next()?, self.0.next()?])
    }
}

enum Cmd {
    Play {
        source: Box<dyn Source>,
        from: usize,
        to: Option<usize>,
        request: u64,
    },
    Stop,
    Quit,
}

/// The control half: starts and stops playback and reports the position and levels.
pub struct Controller {
    cmd: Sender<Cmd>,
    shared: Arc<Shared>,
    device_rate: u32,
    thread: Option<JoinHandle<()>>,
}

/// How long playback waits for the sound card to ask for audio before the output counts as
/// failed.
const HANDOVER_TIMEOUT: Duration = Duration::from_secs(2);
const NOT_RESPONDING: &str = "sound output: the sound output does not respond";

/// Frames rendered per step by the feeder.
const STEP: usize = 1024;

impl Controller {
    /// Creates the feeder thread and the real-time half for a device running at
    /// `device_rate` with `channels` channels.
    pub fn new(device_rate: u32, channels: usize) -> (Self, Output) {
        let shared = Arc::new(Shared::default());
        shared.ratio.store(1f64.to_bits(), Ordering::Release);
        let (hand_tx, hand_rx) = RingBuffer::<Handover>::new(8);
        let (trash_tx, trash_rx) = RingBuffer::<Consumer<f32>>::new(16);
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let feeder = Feeder {
            shared: shared.clone(),
            request: 0,
            device_rate,
            handover: hand_tx,
            trash: trash_rx,
        };
        let thread = std::thread::Builder::new()
            .name("cutnduck-feeder".into())
            .spawn(move || feeder.run(cmd_rx))
            .expect("cannot start the playback thread");
        let output = Output {
            channels: channels.max(1),
            current: None,
            incoming: hand_rx,
            trash: trash_tx,
            shared: shared.clone(),
        };
        (
            Self {
                cmd: cmd_tx,
                shared,
                device_rate,
                thread: Some(thread),
            },
            output,
        )
    }

    /// Plays `source` from frame `from` to `to` (or its end). Replaces anything playing.
    pub fn play(&self, source: Box<dyn Source>, from: usize, to: Option<usize>) {
        let s = &self.shared;
        s.requested_from.store(from as u64, Ordering::Release);
        let request = s.requested.fetch_add(1, Ordering::AcqRel) + 1;
        s.wanted.store(true, Ordering::Release);
        let _ = self.cmd.send(Cmd::Play {
            source,
            from,
            to,
            request,
        });
    }

    pub fn stop(&self) {
        self.shared.wanted.store(false, Ordering::Release);
        let _ = self.cmd.send(Cmd::Stop);
    }

    /// Playback was asked for but its audio has not reached the sound card yet.
    fn starting(&self) -> bool {
        let s = &self.shared;
        s.wanted.load(Ordering::Acquire)
            && s.taken.load(Ordering::Acquire) < s.requested.load(Ordering::Acquire)
    }

    /// Current position in source frames (while starting: where playback starts).
    pub fn position(&self) -> usize {
        if self.starting() {
            return self.shared.requested_from.load(Ordering::Acquire) as usize;
        }
        self.shared.position()
    }

    pub fn is_playing(&self) -> bool {
        let s = &self.shared;
        if !s.wanted.load(Ordering::Acquire) || s.failed.load(Ordering::Acquire) {
            return false;
        }
        self.starting()
            || (s.playing.load(Ordering::Acquire)
                && self.position() < s.end.load(Ordering::Acquire) as usize)
    }

    /// The sound output stopped working (e.g. the device was unplugged): open a new player.
    pub fn failed(&self) -> bool {
        self.shared.failed.load(Ordering::Acquire)
    }

    /// Levels since the last call (peaks reset on read).
    pub fn levels(&self) -> Levels {
        let s = &self.shared;
        let f = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Acquire));
        Levels {
            peak: [0, 1].map(|c| f32::from_bits(s.peak[c].swap(0, Ordering::AcqRel))),
            rms: [f(&s.rms[0]), f(&s.rms[1])],
            clipped: s.clipped.swap(false, Ordering::AcqRel),
        }
    }

    /// Loudness of what has been heard so far (None before the first measurement).
    pub fn loudness(&self) -> Option<Loudness> {
        let pos = self.position() as u64;
        let mut q = self.shared.loud.lock().unwrap();
        // keep the newest result that has been heard; older ones are no longer needed
        while q.len() > 1 && q[1].0 <= pos {
            q.pop_front();
        }
        q.front().filter(|(at, _)| *at <= pos).map(|&(_, l)| l)
    }

    /// The last playback error (e.g. a block could not be read), cleared on read.
    pub fn take_error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().take()
    }

    pub fn device_rate(&self) -> u32 {
        self.device_rate
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        let _ = self.cmd.send(Cmd::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Feeder {
    shared: Arc<Shared>,
    /// The play request being worked on (its rings are tagged with it).
    request: u64,
    device_rate: u32,
    handover: Producer<Handover>,
    trash: Consumer<Consumer<f32>>,
}

struct Job {
    source: Box<dyn Source>,
    pos: usize,
    end: usize,
    ring: Producer<f32>,
    resampler: Option<Fft<f32>>,
    /// Resampler output frames still to drop (its delay).
    skip: usize,
    /// Device frames still to deliver.
    out_left: usize,
    /// Loudness of what has been rendered (made with the first rendered chunk, which
    /// gives the channel count).
    meter: Option<ebur128::EbuR128>,
}

impl Feeder {
    fn run(mut self, cmds: Receiver<Cmd>) {
        let mut job: Option<Job> = None;
        // how long the sound card has not asked for audio although something is playing
        let (mut callbacks, mut quiet, mut last) = (0, Duration::ZERO, Instant::now());
        loop {
            let now = Instant::now();
            let n = self.shared.callbacks.load(Ordering::Acquire);
            if n != callbacks || !self.playing() {
                (callbacks, quiet) = (n, Duration::ZERO);
            } else {
                // a long step is this thread (or the computer) having slept, not the output
                quiet += (now - last).min(Duration::from_millis(100));
            }
            last = now;
            if quiet >= HANDOVER_TIMEOUT {
                quiet = Duration::ZERO;
                self.shared.fail(NOT_RESPONDING);
                self.halt(&mut job);
            }
            while self.trash.pop().is_ok() {} // drop rings the callback is done with
            let wait = match &mut job {
                Some(j) => match self.feed(j) {
                    Ok(true) => Duration::from_millis(5),
                    Ok(false) => {
                        job = None; // reached the end; the callback plays out what is buffered
                        self.shared.fed_all.store(true, Ordering::Release);
                        Duration::from_millis(20)
                    }
                    Err(e) => {
                        *self.shared.error.lock().unwrap() = Some(e.to_string());
                        self.halt(&mut job);
                        Duration::from_millis(20)
                    }
                },
                None => Duration::from_millis(20),
            };
            match cmds.recv_timeout(wait) {
                Ok(Cmd::Play {
                    source,
                    from,
                    to,
                    request,
                }) => {
                    self.request = request;
                    match self.start(source, from, to) {
                        Ok(j) => job = Some(j),
                        Err(e) => {
                            *self.shared.error.lock().unwrap() = Some(e.to_string());
                            self.halt(&mut job);
                        }
                    }
                }
                Ok(Cmd::Stop) => self.halt(&mut job),
                Ok(Cmd::Quit) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// Something is playing or on its way to the sound card.
    fn playing(&self) -> bool {
        let s = &self.shared;
        s.wanted.load(Ordering::Acquire)
            && !s.failed.load(Ordering::Acquire)
            && (s.playing.load(Ordering::Acquire)
                || s.taken.load(Ordering::Acquire) < s.requested.load(Ordering::Acquire))
    }

    /// Stops at the current position: the callback gets an empty ring.
    fn halt(&mut self, job: &mut Option<Job>) {
        *job = None;
        let pos = self.shared.position() as u64;
        self.shared.playing.store(false, Ordering::Release);
        let (_tx, rx) = RingBuffer::new(2);
        self.shared.end.store(pos, Ordering::Release);
        let _ = self.handover.push((rx, pos, self.request));
    }

    fn start(&mut self, source: Box<dyn Source>, from: usize, to: Option<usize>) -> Result<Job> {
        let src_rate = source.sample_rate();
        let end = to.unwrap_or(usize::MAX).min(source.len());
        let from = from.min(end);
        let resampler = if src_rate != self.device_rate {
            Some(
                Fft::<f32>::new(
                    src_rate as usize,
                    self.device_rate as usize,
                    STEP,
                    2,
                    FixedSync::Input,
                )
                .map_err(|e| Error::Resample(e.to_string()))?,
            )
        } else {
            None
        };
        let skip = resampler.as_ref().map_or(0, |r| r.output_delay());
        // half a second of buffer
        let (ring, rx) = RingBuffer::new(self.device_rate as usize);
        self.shared.ratio.store(
            (src_rate as f64 / self.device_rate as f64).to_bits(),
            Ordering::Release,
        );
        self.shared.end.store(end as u64, Ordering::Release);
        self.shared.fed_all.store(false, Ordering::Release);
        self.shared.playing.store(true, Ordering::Release);
        let out_left =
            ((end - from) as f64 * self.device_rate as f64 / src_rate as f64).round() as usize;
        self.shared.loud.lock().unwrap().clear();
        let mut job = Job {
            source,
            pos: from,
            end,
            ring,
            resampler,
            skip,
            out_left,
            meter: None,
        };
        self.feed(&mut job)?; // fill before handing over, so playback starts without a gap
        // only the sound callback takes rings: if it stops being called (device unplugged),
        // give up instead of waiting forever
        let mut item = (rx, from as u64, self.request);
        if self.shared.failed.load(Ordering::Acquire) {
            return Err(Error::Audio("the sound output does not respond".into()));
        }
        let since = Instant::now();
        while let Err(rtrb::PushError::Full(back)) = self.handover.push(item) {
            if since.elapsed() > HANDOVER_TIMEOUT {
                self.shared.fail(NOT_RESPONDING);
                return Err(Error::Audio("the sound output does not respond".into()));
            }
            item = back;
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(job)
    }

    /// Adds a rendered chunk (source rate, before a mono source is doubled) to the loudness
    /// measurement. The meter is only for the display: if it fails, there is no reading.
    fn measure(&self, j: &mut Job, ch: &[Vec<f32>], to: usize) {
        use ebur128::{EbuR128, Mode};
        if j.meter.is_none() {
            j.meter = EbuR128::new(
                ch.len() as u32,
                j.source.sample_rate(),
                Mode::M | Mode::S | Mode::I,
            )
            .ok();
        }
        let Some(m) = &mut j.meter else { return };
        let refs: Vec<&[f32]> = ch.iter().map(Vec::as_slice).collect();
        if m.add_frames_planar_f32(&refs).is_err() {
            j.meter = None;
            return;
        }
        let l = Loudness {
            momentary: m.loudness_momentary().unwrap_or(f64::NEG_INFINITY),
            short_term: m.loudness_shortterm().unwrap_or(f64::NEG_INFINITY),
            integrated: m.loudness_global().unwrap_or(f64::NEG_INFINITY),
        };
        let mut q = self.shared.loud.lock().unwrap();
        if q.len() >= 4096 {
            q.pop_front(); // nobody is reading (never expected: it is read many times a second)
        }
        q.push_back((to as u64, l));
    }

    /// Renders while there is room. Returns false when everything has been delivered.
    fn feed(&self, j: &mut Job) -> Result<bool> {
        // the most one step can produce: the resampler may give a little more than the ratio
        let max_out = j.resampler.as_ref().map_or(STEP, |r| r.output_frames_max());
        while j.ring.slots() >= max_out * 2 {
            if j.out_left == 0 {
                return Ok(false);
            }
            // after the end of the source, silence flushes the resampler's last frames out
            let to = (j.pos + STEP).min(j.end);
            let mut ch = if j.pos < to {
                j.source.render(j.pos, to)?
            } else {
                vec![Vec::new(); 2]
            };
            ch.truncate(2);
            if !ch[0].is_empty() {
                self.measure(j, &ch, to);
            }
            if ch.len() == 1 {
                ch.push(ch[0].clone());
            }
            j.pos = to;
            let out = match &mut j.resampler {
                None => ch,
                Some(r) => {
                    for c in &mut ch {
                        c.resize(STEP, 0.0);
                    }
                    let input = SequentialSliceOfVecs::new(&ch, 2, STEP)
                        .map_err(|e| Error::Resample(e.to_string()))?;
                    let data = r
                        .process(&input, None)
                        .map_err(|e| Error::Resample(e.to_string()))?
                        .take_data();
                    let (l, rr): (Vec<f32>, Vec<f32>) =
                        data.as_chunks::<2>().0.iter().map(|f| (f[0], f[1])).unzip();
                    vec![l, rr]
                }
            };
            let n = out[0].len();
            let drop = j.skip.min(n);
            j.skip -= drop;
            let keep = (n - drop).min(j.out_left);
            debug_assert!(n <= max_out);
            let mut chunk = j
                .ring
                .write_chunk_uninit(keep * 2)
                .map_err(|_| Error::Audio("playback buffer overflow".into()))?;
            let (a, b) = chunk.as_mut_slices();
            for (k, slot) in a.iter_mut().chain(b).enumerate() {
                slot.write(out[k % 2][drop + k / 2]);
            }
            // SAFETY: every slot of the chunk was written just above
            unsafe { chunk.commit_all() };
            j.out_left -= keep;
        }
        Ok(true)
    }
}

/// Playback through the computer's default sound output.
pub struct Player {
    controller: Controller,
    _stream: cpal::Stream,
    device_name: String,
}

impl std::ops::Deref for Player {
    type Target = Controller;
    fn deref(&self) -> &Controller {
        &self.controller
    }
}

fn audio_err(e: impl std::fmt::Display) -> Error {
    Error::Audio(e.to_string())
}

impl Player {
    /// Opens the default output device, at `preferred_rate` if the device supports it
    /// (otherwise at its own rate, and playback is resampled).
    pub fn open_default(preferred_rate: u32) -> Result<Self> {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        use cpal::{FromSample, SampleFormat, SizedSample};

        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| audio_err("no sound output found"))?;
        let device_name = device
            .description()
            .map(|d| d.to_string())
            .unwrap_or_else(|_| "default".into());
        let score = |c: &cpal::SupportedStreamConfigRange| {
            (c.channels() == 2) as u8 * 4
                + (c.sample_format() == SampleFormat::F32) as u8 * 2
                + (c.channels() >= 2) as u8
        };
        let config = device
            .supported_output_configs()
            .map_err(audio_err)?
            .filter(|c| {
                c.min_sample_rate() <= preferred_rate && preferred_rate <= c.max_sample_rate()
            })
            .max_by_key(score)
            .map(|c| c.with_sample_rate(preferred_rate))
            .map_or_else(|| device.default_output_config().map_err(audio_err), Ok)?;
        let format = config.sample_format();
        let stream_config: cpal::StreamConfig = config.into();
        let (controller, output) =
            Controller::new(stream_config.sample_rate, stream_config.channels as usize);

        fn build<T: SizedSample + FromSample<f32>>(
            device: &cpal::Device,
            config: cpal::StreamConfig,
            mut output: Output,
        ) -> Result<cpal::Stream> {
            let shared = output.shared.clone();
            let mut scratch = vec![0f32; 1 << 16];
            device
                .build_output_stream::<T, _, _>(
                    config,
                    move |data: &mut [T], _| {
                        if scratch.len() < data.len() {
                            scratch.resize(data.len(), 0.0); // only if the device asks for more than ever before
                        }
                        let buf = &mut scratch[..data.len()];
                        output.fill(buf);
                        for (d, s) in data.iter_mut().zip(buf.iter()) {
                            *d = T::from_sample(*s);
                        }
                    },
                    move |e| {
                        eprintln!("audio output: {e}");
                        match e.kind() {
                            cpal::ErrorKind::DeviceNotAvailable
                            | cpal::ErrorKind::HostUnavailable => {
                                shared.fail("sound output: the sound device is not available");
                            }
                            // Windows: another output became the default one, and this
                            // stream does not follow it
                            cpal::ErrorKind::StreamInvalidated => {
                                shared.fail("sound output: the sound output changed");
                            }
                            _ => {}
                        }
                    },
                    None,
                )
                .map_err(audio_err)
        }
        let stream = match format {
            SampleFormat::F32 => build::<f32>(&device, stream_config, output)?,
            SampleFormat::I16 => build::<i16>(&device, stream_config, output)?,
            SampleFormat::I32 => build::<i32>(&device, stream_config, output)?,
            SampleFormat::U16 => build::<u16>(&device, stream_config, output)?,
            other => return Err(audio_err(format!("unsupported output format {other}"))),
        };
        stream.play().map_err(audio_err)?;
        Ok(Self {
            controller,
            _stream: stream,
            device_name,
        })
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }
}

/// A [`Player`] running on its own thread, for programs that keep the player in shared state
/// (the audio stream itself cannot move between threads on every system). The controller
/// part is usable from any thread; dropping this stops the sound output.
pub struct BackgroundPlayer {
    controller: Controller,
    device_name: String,
    _stop: mpsc::SyncSender<()>,
}

impl std::ops::Deref for BackgroundPlayer {
    type Target = Controller;
    fn deref(&self) -> &Controller {
        &self.controller
    }
}

impl BackgroundPlayer {
    pub fn open_default(preferred_rate: u32) -> Result<Self> {
        let (ready_tx, ready_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::sync_channel::<()>(0);
        std::thread::Builder::new()
            .name("cutnduck-audio".into())
            .spawn(move || match Player::open_default(preferred_rate) {
                Ok(p) => {
                    let Player {
                        controller,
                        _stream,
                        device_name,
                    } = p;
                    let _ = ready_tx.send(Ok((controller, device_name)));
                    let _ = stop_rx.recv(); // returns when the BackgroundPlayer is dropped
                    drop(_stream);
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            })
            .map_err(audio_err)?;
        let (controller, device_name) = ready_rx
            .recv()
            .map_err(|_| audio_err("the audio thread stopped"))??;
        Ok(Self {
            controller,
            device_name,
            _stop: stop_tx,
        })
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }
}
