// desktop/launcher/src/ui/splash.rs
// Native startup splash for the PELDRUN desktop launcher.
// The window is rendered directly with Win32 GDI to avoid default control styles.

use std::sync::Arc;

use crate::status::Reporter;

pub struct Splash {
    #[cfg(windows)]
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Splash {
    // Wait for the splash thread and any startup error dialog to finish.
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

    let thread = std::thread::spawn(move || unsafe {
        run_splash(reporter);
    });

    Splash {
        thread: Some(thread),
    }
}

#[cfg(not(windows))]
pub fn start(_reporter: Arc<Reporter>) -> Splash {
    Splash {}
}

#[cfg(windows)]
const TIMER_ID: usize = 1;

#[cfg(windows)]
const TIMER_INTERVAL_MS: u32 = 120;

#[cfg(windows)]
const WINDOW_WIDTH: i32 = 760;

#[cfg(windows)]
const WINDOW_HEIGHT: i32 = 380;

// Win32 COLORREF values use 0x00BBGGRR ordering.
#[cfg(windows)]
const BACKGROUND_COLOR: u32 = 0x00110F0D;

#[cfg(windows)]
const SURFACE_COLOR: u32 = 0x001B1916;

#[cfg(windows)]
const LINE_COLOR: u32 = 0x00312B25;

#[cfg(windows)]
const TEXT_COLOR: u32 = 0x00F7F5F2;

#[cfg(windows)]
const MUTED_COLOR: u32 = 0x00A99F93;

#[cfg(windows)]
const ACCENT_COLOR: u32 = 0x0054A6FF;

#[cfg(windows)]
const TRACK_COLOR: u32 = 0x003A3027;

#[cfg(windows)]
struct SplashState {
    reporter: Arc<Reporter>,
    title_font: windows_sys::Win32::Graphics::Gdi::HFONT,
    subtitle_font: windows_sys::Win32::Graphics::Gdi::HFONT,
    body_font: windows_sys::Win32::Graphics::Gdi::HFONT,
    small_font: windows_sys::Win32::Graphics::Gdi::HFONT,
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
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    match msg {
        WM_TIMER if wparam == TIMER_ID => {
            let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const SplashState;
            if state_ptr.is_null() {
                return 0;
            }

            let state = &*state_ptr;
            let snapshot = state.reporter.snapshot();

            match snapshot.phase {
                crate::status::Phase::Starting => {
                    state.seen_start.set(true);
                    let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                crate::status::Phase::Error => {
                    let _ = KillTimer(hwnd, TIMER_ID);
                    let _ = DestroyWindow(hwnd);

                    let detail = snapshot
                        .detail
                        .clone()
                        .unwrap_or_else(|| "Unknown error".to_string());
                    let message = format!("PELDRUN failed to start.\n\n{}", detail);

                    let _ = MessageBoxW(
                        std::ptr::null_mut(),
                        wide(&message).as_ptr(),
                        wide("PELDRUN").as_ptr(),
                        MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
                    );
                }
                crate::status::Phase::Running => {
                    let _ = KillTimer(hwnd, TIMER_ID);
                    let _ = DestroyWindow(hwnd);
                }
                crate::status::Phase::Stopped => {
                    // Do not close on the initial idle snapshot before startup begins.
                    if state.seen_start.get() {
                        let _ = KillTimer(hwnd, TIMER_ID);
                        let _ = DestroyWindow(hwnd);
                    }
                }
            }

            0
        }
        WM_PAINT => {
            let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const SplashState;
            let mut paint: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut paint);

            if !hdc.is_null() {
                if state_ptr.is_null() {
                    draw_rect(hdc, 0, 0, WINDOW_WIDTH, WINDOW_HEIGHT, BACKGROUND_COLOR);
                } else {
                    paint_splash(hdc, &*state_ptr);
                }
            }

            EndPaint(hwnd, &paint);
            0
        }
        WM_ERASEBKGND => 1,
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_ID);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(windows)]
#[derive(Clone, Copy)]
struct DrawBounds {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[cfg(windows)]
impl DrawBounds {
    const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
}

#[cfg(windows)]
unsafe fn draw_rect(
    hdc: windows_sys::Win32::Graphics::Gdi::HDC,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    color: u32,
) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect};

    let brush = CreateSolidBrush(color);
    if brush.is_null() {
        return;
    }

    let rect = RECT {
        left,
        top,
        right,
        bottom,
    };

    let _ = FillRect(hdc, &rect, brush);
    let _ = DeleteObject(brush as _);
}

#[cfg(windows)]
unsafe fn draw_round_rect(
    hdc: windows_sys::Win32::Graphics::Gdi::HDC,
    bounds: DrawBounds,
    radius: i32,
    fill_color: u32,
    border_color: u32,
) {
    use windows_sys::Win32::Graphics::Gdi::{
        CreatePen, CreateSolidBrush, DeleteObject, RoundRect, SelectObject, PS_SOLID,
    };

    let brush = CreateSolidBrush(fill_color);
    let pen = CreatePen(PS_SOLID, 1, border_color);

    if brush.is_null() || pen.is_null() {
        if !brush.is_null() {
            let _ = DeleteObject(brush as _);
        }
        if !pen.is_null() {
            let _ = DeleteObject(pen as _);
        }
        return;
    }

    let old_brush = SelectObject(hdc, brush as _);
    let old_pen = SelectObject(hdc, pen as _);

    let _ = RoundRect(
        hdc,
        bounds.left,
        bounds.top,
        bounds.right,
        bounds.bottom,
        radius,
        radius,
    );

    if !old_pen.is_null() {
        let _ = SelectObject(hdc, old_pen);
    }
    if !old_brush.is_null() {
        let _ = SelectObject(hdc, old_brush);
    }

    let _ = DeleteObject(pen as _);
    let _ = DeleteObject(brush as _);
}

#[cfg(windows)]
unsafe fn draw_label(
    hdc: windows_sys::Win32::Graphics::Gdi::HDC,
    text: &str,
    bounds: DrawBounds,
    font: windows_sys::Win32::Graphics::Gdi::HFONT,
    color: u32,
    alignment: u32,
) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        DrawTextW, SelectObject, SetBkMode, SetTextColor, DT_END_ELLIPSIS, DT_NOPREFIX,
        DT_SINGLELINE, DT_VCENTER, TRANSPARENT,
    };

    let old_font = SelectObject(hdc, font as _);
    let _ = SetBkMode(hdc, TRANSPARENT as i32);
    let _ = SetTextColor(hdc, color);

    let mut rect = RECT {
        left: bounds.left,
        top: bounds.top,
        right: bounds.right,
        bottom: bounds.bottom,
    };
    let text_wide = wide(text);

    let _ = DrawTextW(
        hdc,
        text_wide.as_ptr(),
        -1,
        &mut rect,
        alignment | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    if !old_font.is_null() {
        let _ = SelectObject(hdc, old_font);
    }
}

#[cfg(windows)]
unsafe fn paint_splash(
    hdc: windows_sys::Win32::Graphics::Gdi::HDC,
    state: &SplashState,
) {
    use windows_sys::Win32::Graphics::Gdi::{DT_LEFT, DT_RIGHT};

    // Paint the entire client area on every refresh to prevent stale pixels.
    draw_rect(hdc, 0, 0, WINDOW_WIDTH, WINDOW_HEIGHT, BACKGROUND_COLOR);

    // Main panel and its fine outline.
    draw_round_rect(
        hdc,
        DrawBounds::new(10, 10, WINDOW_WIDTH - 10, WINDOW_HEIGHT - 10),
        22,
        SURFACE_COLOR,
        LINE_COLOR,
    );

    // Thin accent rule and compact brand mark.
    draw_round_rect(
        hdc,
        DrawBounds::new(42, 14, WINDOW_WIDTH - 42, 18),
        2,
        ACCENT_COLOR,
        ACCENT_COLOR,
    );
    draw_round_rect(
        hdc,
        DrawBounds::new(54, 43, 86, 75),
        9,
        ACCENT_COLOR,
        ACCENT_COLOR,
    );
    draw_rect(hdc, 64, 51, 76, 54, TEXT_COLOR);
    draw_rect(hdc, 64, 59, 76, 67, TEXT_COLOR);

    draw_label(
        hdc,
        "DESKTOP ENVIRONMENT",
        DrawBounds::new(102, 43, 420, 75),
        state.small_font,
        MUTED_COLOR,
        DT_LEFT,
    );

    draw_label(
        hdc,
        "PELDRUN",
        DrawBounds::new(52, 91, 706, 145),
        state.title_font,
        TEXT_COLOR,
        DT_LEFT,
    );

    draw_label(
        hdc,
        "Preparing your workspace",
        DrawBounds::new(55, 148, 706, 178),
        state.subtitle_font,
        MUTED_COLOR,
        DT_LEFT,
    );

    draw_rect(hdc, 54, 195, 706, 196, LINE_COLOR);

    let snapshot = state.reporter.snapshot();
    let percent = snapshot.percent().min(100) as i32;
    let stage = snapshot
        .stage
        .map(|stage| stage.label())
        .unwrap_or("Preparing startup");

    draw_label(
        hdc,
        "STARTUP STATUS",
        DrawBounds::new(54, 209, 300, 231),
        state.small_font,
        MUTED_COLOR,
        DT_LEFT,
    );

    draw_label(
        hdc,
        stage,
        DrawBounds::new(54, 233, 570, 263),
        state.body_font,
        TEXT_COLOR,
        DT_LEFT,
    );

    draw_label(
        hdc,
        &format!("{}%", percent),
        DrawBounds::new(620, 233, 706, 263),
        state.body_font,
        ACCENT_COLOR,
        DT_RIGHT,
    );

    // Custom progress bar: no native progress control or system theme colors.
    draw_round_rect(
        hdc,
        DrawBounds::new(54, 278, 706, 292),
        7,
        TRACK_COLOR,
        TRACK_COLOR,
    );

    let progress_width = (652 * percent) / 100;
    if progress_width > 0 {
        draw_round_rect(
            hdc,
            DrawBounds::new(54, 278, 54 + progress_width, 292),
            7,
            ACCENT_COLOR,
            ACCENT_COLOR,
        );
    }

    draw_label(
        hdc,
        "This may take a few moments",
        DrawBounds::new(54, 300, 706, 321),
        state.small_font,
        MUTED_COLOR,
        DT_LEFT,
    );

    draw_rect(hdc, 54, 333, 706, 334, LINE_COLOR);

    draw_label(
        hdc,
        "PELDRUN  /  DESKTOP LAUNCHER",
        DrawBounds::new(54, 341, 430, 365),
        state.small_font,
        MUTED_COLOR,
        DT_LEFT,
    );

    draw_label(
        hdc,
        "PLEASE KEEP THIS WINDOW OPEN",
        DrawBounds::new(430, 341, 706, 365),
        state.small_font,
        MUTED_COLOR,
        DT_RIGHT,
    );
}

#[cfg(windows)]
unsafe fn create_font(
    height: i32,
    weight: i32,
) -> windows_sys::Win32::Graphics::Gdi::HFONT {
    use windows_sys::Win32::Graphics::Gdi::CreateFontW;

    CreateFontW(
        height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        1,
        0,
        0,
        5,
        0,
        wide("Segoe UI").as_ptr(),
    )
}

#[cfg(windows)]
unsafe fn run_splash(reporter: Arc<Reporter>) {
    use windows_sys::Win32::Graphics::Gdi::{DeleteObject, InvalidateRect, UpdateWindow};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_SYSTEM_AWARE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);

    let instance = GetModuleHandleW(std::ptr::null());
    let class_name = wide("PELDRUNSplashWindow");

    let window_class = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wndproc),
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

    let x = (GetSystemMetrics(SM_CXSCREEN) - WINDOW_WIDTH) / 2;
    let y = (GetSystemMetrics(SM_CYSCREEN) - WINDOW_HEIGHT) / 2;

    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        class_name.as_ptr(),
        wide("PELDRUN").as_ptr(),
        WS_POPUP,
        x,
        y,
        WINDOW_WIDTH,
        WINDOW_HEIGHT,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        instance,
        std::ptr::null(),
    );

    if hwnd.is_null() {
        let _ = UnregisterClassW(class_name.as_ptr(), instance);
        return;
    }

    let title_font = create_font(-46, 700);
    let subtitle_font = create_font(-20, 400);
    let body_font = create_font(-17, 500);
    let small_font = create_font(-12, 500);

    let state = Box::new(SplashState {
        reporter,
        title_font,
        subtitle_font,
        body_font,
        small_font,
        seen_start: std::cell::Cell::new(false),
    });

    let state_ptr = &*state as *const SplashState;
    let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);

    if SetTimer(hwnd, TIMER_ID, TIMER_INTERVAL_MS, None) == 0 {
        let _ = DestroyWindow(hwnd);
    } else {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
        let _ = UpdateWindow(hwnd);
    }

    let mut message: MSG = std::mem::zeroed();
    while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
        let _ = TranslateMessage(&message);
        DispatchMessageW(&message);
    }

    let _ = DeleteObject(title_font as _);
    let _ = DeleteObject(subtitle_font as _);
    let _ = DeleteObject(body_font as _);
    let _ = DeleteObject(small_font as _);

    let _ = UnregisterClassW(class_name.as_ptr(), instance);
    drop(state);
}
