//! Global shortcut registration.
//!
//! `Alt + C`       ➜ flush the rolling buffer to disk (the money shortcut)
//! `Alt + Shift+C` ➜ arm / disarm the buffer
//!
//! The handler must return in microseconds: it does nothing but kick a task on
//! the async runtime, otherwise Windows would consider the hook unresponsive
//! and silently unregister it mid-game.

use std::str::FromStr;
use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::commands::{AppState, EVT_ERROR, EVT_HOTKEY};

pub fn parse(accelerator: &str) -> Result<Shortcut, String> {
    Shortcut::from_str(accelerator)
        .map_err(|e| format!("invalid shortcut '{accelerator}': {e}"))
}

/// Parses + rejects combos that Windows would treat as dangerous (a bare key
/// with no modifier can hijack typing in every app).
pub fn validate(accelerator: &str) -> Result<Shortcut, String> {
    let sc = parse(accelerator)?;
    let lower = accelerator.to_ascii_lowercase();
    let has_modifier = [
        "alt", "ctrl", "control", "shift", "super", "win", "cmd", "meta", "option", "command",
    ]
    .iter()
    .any(|m| lower.contains(m));
    if !has_modifier {
        return Err(format!(
            "'{accelerator}' needs a modifier (Alt, Ctrl, Shift or Win) — Windows reserves bare keys for typing"
        ));
    }
    Ok(sc)
}

/// Registers all configured shortcuts. Called once from `setup`.
pub fn register_all(app: &AppHandle, save: &str, save2: &str, toggle: &str) -> Result<(), String> {
    let gs = app.global_shortcut();
    let mut failures = Vec::new();
    for (action, accelerator) in [("save", save), ("save (alt)", save2), ("arm/disarm", toggle)] {
        if accelerator.trim().is_empty() {
            continue;
        }
        let result = validate(accelerator).and_then(|shortcut| {
            if gs.is_registered(shortcut) {
                return Err(format!("{accelerator} for {action} is already assigned in Sub Shots"));
            }
            gs.register(shortcut)
                .map_err(|e| format!("could not register {accelerator} for {action}: {e}"))
        });
        match result {
            Ok(()) => log::info!(
                "[clipflow] PID {} registered {accelerator} for {action}",
                std::process::id()
            ),
            Err(error) => failures.push(error),
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n"))
    }
}

/// Registers the new combo (if non-empty and different) and then drops the old one. Order
/// matters: registering first means a failed rebind (e.g. another app owns the
/// combo) leaves the previous hotkey intact instead of disabling it.
pub fn rebind(app: &AppHandle, previous: &str, next: &str) -> Result<(), String> {
    let gs = app.global_shortcut();
    let prev_sc = if previous.trim().is_empty() { None } else { parse(previous).ok() };
    if next.trim().is_empty() {
        if let Some(prev) = prev_sc {
            if gs.is_registered(prev) {
                let _ = gs.unregister(prev);
            }
        }
        return Ok(());
    }
    let sc = validate(next)?;
    if prev_sc.as_ref() == Some(&sc) && gs.is_registered(sc) {
        return Ok(()); // nothing to do — same combo already registered
    }
    gs.register(sc)
        .map_err(|e| format!("could not register {next}: {e}"))?;
    if let Some(prev) = prev_sc {
        if gs.is_registered(prev) {
            let _ = gs.unregister(prev);
        }
    }
    Ok(())
}

/// The single handler wired into the plugin builder.
pub fn on_shortcut(app: &AppHandle, shortcut: &Shortcut, state: ShortcutState) {
    if state != ShortcutState::Pressed {
        return;
    }

    let Some(app_state) = app.try_state::<AppState>() else {
        return;
    };
    let settings = app_state.settings.read().clone();

    let save_1_matches = parse(&settings.hotkey_save)
        .map(|s| &s == shortcut)
        .unwrap_or(false);
    let save_2_matches = !settings.hotkey_save_2.trim().is_empty()
        && parse(&settings.hotkey_save_2)
            .map(|s| &s == shortcut)
            .unwrap_or(false);
    let toggle_matches = parse(&settings.hotkey_toggle)
        .map(|s| &s == shortcut)
        .unwrap_or(false);

    if save_1_matches || save_2_matches {
        let fired = if save_1_matches {
            &settings.hotkey_save
        } else {
            &settings.hotkey_save_2
        };
        log::info!("[clipflow] save hotkey pressed: {fired} (raw={shortcut:?})");
        let _ = app.emit(EVT_HOTKEY, fired.clone());
        trigger_save(app.clone());
    } else if toggle_matches {
        log::info!("[clipflow] arm/disarm hotkey pressed: {} (raw={shortcut:?})", settings.hotkey_toggle);
        let _ = app.emit(EVT_HOTKEY, settings.hotkey_toggle.clone());
        trigger_toggle(app.clone());
    } else {
        log::warn!(
            "[clipflow] unmatched hotkey pressed: {shortcut:?} (configured save='{}', save2='{}', toggle='{}')",
            settings.hotkey_save,
            settings.hotkey_save_2,
            settings.hotkey_toggle
        );
    }
}

/// Fire-and-forget flush. Never blocks the hook thread.
pub fn trigger_save(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };

        let flush_lock = Arc::clone(&state.flush_lock);
        let engine = Arc::clone(&state.engine);
        if !engine.is_running() {
            let shortcut = state.settings.read().hotkey_toggle.clone();
            report_save_error(&app, format!("Buffer is not armed. Press {shortcut} to start recording."));
            return;
        }

        let open_trimmer = state.settings.read().open_trimmer_after_save;

        // Per-game organisation (same rule as the UI save path).
        let game_folder = crate::commands::resolve_game_folder(&state, None);
        let subfolder = game_folder.clone();

        // The foreground is sampled inside the same blocking task so a hung
        // foreground window cannot stall the async runtime. The privacy check
        // runs there too: never flush desktop footage from a hotkey.
        let privacy_enabled = state.settings.read().privacy_pause_when_unfocused;
        let result = tauri::async_runtime::spawn_blocking(move || {
            let _guard = match flush_lock.try_lock() {
                Some(g) => g,
                None => {
                    return Err((
                        crate::media::recorder::RecorderError::Other(
                            "Save replay already in progress".into(),
                        ),
                        None,
                    ))
                }
            };
            let focused = crate::foreground::get_foreground_game();
            let focused_err = focused.clone();
            if privacy_enabled {
                // Pause only on a *positive* deck/desktop detection; when the
                // query fails (elevated game) we keep recording and saving.
                let gated = focused
                    .as_ref()
                    .map(|g| {
                        let e = g.exe.to_ascii_lowercase();
                        (e.starts_with("clipflow") || e.starts_with("sub-shots") || e.starts_with("subshots") || e.starts_with("sub shots")) || e.starts_with("explorer")
                    })
                    .unwrap_or(false);
                if gated {
                    return Err((
                        crate::media::recorder::RecorderError::Other(
                            "Privacy mode: nothing recorded — no game is focused. Focus a game to arm the buffer again."
                                .into(),
                        ),
                        focused_err,
                    ));
                }
            }
            engine.set_output_subfolder(subfolder);
            engine
                .flush_to_disk(None)
                .map(|w| (w, focused))
                .map_err(|e| (e, focused_err))
        })
        .await;

        match result {
            Ok(Ok((write, focused))) => {
                log::debug!("[clipflow] replay saved: {}", write.file_name);
                let safe_to_raise = focused.is_some_and(|game| {
                    let exe = game.exe.to_ascii_lowercase();
                    crate::commands::is_desktop(&exe)
                });
                crate::commands::finish_clip_save(
                    &app, &state, write, game_folder, "hotkey", open_trimmer && safe_to_raise,
                )
                .await;
            }
            Ok(Err((e, _))) => {
                report_save_error(&app, e.to_string());
            }
            Err(e) => {
                report_save_error(&app, format!("flush task failed: {e}"));
            }
        }
    });
}

pub(crate) fn report_save_error(app: &AppHandle, message: String) {
    if !crate::notifications::studio_focused(app) {
        crate::notifications::show(app, "Clip could not be saved", message.clone(), false);
    }
    let _ = app.emit(EVT_ERROR, message);
}

pub fn trigger_toggle(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };
        let engine = Arc::clone(&state.engine);
        let cfg = state.settings.read().to_recorder_config();

        let stats = tauri::async_runtime::spawn_blocking(move || {
            if engine.is_running() {
                engine.stop();
            } else if let Err(e) = engine.start(cfg) {
                return Err(e.to_string());
            }
            Ok(engine.stats())
        })
        .await;

        match stats {
            Ok(Ok(s)) => {
                let _ = app.emit(crate::commands::EVT_BUFFER_STATE, s);
            }
            Ok(Err(e)) => {
                let _ = app.emit(EVT_ERROR, e);
            }
            Err(e) => {
                let _ = app.emit(EVT_ERROR, format!("toggle failed: {e}"));
            }
        }
    });
}
