//! A user-initiated update belongs to the running process. Closing Studio
//! may discard its progress listener while the signed installer is downloading.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::UpdaterExt;

const EVENT: &str = "clipflow://update-status";

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    revision: u64,
    progress: Option<Progress>,
    // Sent once when a user-initiated check completes. Snapshots don't replay
    // this toast on a later visit to the deck.
    message: Option<String>,
    failed: bool,
}

#[derive(Clone, Serialize)]
struct Progress {
    phase: &'static str,
    downloaded: u64,
    total: u64,
}

#[derive(Default)]
pub struct Updates {
    status: Mutex<Status>,
    startup_claimed: AtomicBool,
}

#[tauri::command]
pub fn claim_studio_startup(state: State<'_, Updates>) -> bool {
    !state.startup_claimed.swap(true, Ordering::Relaxed)
}

#[tauri::command]
pub fn update_status(state: State<'_, Updates>) -> Status {
    state.status.lock().clone()
}

fn publish(app: &AppHandle, progress: Option<Progress>, message: Option<String>, failed: bool) {
    let state = app.state::<Updates>();
    let snapshot = {
        let mut status = state.status.lock();
        *status = Status {
            revision: status.revision + 1,
            progress,
            message,
            failed,
        };
        status.clone()
    };
    if let Some(message) = &snapshot.message {
        if !crate::notifications::studio_focused(app) {
            crate::notifications::show(app, "Sub Shots update", message.clone(), false);
        }
    }
    let _ = app.emit(EVENT, snapshot);
}

#[tauri::command]
pub async fn install_latest_update(app: AppHandle) {
    {
        let state = app.state::<Updates>();
        let mut status = state.status.lock();
        if status.progress.is_some() {
            return;
        }
        status.revision += 1;
        status.progress = Some(Progress {
            phase: "PENDING",
            downloaded: 0,
            total: 0,
        });
        status.message = None;
        status.failed = false;
        let _ = app.emit(EVENT, status.clone());
    }
    match install(&app).await {
        Ok(false) => publish(
            &app,
            None,
            Some(format!(
                "Sub Shots v{} is up to date.",
                app.package_info().version
            )),
            false,
        ),
        // Windows exits from the updater plugin when its installer takes over.
        Ok(true) => app.restart(),
        Err(e) => publish(&app, None, Some(e.to_string()), true),
    }
}

async fn install(app: &AppHandle) -> tauri_plugin_updater::Result<bool> {
    let Some(update) = app.updater()?.check().await? else {
        return Ok(false);
    };
    let mut downloaded = 0;
    let mut last_emit = None;
    update
        .download_and_install(
            |bytes, total| {
                downloaded += bytes as u64;
                let now = Instant::now();
                if last_emit.map_or(true, |at| {
                    now.duration_since(at) >= Duration::from_millis(250)
                }) {
                    last_emit = Some(now);
                    publish(
                        app,
                        Some(Progress {
                            phase: "DOWNLOADING",
                            downloaded,
                            total: total.unwrap_or(0),
                        }),
                        None,
                        false,
                    );
                }
            },
            || {
                publish(
                    app,
                    Some(Progress {
                        phase: "INSTALLING",
                        downloaded: 0,
                        total: 0,
                    }),
                    None,
                    false,
                )
            },
        )
        .await?;
    Ok(true)
}
