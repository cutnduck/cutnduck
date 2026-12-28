//! What went wrong, kept on this computer: a log file, a report for each crash, and a zip of
//! them that the user can save and send to whoever looks after the program. Nothing is sent
//! anywhere by itself.
//!
//! - `logs/cutnduck.log` (and the one before it, `cutnduck.1.log`): the start of each run,
//!   errors from the engine and from the page.
//! - `crashes/`: a text report for each panic (message, place, stack, the last commands);
//!   for a crash in native code (e.g. whisper.cpp, LAME) a minidump on Windows, a short note
//!   elsewhere. Reports the user has saved or dismissed move to `crashes/old/`.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const LOG_MAX: u64 = 2 << 20; // then it starts over (keeping the previous one)
const RECENT: usize = 40; // commands remembered for a crash report
const KEEP_OLD: usize = 20; // old reports kept

static LOG: Mutex<Option<(File, u64)>> = Mutex::new(None);
static RECENT_CMDS: Mutex<VecDeque<(String, u32)>> = Mutex::new(VecDeque::new());

pub(crate) fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn root() -> PathBuf {
    cutnduck_engine::paths::session_root()
}

pub(crate) fn logs_dir() -> PathBuf {
    root().join("logs")
}

pub(crate) fn crashes_dir() -> PathBuf {
    root().join("crashes")
}

/// "2026-12-23 10:44:01 UTC"
fn now() -> String {
    let s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (s.div_euclid(86_400), s.rem_euclid(86_400));
    // days since 1970-01-01 to a date (Howard Hinnant's civil_from_days)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn stamp() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
        .to_string()
}

pub(crate) fn system() -> String {
    format!(
        "Cut'n'Duck {} {} ({}, {}), {}, {} threads",
        version(),
        env!("CUTNDUCK_COMMIT"),
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        std::env::consts::ARCH,
        os_info::get(),
        std::thread::available_parallelism().map_or(0, |n| n.get())
    )
}

/// Opens the log (starting a new one when the last is big), notes this start, and puts the
/// crash handlers in place. Call first thing.
pub(crate) fn init() {
    let _ = fs::create_dir_all(logs_dir());
    let _ = fs::create_dir_all(crashes_dir());
    open_log();
    log("INFO", &format!("start: {}", system()));
    if ::log::set_logger(&Forward).is_ok() {
        ::log::set_max_level(::log::LevelFilter::Info);
    }
    std::panic::set_hook(Box::new(on_panic));
    native::attach();
}

fn open_log() {
    let path = logs_dir().join("cutnduck.log");
    if fs::metadata(&path).is_ok_and(|m| m.len() > LOG_MAX) {
        let _ = fs::rename(&path, logs_dir().join("cutnduck.1.log"));
    }
    let file = OpenOptions::new().create(true).append(true).open(&path);
    if let Ok(f) = file {
        let len = f.metadata().map_or(0, |m| m.len());
        *LOG.lock().unwrap_or_else(|p| p.into_inner()) = Some((f, len));
    }
}

/// Messages of libraries that use the `log` crate, into the log file: speech recognition
/// (the engine, whisper.cpp) in full, others only when something is wrong.
struct Forward;

impl ::log::Log for Forward {
    fn enabled(&self, m: &::log::Metadata) -> bool {
        let ours = m.target().starts_with("whisper_rs") || m.target().starts_with("cutnduck");
        m.level()
            <= if ours {
                ::log::Level::Info
            } else {
                ::log::Level::Warn
            }
    }

    fn log(&self, r: &::log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let msg = r.args().to_string();
        let msg = msg.trim_end();
        // whisper.cpp says a lot at Info (each layer, each speech part): keep its timings and
        // what it runs on
        let chatty = r.target().starts_with("whisper_rs")
            && r.level() > ::log::Level::Warn
            && !["time", "backend", "GPU"].iter().any(|k| msg.contains(k));
        if !msg.is_empty() && !chatty {
            log(r.level().as_str(), &format!("{}: {msg}", r.target()));
        }
    }

    fn flush(&self) {}
}

/// One line in the log (and on the terminal in debug builds).
pub(crate) fn log(level: &str, msg: &str) {
    let line = format!("{} {level} {}\n", now(), msg.replace('\n', "\n    "));
    if cfg!(debug_assertions) {
        eprint!("{line}");
    }
    let mut g = LOG.lock().unwrap_or_else(|p| p.into_inner());
    let full = match g.as_mut() {
        Some((f, len)) => {
            let _ = f.write_all(line.as_bytes());
            *len += line.len() as u64;
            *len > LOG_MAX
        }
        None => false,
    };
    if full {
        *g = None;
        drop(g);
        open_log();
    }
}

/// Remembers a command for the next crash report; repeats (polling) are counted, not listed.
pub(crate) fn note_command(cmd: &str) {
    let mut r = RECENT_CMDS.lock().unwrap_or_else(|p| p.into_inner());
    match r.back_mut() {
        Some((last, n)) if last == cmd => *n += 1,
        _ => {
            if r.len() == RECENT {
                r.pop_front();
            }
            r.push_back((cmd.to_string(), 1));
        }
    }
}

fn recent_commands() -> String {
    let r = RECENT_CMDS.lock().unwrap_or_else(|p| p.into_inner());
    r.iter()
        .map(|(c, n)| {
            if *n > 1 {
                format!("{c} ×{n}")
            } else {
                c.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn on_panic(info: &std::panic::PanicHookInfo<'_>) {
    let msg = info
        .payload()
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| info.payload().downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(no message)".into());
    let place = info
        .location()
        .map_or("?".into(), |l| format!("{}:{}", l.file(), l.line()));
    let thread = std::thread::current()
        .name()
        .unwrap_or("(unnamed)")
        .to_string();
    let report = format!(
        "Cut'n'Duck: błąd programu (panic)\n\n\
         time: {}\n{}\nthread: {thread}\nat: {place}\nmessage: {msg}\n\n\
         last commands (oldest first): {}\n\nstack:\n{}\n",
        now(),
        system(),
        recent_commands(),
        std::backtrace::Backtrace::force_capture()
    );
    log("PANIC", &format!("{msg} (at {place}, thread {thread})"));
    let _ = fs::write(crashes_dir().join(format!("panic-{}.txt", stamp())), report);
    if cfg!(debug_assertions) {
        eprintln!("panic in thread {thread} at {place}: {msg}");
    }
}

/// Crash reports not yet saved or dismissed, newest first.
pub(crate) fn pending() -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(crashes_dir()) else {
        return Vec::new();
    };
    let mut v: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    v.sort();
    v.reverse();
    v
}

/// Kind of each pending crash ("panic" or "native"), for the message after a crash.
pub(crate) fn pending_kinds() -> Vec<&'static str> {
    pending()
        .iter()
        .filter_map(|p| {
            let n = p.file_name()?.to_str()?;
            if n.starts_with("panic-") {
                Some("panic")
            } else if n.starts_with("native-") && n.ends_with(".txt") {
                Some("native")
            } else {
                None
            }
        })
        .collect()
}

/// Moves the pending reports to `old/` (keeping the newest few there).
pub(crate) fn dismiss() {
    let old = crashes_dir().join("old");
    let _ = fs::create_dir_all(&old);
    for p in pending() {
        if let Some(n) = p.file_name() {
            let _ = fs::rename(&p, old.join(n));
        }
    }
    if let Ok(rd) = fs::read_dir(&old) {
        let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        v.sort();
        let extra = v.len().saturating_sub(KEEP_OLD * 2); // a native crash has two files
        for p in &v[..extra] {
            let _ = fs::remove_file(p);
        }
    }
}

/// Writes the report zip: a summary, the logs and the crash reports, pending and old (the
/// pending ones are then set aside).
/// The user's home folder is written as `~` in the text files.
pub(crate) fn save_report(dest: &Path, note: &str) -> std::io::Result<()> {
    use zip::write::SimpleFileOptions;
    let home = dirs::home_dir().map(|h| h.to_string_lossy().into_owned());
    let scrub = |text: String| match &home {
        Some(h) if h.len() > 3 => text.replace(h.as_str(), "~"),
        _ => text,
    };
    let mut crashes = pending();
    if let Ok(rd) = fs::read_dir(crashes_dir().join("old")) {
        let mut old: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        old.sort();
        crashes.extend(old.into_iter().rev());
    }
    let mut z = zip::ZipWriter::new(File::create(dest)?);
    let opt = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let err = |e: zip::result::ZipError| std::io::Error::other(e.to_string());
    let summary = format!(
        "Cut'n'Duck: raport o problemie\n\ntime: {}\n{}\n\nopis od użytkownika:\n{}\n\n\
         crash reports: {}\n",
        now(),
        system(),
        if note.trim().is_empty() {
            "(brak)"
        } else {
            note.trim()
        },
        if crashes.is_empty() {
            "none".to_string()
        } else {
            crashes
                .iter()
                .filter_map(|p| p.file_name()?.to_str().map(str::to_string))
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    z.start_file("raport.txt", opt).map_err(err)?;
    z.write_all(scrub(summary).as_bytes())?;
    log("INFO", "problem report saved");
    for name in ["cutnduck.1.log", "cutnduck.log"] {
        if let Ok(text) = fs::read_to_string(logs_dir().join(name)) {
            z.start_file(format!("logs/{name}"), opt).map_err(err)?;
            z.write_all(scrub(text).as_bytes())?;
        }
    }
    for p in &crashes {
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        z.start_file(format!("crashes/{name}"), opt).map_err(err)?;
        if name.ends_with(".txt") {
            z.write_all(scrub(fs::read_to_string(p).unwrap_or_default()).as_bytes())?;
        } else {
            z.write_all(&fs::read(p)?)?; // a minidump, as it is
        }
    }
    z.finish().map_err(err)?;
    dismiss();
    Ok(())
}

/// Crashes in native code: access violations and the like on Windows (with a minidump),
/// signals on Linux (a note only: a minidump there needs a second process).
mod native {
    use std::sync::OnceLock;

    static HANDLER: OnceLock<crash_handler::CrashHandler> = OnceLock::new();

    pub(super) fn attach() {
        // made before any crash: allocating while crashing is not safe
        let dir = super::crashes_dir();
        let header = super::system();
        let handler = crash_handler::CrashHandler::attach(unsafe {
            crash_handler::make_crash_event(move |ctx: &crash_handler::CrashContext| {
                write(&dir, &header, ctx);
                // let it go on to end the program as it would have
                crash_handler::CrashEventResult::Handled(false)
            })
        });
        if let Ok(h) = handler {
            let _ = HANDLER.set(h);
        } else {
            super::log(
                "WARN",
                "native crash reports are off: the handler did not start",
            );
        }
        #[cfg(windows)]
        abort_handler();
    }

    #[cfg(windows)]
    fn write(dir: &std::path::Path, header: &str, ctx: &crash_handler::CrashContext) {
        let stamp = super::stamp();
        let code = ctx.exception_code;
        if let Ok(mut f) = std::fs::File::create(dir.join(format!("native-{stamp}.dmp"))) {
            let _ = minidump_writer::minidump_writer::MinidumpWriter::dump_crash_context(
                ctx, None, &mut f,
            );
        }
        let _ = std::fs::write(
            dir.join(format!("native-{stamp}.txt")),
            format!(
                "Cut'n'Duck: awaria w kodzie natywnym\n\n{header}\nexception code: {code:#010x}\n\
                 last commands: {}\nminidump: native-{stamp}.dmp\n",
                super::recent_commands()
            ),
        );
    }

    #[cfg(not(windows))]
    fn write(dir: &std::path::Path, header: &str, ctx: &crash_handler::CrashContext) {
        let signal = ctx.siginfo.ssi_signo;
        let _ = std::fs::write(
            dir.join(format!("native-{}.txt", super::stamp())),
            format!(
                "Cut'n'Duck: awaria w kodzie natywnym\n\n{header}\nsignal: {signal}\n\
                 last commands: {}\n",
                super::recent_commands()
            ),
        );
    }

    /// abort() in C code (e.g. a failed check in whisper.cpp) does not raise an exception on
    /// Windows: it is caught here, and written like a crash.
    #[cfg(windows)]
    fn abort_handler() {
        unsafe extern "C" {
            fn signal(sig: i32, handler: usize) -> usize;
        }
        const SIGABRT: i32 = 22;
        extern "C" fn on_abort(_: i32) {
            let dir = super::crashes_dir();
            let stamp = super::stamp();
            if let Ok(mut f) = std::fs::File::create(dir.join(format!("native-{stamp}.dmp"))) {
                let _ = minidump_writer::minidump_writer::MinidumpWriter::dump_local_context(
                    None, None, None, &mut f,
                );
            }
            let _ = std::fs::write(
                dir.join(format!("native-{stamp}.txt")),
                format!(
                    "Cut'n'Duck: przerwanie w kodzie natywnym (abort)\n\n{}\nlast commands: {}\n\
                     minidump: native-{stamp}.dmp\n",
                    super::system(),
                    super::recent_commands()
                ),
            );
        }
        unsafe {
            signal(SIGABRT, on_abort as usize);
        }
    }
}
