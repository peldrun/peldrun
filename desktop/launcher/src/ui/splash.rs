// desktop/launcher/src/ui/splash.rs
// Native startup splash for the PELDRUN desktop launcher.
// The window is rendered directly with Win32 GDI to avoid default control styles.

// On non-Windows platforms main.rs uses splash_unix; the stubs in this
// module are intentionally unused there, so silence dead-code warnings.
#![cfg_attr(not(windows), allow(dead_code))]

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
const WINDOW_WIDTH: i32 = 900;

#[cfg(windows)]
const WINDOW_HEIGHT: i32 = 600;

#[cfg(windows)]
const CARD_MARGIN: i32 = 24;

#[cfg(windows)]
const CARD_RADIUS: i32 = 26;

#[cfg(windows)]
const CONTENT_LEFT: i32 = 76;

#[cfg(windows)]
const CONTENT_RIGHT: i32 = 824;

#[cfg(windows)]
const CONTENT_CENTER_X: i32 = 450;

#[cfg(windows)]
const LOGO_SIZE: i32 = 140;

#[cfg(windows)]
const LOGO_TOP: i32 = 72;

#[cfg(windows)]
const PROGRESS_BAR_TOP: i32 = 442;

#[cfg(windows)]
const PROGRESS_BAR_HEIGHT: i32 = 18;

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
    logo: Option<windows_sys::Win32::UI::WindowsAndMessaging::HICON>,
    seen_start: std::cell::Cell<bool>,
}

#[cfg(windows)]
impl Drop for SplashState {
    fn drop(&mut self) {
        use windows_sys::Win32::Graphics::Gdi::DeleteObject;
        use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;

        unsafe {
            if !self.title_font.is_null() {
                let _ = DeleteObject(self.title_font as _);
            }
            if !self.subtitle_font.is_null() {
                let _ = DeleteObject(self.subtitle_font as _);
            }
            if !self.body_font.is_null() {
                let _ = DeleteObject(self.body_font as _);
            }
            if !self.small_font.is_null() {
                let _ = DeleteObject(self.small_font as _);
            }
            if let Some(hicon) = self.logo {
                let _ = DestroyIcon(hicon);
            }
        }
    }
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn logo_path() -> Vec<u16> {
    // Same search order as tray::icon_path: next to the exe, then walk up
    // (dev checkout), then CWD-relative as a last resort. Keeps the splash
    // logo consistent with the tray icon regardless of the launch method.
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

#[cfg(windows)]
unsafe fn load_logo() -> Option<windows_sys::Win32::UI::WindowsAndMessaging::HICON> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{LoadImageW, IMAGE_ICON, LR_LOADFROMFILE};

    let path = logo_path();
    let handle = LoadImageW(
        std::ptr::null_mut(),
        path.as_ptr(),
        IMAGE_ICON,
        LOGO_SIZE,
        LOGO_SIZE,
        LR_LOADFROMFILE,
    );

    if handle.is_null() {
        None
    } else {
        Some(handle)
    }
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
                    if state.reporter.setup_active() {
                        // First-run wizard is in the browser; get out of its
                        // way so the user can see and use it (plan 2).
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    } else {
                        let _ = ShowWindow(hwnd, SW_SHOW);
                        let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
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
    letter_spacing: i32,
) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        DrawTextW, SelectObject, SetBkMode, SetTextCharacterExtra, SetTextColor,
        DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, TRANSPARENT,
    };

    let old_font = SelectObject(hdc, font as _);
    let _ = SetBkMode(hdc, TRANSPARENT as i32);
    let _ = SetTextColor(hdc, color);
    let _ = SetTextCharacterExtra(hdc, letter_spacing);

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
unsafe fn draw_logo(hdc: windows_sys::Win32::Graphics::Gdi::HDC, state: &SplashState) {
    let logo_left = CONTENT_CENTER_X - LOGO_SIZE / 2;
    let logo_top = LOGO_TOP;

    match state.logo {
        Some(hicon) => {
            use windows_sys::Win32::UI::WindowsAndMessaging::{DrawIconEx, DI_NORMAL};

            let _ = DrawIconEx(
                hdc,
                logo_left,
                logo_top,
                hicon,
                LOGO_SIZE,
                LOGO_SIZE,
                0,
                std::ptr::null_mut(),
                DI_NORMAL,
            );
        }
        None => {
            draw_fallback_logo(hdc, logo_left, logo_top, LOGO_SIZE);
        }
    }
}

#[cfg(windows)]
unsafe fn draw_fallback_logo(
    hdc: windows_sys::Win32::Graphics::Gdi::HDC,
    left: i32,
    top: i32,
    size: i32,
) {
    draw_round_rect(
        hdc,
        DrawBounds::new(left, top, left + size, top + size),
        size / 4,
        ACCENT_COLOR,
        ACCENT_COLOR,
    );

    // Two bars matching the tray icon proportions.
    let bar_x = left + (size * 10) / 32;
    let bar_right = left + (size * 22) / 32;
    let bar1_top = top + (size * 8) / 32;
    let bar1_bottom = top + (size * 11) / 32;
    let bar2_top = top + (size * 16) / 32;
    let bar2_bottom = top + (size * 24) / 32;

    draw_rect(hdc, bar_x, bar1_top, bar_right, bar1_bottom, TEXT_COLOR);
    draw_rect(hdc, bar_x, bar2_top, bar_right, bar2_bottom, TEXT_COLOR);
}

#[cfg(windows)]
unsafe fn paint_splash(
    hdc: windows_sys::Win32::Graphics::Gdi::HDC,
    state: &SplashState,
) {
    use windows_sys::Win32::Graphics::Gdi::{DT_CENTER, DT_LEFT, DT_RIGHT};

    // 1. Window background
    draw_rect(hdc, 0, 0, WINDOW_WIDTH, WINDOW_HEIGHT, BACKGROUND_COLOR);

    // 2. Card panel
    draw_round_rect(
        hdc,
        DrawBounds::new(
            CARD_MARGIN,
            CARD_MARGIN,
            WINDOW_WIDTH - CARD_MARGIN,
            WINDOW_HEIGHT - CARD_MARGIN,
        ),
        CARD_RADIUS,
        SURFACE_COLOR,
        LINE_COLOR,
    );

    // 3. Accent rule at the top of the card
    draw_round_rect(
        hdc,
        DrawBounds::new(CONTENT_LEFT, 36, CONTENT_RIGHT, 40),
        2,
        ACCENT_COLOR,
        ACCENT_COLOR,
    );

    // 4. Logo (centered)
    draw_logo(hdc, state);

    // 5. Title
    draw_label(
        hdc,
        "PELDRUN",
        DrawBounds::new(CONTENT_LEFT, 232, CONTENT_RIGHT, 302),
        state.title_font,
        TEXT_COLOR,
        DT_CENTER,
        0,
    );

    // 6. Subtitle (uppercase with letter spacing)
    draw_label(
        hdc,
        "DESKTOP ENVIRONMENT",
        DrawBounds::new(CONTENT_LEFT, 312, CONTENT_RIGHT, 336),
        state.subtitle_font,
        MUTED_COLOR,
        DT_CENTER,
        3,
    );

    // 7. Tagline
    draw_label(
        hdc,
        "Preparing your workspace",
        DrawBounds::new(CONTENT_LEFT, 352, CONTENT_RIGHT, 380),
        state.body_font,
        MUTED_COLOR,
        DT_CENTER,
        0,
    );

    // 8. First divider
    draw_rect(hdc, CONTENT_LEFT, 400, CONTENT_RIGHT, 401, LINE_COLOR);

    // 9. Progress section
    let snapshot = state.reporter.snapshot();
    let percent = snapshot.percent().min(100) as i32;
    let stage = snapshot
        .stage
        .map(|stage| stage.label())
        .unwrap_or("Preparing startup");

    draw_label(
        hdc,
        "STARTUP PROGRESS",
        DrawBounds::new(CONTENT_LEFT, 412, CONTENT_CENTER_X, 432),
        state.small_font,
        MUTED_COLOR,
        DT_LEFT,
        2,
    );

    draw_label(
        hdc,
        &format!("{}%", percent),
        DrawBounds::new(CONTENT_CENTER_X, 412, CONTENT_RIGHT, 432),
        state.subtitle_font,
        ACCENT_COLOR,
        DT_RIGHT,
        0,
    );

    // Track
    draw_round_rect(
        hdc,
        DrawBounds::new(
            CONTENT_LEFT,
            PROGRESS_BAR_TOP,
            CONTENT_RIGHT,
            PROGRESS_BAR_TOP + PROGRESS_BAR_HEIGHT,
        ),
        PROGRESS_BAR_HEIGHT / 2,
        TRACK_COLOR,
        TRACK_COLOR,
    );

    // Fill
    let content_width = CONTENT_RIGHT - CONTENT_LEFT;
    let progress_width = (content_width * percent) / 100;
    if progress_width > 0 {
        draw_round_rect(
            hdc,
            DrawBounds::new(
                CONTENT_LEFT,
                PROGRESS_BAR_TOP,
                CONTENT_LEFT + progress_width,
                PROGRESS_BAR_TOP + PROGRESS_BAR_HEIGHT,
            ),
            PROGRESS_BAR_HEIGHT / 2,
            ACCENT_COLOR,
            ACCENT_COLOR,
        );
    }

    // Stage label
    draw_label(
        hdc,
        stage,
        DrawBounds::new(CONTENT_LEFT, 474, CONTENT_RIGHT, 498),
        state.body_font,
        TEXT_COLOR,
        DT_LEFT,
        0,
    );

    // 10. Second divider
    draw_rect(hdc, CONTENT_LEFT, 522, CONTENT_RIGHT, 523, LINE_COLOR);

    // 11. Footer
    let version = env!("CARGO_PKG_VERSION");
    let footer_left = format!("PELDRUN  /  v{}", version);

    draw_label(
        hdc,
        &footer_left,
        DrawBounds::new(CONTENT_LEFT, 534, CONTENT_CENTER_X, 558),
        state.small_font,
        MUTED_COLOR,
        DT_LEFT,
        2,
    );

    draw_label(
        hdc,
        "PLEASE KEEP THIS WINDOW OPEN",
        DrawBounds::new(CONTENT_CENTER_X, 534, CONTENT_RIGHT, 558),
        state.small_font,
        MUTED_COLOR,
        DT_RIGHT,
        2,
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
    use windows_sys::Win32::Graphics::Gdi::{InvalidateRect, UpdateWindow};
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

    let title_font = create_font(-56, 700);
    let subtitle_font = create_font(-14, 600);
    let body_font = create_font(-19, 400);
    let small_font = create_font(-12, 500);
    let logo = load_logo();

    let state = Box::new(SplashState {
        reporter,
        title_font,
        subtitle_font,
        body_font,
        small_font,
        logo,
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

    // `drop(state)` runs SplashState::drop which frees the HICON and the HFONTs.
    drop(state);
    let _ = UnregisterClassW(class_name.as_ptr(), instance);
}
