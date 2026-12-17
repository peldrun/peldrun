// desktop/launcher/src/logger.rs
// Launcher log file writer for diagnostics in release builds.
//
// Windows release builds run with windows_subsystem = "windows", so
// println!/eprintln! are discarded. This module writes structured lines to
// <user_data>/launcher.log so failures can be diagnosed from the user's
// machine without a debug build.
//
// All writes are best-effort: a failing log must never break startup.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

static LOG: OnceLock<Mutex<Option<File>>> = OnceLock::new();

/// Initialize the launcher log file under `<user_data>/launcher.log`.
///
/// The previous log is rotated to `launcher.log.1` so the file never grows
/// without bound. Idempotent: a second call is a no-op.
pub fn init(user_data: &Path) -> Result<(), String> {
    if LOG.get().is_some() {
        return Ok(());
    }

    fs::create_dir_all(user_data)
        .map_err(|e| format!("Cannot create log dir {}: {}", user_data.display(), e))?;

    let path = user_data.join("launcher.log");
    let prev = user_data.join("launcher.log.1");
    if path.exists() {
        // Rotation failure is non-fatal: the logger keeps appending.
        let _ = fs::rename(&path, &prev);
    }

    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("Cannot open {}: {}", path.display(), e))?;

    let _ = LOG.set(Mutex::new(Some(file)));

    info(&format!(
        "launcher started (version {}, pid {})",
        env!("CARGO_PKG_VERSION"),
        std::process::id()
    ));
    info(&format!("log file: {}", path.display()));

    Ok(())
}

pub fn info(msg: &str) {
    write("INFO", msg);
}

pub fn warn(msg: &str) {
    write("WARN", msg);
}

pub fn error(msg: &str) {
    write("ERROR", msg);
}

fn write(level: &str, msg: &str) {
    if let Some(lock) = LOG.get() {
        if let Ok(mut guard) = lock.lock() {
            if let Some(file) = guard.as_mut() {
                let _ = writeln!(file, "{} [{}] {}", timestamp_utc(), level, msg);
                let _ = file.flush();
            }
        }
    }
}

fn timestamp_utc() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as i64;
    let millis = now.subsec_millis();

    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let hour = sod / 3600;
    let minute = (sod % 3600) / 60;
    let second = sod % 60;

    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        y, m, d, hour, minute, second, millis
    )
}

// Howard Hinnant, "chrono-Compatible Low-Level Date Algorithms".
// Converts days since 1970-01-01 to (year, month, day) in UTC.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}
