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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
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
#[cfg(target_os = "linux")]
#[allow(unreachable_code)]
fn run_tray_linux(
    reporter: Arc<Reporter>,
    cmd_tx: mpsc::Sender<TrayCommand>,
) -> Result<(), String> {
    use tao::event_loop::{ControlFlow, EventLoop};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{TrayIconBuilder, TrayIconEvent};

    let event_loop = EventLoop::new();

    let menu = Menu::new();
    let open_item = MenuItem::new("Open PELDRUN", true, None);
    let status_item = MenuItem::new("Status...", true, None);
    let separator = PredefinedMenuItem::separator();
    let exit_item = MenuItem::new("Exit", true, None);
    menu.append_items(&[&open_item, &status_item, &separator, &exit_item])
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
    TrayIconEvent::set_event_handler(Some(Arc::new(move |event: TrayIconEvent| {
        if matches!(event, TrayIconEvent::DoubleClick { .. }) {
            let _ = cmd_tx_click.send(TrayCommand::OpenBrowser);
        }
    })));

    let _ = reporter;
    event_loop.run(move |_event, _elwt, control_flow| {
        *control_flow = ControlFlow::Wait;
    })
}

/// Entry point for the launcher to start the system tray.
///
/// On Linux the tray runs on a worker thread with its own tao event loop.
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
        return Ok(TrayHandle {
            _thread: Some(thread),
            cmd_rx,
        });
    }

    #[cfg(target_os = "macos")]
    {
        let _ = reporter;
        eprintln!(
            "[WARN] System tray is not yet available on macOS. \
             Use Ctrl+C or Enter in the console to stop PELDRUN."
        );
        let (_cmd_tx, cmd_rx) = mpsc::channel();
        Ok(TrayHandle {
            _thread: None,
            cmd_rx,
        })
    }
}

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
fn image_from_png(path: &std::path::Path) -> Result<tray_icon::Icon, String> {
    let bytes = std::fs::read(path)
        .map_err(|e| format!("Cannot read {}: {}", path.display(), e))?;
    let img = image::load_from_memory(&bytes)
        .map_err(|e| format!("Cannot decode {}: {}", path.display(), e))?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    tray_icon::Icon::from_rgba(rgba.into_raw(), w, h)
        .map_err(|e| format!("Cannot build icon: {}", e))
}
