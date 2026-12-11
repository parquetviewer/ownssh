//! The app's log: `ownssh.log` in the data folder. A release build has no
//! console, so anything only printed to stderr is gone — which once made it
//! impossible to tell why a vault could not be opened. Everything worth knowing
//! later goes here: what the vault did at startup, every write, sync cycles,
//! errors and panics. Nothing secret is ever logged.
//!
//! Until `init` is called (tests, tools) lines only go to stderr.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once};

const FILE_NAME: &str = "ownssh.log";
/// When the log passes this, it becomes `ownssh.log.1` and a new one starts.
const MAX_SIZE: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        })
    }
}

struct Sink {
    path: PathBuf,
    file: File,
    size: u64,
}

static SINK: Mutex<Option<Sink>> = Mutex::new(None);
static PANIC_HOOK: Once = Once::new();

/// Starts writing to `<dir>/ownssh.log`. Without a writable folder lines still go to stderr.
pub fn init(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join(FILE_NAME);
    match open(&path) {
        Ok(sink) => *SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(sink),
        Err(e) => eprintln!("cannot open the log {}: {e}", path.display()),
    }
    PANIC_HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            write(Level::Error, format_args!("panic: {info}"));
            previous(info);
        }));
    });
}

/// Where the log is, once `init` ran.
pub fn path() -> Option<PathBuf> {
    SINK.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|s| s.path.clone())
}

fn open(path: &Path) -> std::io::Result<Sink> {
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    Ok(Sink { path: path.to_path_buf(), file, size })
}

fn rotate(sink: &mut Sink) {
    let mut old = sink.path.clone().into_os_string();
    old.push(".1");
    let _ = std::fs::remove_file(&old);
    if std::fs::rename(&sink.path, &old).is_ok()
        && let Ok(fresh) = open(&sink.path)
    {
        *sink = fresh;
    }
}

pub fn write(level: Level, args: fmt::Arguments) {
    let line = format!("{} {level:<5} {args}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"));
    eprint!("{line}");
    let mut guard = SINK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(sink) = guard.as_mut() {
        if sink.size + line.len() as u64 > MAX_SIZE {
            rotate(sink);
        }
        if sink.file.write_all(line.as_bytes()).is_ok() {
            sink.size += line.len() as u64;
        }
    }
}

#[macro_export]
macro_rules! log_info {
    ($($arg:tt)*) => { $crate::applog::write($crate::applog::Level::Info, format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => { $crate::applog::write($crate::applog::Level::Warn, format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! log_error {
    ($($arg:tt)*) => { $crate::applog::write($crate::applog::Level::Error, format_args!($($arg)*)) };
}
