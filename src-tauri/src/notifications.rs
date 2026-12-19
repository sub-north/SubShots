//! One-shot clip confirmations for the Windows notification area. The shell
//! owns the visuals and applies the user's notification policies.

use tauri::AppHandle;

pub fn studio_focused(app: &AppHandle) -> bool {
    crate::studio::is_focused(app)
}

/// Keep a quiet confirmation on the already-running tray icon even when a
/// fullscreen game or Windows presentation settings suppress the popup.
pub fn remember_saved_clip(app: &AppHandle, file_name: &str) {
    if let Some(tray) = app.tray_by_id("clipflow-tray") {
        let tooltip = format!("Sub Shots\nLast saved: {file_name}");
        match tray.set_tooltip(Some(tooltip)) {
            Ok(()) => log::debug!("updated native tray confirmation: {file_name}"),
            Err(e) => log::warn!("could not update the tray confirmation: {e}"),
        }
    }
}

pub fn show(app: &AppHandle, title: impl Into<String>, body: String, sound: bool) {
    let title = title.into();
    #[cfg(windows)]
    {
        let _ = app;
        windows_shell::enqueue(title, body, sound);
    }
    #[cfg(not(windows))]
    {
        use tauri_plugin_notification::NotificationExt;
        let _ = sound;
        if let Err(e) = app.notification().builder().title(title).body(body).show() {
            log::warn!("could not show notification: {e}");
        }
    }
}

#[cfg(windows)]
mod windows_shell {
    use parking_lot::Mutex;
    use windows::core::{w, HSTRING};
    use windows::Win32::Foundation::ERROR_CANCELLED;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        IUserNotification, SHQueryUserNotificationState, UserNotification, NIIF_INFO, NIIF_NOSOUND,
        NIIF_RESPECT_QUIET_TIME, QUNS_ACCEPTS_NOTIFICATIONS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{LoadIconW, IDI_APPLICATION};

    struct Notice {
        title: String,
        body: String,
        sound: bool,
    }

    // Showing a balloon can block until the shell dismisses it. Run one STA
    // only while notices are outstanding and coalesce bursts to the latest.
    struct Queue {
        active: bool,
        latest: Option<Notice>,
    }

    static QUEUE: Mutex<Queue> = Mutex::new(Queue {
        active: false,
        latest: None,
    });

    pub(super) fn enqueue(title: String, body: String, sound: bool) {
        let mut q = QUEUE.lock();
        q.latest = Some(Notice { title, body, sound });
        if q.active {
            return;
        }
        q.active = true;
        if let Err(e) = std::thread::Builder::new()
            .name("clip-notification".into())
            .spawn(run)
        {
            q.active = false;
            q.latest = None;
            log::warn!("could not start clip notification: {e}");
        }
    }

    fn run() {
        // The COM object and shared icon are only used on this dedicated STA.
        unsafe {
            if let Err(e) = CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() {
                let mut q = QUEUE.lock();
                q.active = false;
                q.latest = None;
                log::warn!("could not initialize clip notification: {e}");
                return;
            }
            loop {
                let notice = {
                    let mut q = QUEUE.lock();
                    match q.latest.take() {
                        Some(n) => n,
                        None => {
                            q.active = false;
                            break;
                        }
                    }
                };
                if let Err(e) = display(&notice) {
                    log::warn!("native clip notification failed: {e}");
                }
            }
            CoUninitialize();
        }
    }

    unsafe fn display(n: &Notice) -> windows::core::Result<()> {
        let policy = SHQueryUserNotificationState()?;
        if policy != QUNS_ACCEPTS_NOTIFICATIONS {
            log::debug!("native popup suppressed by Windows notification state {}: {}", policy.0, n.title);
            return Ok(());
        }
        let notice: IUserNotification =
            CoCreateInstance(&UserNotification, None, CLSCTX_INPROC_SERVER)?;
        // Tauri embeds the program icon under IDI_APPLICATION. LoadIconW
        // returns a shared handle owned by the module.
        let icon = LoadIconW(GetModuleHandleW(None)?, IDI_APPLICATION)
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))?;
        notice.SetIconInfo(icon, w!("Sub Shots"))?;
        let mut flags = NIIF_INFO | NIIF_RESPECT_QUIET_TIME;
        if !n.sound {
            flags |= NIIF_NOSOUND;
        }
        notice.SetBalloonInfo(&HSTRING::from(&n.title), &HSTRING::from(&n.body), flags.0)?;
        notice.SetBalloonRetry(4_000, 0, 0)?;
        log::debug!(
            "submitting native clip notification: {} ({})",
            n.title,
            n.body
        );
        match notice.Show(None, 0) {
            // The shell also returns ERROR_CANCELLED when a displayed balloon
            // times out without a click. Delivery failures remain diagnostic.
            Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => {
                log::debug!("native notification dismissed or suppressed: {}", n.title);
                Ok(())
            }
            result => result,
        }
    }
}
