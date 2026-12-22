// desktop/launcher/src/tray.rs
// System tray icon for PELDRUN (Windows-only, Phase 4).
//
// Provides:
//   - A tray icon in the notification area (system tray)
//   - Right-click context menu: Open PELDRUN, Status, Exit
//   - Double-click: opens the browser
//   - Status dialog: shows current phase, stage, ports, uptime
//
// The tray runs in its own thread with a dedicated Win32 message loop.
// Commands are sent to the main thread via a channel.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use crate::status::Reporter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    OpenBrowser,
    Exit,
}

pub struct TrayHandle {
    thread: Option<thread::JoinHandle<()>>,
    // HWND of the tray's message-only window, published by the tray thread
    // after NIM_ADD succeeds. Zero until then (or if the tray failed to start).
    hwnd: Arc<AtomicIsize>,
    cmd_rx: mpsc::Receiver<TrayCommand>,
}

impl TrayHandle {
    pub fn try_recv(&self) -> Option<TrayCommand> {
        self.cmd_rx.try_recv().ok()
    }

    /// Ask the tray thread to remove the icon and exit, then wait for it.
    /// Without this the process can exit before NIM_DELETE runs, leaving a
    /// ghost icon in the notification area until the mouse hovers over it.
    pub fn close(&mut self) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
        let Some(thread) = self.thread.take() else { return };
        let hwnd = self.hwnd.load(Ordering::SeqCst);
        if hwnd != 0 {
            unsafe { let _ = PostMessageW(hwnd as _, WM_CLOSE, 0, 0); }
            let _ = thread.join();
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        // Safety net for early-return paths (errors, shutdown during restart).
        self.close();
    }
}

#[cfg(windows)]
pub fn start_tray(
    reporter: Arc<Reporter>,
    started_at: Instant,
    backend_port: u16,
    frontend_port: u16,
) -> Result<TrayHandle, String> {
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let hwnd = Arc::new(AtomicIsize::new(0));
    let hwnd_slot = hwnd.clone();

    let thread = thread::Builder::new()
        .name("peldrun-tray".into())
        .spawn(move || {
            unsafe { run_tray_thread(reporter, started_at, backend_port, frontend_port, cmd_tx, hwnd_slot); }
        })
        .map_err(|e| format!("Cannot spawn tray thread: {}", e))?;

    Ok(TrayHandle {
        thread: Some(thread),
        hwnd,
        cmd_rx,
    })
}

#[cfg(not(windows))]
pub fn start_tray(
    _reporter: Arc<Reporter>,
    _started_at: Instant,
    _backend_port: u16,
    _frontend_port: u16,
) -> Result<TrayHandle, String> {
    let (_cmd_tx, cmd_rx) = mpsc::channel();
    Ok(TrayHandle {
        thread: None,
        hwnd: Arc::new(AtomicIsize::new(0)),
        cmd_rx,
    })
}

#[cfg(windows)]
const TRAY_ICON_ID: u32 = 1;
#[cfg(windows)]
const WM_TRAY_CALLBACK: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_USER + 1;
#[cfg(windows)]
const IDM_OPEN: u32 = 1001;
#[cfg(windows)]
const IDM_STATUS: u32 = 1002;
#[cfg(windows)]
const IDM_EXIT: u32 = 1003;


#[cfg(windows)]
struct TrayState {
    reporter: Arc<Reporter>,
    started_at: Instant,
    backend_port: u16,
    frontend_port: u16,
    cmd_tx: mpsc::Sender<TrayCommand>,
}

#[cfg(windows)]
unsafe extern "system" fn tray_wndproc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    match msg {
        WM_TRAY_CALLBACK => {
            let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayState;
            if state_ptr.is_null() {
                return 0;
            }
            let state = &*state_ptr;
            let event = (lparam as u32) & 0xFFFF;

            match event {
                WM_RBUTTONUP => {
                    show_context_menu(hwnd, state);
                }
                WM_LBUTTONDBLCLK => {
                    let _ = state.cmd_tx.send(TrayCommand::OpenBrowser);
                }
                _ => {}
            }
            0
        }
        WM_COMMAND => {
            let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayState;
            if state_ptr.is_null() {
                return 0;
            }
            let state = &*state_ptr;
            let id = (wparam as u32) & 0xFFFF;

            match id {
                IDM_OPEN => {
                    let _ = state.cmd_tx.send(TrayCommand::OpenBrowser);
                }
                IDM_STATUS => {
                    show_status_dialog(hwnd, state);
                }
                IDM_EXIT => {
                    let _ = state.cmd_tx.send(TrayCommand::Exit);
                }
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            // Explicit shutdown request from TrayHandle::close(): remove the
            // icon now, then destroy the window so the message loop exits.
            use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIM_DELETE, NOTIFYICONDATAW};
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = TRAY_ICON_ID;
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            let _ = DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(windows)]
unsafe fn show_context_menu(
    hwnd: windows_sys::Win32::Foundation::HWND,
    _state: &TrayState,
) {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }

    let _ = AppendMenuW(menu, MF_STRING, IDM_OPEN as usize, wide("Open PELDRUN").as_ptr());
    let _ = AppendMenuW(menu, MF_STRING, IDM_STATUS as usize, wide("Status...").as_ptr());
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    let _ = AppendMenuW(menu, MF_STRING, IDM_EXIT as usize, wide("Exit").as_ptr());

    let mut pt: windows_sys::Win32::Foundation::POINT = std::mem::zeroed();
    let _ = GetCursorPos(&mut pt);

    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, std::ptr::null());
    let _ = DestroyMenu(menu);
}

#[cfg(windows)]
unsafe fn show_status_dialog(
    hwnd: windows_sys::Win32::Foundation::HWND,
    state: &TrayState,
) {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    let snapshot = state.reporter.snapshot();
    let uptime = state.started_at.elapsed();
    let uptime_str = format!(
        "{:02}:{:02}:{:02}",
        uptime.as_secs() / 3600,
        (uptime.as_secs() % 3600) / 60,
        uptime.as_secs() % 60
    );

    let message = format!(
        "PELDRUN Status\n\n\
         Phase: {}\n\
         Stage: {}\n\
         Backend port: {}\n\
         Frontend port: {}\n\
         Uptime: {}",
        snapshot.phase.key(),
        snapshot.stage.map(|s| s.label()).unwrap_or("N/A"),
        state.backend_port,
        state.frontend_port,
        uptime_str
    );

    let _ = MessageBoxW(
        hwnd,
        wide(&message).as_ptr(),
        wide("PELDRUN Status").as_ptr(),
        MB_OK | MB_ICONINFORMATION,
    );
}

#[cfg(windows)]
unsafe fn run_tray_thread(
    reporter: Arc<Reporter>,
    started_at: Instant,
    backend_port: u16,
    frontend_port: u16,
    cmd_tx: mpsc::Sender<TrayCommand>,
    hwnd_slot: Arc<AtomicIsize>,
) {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    let instance = GetModuleHandleW(std::ptr::null());
    let class_name = wide("PELDRUNTrayWindow");

    let window_class = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(tray_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: std::ptr::null_mut(),
        hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
    };

    if RegisterClassW(&window_class) == 0 {
        return;
    }

    let hwnd = CreateWindowExW(
        0,
        class_name.as_ptr(),
        wide("PELDRUN Tray").as_ptr(),
        0,
        0, 0, 0, 0,
        HWND_MESSAGE,
        std::ptr::null_mut(),
        instance,
        std::ptr::null(),
    );

    if hwnd.is_null() {
        let _ = UnregisterClassW(class_name.as_ptr(), instance);
        return;
    }

    // Try to load the custom icon; fallback to the default system icon if it
    // is missing. Log the failure so a broken icon path is visible in
    // launcher.log instead of silently falling back.
    let icon_path = icon_path();
    let icon = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::LoadImageW(
            std::ptr::null_mut(),
            icon_path.as_ptr(),
            windows_sys::Win32::UI::WindowsAndMessaging::IMAGE_ICON,
            0,
            0,
            windows_sys::Win32::UI::WindowsAndMessaging::LR_LOADFROMFILE,
        )
    };

    let final_icon = if icon.is_null() {
        crate::logger::warn(&format!(
            "[tray] LoadImageW failed for icon.ico; using generic system icon ({})",
            std::io::Error::last_os_error()
        ));
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::LoadIconW(
                std::ptr::null_mut(),
                windows_sys::Win32::UI::WindowsAndMessaging::IDI_APPLICATION,
            )
        }
    } else {
        icon
    };

    let state = Box::new(TrayState {
        reporter,
        started_at,
        backend_port,
        frontend_port,
        cmd_tx,
    });

    let state_ptr = &*state as *const TrayState;
    let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);

    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY_CALLBACK,
        hIcon: final_icon,
        ..std::mem::zeroed()
    };

    let tooltip = wide("PELDRUN - Running");
    let copy_len = tooltip.len().min(nid.szTip.len());
    nid.szTip[..copy_len].copy_from_slice(&tooltip[..copy_len]);

    if Shell_NotifyIconW(NIM_ADD, &nid) == 0 {
        let _ = DestroyWindow(hwnd);
        let _ = UnregisterClassW(class_name.as_ptr(), instance);
        return;
    }

    // Publish the window handle so TrayHandle::close() can post WM_CLOSE.
    hwnd_slot.store(hwnd as isize, Ordering::SeqCst);

    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    let nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        ..std::mem::zeroed()
    };
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    let _ = DestroyWindow(hwnd);
    let _ = UnregisterClassW(class_name.as_ptr(), instance);

    drop(state);
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Resolve the tray icon path.
///
/// Search order:
/// 1. `icon.ico` next to the executable (packaged install layout).
/// 2. Walk up to 8 ancestors of the executable directory (development
///    checkout: `target/release/exe` → `target/` → `launcher/` → `icon.ico`).
/// 3. CWD-relative `icon.ico` as a last resort.
///
/// This makes the tray independent of the caller's working directory,
/// so double-click from Explorer finds the icon the same way a PowerShell
/// launch does.
#[cfg(windows)]
fn icon_path() -> Vec<u16> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for ancestor in dir.ancestors().take(8) {
                let candidate = ancestor.join("icon.ico");
                if candidate.is_file() {
                    return wide(&candidate.to_string_lossy());
                }
            }
        }
    }
    wide("icon.ico")
}
