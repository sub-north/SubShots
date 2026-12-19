//! The optional recording HUD is a small native, non-activating window. Its
//! controls call the same recorder commands as Studio and never create a browser.
use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::rc::Rc;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};
use windows::core::{w, Error, PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, DRAWITEMSTRUCT, ICC_WIN95_CLASSES, INITCOMMONCONTROLSEX, NMHDR,
    NMTTDISPINFOW, ODS_SELECTED, TOOLTIPS_CLASSW, TTF_IDISHWND, TTF_SUBCLASS, TTM_ADDTOOLW,
    TTN_GETDISPINFOW, TTS_ALWAYSTIP, TTTOOLINFOW,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::commands::AppState;
use crate::media::EngineState;

const CLASS: PCWSTR = w!("dev.clipflow.app.RecordingHUD");
const TOGGLE: i32 = 1;
const SAVE: i32 = 2;
const WIDTH: i32 = 500;
const HEIGHT: i32 = 48;
const BUTTON_WIDTH: i32 = 66;
const TOGGLE_X: i32 = WIDTH - (2 * BUTTON_WIDTH + 20);
const SAVE_X: i32 = WIDTH - (BUTTON_WIDTH + 12);

#[derive(Default, PartialEq)]
struct Display {
    status: String,
    armed: bool,
    can_save: bool,
}

struct Overlay {
    app: AppHandle,
    window: HWND,
    display: RefCell<Display>,
    busy: Cell<bool>,
    feedback: RefCell<Option<(String, Instant)>>,
}

thread_local! {
    static OVERLAY: RefCell<Option<Rc<Overlay>>> = const { RefCell::new(None) };
}

fn current() -> Option<Rc<Overlay>> {
    OVERLAY.with(|slot| slot.borrow().clone())
}

pub fn set_visible(app: &AppHandle, visible: bool) -> Result<(), String> {
    let handle = app.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let result = match (visible, current()) {
            (true, None) => create(&handle),
            (false, Some(hud)) => unsafe { DestroyWindow(hud.window) },
            _ => Ok(()),
        };
        let _ = tx.send(result.map_err(|e| e.to_string()));
    })
    .map_err(|e| e.to_string())?;
    rx.recv().map_err(|e| e.to_string())?
}

fn create(app: &AppHandle) -> windows::core::Result<()> {
    // Window coordinates are physical, including negative coordinates on
    // monitors to the left of the primary display.
    let saved = app.state::<AppState>().settings.read().hud_position;
    let mut origin = saved.unwrap_or_else(|| {
        crate::studio::bounds(app)
            .map(|(x, y, width, height)| (x + width - WIDTH - 18, y + height - HEIGHT - 18))
            .unwrap_or((18, 18))
    });
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: CLASS,
            lpfnWndProc: Some(window_proc),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            let error = Error::from_win32();
            if error.code() != windows::Win32::Foundation::ERROR_CLASS_ALREADY_EXISTS.to_hresult() {
                return Err(error);
            }
        }
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            CLASS,
            w!("Sub Shots HUD"),
            WS_POPUP | WS_CLIPCHILDREN,
            origin.0,
            origin.1,
            WIDTH,
            HEIGHT,
            None,
            None,
            instance,
            None,
        )?;
        // If any step fails, release the provisional HWND, controls and timer.
        let result = (|| -> windows::core::Result<()> {
            SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE)
                .or_else(|_| SetWindowDisplayAffinity(window, WDA_MONITOR))?;
            for (id, caption) in [(TOGGLE, w!("ARM")), (SAVE, w!("SAVE"))] {
                CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    w!("BUTTON"),
                    caption,
                    WS_VISIBLE | WS_CHILD | WINDOW_STYLE(BS_OWNERDRAW as u32),
                    0,
                    0,
                    0,
                    0,
                    window,
                    HMENU(id as usize as *mut _),
                    instance,
                    None,
                )?;
            }
            add_button_tooltips(window, instance);
            let hud = Rc::new(Overlay {
                app: app.clone(),
                window,
                display: Default::default(),
                busy: Cell::new(false),
                feedback: Default::default(),
            });
            OVERLAY.with(|slot| slot.replace(Some(hud.clone())));
            let dpi = GetDpiForWindow(window);
            let monitor = MonitorFromPoint(
                POINT {
                    x: origin.0,
                    y: origin.1,
                },
                MONITOR_DEFAULTTONEAREST,
            );
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                let work = info.rcWork;
                origin.0 = origin
                    .0
                    .clamp(work.left, work.left.max(work.right - scaled(WIDTH, dpi)));
                origin.1 = origin
                    .1
                    .clamp(work.top, work.top.max(work.bottom - scaled(HEIGHT, dpi)));
            }
            layout(window, dpi, origin.0, origin.1)?;
            refresh(&hud);
            if SetTimer(window, 1, 1000, None) == 0 {
                return Err(Error::from_win32());
            }
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
            Ok(())
        })();
        if result.is_err() {
            let _ = DestroyWindow(window);
        }
        result
    }
}

unsafe fn add_button_tooltips(parent: HWND, instance: HINSTANCE) {
    let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
        dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_WIN95_CLASSES,
    });
    let Ok(tips) = CreateWindowExW(
        WS_EX_NOACTIVATE | WS_EX_TOPMOST,
        TOOLTIPS_CLASSW,
        None,
        WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP),
        0,
        0,
        0,
        0,
        parent,
        None,
        instance,
        None,
    ) else {
        return;
    };
    if SetWindowDisplayAffinity(tips, WDA_EXCLUDEFROMCAPTURE)
        .or_else(|_| SetWindowDisplayAffinity(tips, WDA_MONITOR))
        .is_err()
    {
        let _ = DestroyWindow(tips);
        return;
    }
    for id in [TOGGLE, SAVE] {
        if let Ok(button) = GetDlgItem(parent, id) {
            let tool = TTTOOLINFOW {
                cbSize: size_of::<TTTOOLINFOW>() as u32,
                hwnd: parent,
                uFlags: TTF_IDISHWND | TTF_SUBCLASS,
                uId: button.0 as usize,
                // LPSTR_TEXTCALLBACKW requests the current binding on hover.
                lpszText: PWSTR(usize::MAX as *mut u16),
                ..Default::default()
            };
            SendMessageW(
                tips,
                TTM_ADDTOOLW,
                WPARAM(0),
                LPARAM(&tool as *const _ as isize),
            );
        }
    }
}

fn scaled(value: i32, dpi: u32) -> i32 {
    (value * dpi.max(96) as i32 + 48) / 96
}

unsafe fn layout(hwnd: HWND, dpi: u32, x: i32, y: i32) -> windows::core::Result<()> {
    let p = |v| scaled(v, dpi);
    SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        x,
        y,
        p(WIDTH),
        p(HEIGHT),
        SWP_NOACTIVATE,
    )?;
    for (id, left) in [(TOGGLE, TOGGLE_X), (SAVE, SAVE_X)] {
        SetWindowPos(
            GetDlgItem(hwnd, id)?,
            None,
            p(left),
            p(9),
            p(BUTTON_WIDTH),
            p(30),
            SWP_NOACTIVATE | SWP_NOZORDER,
        )?;
    }
    let region = CreateRoundRectRgn(0, 0, p(WIDTH + 1), p(HEIGHT + 1), p(22), p(22));
    if !region.is_invalid() && SetWindowRgn(hwnd, region, true) == 0 {
        // On success Windows takes ownership.
        let _ = DeleteObject(region);
    }
    Ok(())
}

unsafe fn refresh(hud: &Overlay) {
    let stats = hud.app.state::<AppState>().engine.stats();
    let armed = matches!(stats.state, EngineState::Buffering | EngineState::Flushing);
    let status = if let Some((message, _)) = hud
        .feedback
        .borrow()
        .as_ref()
        .filter(|(_, until)| *until > Instant::now())
    {
        message.to_owned()
    } else if armed {
        format!(
            "● REC   {}s/{}s · {}p{:.0} · {:.0}Mb/s{}",
            stats.buffered_seconds.floor() as u32,
            stats.buffer_seconds,
            stats.height,
            stats.capture_fps,
            stats.bitrate_kbps as f32 / 1000.,
            if stats.privacy_active { " · PRIV" } else { "" }
        )
    } else {
        format!("● STANDBY   {}s buffer", stats.buffer_seconds)
    };
    let next = Display {
        status,
        armed,
        can_save: armed && !stats.privacy_active && !hud.busy.get(),
    };
    if *hud.display.borrow() == next {
        return;
    }
    let toggle = GetDlgItem(hud.window, TOGGLE);
    let save = GetDlgItem(hud.window, SAVE);
    if let Ok(button) = toggle {
        let _ = SetWindowTextW(button, if armed { w!("■ STOP") } else { w!("▶ ARM") });
        let _ = EnableWindow(button, !hud.busy.get());
    }
    if let Ok(button) = save {
        let _ = EnableWindow(button, next.can_save);
    }
    hud.display.replace(next);
    let _ = InvalidateRect(hud.window, None, false);
    for id in [TOGGLE, SAVE] {
        if let Ok(button) = GetDlgItem(hud.window, id) {
            let _ = InvalidateRect(button, None, false);
        }
    }
}

fn activate(hud: &Overlay, id: i32) {
    if hud.busy.get() || (id == SAVE && !hud.display.borrow().can_save) {
        return;
    }
    let armed = hud.display.borrow().armed;
    hud.busy.set(true);
    hud.feedback.replace(Some((
        "Working…".into(),
        Instant::now() + Duration::from_secs(60),
    )));
    unsafe {
        refresh(hud);
    }
    let app = hud.app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let result = if id == SAVE {
            crate::commands::save_instant_replay(state, app.clone(), None, Some("hud".into()), None)
                .await
                .map(|_| "✓ SAVED")
        } else if armed {
            crate::commands::stop_replay_buffer(state, app.clone())
                .await
                .map(|_| "STANDBY")
        } else {
            let (seconds, fps) = {
                let settings = state.settings.read();
                (settings.buffer_seconds, settings.target_fps)
            };
            crate::commands::start_replay_buffer(state, app.clone(), seconds, fps)
                .await
                .map(|_| "● REC")
        };
        let _ = app.run_on_main_thread(move || {
            if let Some(hud) = current() {
                hud.busy.set(false);
                let status = result
                    .map(str::to_owned)
                    .unwrap_or_else(|e| format!("Failed: {e}"));
                hud.feedback
                    .replace(Some((status, Instant::now() + Duration::from_secs(3))));
                unsafe {
                    refresh(&hud);
                }
            }
        });
    });
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(hud) = current() else {
        return DefWindowProcW(hwnd, msg, w, l);
    };
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => {
            let mut point = POINT {
                x: l.0 as i16 as i32,
                y: (l.0 >> 16) as i16 as i32,
            };
            let _ = ScreenToClient(hwnd, &mut point);
            let hit = if point.x < scaled(TOGGLE_X, GetDpiForWindow(hwnd)) {
                HTCAPTION
            } else {
                HTCLIENT
            };
            LRESULT(hit as isize)
        }
        WM_EXITSIZEMOVE => {
            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_ok() {
                let state = hud.app.state::<AppState>();
                let mut settings = state.settings.write();
                settings.hud_position = Some((rect.left, rect.top));
                if let Err(e) = settings.save() {
                    log::warn!("Could not save HUD position: {e}");
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED if l.0 != 0 => {
            let bounds = &*(l.0 as *const RECT);
            let _ = layout(hwnd, w.0 as u16 as u32, bounds.left, bounds.top);
            LRESULT(0)
        }
        WM_TIMER => {
            refresh(&hud);
            LRESULT(0)
        }
        WM_COMMAND if (w.0 >> 16) as u32 == BN_CLICKED => {
            let id = w.0 as u16 as i32;
            if id == SAVE || id == TOGGLE {
                activate(&hud, id);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);
            draw_panel(
                dc,
                rect,
                COLORREF(0x180e0c),
                COLORREF(0x62485d),
                GetDpiForWindow(hwnd),
                22,
            );
            rect.left = scaled(16, GetDpiForWindow(hwnd));
            rect.right = scaled(TOGGLE_X - 5, GetDpiForWindow(hwnd));
            let display = hud.display.borrow();
            draw_text(
                dc,
                rect,
                &display.status,
                COLORREF(0xeee2e5),
                false,
                GetDpiForWindow(hwnd),
            );
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        }
        WM_NOTIFY if l.0 != 0 && (*(l.0 as *const NMHDR)).code == TTN_GETDISPINFOW => {
            let info = &mut *(l.0 as *mut NMTTDISPINFOW);
            let state = hud.app.state::<AppState>();
            let settings = state.settings.read();
            let tooltip =
                if GetDlgItem(hwnd, TOGGLE).ok().map(|b| b.0 as usize) == Some(info.hdr.idFrom) {
                    format!("Arm / disarm the buffer ({})", settings.hotkey_toggle)
                } else {
                    format!("Save the last moments ({})", settings.hotkey_save)
                };
            for (out, unit) in info.szText[..79]
                .iter_mut()
                .zip(tooltip.encode_utf16().chain([0]))
            {
                *out = unit;
            }
            info.szText[79] = 0;
            info.lpszText = PWSTR(info.szText.as_mut_ptr());
            LRESULT(0)
        }
        WM_DRAWITEM if l.0 != 0 => {
            let item = &*(l.0 as *const DRAWITEMSTRUCT);
            let display = hud.display.borrow();
            let (label, accent) = if item.CtlID == SAVE as u32 {
                ("SAVE", if display.can_save { 0xe4dac4 } else { 0x776951 })
            } else if display.armed {
                ("■ STOP", 0xc4b0ff)
            } else {
                ("▶ ARM", 0xa4e1ca)
            };
            let fill = if item.itemState.0 & ODS_SELECTED.0 != 0 {
                0x504038
            } else {
                0x302522
            };
            let dpi = GetDpiForWindow(hwnd);
            draw_panel(
                item.hDC,
                item.rcItem,
                COLORREF(fill),
                COLORREF(accent),
                dpi,
                11,
            );
            draw_text(item.hDC, item.rcItem, label, COLORREF(accent), true, dpi);
            LRESULT(1)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, 1);
            OVERLAY.with(|slot| slot.replace(None));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

unsafe fn draw_panel(dc: HDC, rect: RECT, fill: COLORREF, border: COLORREF, dpi: u32, radius: i32) {
    let previous_brush = SelectObject(dc, GetStockObject(DC_BRUSH));
    let previous_pen = SelectObject(dc, GetStockObject(DC_PEN));
    SetDCBrushColor(dc, fill);
    SetDCPenColor(dc, border);
    let _ = RoundRect(
        dc,
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        scaled(radius, dpi),
        scaled(radius, dpi),
    );
    SelectObject(dc, previous_pen);
    SelectObject(dc, previous_brush);
}

unsafe fn draw_text(dc: HDC, mut rect: RECT, label: &str, color: COLORREF, center: bool, dpi: u32) {
    let font = CreateFontW(
        -scaled(13, dpi),
        0,
        0,
        0,
        600,
        0,
        0,
        0,
        1,
        0,
        0,
        5,
        0,
        w!("Consolas"),
    );
    let old = SelectObject(dc, font);
    SetTextColor(dc, color);
    SetBkMode(dc, TRANSPARENT);
    let mut text: Vec<u16> = label.encode_utf16().collect();
    let align = if center { DT_CENTER } else { DT_LEFT };
    DrawTextW(
        dc,
        &mut text,
        &mut rect,
        align | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    SelectObject(dc, old);
    let _ = DeleteObject(font);
}
