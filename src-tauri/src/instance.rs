use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::time::Duration;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, FlashWindow, IsIconic, MessageBoxW, SetForegroundWindow, ShowWindowAsync,
    MB_ICONINFORMATION, MB_OK, SW_RESTORE, SW_SHOW,
};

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
            w!("ClipFlow is already running. Open it from the system tray."),
            w!("ClipFlow"),
            MB_OK | MB_ICONINFORMATION,
        );
    }
    Ok(None)
}

fn show_existing(title: &HSTRING) -> bool {
    unsafe {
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
