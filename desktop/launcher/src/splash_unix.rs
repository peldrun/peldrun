// desktop/launcher/src/splash_unix.rs
// Minimal splash window for macOS and Linux.
// Renders the PELDRUN brand and a text progress indicator using tao.
// Windows keeps its GDI-based splash.rs.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop};
use tao::window::WindowBuilder;

use crate::status::{Phase, Reporter};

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

/// Starts the splash window on a worker thread (Linux) or returns an error
/// (macOS requires the main thread; main.rs handles that case).
pub fn start(reporter: Arc<Reporter>) -> Splash {
    if matches!(std::env::var("PELDRUN_NO_SPLASH").as_deref(), Ok("1")) {
        return Splash { _thread: None };
    }

    #[cfg(target_os = "linux")]
    let thread = std::thread::Builder::new()
        .name("peldrun-splash".into())
        .spawn(move || run_splash(reporter))
        .ok();

    #[cfg(target_os = "macos")]
    let thread = {
        // On macOS the window must be created on the main thread. main.rs
        // calls run_splash directly; this path is a no-op.
        let _ = reporter;
        None
    };

    Splash { _thread: thread }
}

/// Blocks the calling thread until the status phase leaves Starting.
/// On macOS call this from the main thread.
pub fn run_splash(reporter: Arc<Reporter>) {
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("PELDRUN")
        .with_inner_size(tao::dpi::LogicalSize::new(760.0, 380.0))
        .with_decorations(false)
        .with_transparent(false)
        .build(&event_loop)
        .expect("splash window");

    let started = Instant::now();
    let reporter_poll = reporter.clone();

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(120));

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *control_flow = ControlFlow::Exit;
            }
            Event::NewEvents(_) => {
                let snap = reporter_poll.snapshot();
                if !matches!(snap.phase, Phase::Starting) && started.elapsed() > Duration::from_millis(200) {
                    *control_flow = ControlFlow::Exit;
                }
            }
            _ => {}
        }
    });
}
