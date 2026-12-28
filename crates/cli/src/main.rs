//! cutnduck-cli: try the Cut'n'Duck engine on real files without the app.
//!
//!   cutnduck-cli info <file>...
//!   cutnduck-cli edit <input> -o <output.wav> [operations...]
//!
//! See `cutnduck-cli --help` for the operations.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cutnduck_engine::dsp::{Compressor, CompressorParams, LowCut};
use cutnduck_engine::marks::{self, Marks};
use cutnduck_engine::mix::{Mix, OutputNormalization, TrackKind};
use cutnduck_engine::player::{Controller, MixSource, Player, SequenceSource, Source};
use cutnduck_engine::project::{self, Project};
use cutnduck_engine::seq::Sequence;
use cutnduck_engine::store::BlockStore;
use cutnduck_engine::wav::{self, WavFormat};
use cutnduck_engine::{decode, denoise, edit, export, loudness, pauses};

const HELP: &str = "\
cutnduck-cli: try the Cut'n'Duck audio engine on real files

USAGE
  cutnduck-cli info <file>...
      Length, format and loudness (EBU R128) of each file.

  cutnduck-cli edit <input> -o <output.mp3|.wav> [operations...] [options]
      Operations run in the order given, on the whole file:
        --cut START-END     remove a range; times in seconds or m:ss(.s), e.g. 1:02.5-1:10
                            all --cut ranges refer to the ORIGINAL file and are removed
                            together, before the other operations (like marks in the editor)
        --normalize DB      peak normalize to DB dBFS (e.g. -1)
        --loudness LUFS     loudness normalize to LUFS (e.g. -23)
        --compress [K=V,...] compressor; keys: thr, ratio, knee, attack, release, makeup
                            (defaults thr=-20,ratio=3,knee=6,attack=10,release=150,makeup=0)
        --gain DB           change level by DB
        --pauses SECS       shorten every pause longer than SECS to SECS (e.g. 0.5)
        --trim              trim silence at the start and end (keeps 0.1 s before, 0.25 s after)
        --lowcut HZ         low-cut filter (24 dB/octave below HZ, e.g. 80)
        --denoise STRENGTH  noise reduction, 0..1 (1 = full, 0.8 keeps some of the original)
      Options:
        --format 16|24|float  WAV sample format (default 16, with dither)
        --tp-limit DBTP       true peak limit for --loudness (default -1)
        --force               apply --loudness even if it goes over the true peak limit
        --overwrite           allow the output to replace the input file

  Output (edit, mix, project): -o FILE.mp3 or FILE.wav; --kbps 128|160|192|224|256|320
  (MP3, default 320); --copy-to DIR (repeatable) copies the result there afterwards,
  never replacing a file (a taken name gets \" (2)\").

  cutnduck-cli play <file> [--from TIME]
      Plays a file through the default sound output, with a level meter.

  cutnduck-cli mix --voice FILE[@TIME]... --music FILE[@TIME]... [-o out.mp3] [--play]
      Builds a mix like the mix tab: each --voice adds a clip to the voice track (after the
      4 s intro, then each after the previous one with a 0.5 s gap, unless @TIME is given);
      each --music adds a clip to the music track (looped to the end, ducked under the
      voice). --voice2/--music2 put clips on a second voice/music track.
      The mix is normalized to -23 LUFS (--norm off|peak|lufs, --target VALUE).
      -o writes the mix; --play plays it live (from --from TIME);
      --save PROJECT saves it as a project folder (PROJECT.cutnduck).

  cutnduck-cli project <PROJECT.cutnduck> [-o out.wav] [--play] [--from TIME]
      Opens a saved project: lists its tracks and clips, then writes and/or plays the mix.

  cutnduck-cli unfinished
      Lists work the app left unfinished (after a crash) in the default session folder.

  cutnduck-cli transcribe <file> [-o out.txt] [--speech pl] [--model turbo|small|PATH]
                          [--threads N] [--server ADDRESS]
      Writes the speech in the file as text (offline, Whisper); --speech is its language (pl,
      en, de…; default pl). The model is one the app downloaded (default turbo) or a model
      file. Prints the text when there is no -o.
      --server sends it to a whisper.cpp server on the network (e.g. 192.168.1.20:8080).

The input can be WAV, MP3, FLAC, OGG, M4A/AAC or AIFF. The input file is only read
unless the output path is the same file and --overwrite is given.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let res = match args.first().map(String::as_str) {
        Some("info") if args.len() > 1 => info(&args[1..]),
        Some("edit") => edit_cmd(&args[1..]),
        Some("play") => play_cmd(&args[1..]),
        Some("mix") => mix_cmd(&args[1..]),
        Some("project") => project_cmd(&args[1..]),
        Some("unfinished") => unfinished_cmd(),
        Some("transcribe") => transcribe_cmd(&args[1..]),
        Some("-h" | "--help" | "help") | None => {
            print!("{HELP}");
            Ok(())
        }
        Some(other) => Err(format!("unknown command '{other}' (try --help)")),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// A block store in a temporary folder, deleted when dropped.
struct TempStore(Arc<BlockStore>);

impl TempStore {
    fn new() -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!("cutnduck-cli-{}", std::process::id()));
        Ok(Self(Arc::new(
            BlockStore::open(dir).map_err(|e| e.to_string())?,
        )))
    }
}

impl Drop for TempStore {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.0.dir());
    }
}

fn load(store: &BlockStore, path: &Path) -> Result<Sequence, String> {
    decode::import(store, path, None).map_err(|e| e.to_string())
}

fn fmt_time(secs: f64) -> String {
    let sign = if secs < 0.0 { "-" } else { "" };
    let secs = secs.abs();
    let m = (secs / 60.0).floor();
    format!("{sign}{}:{:06.3}", m as u64, secs - m * 60.0)
}

fn fmt_db(v: f64) -> String {
    if v.is_finite() {
        format!("{v:.1}")
    } else {
        "-inf".into()
    }
}

fn print_loudness(r: &loudness::Report) {
    println!(
        "  loudness  {} LUFS integrated, range {} LU, max short-term {} LUFS, max momentary {} LUFS",
        fmt_db(r.integrated),
        fmt_db(r.range),
        fmt_db(r.max_short_term),
        fmt_db(r.max_momentary)
    );
    println!(
        "  peaks     true peak {} dBTP, sample peak {} dBFS",
        fmt_db(r.true_peak_db),
        fmt_db(r.sample_peak_db)
    );
}

fn info(files: &[String]) -> Result<(), String> {
    let store = TempStore::new()?;
    for f in files {
        let t = Instant::now();
        let seq = load(&store.0, Path::new(f))?;
        let r = loudness::measure(&store.0, &seq, 0, seq.len()).map_err(|e| e.to_string())?;
        println!("{f}");
        println!(
            "  audio     {} ({} frames), {} Hz, {}",
            fmt_time(seq.duration_secs()),
            seq.len(),
            seq.sample_rate,
            if seq.channels == 1 { "mono" } else { "stereo" }
        );
        print_loudness(&r);
        println!(
            "  (read and measured in {:.2} s)",
            t.elapsed().as_secs_f64()
        );
    }
    Ok(())
}

/// Parses "12.5", "1:02.5" or "1:02:03" into seconds.
fn parse_time(s: &str) -> Result<f64, String> {
    let mut secs = 0.0;
    for part in s.split(':') {
        let v: f64 = part.trim().parse().map_err(|_| format!("bad time '{s}'"))?;
        secs = secs * 60.0 + v;
    }
    if secs < 0.0 {
        return Err(format!("bad time '{s}'"));
    }
    Ok(secs)
}

fn parse_num(flag: &str, v: Option<&String>) -> Result<f64, String> {
    v.ok_or(format!("{flag} needs a value"))?
        .parse()
        .map_err(|_| format!("{flag}: not a number"))
}

fn parse_compressor(spec: Option<&str>) -> Result<CompressorParams, String> {
    let mut p = CompressorParams::default();
    for kv in spec.unwrap_or("").split(',').filter(|s| !s.is_empty()) {
        let (k, v) = kv
            .split_once('=')
            .ok_or(format!("--compress: expected key=value, got '{kv}'"))?;
        let v: f64 = v
            .parse()
            .map_err(|_| format!("--compress: '{v}' is not a number"))?;
        match k {
            "thr" | "threshold" => p.threshold_db = v,
            "ratio" => p.ratio = v,
            "knee" => p.knee_db = v,
            "attack" | "att" => p.attack_ms = v,
            "release" | "rel" => p.release_ms = v,
            "makeup" => p.makeup_db = v,
            _ => return Err(format!("--compress: unknown key '{k}'")),
        }
    }
    Ok(p)
}

enum Op {
    Normalize(f64),
    Loudness(f64),
    Compress(CompressorParams),
    Gain(f64),
    Pauses(f64),
    Trim,
    LowCut(f64),
    Denoise(f64),
}

fn edit_cmd(args: &[String]) -> Result<(), String> {
    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut cuts: Vec<(f64, f64)> = Vec::new();
    let mut ops = Vec::new();
    let mut format = WavFormat::Pcm16;
    let mut out_opts = OutOpts::default();
    let (mut tp_limit, mut force, mut overwrite) = (-1.0, false, false);

    let mut it = args.iter().peekable();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-o" | "--output" => output = Some(it.next().ok_or("-o needs a path")?.into()),
            "--cut" => {
                let v = it.next().ok_or("--cut needs START-END")?;
                let (s, e) = v
                    .split_once('-')
                    .ok_or(format!("--cut: expected START-END, got '{v}'"))?;
                let (s, e) = (parse_time(s)?, parse_time(e)?);
                if e <= s {
                    return Err(format!("--cut: end must be after start in '{v}'"));
                }
                cuts.push((s, e));
            }
            "--normalize" => ops.push(Op::Normalize(parse_num(a, it.next())?)),
            "--loudness" => ops.push(Op::Loudness(parse_num(a, it.next())?)),
            "--gain" => ops.push(Op::Gain(parse_num(a, it.next())?)),
            "--pauses" => ops.push(Op::Pauses(parse_num(a, it.next())?)),
            "--trim" => ops.push(Op::Trim),
            "--lowcut" => ops.push(Op::LowCut(parse_num(a, it.next())?)),
            "--denoise" => ops.push(Op::Denoise(parse_num(a, it.next())?)),
            "--compress" => {
                let spec = it.next_if(|s| !s.starts_with("--")).map(String::as_str);
                ops.push(Op::Compress(parse_compressor(spec)?));
            }
            "--format" => {
                format = match it.next().map(String::as_str) {
                    Some("16") => WavFormat::Pcm16,
                    Some("24") => WavFormat::Pcm24,
                    Some("float" | "32") => WavFormat::Float32,
                    _ => return Err("--format must be 16, 24 or float".into()),
                }
            }
            "--tp-limit" => tp_limit = parse_num(a, it.next())?,
            "--force" => force = true,
            "--overwrite" => overwrite = true,
            s if out_opts.take(s, &mut it)? => {}
            s if s.starts_with('-') => return Err(format!("unknown option '{s}' (try --help)")),
            s if input.is_none() => input = Some(s.into()),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }
    let input = input.ok_or("no input file (try --help)")?;
    let output = output.ok_or("no output file: add -o <output.mp3 or .wav>")?;
    let wav_kind = match format {
        WavFormat::Pcm24 => export::Format::Wav24,
        _ => export::Format::Wav16,
    };
    let out_format = out_opts.format_for(&output, wav_kind)?;
    let same = std::fs::canonicalize(&input).ok() == std::fs::canonicalize(&output).ok()
        && output.exists();
    if same && !overwrite {
        return Err("output is the input file; add --overwrite to replace it".into());
    }

    let store = TempStore::new()?;
    let st = &store.0;
    let t = Instant::now();
    let mut seq = load(st, &input)?;
    let sr = seq.sample_rate as f64;
    println!(
        "read      {} ({}, {} Hz) in {:.2} s",
        input.display(),
        fmt_time(seq.duration_secs()),
        seq.sample_rate,
        t.elapsed().as_secs_f64()
    );
    let e = |e: cutnduck_engine::Error| e.to_string();

    if !cuts.is_empty() {
        let len = seq.len();
        let to_frame = |s: f64| ((s * sr).round() as usize).min(len);
        let marks = Marks::from_ranges(cuts.iter().map(|&(s, e)| (to_frame(s), to_frame(e))));
        let before = seq.duration_secs();
        seq = marks::cut_marks(st, &seq, &marks, 0).map_err(e)?.0;
        println!(
            "cut       {} range(s), {:.3} s removed -> {}",
            marks.ranges().len(),
            before - seq.duration_secs(),
            fmt_time(seq.duration_secs())
        );
    }
    let n = |s: &Sequence| s.len();
    for op in ops {
        let t = Instant::now();
        match op {
            Op::Normalize(db) => {
                let p = edit::peak(st, &seq, 0, n(&seq)).map_err(e)?;
                seq = edit::normalize_peak(st, &seq, 0, n(&seq), db).map_err(e)?;
                print!(
                    "normalize peak {} dBFS -> {db} dBFS",
                    fmt_db(20.0 * (p as f64).log10())
                );
            }
            Op::Loudness(target) => {
                let before = loudness::measure(st, &seq, 0, n(&seq)).map_err(e)?;
                let plan = edit::plan_loudness(&before, target, tp_limit).ok_or(
                    "--loudness: too quiet or too short to measure (needs 0.4 s above -70 LUFS)",
                )?;
                if plan.exceeds_limit && !force {
                    return Err(format!(
                        "--loudness: reaching {target} LUFS needs {:+.1} dB, which puts the true peak at {:.1} dBTP \
                         (limit {tp_limit}). Compress first (--compress before --loudness), or add --force.",
                        plan.gain_db, plan.true_peak_after_db
                    ));
                }
                seq = edit::gain(st, &seq, 0, n(&seq), plan.gain_db).map_err(e)?;
                print!(
                    "loudness  {} LUFS -> {target} LUFS ({:+.1} dB)",
                    fmt_db(before.integrated),
                    plan.gain_db
                );
            }
            Op::Compress(p) => {
                let mut c = Compressor::new(&p, seq.sample_rate);
                seq = edit::process_range(st, &seq, 0, n(&seq), &mut c).map_err(e)?;
                print!(
                    "compress  thr {} dB, ratio {}:1, knee {} dB, attack {} ms, release {} ms, makeup {} dB",
                    p.threshold_db, p.ratio, p.knee_db, p.attack_ms, p.release_ms, p.makeup_db
                );
            }
            Op::Gain(db) => {
                seq = edit::gain(st, &seq, 0, n(&seq), db).map_err(e)?;
                print!("gain      {db:+} dB");
            }
            Op::LowCut(hz) => {
                let mut f = LowCut::new(hz, seq.sample_rate);
                seq = edit::process_range(st, &seq, 0, n(&seq), &mut f).map_err(e)?;
                print!("low-cut   {hz} Hz");
            }
            Op::Denoise(strength) => {
                seq = denoise::reduce_noise(st, &seq, 0, n(&seq), strength).map_err(e)?;
                print!("denoise   strength {strength}");
            }
            Op::Pauses(_) | Op::Trim => {
                let sil = pauses::Silence::analyse(st, &seq).map_err(e)?;
                let ranges = match op {
                    Op::Pauses(max) => {
                        pauses::shorten(&sil, 0, n(&seq), (max * seq.sample_rate as f64) as usize)
                    }
                    _ => pauses::trim_ends(&sil, seq.sample_rate),
                };
                let before = seq.duration_secs();
                seq = marks::cut_ranges(st, &seq, &ranges, &Marks::default(), 0)
                    .map_err(e)?
                    .0;
                print!(
                    "{}  {} cut(s), {:.2} s shorter -> {}",
                    if matches!(op, Op::Trim) {
                        "trim    "
                    } else {
                        "pauses  "
                    },
                    ranges.len(),
                    before - seq.duration_secs(),
                    fmt_time(seq.duration_secs())
                );
            }
        }
        println!("  ({:.2} s)", t.elapsed().as_secs_f64());
    }

    let r = loudness::measure(st, &seq, 0, n(&seq)).map_err(e)?;
    if format == WavFormat::Float32
        && matches!(out_format, export::Format::Wav16 | export::Format::Wav24)
    {
        let t = Instant::now();
        wav::write(st, &seq, &output, format).map_err(e)?;
        println!(
            "wrote     {} (float) in {:.2} s",
            output.display(),
            t.elapsed().as_secs_f64()
        );
        write_copies(&output, &out_opts);
    } else {
        let mut source = SequenceSource {
            store: store.0.clone(),
            seq: seq.clone(),
        };
        write_out(&mut source, &output, out_format, &out_opts)?;
    }
    println!("result    {}", fmt_time(seq.duration_secs()));
    print_loudness(&r);
    Ok(())
}

// ---- play / mix ----

/// Plays `source` and shows the position and a level meter until it ends.
fn play_source(player: &Controller, source: Box<dyn Source>, from: usize) -> Result<(), String> {
    let sr = source.sample_rate() as f64;
    let total = source.len() as f64 / sr;
    player.play(source, from, None);
    std::thread::sleep(Duration::from_millis(50));
    let bar = |lin: f32| {
        let db = 20.0 * (lin.max(1e-5) as f64).log10();
        let n = (((db + 60.0) / 60.0).clamp(0.0, 1.0) * 30.0) as usize;
        format!("{:<30}", "#".repeat(n))
    };
    let mut held = [0f32; 2];
    while player.is_playing() {
        std::thread::sleep(Duration::from_millis(50));
        let lv = player.levels();
        for c in 0..2 {
            held[c] = (held[c] * 0.9).max(lv.peak[c]);
        }
        print!(
            "\r  {} / {}  L |{}|  R |{}| {}",
            fmt_time(player.position() as f64 / sr),
            fmt_time(total),
            bar(held[0]),
            bar(held[1]),
            if lv.clipped { "CLIP" } else { "    " }
        );
        let _ = std::io::stdout().flush();
        if let Some(e) = player.take_error() {
            println!();
            return Err(e);
        }
    }
    println!();
    Ok(())
}

fn open_player(rate: u32) -> Result<Player, String> {
    let p = Player::open_default(rate).map_err(|e| e.to_string())?;
    println!(
        "output    {} at {} Hz{}",
        p.device_name(),
        p.device_rate(),
        if p.device_rate() != rate {
            " (resampled)"
        } else {
            ""
        }
    );
    Ok(p)
}

fn play_cmd(args: &[String]) -> Result<(), String> {
    let mut file = None;
    let mut from = 0.0;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--from" => from = parse_time(it.next().ok_or("--from needs a time")?)?,
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s => file = Some(PathBuf::from(s)),
        }
    }
    let file = file.ok_or("no file to play")?;
    let store = Arc::new(BlockStore::open(temp_dir()).map_err(|e| e.to_string())?);
    let _cleanup = Cleanup(store.dir().to_path_buf());
    let seq = load(&store, &file)?;
    let player = open_player(seq.sample_rate)?;
    let from = (from * seq.sample_rate as f64) as usize;
    play_source(
        &player,
        Box::new(SequenceSource {
            store: store.clone(),
            seq,
        }),
        from,
    )
}

fn temp_dir() -> PathBuf {
    std::env::temp_dir().join(format!("cutnduck-cli-{}", std::process::id()))
}

struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn mix_cmd(args: &[String]) -> Result<(), String> {
    const SR: u32 = 48_000;
    let mut clips: Vec<(TrackKind, usize, PathBuf, Option<f64>)> = Vec::new();
    let (mut output, mut play, mut from) = (None::<PathBuf>, false, 0.0);
    let mut save = None::<PathBuf>;
    let mut out_opts = OutOpts::default();
    let mut mix = Mix::new(SR);
    let mut target = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut clip = |kind, lane| -> Result<(), String> {
            let v = it.next().ok_or(format!("{a} needs a file"))?;
            let (path, at) = match v.rsplit_once('@') {
                Some((p, t))
                    if !t.is_empty()
                        && t.chars()
                            .all(|c| c.is_ascii_digit() || c == ':' || c == '.' || c == '-') =>
                {
                    let neg = t.starts_with('-');
                    let secs = parse_time(t.trim_start_matches('-'))?;
                    (p, Some(if neg { -secs } else { secs }))
                }
                _ => (v.as_str(), None),
            };
            clips.push((kind, lane, path.into(), at));
            Ok(())
        };
        match a.as_str() {
            "--voice" => clip(TrackKind::Voice, 0)?,
            "--voice2" => clip(TrackKind::Voice, 1)?,
            "--music" => clip(TrackKind::Music, 0)?,
            "--music2" => clip(TrackKind::Music, 1)?,
            "-o" | "--output" => output = Some(it.next().ok_or("-o needs a path")?.into()),
            "--play" => play = true,
            "--save" => save = Some(it.next().ok_or("--save needs a project path")?.into()),
            "--from" => from = parse_time(it.next().ok_or("--from needs a time")?)?,
            "--norm" => {
                mix.params.normalization = match it.next().map(String::as_str) {
                    Some("off") => OutputNormalization::Off,
                    Some("peak") => OutputNormalization::Peak,
                    Some("lufs") => OutputNormalization::Loudness,
                    _ => return Err("--norm must be off, peak or lufs".into()),
                }
            }
            "--target" => target = Some(parse_num(a, it.next())?),
            s if out_opts.take(s, &mut it)? => {}
            s => return Err(format!("unexpected argument '{s}' (try --help)")),
        }
    }
    if clips.is_empty() {
        return Err("no clips: add --voice FILE and/or --music FILE".into());
    }
    if output.is_none() && !play && save.is_none() {
        return Err("nothing to do: add -o out.wav, --play and/or --save PROJECT".into());
    }
    if let Some(t) = target {
        match mix.params.normalization {
            OutputNormalization::Peak => mix.params.target_peak_db = t,
            _ => mix.params.target_lufs = t,
        }
    }

    let store = Arc::new(BlockStore::open(temp_dir()).map_err(|e| e.to_string())?);
    let _cleanup = Cleanup(store.dir().to_path_buf());
    let e = |e: cutnduck_engine::Error| e.to_string();
    // tracks in the prototype's order: voice, music, then the second ones if used
    let mut lanes: Vec<(TrackKind, usize, usize)> = Vec::new();
    for (kind, lane) in [
        (TrackKind::Voice, 0),
        (TrackKind::Music, 0),
        (TrackKind::Voice, 1),
        (TrackKind::Music, 1),
    ] {
        if lane == 0 || clips.iter().any(|c| c.0 == kind && c.1 == lane) {
            let name = format!(
                "{} {}",
                if kind == TrackKind::Voice {
                    "Voice"
                } else {
                    "Music"
                },
                lane + 1
            );
            lanes.push((kind, lane, mix.add_track(kind, name).map_err(e)?));
        }
    }
    let t = Instant::now();
    for (kind, lane, path, at) in &clips {
        let ti = lanes
            .iter()
            .find(|l| l.0 == *kind && l.1 == *lane)
            .unwrap()
            .2;
        let seq = decode::import_file(&store, path, SR).map_err(e)?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let at = at.map(|s| (s * SR as f64).round() as i64);
        let id = mix
            .add_clip(ti, seq, name.clone(), at, 0, None)
            .map_err(e)?;
        let c = &mix.tracks[ti].clips.last().unwrap();
        debug_assert_eq!(c.id, id);
        println!(
            "clip      {:<8} {name}: {} - {}",
            mix.tracks[ti].name,
            fmt_time(c.start as f64 / SR as f64),
            fmt_time(c.end() as f64 / SR as f64)
        );
    }
    println!(
        "imported  in {:.2} s; mix length {}",
        t.elapsed().as_secs_f64(),
        fmt_time(mix.len() as f64 / SR as f64)
    );

    if let Some(dir) = save {
        let dir = project::with_extension(dir);
        let t = Instant::now();
        let mut p = Project::create(&dir).map_err(e)?;
        p.save(&store, &mix).map_err(e)?;
        println!(
            "saved     project {} in {:.2} s",
            dir.display(),
            t.elapsed().as_secs_f64()
        );
    }
    finish_mix(&store, mix, output, play, from, &out_opts)
}

/// Measures the mix, then writes it to `output` and/or plays it.
fn finish_mix(
    store: &Arc<BlockStore>,
    mix: Mix,
    output: Option<PathBuf>,
    play: bool,
    from: f64,
    opts: &OutOpts,
) -> Result<(), String> {
    let e = |e: cutnduck_engine::Error| e.to_string();
    let sr = mix.sample_rate;
    let t = Instant::now();
    let duck = mix.ducking(store).map_err(e)?;
    println!("ducking   computed in {:.3} s", t.elapsed().as_secs_f64());
    let t = Instant::now();
    let level = mix.measure_output(store, &duck).map_err(e)?;
    println!(
        "level     {} LUFS before, gain {:+.1} dB -> {} LUFS ({:.2} s){}",
        fmt_db(level.loudness.integrated),
        20.0 * level.gain.log10(),
        fmt_db(level.integrated_after()),
        t.elapsed().as_secs_f64(),
        if level.clips {
            "  WARNING: the mix clips at this level; lower the target or compress the voice"
        } else {
            ""
        }
    );
    let mix = Arc::new(mix);
    let duck = Arc::new(duck);
    if let Some(out) = output {
        let format = opts.format_for(&out, export::Format::Wav16)?;
        let mut source = MixSource {
            store: store.clone(),
            mix: mix.clone(),
            ducking: duck.clone(),
            gain: level.gain,
        };
        write_out(&mut source, &out, format, opts)?;
    }
    if play {
        let player = open_player(sr)?;
        let source = MixSource {
            store: store.clone(),
            mix: mix.clone(),
            ducking: duck,
            gain: level.gain,
        };
        play_source(&player, Box::new(source), (from * sr as f64) as usize)?;
    }
    Ok(())
}

fn project_cmd(args: &[String]) -> Result<(), String> {
    let (mut dir, mut output, mut play, mut from) = (None::<PathBuf>, None::<PathBuf>, false, 0.0);
    let mut out_opts = OutOpts::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            s if out_opts.take(s, &mut it)? => {}
            "-o" | "--output" => output = Some(it.next().ok_or("-o needs a path")?.into()),
            "--play" => play = true,
            "--from" => from = parse_time(it.next().ok_or("--from needs a time")?)?,
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s => dir = Some(s.into()),
        }
    }
    let dir = dir.ok_or("no project given")?;
    let store = Arc::new(BlockStore::open(temp_dir()).map_err(|e| e.to_string())?);
    let _cleanup = Cleanup(store.dir().to_path_buf());
    let t = Instant::now();
    let (p, mix) = Project::open(&dir, &store).map_err(|e| e.to_string())?;
    println!(
        "opened    {} in {:.2} s",
        p.name(),
        t.elapsed().as_secs_f64()
    );
    if let Some(h) = p.held_by() {
        println!("          read-only: opened by {} on {}", h.user, h.host);
    }
    let sr = mix.sample_rate as f64;
    for t in &mix.tracks {
        let flags = [
            (t.mute, "muted"),
            (t.solo, "solo"),
            (t.loop_last && t.kind == TrackKind::Music, "loop"),
        ]
        .iter()
        .filter(|f| f.0)
        .map(|f| f.1)
        .collect::<Vec<_>>()
        .join(", ");
        println!(
            "track     {} ({:?}, {:+.1} dB{}{})",
            t.name,
            t.kind,
            t.gain_db,
            if flags.is_empty() { "" } else { ", " },
            flags
        );
        for c in &t.clips {
            println!(
                "            {:<24} {} - {}  {:+.1} dB",
                c.name,
                fmt_time(c.start as f64 / sr),
                fmt_time(c.end() as f64 / sr),
                c.gain_db
            );
        }
    }
    println!("length    {}", fmt_time(mix.len() as f64 / sr));
    if output.is_none() && !play {
        return Ok(());
    }
    finish_mix(&store, mix, output, play, from, &out_opts)
}

fn unfinished_cmd() -> Result<(), String> {
    use cutnduck_engine::workspace;
    let root = cutnduck_engine::paths::session_root();
    println!("session folder: {}", root.display());
    let list =
        workspace::unfinished(&root, workspace::DEFAULT_MAX_BYTES).map_err(|e| e.to_string())?;
    if list.is_empty() {
        println!("no unfinished work");
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    for u in list {
        let s = u.summary.unwrap_or_default();
        let ago = u.saved_unix.map_or("?".into(), |t| {
            format!("{} min ago", now.saturating_sub(t) / 60)
        });
        println!(
            "  {} ({ago}): {} editor clip(s), {} mix clip(s), mix {}{}, {:.0} MB",
            if s.title.is_empty() {
                "untitled"
            } else {
                &s.title
            },
            s.editor_clips,
            s.mix_clips,
            fmt_time(s.mix_secs),
            if s.unsaved {
                ", not saved to a project"
            } else {
                ""
            },
            u.size_bytes as f64 / 1e6
        );
    }
    Ok(())
}

/// Output options shared by edit, mix and project.
#[derive(Default)]
struct OutOpts {
    kbps: Option<u16>,
    copy_to: Vec<PathBuf>,
}

impl OutOpts {
    /// Takes `--kbps N` or `--copy-to DIR`; returns false for other arguments.
    fn take<'a>(
        &mut self,
        a: &str,
        it: &mut impl Iterator<Item = &'a String>,
    ) -> Result<bool, String> {
        match a {
            "--kbps" => {
                let v: u16 = it
                    .next()
                    .ok_or("--kbps needs a number")?
                    .parse()
                    .map_err(|_| "--kbps: not a number")?;
                if export::Format::from_setting(&format!("mp3-{v}")).is_none() {
                    return Err("--kbps must be 128, 160, 192, 224, 256 or 320".into());
                }
                self.kbps = Some(v);
            }
            "--copy-to" => self
                .copy_to
                .push(it.next().ok_or("--copy-to needs a folder")?.into()),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn format_for(&self, path: &Path, wav: export::Format) -> Result<export::Format, String> {
        match path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .as_deref()
        {
            Some("mp3") => Ok(export::Format::Mp3 {
                kbps: self.kbps.unwrap_or(320),
            }),
            Some("wav") => Ok(wav),
            _ => Err("the output must be an .mp3 or .wav file".into()),
        }
    }
}

/// Exports `source` to `path` with a progress line, then copies to the --copy-to folders.
fn write_out(
    source: &mut dyn Source,
    path: &Path,
    format: export::Format,
    opts: &OutOpts,
) -> Result<(), String> {
    let len = source.len();
    let mut last = -1i64;
    let r = export::export(source, 0, len, format, path, &mut |p| {
        let pct = (p * 100.0) as i64;
        if pct / 10 != last / 10 {
            last = pct;
            print!("\r          writing {pct}%   ");
            let _ = std::io::stdout().flush();
        }
        true
    })
    .map_err(|e| e.to_string())?
    .ok_or("cancelled")?;
    println!(
        "\rwrote     {} ({:?}, {:.1} MB) in {:.2} s",
        r.path.display(),
        format,
        r.bytes as f64 / 1e6,
        r.took_secs
    );
    write_copies(path, opts);
    Ok(())
}

fn write_copies(path: &Path, opts: &OutOpts) {
    let folders: Vec<&Path> = opts.copy_to.iter().map(PathBuf::as_path).collect();
    for (f, res) in folders.iter().zip(export::copy_to_all(path, &folders)) {
        match res {
            export::CopyResult::Copied(p) => println!("copied    {}", p.display()),
            export::CopyResult::Failed(m) => println!("FAILED    {}: {m}", f.display()),
        }
    }
}

fn transcribe_cmd(args: &[String]) -> Result<(), String> {
    use cutnduck_engine::transcribe;
    let (mut input, mut output, mut model, mut threads) =
        (None::<PathBuf>, None::<PathBuf>, "turbo".to_string(), None);
    let (mut server, mut speech) = (None, "pl".to_string());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-o" | "--output" => output = Some(it.next().ok_or("-o needs a path")?.into()),
            "--model" => model = it.next().ok_or("--model needs a name or path")?.clone(),
            "--speech" => {
                speech = it.next().ok_or("--speech needs a language")?.clone();
                if !transcribe::SPEECH.contains(&speech.as_str()) {
                    return Err(format!(
                        "--speech must be one of: {}",
                        transcribe::SPEECH.join(", ")
                    ));
                }
            }
            "--threads" => threads = Some(parse_num(a, it.next())? as usize),
            "--server" => {
                let a = it.next().ok_or("--server needs an address")?;
                server = Some(transcribe::Server::parse(a).ok_or("bad server address")?);
            }
            s if s.starts_with('-') => return Err(format!("unknown option '{s}' (try --help)")),
            s if input.is_none() => input = Some(s.into()),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }
    let input = input.ok_or("no input file (try --help)")?;
    if let Some(server) = server {
        let store = TempStore::new()?;
        let seq = load(&store.0, &input)?;
        let e = |e: cutnduck_engine::Error| e.to_string();
        let pcm = transcribe::prepare(&store.0, &seq).map_err(e)?;
        server.check().map_err(e)?;
        let vad = transcribe::VAD
            .is_installed()
            .then(|| transcribe::VAD.path());
        let t = Instant::now();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        let segs =
            transcribe::transcribe_on(&server, vad.as_deref(), &pcm, &speech, threads, cancel)
                .map_err(e)?
                .unwrap_or_default();
        eprintln!(
            "{} of speech in {:.1} s on {} ({})",
            fmt_time(seq.duration_secs()),
            t.elapsed().as_secs_f64(),
            server.base(),
            if vad.is_some() {
                "speech only"
            } else {
                "all of it: no voice detector here"
            }
        );
        return write_text(&transcribe::to_text(&segs), output);
    }
    let path = match transcribe::model(&model) {
        Some(m) if m.is_installed() => m.path(),
        Some(m) => {
            return Err(format!(
                "model '{}' is not downloaded yet ({}): transcribe once in the app, or give a model file",
                m.id,
                m.path().display()
            ));
        }
        None => PathBuf::from(&model),
    };
    let vad = if transcribe::VAD.is_installed() {
        transcribe::VAD.path()
    } else {
        // beside a model file given by path
        path.with_file_name(transcribe::VAD.file)
    };
    if !vad.exists() {
        return Err(format!(
            "the voice detector is not downloaded yet ({})",
            vad.display()
        ));
    }
    let threads = threads.unwrap_or_else(|| transcribe::threads().0);
    let store = TempStore::new()?;
    let seq = load(&store.0, &input)?;
    let e = |e: cutnduck_engine::Error| e.to_string();
    let pcm = transcribe::prepare(&store.0, &seq).map_err(e)?;
    let t = Instant::now();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let segs = transcribe::transcribe(
        &path,
        &vad,
        &pcm,
        &speech,
        threads,
        |p| eprint!("\r  {p:3}%"),
        cancel,
    )
    .map_err(e)?
    .map(|t| t.segments)
    .unwrap_or_default();
    let secs = t.elapsed().as_secs_f64();
    eprintln!(
        "\r{} of speech in {secs:.1} s ({:.1} s per minute, {threads} threads)",
        fmt_time(seq.duration_secs()),
        secs / seq.duration_secs() * 60.0
    );
    write_text(&transcribe::to_text(&segs), output)
}

fn write_text(text: &str, output: Option<PathBuf>) -> Result<(), String> {
    match output {
        Some(o) => {
            std::fs::write(&o, text).map_err(|err| err.to_string())?;
            println!(
                "wrote {} ({} words)",
                o.display(),
                text.split_whitespace().count()
            );
        }
        None => print!("{text}"),
    }
    Ok(())
}
