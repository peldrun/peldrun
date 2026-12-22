// desktop/launcher/src/tray_unix.rs
// Cross-platform system tray for macOS and Linux.
// Uses tray-icon (native NSStatusBar on macOS, GTK/AppIndicator on Linux)
// driven by a tao event loop. Windows keeps its direct Win32 implementation
// in tray.rs.

use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use crate::status::Reporter;

// macOS only: the Cocoa event loop and the tray must live on the main thread,
// while the supervisor runs on a worker (plan 1.1). main() hands the command
// receiver to start_tray() through this slot before spawning the worker.
#[cfg(target_os = "macos")]
static MACOS_TRAY_RX: std::sync::Mutex<Option<mpsc::Receiver<TrayCommand>>> =
    std::sync::Mutex::new(None);

#[cfg(target_os = "macos")]
pub fn set_macos_tray_rx(rx: mpsc::Receiver<TrayCommand>) {
    *MACOS_TRAY_RX.lock().unwrap() = Some(rx);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    OpenBrowser,
    Exit,
}

pub struct TrayHandle {
    _thread: Option<thread::JoinHandle<()>>,
    cmd_rx: mpsc::Receiver<TrayCommand>,
}

impl TrayHandle {
    pub fn try_recv(&self) -> Option<TrayCommand> {
        self.cmd_rx.try_recv().ok()
    }

    /// No-op on Unix: the Linux tray thread owns its GTK objects and the icon
    /// is removed when the process exits; macOS has no tray yet (Phase 1.1).
    /// Exists so main.rs can call close() uniformly on every platform.
    pub fn close(&mut self) {}
}

/// Entry point called from main.rs on non-Windows platforms.
#[cfg(target_os = "linux")]
#[allow(unreachable_code)]
fn run_tray_linux(
    reporter: Arc<Reporter>,
    cmd_tx: mpsc::Sender<TrayCommand>,
) -> Result<(), String> {
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::platform::unix::EventLoopBuilderExtUnix;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{TrayIconBuilder, TrayIconEvent};

    // GTK needs a display server. Fail with a readable message instead of
    // letting the toolkit panic during initialisation.
    if !display_available() {
        return Err(
            "No graphical session found (DISPLAY and WAYLAND_DISPLAY are unset); \
             the tray icon is unavailable. Stop PELDRUN with Ctrl+C or Enter in the terminal."
                .to_string(),
        );
    }

    // The launcher's main thread is busy supervising the services, so the tray
    // owns its own thread. tao refuses to build an event loop off the main
    // thread unless this is requested explicitly, and GTK is initialised on
    // the thread that creates the loop, so every GTK object below must stay
    // on this thread.
    let event_loop = EventLoopBuilder::new().with_any_thread(true).build();

    let menu = Menu::new();
    let open_item = MenuItem::new("Open PELDRUN", true, None);
    let separator = PredefinedMenuItem::separator();
    let exit_item = MenuItem::new("Exit", true, None);
    menu.append_items(&[&open_item, &separator, &exit_item])
        .map_err(|e| format!("Cannot build tray menu: {}", e))?;

    let open_id = open_item.id().clone();
    let exit_id = exit_item.id().clone();

    let icon = load_icon()?;
    let _tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("PELDRUN - Running")
        .with_icon(icon)
        .build()
        .map_err(|e| format!("Cannot create tray icon: {}", e))?;

    let cmd_tx_menu = cmd_tx.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if event.id == open_id {
            let _ = cmd_tx_menu.send(TrayCommand::OpenBrowser);
        } else if event.id == exit_id {
            let _ = cmd_tx_menu.send(TrayCommand::Exit);
        }
    })));

    let cmd_tx_click = cmd_tx.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if matches!(event, TrayIconEvent::DoubleClick { .. }) {
            let _ = cmd_tx_click.send(TrayCommand::OpenBrowser);
        }
    }));

    let _ = reporter;
    event_loop.run(move |_event, _elwt, control_flow| {
        *control_flow = ControlFlow::Wait;
    })
}

/// Entry point for the launcher to start the system tray.
///
/// On Linux the tray runs on a worker thread with its own tao event loop
/// (built with `with_any_thread`, see `run_tray_linux`).
/// On macOS the tray requires the main thread; that path is deferred to v2
/// and we emit a warning so users exit via Ctrl+C or Enter in the console.
pub fn start_tray(
    reporter: Arc<Reporter>,
    _started_at: Instant,
    _backend_port: u16,
    _frontend_port: u16,
) -> Result<TrayHandle, String> {
    #[cfg(target_os = "linux")]
    {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let worker_reporter = reporter.clone();
        let thread = thread::Builder::new()
            .name("peldrun-tray".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_tray_linux(worker_reporter, cmd_tx)
                }));
                match outcome {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => eprintln!("[TRAY] {}", e),
                    Err(_) => eprintln!(
                        "[TRAY] thread panicked (tray unavailable); \
                         the launcher will continue without a tray icon"
                    ),
                }
            })
            .map_err(|e| format!("Cannot spawn tray thread: {}", e))?;
        Ok(TrayHandle {
            _thread: Some(thread),
            cmd_rx,
        })
    }

    #[cfg(target_os = "macos")]
    {
        let _ = reporter;
        // The tray itself runs on the main thread (run_macos_event_loop); here
        // we only adopt the receiving end of its command channel so the
        // supervisor loop in run() can poll Open/Exit unchanged.
        let cmd_rx = MACOS_TRAY_RX
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| "macOS tray command channel was not initialized".to_string())?;
        Ok(TrayHandle {
            _thread: None,
            cmd_rx,
        })
    }
}

/// Main-thread Cocoa event loop + menu-bar tray for macOS (plan 1.1).
/// Blocks until the supervisor signals completion via `done_rx`, then returns
/// so main() can join the worker and report a clean shutdown. Open/Exit menu
/// clicks, tray clicks and Dock-less Reopen all forward to the supervisor.
#[cfg(target_os = "macos")]
pub fn run_macos_event_loop(cmd_tx: mpsc::Sender<TrayCommand>, done_rx: mpsc::Receiver<()>) {
    use std::time::Duration;
    use tao::event::Event;
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
    use tao::platform::run_return::EventLoopExtRunReturn;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
    use tray_icon::{TrayIconBuilder, TrayIconEvent};

    // Accessory policy = a menu-bar agent with no Dock icon (plan 1.1).
    // tao 0.38 customizes the loop via EventLoopExtMacOS after build().
    let mut event_loop = EventLoopBuilder::new().build();
    event_loop.set_activation_policy(ActivationPolicy::Accessory);

    // A dedicated app menu carries Quit so Cmd+Q routes to graceful shutdown.
    // On macOS a root menu may only contain submenus, so wrap Quit in one.
    let app_menu = Menu::new();
    let app_submenu = Submenu::new("PELDRUN", true);
    let quit_item = MenuItem::with_id("quit", "Quit PELDRUN", true, "Cmd+Q".parse().ok());
    let quit_id = quit_item.id().clone();
    let _ = app_submenu.append(&quit_item);
    let _ = app_menu.append(&app_submenu);
    app_menu.init_for_nsapp();

    let menu = Menu::new();
    let open_item = MenuItem::new("Open PELDRUN", true, None);
    let separator = PredefinedMenuItem::separator();
    let exit_item = MenuItem::new("Exit", true, None);
    let _ = menu.append_items(&[&open_item, &separator, &exit_item]);
    let open_id = open_item.id().clone();
    let exit_id = exit_item.id().clone();

    let tray = match load_icon().and_then(|icon| {
        TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("PELDRUN")
            .with_icon(icon)
            .build()
            .map_err(|e| format!("Cannot create tray icon: {}", e))
    }) {
        Ok(t) => Some(t),
        Err(e) => {
            eprintln!("[TRAY] {} (continuing without a tray icon)", e);
            None
        }
    };

    let cmd_tx_menu = cmd_tx.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if event.id == open_id {
            let _ = cmd_tx_menu.send(TrayCommand::OpenBrowser);
        } else if event.id == exit_id || event.id == quit_id {
            let _ = cmd_tx_menu.send(TrayCommand::Exit);
        }
    })));
    let cmd_tx_click = cmd_tx.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if matches!(event, TrayIconEvent::Click { .. } | TrayIconEvent::DoubleClick { .. }) {
            let _ = cmd_tx_click.send(TrayCommand::OpenBrowser);
        }
    }));

    let _ = event_loop.run_return(move |event, _elwt, control_flow| {
        *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(200));
        match event {
            Event::Reopen { .. } => {
                let _ = cmd_tx.send(TrayCommand::OpenBrowser);
            }
            Event::NewEvents(_) => {
                if done_rx.try_recv().is_ok() {
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::LoopDestroyed => {
                let _ = cmd_tx.send(TrayCommand::Exit);
            }
            _ => {}
        }
    });
    drop(tray);
}

/// Tray icon compiled into the binary. Embedding it removes any dependency on
/// where the package manager (deb, AppImage) places loose resource files.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const TRAY_ICON_PNG: &[u8] = include_bytes!("../../assets/icons/tray-icon.png");

/// True when a graphical session is reachable (X11 or Wayland).
#[cfg(target_os = "linux")]
fn display_available() -> bool {
    ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn load_icon() -> Result<tray_icon::Icon, String> {
    let img = image::load_from_memory(TRAY_ICON_PNG)
        .map_err(|e| format!("Cannot decode the embedded tray icon: {}", e))?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    tray_icon::Icon::from_rgba(rgba.into_raw(), w, h)
        .map_err(|e| format!("Cannot build the tray icon: {}", e))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn embedded_icon_decodes() {
        assert!(load_icon().is_ok());
    }

    #[test]
    fn embedded_icon_is_a_png() {
        assert_eq!(&TRAY_ICON_PNG[..8], b"\x89PNG\r\n\x1a\n");
    }

    /// Regression test for the tray thread dying at start-up because tao
    /// refused to build its event loop off the main thread. Needs an X server:
    ///   xvfb-run -a cargo test tray_thread_stays_alive -- --ignored
    #[test]
    #[ignore = "needs a display server (run under xvfb-run)"]
    fn tray_thread_stays_alive() {
        let reporter = Arc::new(Reporter::new());
        let handle = start_tray(reporter, Instant::now(), 0, 0).expect("tray handle");
        std::thread::sleep(std::time::Duration::from_millis(2000));
        let thread = handle._thread.as_ref().expect("tray thread");
        assert!(
            !thread.is_finished(),
            "the tray event loop exited right after start-up"
        );
    }
}
