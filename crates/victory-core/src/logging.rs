//! One tracing setup for every binary.
//!
//! Filter with `VICTORY_LOG` (falls back to `RUST_LOG`), e.g.
//! `VICTORY_LOG=victory_loader=trace,info`. Debug and trace output exist
//! only in builds with the `diagnostics` feature; a plain release build
//! logs info and above whatever the filter asks for.
//!
//! In a diagnostics build every launch also writes a file of its own, under
//! `<exe dir>/logs/dev/`, named `dev-<unix seconds>-<pid>.log`: the run
//! leaves behind what each stage cost and where it stalled, without anyone
//! having to set a switch first. `VICTORY_DEVLOG=0` turns it off;
//! `VICTORY_DEVLOG_DIR` says where.
//!
//! (Rewritten 2026-11-26: an earlier copy of this file was lost when a
//! `git cherry-pick --abort` reverted the working tree. The behaviour is the
//! same: one line on stderr names the file, and every formatted line goes to
//! both the file and stderr.)

use std::io::Write;

use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// The most verbose level this build can log.
const CAP: LevelFilter = if cfg!(feature = "diagnostics") {
    LevelFilter::TRACE
} else {
    LevelFilter::INFO
};

/// The run's own file, if one was opened.
static FILE: std::sync::OnceLock<Option<std::sync::Mutex<std::fs::File>>> = std::sync::OnceLock::new();

/// Writes each formatted line to the run's file, and to stderr.
struct Both;

impl Write for Both {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Some(file) = FILE.get().and_then(|f| f.as_ref())
            && let Ok(mut f) = file.lock()
        {
            // A diagnostic that cannot be written must not end the run.
            let _ = f.write_all(buf);
        }
        std::io::stderr().write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if let Some(file) = FILE.get().and_then(|f| f.as_ref())
            && let Ok(mut f) = file.lock()
        {
            let _ = f.flush();
        }
        std::io::stderr().flush()
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Both {
    type Writer = Both;

    fn make_writer(&'a self) -> Self::Writer {
        Both
    }
}

/// Opens `logs/dev/dev-<unix>-<pid>.log` beside the executable, in a
/// diagnostics build and unless `VICTORY_DEVLOG=0`. Says where it is on
/// stderr once, so a run is never a mystery.
fn open_file() {
    let on = cfg!(feature = "diagnostics") && std::env::var_os("VICTORY_DEVLOG").is_none_or(|v| v != "0");
    if !on {
        return;
    }
    let dir = std::env::var_os("VICTORY_DEVLOG_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| {
        let base = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())).unwrap_or_default();
        base.join("logs").join("dev")
    });
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let path = dir.join(format!("dev-{stamp}-{}.log", std::process::id()));
    if let Ok(file) = std::fs::File::create(&path) {
        let _ = FILE.set(Some(std::sync::Mutex::new(file)));
        // Not through tracing: the file is what is being announced.
        let _ = writeln!(std::io::stderr(), "dev log: {} (VICTORY_DEVLOG=0 turns it off)", path.display());
    }
}

pub fn init(default_level: &str) {
    open_file();
    let filter = std::env::var("VICTORY_LOG")
        .or_else(|_| std::env::var("RUST_LOG"))
        .ok()
        .and_then(|v| EnvFilter::try_new(v).ok())
        .unwrap_or_else(|| EnvFilter::new(default_level));
    let _ = tracing_subscriber::registry()
        .with(CAP)
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_target(true)
                .with_writer(Both),
        )
        .try_init();
}
