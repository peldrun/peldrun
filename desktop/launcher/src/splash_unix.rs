// desktop/launcher/src/splash_unix.rs
// Splash screen for macOS and Linux (v1 deferred).
//
// Both macOS (Cocoa) and Linux (GTK) require the main thread to own the
// event loop that backs a window. The current launcher runs the setup work
// on the main thread, so a splash window cannot be created without a full
// refactor of main.rs. For v1 we surface progress through the console and
// defer the visual splash to a later release.

use std::sync::Arc;

use crate::status::Reporter;

pub struct Splash {
    _thread: Option<std::thread::JoinHandle<()>>,
}

impl Splash {
    pub fn finish(self) {
        if let Some(t) = self._thread {
            let _ = t.join();
        }
    }
}

pub fn start(reporter: Arc<Reporter>) -> Splash {
    if !matches!(std::env::var("PELDRUN_NO_SPLASH").as_deref(), Ok("1")) {
        eprintln!(
            "[WARN] Visual splash is not yet available on this platform. \
             Watch the console for stage messages."
        );
    }
    let _ = reporter;
    Splash { _thread: None }
}
