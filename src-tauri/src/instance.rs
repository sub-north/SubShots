use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::sync::OnceLock;
use std::time::Duration;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, FindWindowExW, FindWindowW,
    FlashWindow, GetWindowThreadProcessId, IsIconic, MessageBoxW, PostMessageW, RegisterClassW,
    SetForegroundWindow, ShowWindowAsync, HWND_MESSAGE, MB_ICONINFORMATION, MB_OK, SW_RESTORE,
    SW_SHOW, WM_APP, WNDCLASSW,
};

const ACTIVATION_CLASS: PCWSTR = w!("dev.clipflow.app.Activation");
const SHOW_STUDIO: u32 = WM_APP + 1;
static APP: OnceLock<tauri::AppHandle> = OnceLock::new();

/// A message-only HWND has no renderer, taskbar entry, or polling thread.
/// It remains discoverable after the entire Studio window is destroyed.
pub fn listen(app: &tauri::AppHandle) -> windows::core::Result<()> {
    let _ = APP.set(app.clone());
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            hInstance: instance.into(),
            lpszClassName: ACTIVATION_CLASS,
            lpfnWndProc: Some(on_message),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(windows::core::Error::from_win32());
        }
        CreateWindowExW(
            Default::default(),
            ACTIVATION_CLASS,
            None,
            Default::default(),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            class.hInstance,
            None,
        )?;
    }
    Ok(())
}

unsafe extern "system" fn on_message(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == SHOW_STUDIO {
        if let Some(app) = APP.get() {
            crate::studio::request_show(app);
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, w, l)
}

/// Keep the session-local mutex alive for the lifetime of the Tauri app.
pub fn open(window_title: &str) -> windows::core::Result<Option<OwnedHandle>> {
    let (guard, duplicate) = unsafe {
        let handle = CreateMutexW(None, false, w!("Local\\dev.clipflow.app"))?;
        let duplicate = GetLastError() == ERROR_ALREADY_EXISTS;
        // SAFETY: CreateMutexW returned an owned handle that must be closed once.
        (OwnedHandle::from_raw_handle(handle.0), duplicate)
    };

    let title = HSTRING::from(window_title);
    if show_existing(&title) {
        // Covers older ClipFlow builds that create the same window but predate the mutex.
        return Ok(None);
    }
    if !duplicate {
        return Ok(Some(guard));
    }
    drop(guard);

    // The primary process may still be creating its window.
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(100));
        if show_existing(&title) {
            return Ok(None);
        }
    }

    log::info!("[clipflow] second launch skipped: ClipFlow is already running");
    unsafe {
        MessageBoxW(
            HWND::default(),
            w!("Sub Shots is already running. Open it from the system tray."),
            w!("Sub Shots"),
            MB_OK | MB_ICONINFORMATION,
        );
    }
    Ok(None)
}

fn show_existing(title: &HSTRING) -> bool {
    unsafe {
        if let Ok(window) = FindWindowExW(HWND_MESSAGE, None, ACTIVATION_CLASS, None) {
            let mut pid = 0;
            GetWindowThreadProcessId(window, Some(&mut pid));
            let _ = AllowSetForegroundWindow(pid);
            if PostMessageW(window, SHOW_STUDIO, WPARAM(0), LPARAM(0)).is_ok() {
                log::info!("[clipflow] second launch requested Studio in existing PID {pid}");
                return true;
            }
        }
        let Ok(window) = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) else {
            return false;
        };
        let show = if IsIconic(window).as_bool() {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        let _ = ShowWindowAsync(window, show);
        if !SetForegroundWindow(window).as_bool() {
            let _ = FlashWindow(window, true);
        }
    }
    log::info!("[clipflow] second launch reopened the existing ClipFlow window");
    true
}
