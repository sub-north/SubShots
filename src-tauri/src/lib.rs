//! ClipFlow — zero-bloat instant replay for Windows.
//!
//! Tauri v2 application setup: tray icon, global shortcuts, the stats
//! heartbeat and the IPC surface.

mod background;
pub mod clipmeta;
pub mod commands;
pub mod foreground;
pub mod hotkeys;
#[cfg(windows)]
mod hud;
#[cfg(windows)]
mod rec_dot;
#[cfg(windows)]
mod instance;
pub mod media;
mod notifications;
pub mod power;
pub mod settings;
mod updates;
#[cfg(not(windows))]
mod studio;
#[cfg(windows)]
#[path = "studio_host.rs"]
mod studio;
#[cfg(windows)]
mod studio_commands;

use std::sync::Arc;
use std::time::Duration;

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, WindowEvent};
use tauri_plugin_global_shortcut::ShortcutState;

use commands::{AppState, EVT_STATS};

/// Throttle for persisting the HUD's dragged position — a drag emits a stream
/// of move events, and rewriting settings.json at 60 Hz would be wasteful.
#[cfg(not(windows))]
static LAST_HUD_SAVE: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("info,clipflow=debug"),
    )
    .format_timestamp_millis()
    .init();

    #[allow(unused_mut)]
    let mut context = tauri::generate_context!();
    #[cfg(windows)]
    let is_child = std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(studio::HOST_ARG));
    #[cfg(not(windows))]
    let is_child = false;
    #[cfg(windows)]
    let _instance_guard = if is_child { None } else {
        let title = &context
            .config()
            .app
            .windows
            .iter()
            .find(|window| window.label == "main")
            .expect("ClipFlow requires a main window")
            .title;
        match instance::open(title) {
            Ok(Some(guard)) => Some(guard),
            Ok(None) => return,
            Err(e) => {
                log::error!("[clipflow] could not secure single-instance startup: {e}");
                return;
            }
        }
    };
    #[cfg(windows)]
    for window in &mut context.config_mut().app.windows {
        // The permanent process must never instantiate WebView2, even at boot.
        window.create = is_child && window.label == "main";
        window.visible = false;
    }

    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_notification::init())
        // Optional "launch at Windows sign-in". Kept entirely native (Rust
        // calls only), so no extra JS surface or capability is needed.
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--autostart"]),
        ))
        // GitHub Releases auto-updater — check() / downloadAndInstall() are
        // driven from the UI; nothing runs in the background.
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(studio::Studio::default());
    if !is_child {
        builder = builder.plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    hotkeys::on_shortcut(app, shortcut, event.state());
                })
                .build(),
        )
        .manage(AppState::new())
        .manage(updates::Updates::default());
    }
    #[cfg(windows)]
    if is_child {
        match studio::client_startup() {
            Ok(client) => { builder = builder.manage(client); }
            Err(e) => { log::error!("Studio launch failed: {e}"); return; }
        }
    }
    builder.setup(move |app| {
            let handle = app.handle().clone();
            #[cfg(windows)]
            if is_child {
                studio::connect_client(&handle)?;
                return Ok(());
            }

            build_tray(&handle)?;
            #[cfg(windows)]
            instance::listen(&handle)?;
            #[cfg(windows)]
            {
                studio::listen(&handle);
                if !std::env::args().any(|a| a == "--autostart") {
                    studio::request_show(&handle);
                }
            }
            background::start(handle.clone());

            let (save_key, save_key_2, toggle_key, autostart, cfg) = {
                let state = handle.state::<AppState>();
                let s = state.settings.read();
                (
                    s.hotkey_save.clone(),
                    s.hotkey_save_2.clone(),
                    s.hotkey_toggle.clone(),
                    s.autostart_buffer,
                    // If auto-switch is on and the game already in the foreground
                    // maps to a profile, arm the buffer with that profile's
                    // capture values from frame zero.
                    s.active_profile()
                        .map(|p| s.to_profile_config(p))
                        .unwrap_or_else(|| s.to_recorder_config()),
                )
            };

            // Keep the Windows Run key in sync with the saved preference.
            {
                use tauri_plugin_autostart::ManagerExt;
                let want = handle.state::<AppState>().settings.read().launch_at_startup;
                let autostart = handle.autolaunch();
                let is_on = autostart.is_enabled().unwrap_or(false);
                if want && !is_on {
                    let _ = autostart.enable();
                } else if !want && is_on {
                    let _ = autostart.disable();
                }
            }

            if let Err(e) = hotkeys::register_all(&handle, &save_key, &save_key_2, &toggle_key) {
                log::warn!("[clipflow] PID {} hotkey registration: {e}", std::process::id());
                let h = handle.clone();
                let msg = e.clone();
                tauri::async_runtime::spawn(async move {
                    // Give the webview a beat to attach its listeners.
                    tokio::time::sleep(Duration::from_millis(900)).await;
                    let _ = h.emit(commands::EVT_ERROR, msg);
                });
            }

            // Pinned window: honour the saved always-on-top preference.
            if let Some(w) = handle.get_webview_window("main") {
                let on_top = handle
                    .state::<AppState>()
                    .settings
                    .read()
                    .always_on_top;
                if on_top {
                    let _ = w.set_always_on_top(true);
                }
            }

            // Privacy mode starts gated when the deck or desktop is focused
            // (positively known), so the ring never accumulates desktop footage
            // before the UI's first 2 s foreground poll has a chance to run.
            if handle.state::<AppState>().settings.read().privacy_pause_when_unfocused {
                handle
                    .state::<AppState>()
                    .engine
                    .set_privacy_gate(commands::privacy_should_gate());
            }

            // Arm the buffer immediately so the very first Alt+C already has
            // history behind it.
            if autostart {
                let h = handle.clone();
                let is_autostart = std::env::args().any(|a| a == "--autostart");
                let delay_secs = if is_autostart {
                    handle.state::<AppState>().settings.read().startup_delay_seconds
                } else {
                    0
                };
                tauri::async_runtime::spawn(async move {
                    if delay_secs > 0 {
                        log::info!("[clipflow] delayed autostart: waiting {delay_secs}s before arming");
                        tokio::time::sleep(Duration::from_secs(delay_secs as u64)).await;
                    }
                    let state = h.state::<AppState>();
                    let engine = Arc::clone(&state.engine);
                    let result =
                        tauri::async_runtime::spawn_blocking(move || engine.start(cfg)).await;
                    match result {
                        Ok(Ok(stats)) => {
                            let _ = h.emit(commands::EVT_BUFFER_STATE, stats);
                        }
                        Ok(Err(e)) => {
                            let _ = h.emit(commands::EVT_ERROR, e.to_string());
                        }
                        Err(e) => {
                            let _ = h.emit(
                                commands::EVT_ERROR,
                                format!("autostart failed: {e}"),
                            );
                        }
                    }
                });
            }

            let hud_enabled = handle.state::<AppState>().settings.read().hud_enabled;
            if hud_enabled {
                if let Err(e) = commands::set_hud_visible(handle.clone(), true) {
                    log::error!("Could not restore recording HUD: {e}");
                }
            }
            #[cfg(windows)]
            rec_dot::sync(&handle);
            // Window teardown releases the browser. With no gauges visible the
            // stats task sleeps until an explicit request recreates a window.
            let h = handle.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    if !studio::is_open(&h) && h.get_webview_window("hud").is_none() {
                        h.state::<studio::Studio>().opened.notified().await;
                        continue;
                    }
                    let Some(state) = h.try_state::<AppState>() else {
                        break;
                    };
                    let stats = state.engine.stats();
                    // A window can close between the lookup and dispatch.
                    let _ = h.emit(EVT_STATS, stats);
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            });

            Ok(())
        })
        .on_window_event(move |window, event| {
            // Remember where the user dragged the HUD so it comes back to the
            // same spot next time the buffer arms (throttled to ~2 writes/s).
            #[cfg(not(windows))]
            if let WindowEvent::Moved(pos) = event {
                if window.label() == "hud" {
                    let now = std::time::Instant::now();
                    let due = LAST_HUD_SAVE
                        .lock()
                        .map(|last| {
                            last.map_or(true, |t| now.duration_since(t) >= Duration::from_millis(500))
                        })
                        .unwrap_or(false);
                    if due {
                        *LAST_HUD_SAVE.lock().unwrap() = Some(now);
                        if let Some(state) = window.app_handle().try_state::<AppState>() {
                            let mut s = state.settings.write();
                            s.hud_position = Some((pos.x, pos.y));
                            let _ = s.save();
                        }
                    }
                }
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                #[cfg(windows)]
                if is_child && window.label() == "main" {
                    api.prevent_close();
                    studio::system_close();
                    return;
                }
                let minimize = window
                    .app_handle()
                    .try_state::<AppState>()
                    .map(|s| s.settings.read().minimize_to_tray)
                    .unwrap_or(true);
                if window.label() == "main" {
                    api.prevent_close();
                    if minimize {
                        if let Err(e) = studio::close(window.app_handle()) {
                            log::error!("Could not close Studio: {e}");
                        }
                    } else {
                        window.app_handle().exit(0);
                    }
                }
            }
        })
        .invoke_handler(move |invoke| {
          #[cfg(windows)]
          if is_child && studio_commands::handles(invoke.message.command()) {
              return studio::forward(invoke);
          }
          local_command(tauri::generate_handler![
            studio::get_studio_draft,
            commands::start_replay_buffer,
            commands::stop_replay_buffer,
            commands::get_engine_stats,
            commands::set_buffer_seconds,
            commands::save_instant_replay,
            commands::take_pending_hotkey_trimmer,
            commands::get_save_session,
            updates::claim_studio_startup,
            updates::install_latest_update,
            updates::update_status,
            commands::authorize_clip_preview,
            commands::get_recorded_clips,
            commands::get_clip_thumbnail,
            commands::trim_clip,
            commands::split_clip,
            commands::export_clip_gif,
            commands::delete_clip,
            commands::delete_clips,
            commands::delete_all_clips,
            commands::copy_clips_to_clipboard,
            commands::set_clips_favorite,
            commands::add_clips_tag,
            commands::remove_clips_tag,
            commands::rename_clip,
            commands::extract_png_frame,
            commands::save_png_snapshot,
            commands::copy_clip_to_clipboard,
            commands::reveal_clip_in_folder,
            commands::open_output_folder,
            commands::open_clip_external,
            commands::read_clip_as_data_url,
            commands::get_settings,
            commands::update_settings,
            commands::get_monitors,
            commands::get_output_dir,
            commands::get_foreground_game,
            commands::get_profiles,
            commands::active_profile_id,
            commands::save_profile,
            commands::delete_profile,
            commands::set_profile_map,
            commands::apply_profile,
            commands::cleanup_old_clips,
            commands::set_clip_favorite,
            commands::set_clip_tags,
            commands::set_privacy_gate,
            commands::set_hud_visible,
            commands::get_power_state,
            commands::set_save_hotkey,
            commands::set_toggle_hotkey,
            commands::open_releases_page,
            commands::show_main_window,
            commands::hide_main_window,
            commands::get_system_report,
            commands::quit_app,
            commands::simulate_device_loss,
            commands::set_window_backdrop,
            commands::upload_temp_link,
        ], invoke)
        })
        .build(context)
        .expect("error while building Sub Shots")
        .run(move |app, event| {
            match event {
                #[cfg(not(windows))]
                tauri::RunEvent::WindowEvent { label, event: WindowEvent::Destroyed, .. } if label == "main" => {
                    studio::closed(app);
                    log::info!("Studio WebView destroyed; tray and recorder remain available");
                }
                tauri::RunEvent::ExitRequested { code: None, api, .. } if !is_child => api.prevent_exit(),
                tauri::RunEvent::Exit if !is_child => {
                    #[cfg(windows)]
                    studio::shutdown(app);
                    app.state::<AppState>().engine.stop();
                }
                _ => {}
            }
        });
}

/// Tray menu: everything you need mid-game without alt-tabbing.
fn build_tray(app: &tauri::AppHandle) -> tauri::Result<()> {
    let save = MenuItem::with_id(app, "save", "Save replay\tAlt+C", true, None::<&str>)?;
    let last30 = MenuItem::with_id(app, "save30", "Save last 30 s", true, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "Arm / disarm buffer", true, None::<&str>)?;
    let show = MenuItem::with_id(app, "show", "Open Sub Shots Studio", true, None::<&str>)?;
    let folder = MenuItem::with_id(app, "folder", "Open clips folder", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit Sub Shots", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;

    let capture = Submenu::with_id_and_items(
        app,
        "capture",
        "Capture",
        true,
        &[&save, &last30, &toggle],
    )?;
    let menu = Menu::with_items(app, &[&capture, &sep, &show, &folder, &sep, &quit])?;

    let mut builder = TrayIconBuilder::with_id("clipflow-tray")
        .menu(&menu)
        .tooltip("Sub Shots - buffer armed (Alt + C)")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "save" => hotkeys::trigger_save(app.clone()),
            "save30" => {
                let h = app.clone();
                tauri::async_runtime::spawn(async move {
                    let Some(state) = h.try_state::<AppState>() else {
                        return;
                    };
                    if let Err(error) = commands::save_instant_replay(
                        state, h.clone(), Some(30.0), Some("tray".into()), None,
                    ).await {
                        hotkeys::report_save_error(&h, error);
                    }
                });
            }
            "toggle" => hotkeys::trigger_toggle(app.clone()),
            "show" => studio::request_show(app),
            "folder" => {
                use tauri_plugin_opener::OpenerExt;
                if let Some(state) = app.try_state::<AppState>() {
                    let dir = state.settings.read().output_dir.clone();
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = app.opener().open_path(dir, None::<&str>);
                }
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            match event {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    ..
                }
                | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                } => {
                    studio::request_show(tray.app_handle());
                }
                _ => {}
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }
    builder.build(app)?;
    Ok(())
}

/// Re-exported so `main.rs` stays a one-liner and integration tests can drive
/// the shortcut handler directly.
pub use tauri_plugin_global_shortcut::ShortcutState as GlobalShortcutState;
const _: fn(ShortcutState) -> bool = |s| matches!(s, ShortcutState::Pressed);

fn local_command<F: Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool>(
    handler: F,
    invoke: tauri::ipc::Invoke<tauri::Wry>,
) -> bool {
    handler(invoke)
}
