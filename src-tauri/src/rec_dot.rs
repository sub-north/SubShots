//! Tiny click-through recording indicator dot in the screen corner.
//!
//! Uses a native Win32 layered window (`UpdateLayeredWindow` with a 32-bit
//! premultiplied ARGB DIB) so it has crisp anti-aliased edges, zero WebView
//! overhead, never steals focus, lets every mouse click pass through, and is
//! excluded from screen capture (`WDA_EXCLUDEFROMCAPTURE`) so it never shows
//! up in recorded clips.

use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;

use tauri::{AppHandle, Manager};
use windows::core::{w, Error, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW,
    MonitorFromPoint, ReleaseDC, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, KillTimer, RegisterClassW,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, UpdateLayeredWindow, HWND_TOPMOST,
    SWP_NOACTIVATE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE,
    WDA_MONITOR, WM_DESTROY, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::commands::AppState;
use crate::media::EngineState;

const CLASS: PCWSTR = w!("dev.subshots.app.RecDot");
const TIMER_ID: usize = 1;
const POLL_MS: u32 = 350;
/// Logical window size in 96-DPI pixels (scaled by monitor DPI).
const LOGICAL_SIZE: i32 = 16;
const LOGICAL_MARGIN: i32 = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DotVisual {
    Hidden,
    Buffering,
    Flushing,
}

struct RecDot {
    app: AppHandle,
    window: HWND,
    last_visual: RefCell<DotVisual>,
    last_pos: RefCell<(i32, i32)>,
    last_size: RefCell<i32>,
}

thread_local! {
    static DOT: RefCell<Option<Rc<RecDot>>> = const { RefCell::new(None) };
}

fn current() -> Option<Rc<RecDot>> {
    DOT.with(|slot| slot.borrow().clone())
}

/// Ensures the recording dot window exists when enabled, destroys it when
/// disabled, and immediately updates its corner/visibility on the main thread.
pub fn sync(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let enabled = handle
            .try_state::<AppState>()
            .map(|s| s.settings.read().rec_dot_enabled)
            .unwrap_or(false);
        match (enabled, current()) {
            (true, None) => {
                if let Err(e) = create(&handle) {
                    log::warn!("Could not create recording dot: {e}");
                }
            }
            (true, Some(dot)) => unsafe {
                refresh(&dot);
            },
            (false, Some(dot)) => unsafe {
                let _ = DestroyWindow(dot.window);
            },
            (false, None) => {}
        }
    });
}

fn create(app: &AppHandle) -> windows::core::Result<()> {
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: CLASS,
            lpfnWndProc: Some(window_proc),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            let error = Error::from_win32();
            if error.code() != windows::Win32::Foundation::ERROR_CLASS_ALREADY_EXISTS.to_hresult() {
                return Err(error);
            }
        }
        let window = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            CLASS,
            w!("Sub Shots REC"),
            WS_POPUP,
            0,
            0,
            LOGICAL_SIZE,
            LOGICAL_SIZE,
            None,
            None,
            instance,
            None,
        )?;
        let result = (|| -> windows::core::Result<()> {
            // Never show up in captured clips or screenshots.
            let _ = SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE)
                .or_else(|_| SetWindowDisplayAffinity(window, WDA_MONITOR));
            let dot = Rc::new(RecDot {
                app: app.clone(),
                window,
                last_visual: RefCell::new(DotVisual::Hidden),
                last_pos: RefCell::new((i32::MIN, i32::MIN)),
                last_size: RefCell::new(0),
            });
            DOT.with(|slot| slot.replace(Some(dot.clone())));
            windows::Win32::UI::WindowsAndMessaging::SetTimer(window, TIMER_ID, POLL_MS, None);
            refresh(&dot);
            Ok(())
        })();
        if result.is_err() {
            DOT.with(|slot| slot.take());
            let _ = DestroyWindow(window);
        }
        result
    }
}

fn scaled(px: i32, dpi: u32) -> i32 {
    let d = if dpi == 0 { 96 } else { dpi };
    ((px as i64 * d as i64 + 48) / 96) as i32
}

fn compute_origin(monitor_work: RECT, size: i32, margin: i32, corner: &str) -> (i32, i32) {
    match corner {
        "top-left" => (monitor_work.left + margin, monitor_work.top + margin),
        "bottom-left" => (monitor_work.left + margin, monitor_work.bottom - size - margin),
        "bottom-right" => (
            monitor_work.right - size - margin,
            monitor_work.bottom - size - margin,
        ),
        _ => (monitor_work.right - size - margin, monitor_work.top + margin),
    }
}

unsafe fn primary_work_area() -> RECT {
    let hmon: HMONITOR = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(hmon, &mut info).as_bool() {
        info.rcMonitor
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    }
}

unsafe fn refresh(dot: &RecDot) {
    let Some(state) = dot.app.try_state::<AppState>() else {
        return;
    };
    let (enabled, corner) = {
        let s = state.settings.read();
        (s.rec_dot_enabled, s.rec_dot_corner.clone())
    };
    let stats = state.engine.stats();
    let visual = if !enabled || stats.privacy_active {
        DotVisual::Hidden
    } else {
        match stats.state {
            EngineState::Buffering => DotVisual::Buffering,
            EngineState::Flushing => DotVisual::Flushing,
            _ => DotVisual::Hidden,
        }
    };

    if visual == DotVisual::Hidden {
        if *dot.last_visual.borrow() != DotVisual::Hidden {
            let _ = ShowWindow(dot.window, SW_HIDE);
            dot.last_visual.replace(DotVisual::Hidden);
        }
        return;
    }

    let dpi = GetDpiForWindow(dot.window);
    let size = scaled(LOGICAL_SIZE, dpi).max(8);
    let margin = scaled(LOGICAL_MARGIN, dpi);
    let rect = primary_work_area();
    let pos = compute_origin(rect, size, margin, &corner);

    let needs_paint = *dot.last_visual.borrow() != visual || *dot.last_size.borrow() != size;
    let needs_move = *dot.last_pos.borrow() != pos;

    if needs_paint {
        paint_dot(dot.window, size, pos, visual);
        dot.last_visual.replace(visual);
        dot.last_size.replace(size);
        dot.last_pos.replace(pos);
    } else if needs_move {
        let _ = SetWindowPos(
            dot.window,
            HWND_TOPMOST,
            pos.0,
            pos.1,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE,
        );
        dot.last_pos.replace(pos);
    }

    let _ = ShowWindow(dot.window, SW_SHOWNOACTIVATE);
    let _ = SetWindowPos(
        dot.window,
        HWND_TOPMOST,
        pos.0,
        pos.1,
        0,
        0,
        SWP_NOSIZE | SWP_NOACTIVATE,
    );
}

unsafe fn paint_dot(hwnd: HWND, size: i32, pos: (i32, i32), visual: DotVisual) {
    let screen_dc = GetDC(None);
    let mem_dc = CreateCompatibleDC(screen_dc);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        return;
    };
    if bits.is_null() {
        let _ = DeleteObject(dib);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        return;
    }

    // Solid red for buffering, violet when saving/flushing.
    let (cr, cg, cb): (f32, f32, f32) = match visual {
        DotVisual::Flushing => (168.0, 85.0, 247.0),
        _ => (255.0, 59.0, 78.0),
    };

    let center = (size as f32) * 0.5;
    let core_r = (size as f32) * 0.24;
    let rim_r = core_r + 1.0;
    let glow_r = (size as f32) * 0.48;

    let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (size * size) as usize);
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 + 0.5) - center;
            let dy = (y as f32 + 0.5) - center;
            let d = (dx * dx + dy * dy).sqrt();

            let (r, g, b, a): (f32, f32, f32, f32) = if d <= core_r {
                (cr, cg, cb, 1.0)
            } else if d <= rim_r {
                // Crisp dark ring so the dot stays legible on bright white screens.
                let t = (d - core_r).clamp(0.0, 1.0);
                (cr * (1.0 - t), cg * (1.0 - t), cb * (1.0 - t), 0.92)
            } else if d <= glow_r {
                let t = 1.0 - ((d - rim_r) / (glow_r - rim_r)).clamp(0.0, 1.0);
                (cr, cg, cb, t * t * 0.42)
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };

            // Premultiplied BGRA.
            let pa = (a.clamp(0.0, 1.0) * 255.0).round() as u32;
            let pr = ((r * a).clamp(0.0, 255.0)).round() as u32;
            let pg = ((g * a).clamp(0.0, 255.0)).round() as u32;
            let pb = ((b * a).clamp(0.0, 255.0)).round() as u32;
            pixels[(y * size + x) as usize] = (pa << 24) | (pr << 16) | (pg << 8) | pb;
        }
    }

    let old_obj = SelectObject(mem_dc, dib);
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let dst = POINT { x: pos.0, y: pos.1 };
    let wnd_size = SIZE { cx: size, cy: size };
    let src = POINT { x: 0, y: 0 };
    let _ = UpdateLayeredWindow(
        hwnd,
        screen_dc,
        Some(&dst),
        Some(&wnd_size),
        mem_dc,
        Some(&src),
        COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
    );

    SelectObject(mem_dc, old_obj);
    let _ = DeleteObject(dib);
    let _ = DeleteDC(mem_dc);
    ReleaseDC(None, screen_dc);
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER if wparam.0 == TIMER_ID => {
            if let Some(dot) = current() {
                refresh(&dot);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_ID);
            DOT.with(|slot| slot.take());
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
