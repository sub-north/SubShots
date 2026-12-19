//! The recorder and tray outlive each Studio window. A new WebView is
//! created only on an explicit request to open Studio.
use parking_lot::{Condvar, Mutex};
use tauri::{AppHandle, Manager, WebviewWindowBuilder};

pub(crate) fn is_open(app: &AppHandle) -> bool {
    app.get_webview_window("main").is_some()
}

pub(crate) fn is_focused(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .is_some_and(|w| w.is_focused().unwrap_or(false))
}

pub(crate) fn set_pinned(app: &AppHandle, pinned: bool) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.set_always_on_top(pinned);
    }
}

#[derive(Default)]
pub(crate) struct Studio {
    // Window creation pumps WebView2 messages on the event loop. Serialize
    // requests on worker threads so a double tray click creates one window.
    opening: Mutex<()>,
    closing: Mutex<bool>,
    destroyed: Condvar,
    pub opened: tokio::sync::Notify,
    draft: Mutex<Option<serde_json::Value>>,
    #[cfg(windows)]
    placement: Mutex<Option<windows::Win32::UI::WindowsAndMessaging::WINDOWPLACEMENT>>,
}

pub(crate) fn request_show(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(e) = show(&app) {
            log::error!("Could not open Sub Shots Studio: {e}");
        }
    });
}

/// Call from a worker thread. Building WebView2 inside a synchronous window
/// event handler can deadlock while the controller waits for the message loop.
pub(crate) fn show(app: &AppHandle) -> tauri::Result<()> {
    let studio = app.state::<Studio>();
    let _opening = studio.opening.lock();
    {
        let mut closing = studio.closing.lock();
        while *closing {
            studio.destroyed.wait(&mut closing);
        }
    }
    let window = match app.get_webview_window("main") {
        Some(existing) => existing,
        None => {
            let config = app
                .config()
                .app
                .windows
                .iter()
                .find(|w| w.label == "main")
                .expect("Studio requires a configured main window");
            let pinned = app
                .state::<crate::commands::AppState>()
                .settings
                .read()
                .always_on_top;
            let window = WebviewWindowBuilder::from_config(app, config)?
                .visible(false)
                .always_on_top(pinned)
                .build()?;
            #[cfg(windows)]
            if let (Some(placement), Ok(hwnd)) = (*studio.placement.lock(), window.hwnd()) {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPlacement(
                        windows::Win32::Foundation::HWND(hwnd.0.cast()),
                        &placement,
                    );
                }
            }
            studio.opened.notify_one();
            log::info!("Studio WebView recreated");
            window
        }
    };
    window.unminimize()?;
    window.show()?;
    window.set_focus()
}

pub(crate) fn close(app: &AppHandle) -> tauri::Result<()> {
    let Some(window) = app.get_webview_window("main") else {
        return Ok(());
    };
    let studio = app.state::<Studio>();
    if std::mem::replace(&mut *studio.closing.lock(), true) {
        return Ok(());
    }
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        use windows::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, WINDOWPLACEMENT};
        let mut placement = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if unsafe {
            GetWindowPlacement(
                windows::Win32::Foundation::HWND(hwnd.0.cast()),
                &mut placement,
            )
        }
        .is_ok()
        {
            *studio.placement.lock() = Some(placement);
        }
    }
    if let Err(e) = window.hide() {
        closed(app);
        return Err(e);
    }
    // Snapshot only when closing. A stopped or crashed renderer must never
    // hold the background recorder hostage. Keep the draft in this process.
    let (tx, rx) = tokio::sync::oneshot::channel();
    let tx = Mutex::new(Some(tx));
    let _ = window.eval_with_callback("window.__clipflowSnapshot?.()", move |data| {
        if let Some(tx) = tx.lock().take() {
            let _ = tx.send(data);
        }
    });
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Ok(Ok(json)) = tokio::time::timeout(std::time::Duration::from_millis(750), rx).await
        {
            if let Ok(draft) = serde_json::from_str::<serde_json::Value>(&json) {
                if draft.get("studio").is_some() {
                    *handle.state::<Studio>().draft.lock() = Some(draft);
                }
            }
        }
        if let Err(e) = window.destroy() {
            closed(&handle);
            log::error!("Could not release Studio WebView: {e}");
        }
    });
    Ok(())
}

pub(crate) fn closed(app: &AppHandle) {
    let studio = app.state::<Studio>();
    *studio.closing.lock() = false;
    studio.destroyed.notify_all();
}

#[tauri::command]
pub(crate) fn get_studio_draft(state: tauri::State<'_, Studio>) -> Option<serde_json::Value> {
    state.draft.lock().clone()
}
