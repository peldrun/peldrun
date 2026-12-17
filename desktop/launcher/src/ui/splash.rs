// desktop/launcher/src/ui/splash.rs
// Native startup splash (Phase 4, WP4-2). Windows-first per D8.
//
// A dedicated UI thread owns a borderless Win32 window and pumps its message
// loop. A 120ms timer polls the shared status::Reporter, so the displayed
// stage and percent always reflect REAL startup progress (never a timer
// estimate). The window closes itself on Running/Stopped and shows a modal
// error dialog on Error; main() waits for that dialog before exiting.
//
// PELDRUN_NO_SPLASH=1 disables the window (headless tests / CI). Non-Windows
// platforms get a no-op handle so the launcher compiles and runs unchanged.

use std::sync::Arc;

use crate::status::Reporter;

pub struct Splash {
    #[cfg(windows)]
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Splash {
    // Block until the UI thread has exited (including any error dialog the
    // user must acknowledge). Safe to call after the window already closed.
    pub fn finish(self) {
        #[cfg(windows)]
        if let Some(thread) = self.thread {
            let _ = thread.join();
        }
    }
}

#[cfg(windows)]
pub fn start(reporter: Arc<Reporter>) -> Splash {
    if matches!(std::env::var("PELDRUN_NO_SPLASH").as_deref(), Ok("1")) {
        return Splash { thread: None };
    }
    let thread = std::thread::spawn(move || unsafe { run_splash(reporter) });
    Splash { thread: Some(thread) }
}

#[cfg(not(windows))]
pub fn start(_reporter: Arc<Reporter>) -> Splash {
    Splash {}
}

#[cfg(windows)]
const TIMER_ID: usize = 1;

// Static-control style (SS_RIGHT). windows-sys 0.59 does not expose the SS_*
// constants under WindowsAndMessaging, so define the documented value here.
#[cfg(windows)]
const SS_RIGHT: u32 = 0x0000_0002;

#[cfg(windows)]
struct SplashState {
    reporter: Arc<Reporter>,
    label: windows_sys::Win32::Foundation::HWND,
    percent: windows_sys::Win32::Foundation::HWND,
    progress: windows_sys::Win32::Foundation::HWND,
    seen_start: std::cell::Cell<bool>,
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
unsafe extern "system" fn wndproc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::Controls::PBM_SETPOS;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    match msg {
        WM_TIMER => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const SplashState;
            if ptr.is_null() {
                return 0;
            }
            let state = &*ptr;
            let snap = state.reporter.snapshot();
            match snap.phase {
                crate::status::Phase::Starting => {
                    state.seen_start.set(true);
                    let label = snap.stage.map(|s| s.label()).unwrap_or("Starting");
                    SetWindowTextW(state.label, wide(label).as_ptr());
                    SetWindowTextW(state.percent, wide(&format!("{}%", snap.percent())).as_ptr());
                    SendMessageW(state.progress, PBM_SETPOS, snap.percent() as usize, 0);
                }
                crate::status::Phase::Error => {
                    let _ = KillTimer(hwnd, TIMER_ID);
                    let _ = DestroyWindow(hwnd);
                    let detail = snap.detail.clone().unwrap_or_else(|| "Unknown error".to_string());
                    let text = format!("PELDRUN failed to start.\n\n{}", detail);
                    let _ = MessageBoxW(
                        std::ptr::null_mut(),
                        wide(&text).as_ptr(),
                        wide("PELDRUN").as_ptr(),
                        MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
                    );
                }
                crate::status::Phase::Running => {
                    let _ = KillTimer(hwnd, TIMER_ID);
                    let _ = DestroyWindow(hwnd);
                }
                crate::status::Phase::Stopped => {
                    // Ignore the initial pre-start Stopped state; only close
                    // once startup has actually been observed.
                    if state.seen_start.get() {
                        let _ = KillTimer(hwnd, TIMER_ID);
                        let _ = DestroyWindow(hwnd);
                    }
                }
            }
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
unsafe fn run_splash(reporter: Arc<Reporter>) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateFontW, DeleteObject, GetStockObject, UpdateWindow, HBRUSH, HFONT, WHITE_BRUSH,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Controls::{
        InitCommonControlsEx, ICC_PROGRESS_CLASS, INITCOMMONCONTROLSEX, PBM_SETRANGE32,
        PBS_SMOOTH, PROGRESS_CLASSW,
    };
    use windows_sys::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_SYSTEM_AWARE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
    let icc = INITCOMMONCONTROLSEX {
        dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_PROGRESS_CLASS,
    };
    InitCommonControlsEx(&icc);

    let hinst = GetModuleHandleW(std::ptr::null());
    let class_name = wide("PELDRUNSplash");
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: std::ptr::null_mut(),
        hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
        hbrBackground: GetStockObject(WHITE_BRUSH) as HBRUSH,
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
    };
    if RegisterClassW(&wc) == 0 {
        return;
    }

    let (w, h) = (460i32, 170i32);
    let x = (GetSystemMetrics(SM_CXSCREEN) - w) / 2;
    let y = (GetSystemMetrics(SM_CYSCREEN) - h) / 2;
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST,
        class_name.as_ptr(),
        wide("PELDRUN").as_ptr(),
        WS_POPUP | WS_VISIBLE,
        x,
        y,
        w,
        h,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        return;
    }

    let title_font = CreateFontW(-26, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, wide("Segoe UI").as_ptr());
    let text_font = CreateFontW(-15, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide("Segoe UI").as_ptr());

    let make_static = |text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, font: HFONT| -> HWND {
        let ctl = CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide(text).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            x,
            y,
            w,
            h,
            hwnd,
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        SendMessageW(ctl, WM_SETFONT, font as usize, 1);
        ctl
    };

    let _title = make_static("PELDRUN", 0, 24, 20, 412, 36, title_font);
    let label = make_static("Starting ...", 0, 24, 72, 356, 22, text_font);
    let percent = make_static("0%", SS_RIGHT, 392, 72, 44, 22, text_font);
    let progress = CreateWindowExW(
        0,
        PROGRESS_CLASSW,
        std::ptr::null(),
        WS_CHILD | WS_VISIBLE | PBS_SMOOTH,
        24,
        108,
        412,
        14,
        hwnd,
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    SendMessageW(progress, PBM_SETRANGE32, 0, 100);

    let state = Box::new(SplashState {
        reporter,
        label,
        percent,
        progress,
        seen_start: std::cell::Cell::new(false),
    });
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, &*state as *const SplashState as isize);
    SetTimer(hwnd, TIMER_ID, 120, None);
    ShowWindow(hwnd, SW_SHOW);
    UpdateWindow(hwnd);

    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    let _ = DeleteObject(title_font);
    let _ = DeleteObject(text_font);
    let _ = UnregisterClassW(class_name.as_ptr(), hinst);
    drop(state);
}
