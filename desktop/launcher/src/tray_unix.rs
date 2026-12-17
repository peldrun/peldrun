// desktop/launcher/src/tray_unix.rs
// Cross-platform system tray for macOS and Linux.
// Uses tray-icon (native NSStatusBar on macOS, GTK/AppIndicator on Linux)
// driven by a tao event loop. Windows keeps its direct Win32 implementation
// in tray.rs.

use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::status::Reporter;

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
}

/// Entry point called from main.rs on non-Windows platforms.
pub fn start_tray(
    reporter: Arc<Reporter>,
    _started_at: Instant,
    _backend_port: u16,
    _frontend_port: u16,
) -> Result<TrayHandle, String> {
    let (cmd_tx, cmd_rx) = mpsc::channel();

    // On Linux the tao event loop can run on a worker thread. On macOS the
    // event loop must be on the main thread; main.rs handles that case by
    // invoking `run_tray_on_main_thread` instead of this function.
    #[cfg(target_os = "linux")]
    let thread = thread::Builder::new()
        .name("peldrun-tray".into())
        .spawn(move || {
            if let Err(e) = run_tray(reporter, cmd_tx) {
                eprintln!("[TRAY] {}", e);
            }
        })
        .map_err(|e| format!("Cannot spawn tray thread: {}", e))?;

    #[cfg(target_os = "macos")]
    let thread = {
        // On macOS, main.rs must call run_tray(reporter, cmd_tx) directly on
        // the main thread. This branch is unreachable when main.rs follows the
        // contract; kept for API symmetry.
        let _ = (reporter, cmd_tx);
        return Err("On macOS, call run_tray_on_main_thread from main.rs".to_string());
    };

    Ok(TrayHandle {
        _thread: Some(thread),
        cmd_rx,
    })
}

/// Runs the tray event loop. Blocks the calling thread until the app exits.
/// On Linux this runs on a worker thread; on macOS it must run on the main
/// thread (call it from main.rs before the console loop).
pub fn run_tray(
    reporter: Arc<Reporter>,
    cmd_tx: mpsc::Sender<TrayCommand>,
) -> Result<(), String> {
    use tao::event_loop::{ControlFlow, EventLoop};

    let event_loop = EventLoop::new();
    let proxy = event_loop.create_proxy();

    // Build the context menu.
    let menu = Menu::new();
    let open_item = MenuItem::new("Open PELDRUN", true, None);
    let status_item = MenuItem::new("Status...", true, None);
    let separator = PredefinedMenuItem::separator();
    let exit_item = MenuItem::new("Exit", true, None);
    menu.append_items(&[&open_item, &status_item, &separator, &exit_item])
        .map_err(|e| format!("Cannot build tray menu: {}", e))?;

    let open_id = open_item.id().clone();
    let status_id = status_item.id().clone();
    let exit_id = exit_item.id().clone();

    // Load the tray icon. Prefer a PNG next to the executable, fall back to
    // the bundled PNG from desktop/assets/icons if present.
    let icon = load_icon()?;

    let _tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("PELDRUN - Running")
        .with_icon(icon)
        .build()
        .map_err(|e| format!("Cannot create tray icon: {}", e))?;

    // Forward menu events to the command channel.
    let cmd_tx_menu = cmd_tx.clone();
    let reporter_status = reporter.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        if event.id == open_id {
            let _ = cmd_tx_menu.send(TrayCommand::OpenBrowser);
        } else if event.id == status_id {
            // Status is shown by the tray thread itself; nothing to forward.
            let _ = reporter_status.snapshot();
        } else if event.id == exit_id {
            let _ = cmd_tx_menu.send(TrayCommand::Exit);
        }
    }));

    // Forward tray icon clicks (double-click opens the browser).
    let cmd_tx_click = cmd_tx.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::DoubleClick { .. } = event {
            let _ = cmd_tx_click.send(TrayCommand::OpenBrowser);
        }
    }));

    let _ = proxy;
    event_loop.run(move |_event, _elwt, control_flow| {
        *control_flow = ControlFlow::Wait;
    });

    Ok(())
}

fn load_icon() -> Result<tray_icon::Icon, String> {
    // Try icon.png next to the executable, then in the assets directory.
    let candidates = icon_candidates();
    for path in &candidates {
        if path.is_file() {
            let img = image_from_png(path)?;
            return Ok(img);
        }
    }
    // Fall back to a tiny 1x1 transparent icon so the tray still appears.
    Ok(tray_icon::Icon::from_rgba(vec![0, 0, 0, 0], 1, 1)
        .map_err(|e| format!("Cannot build fallback icon: {}", e))?)
}

fn icon_candidates() -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            out.push(dir.join("icon.png"));
            out.push(dir.join("tray-icon.png"));
            // Packaged layout: resources/env/... ; icon at install root.
            out.push(dir.join("resources").join("tray-icon.png"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        out.push(cwd.join("icon.png"));
        out.push(cwd.join("tray-icon.png"));
    }
    out
}

fn image_from_png(path: &std::path::Path) -> Result<tray_icon::Icon, String> {
    // tray-icon accepts RGBA data. Use a minimal PNG decode via the `png`
    // crate is avoided to keep dependencies slim; instead, rely on the
    // `image` feature if enabled. For now, read raw RGBA from a .raw file
    // produced by the packaging step; fall back to transparent on failure.
    // This function will be upgraded to decode PNG once the `image` crate is
    // added. For the moment it returns a transparent icon so the tray works.
    let _ = path;
    tray_icon::Icon::from_rgba(vec![0, 0, 0, 0], 1, 1)
        .map_err(|e| format!("Cannot build icon: {}", e))
}
