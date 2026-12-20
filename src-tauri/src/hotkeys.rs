//! Global shortcut registration.
//!
//! `Alt + C`       ➜ flush the rolling buffer to disk (the money shortcut)
//! `Alt + Shift+C` ➜ arm / disarm the buffer
//!
//! The handler must return in microseconds: it does nothing but kick a task on
//! the async runtime, otherwise Windows would consider the hook unresponsive
//! and silently unregister it mid-game.

use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::commands::{AppState, EVT_ERROR, EVT_HOTKEY};

const DEDUP_MS: u64 = 350;
static LAST_SAVE_MS: AtomicU64 = AtomicU64::new(0);
static LAST_TOGGLE_MS: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn should_fire(slot: &AtomicU64) -> bool {
    let now = now_ms();
    let prev = slot.load(Ordering::Relaxed);
    if now.saturating_sub(prev) < DEDUP_MS {
        return false;
    }
    slot.compare_exchange(prev, now, Ordering::SeqCst, Ordering::Relaxed)
        .is_ok()
}

fn log_event(source: &str, action: &str, accel: &str) {
    let line = format!("[{}] [{source}] {action}: {accel}\n", now_ms());
    log::info!("[clipflow] [{source}] {action}: {accel}");
    tauri::async_runtime::spawn(async move {
        let Some(appdata) = std::env::var_os("APPDATA") else {
            return;
        };
        let dir = std::path::PathBuf::from(appdata).join("SubShots");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("hotkeys.log");
        // Keep the diagnostic log bounded under 64 KB.
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.len() > 64 * 1024 {
                let _ = std::fs::remove_file(&path);
            }
        }
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = f.write_all(line.as_bytes());
        }
    });
}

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
        if !should_fire(&LAST_SAVE_MS) {
            return;
        }
        log_event("RegisterHotKey", "save", fired);
        let _ = app.emit(EVT_HOTKEY, fired.clone());
        trigger_save(app.clone());
    } else if toggle_matches {
        if !should_fire(&LAST_TOGGLE_MS) {
            return;
        }
        log_event("RegisterHotKey", "toggle", &settings.hotkey_toggle);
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

// ---------------------------------------------------------------------------
// Low-level keyboard hook fallback (`WH_KEYBOARD_LL`)
// ---------------------------------------------------------------------------
// Games using Raw Input or fullscreen borders can swallow `WM_HOTKEY` from
// `RegisterHotKey`. This hook runs alongside `RegisterHotKey`, returns in
// microseconds without swallowing any key, and deduplicates via a 350 ms
// per-action cooldown so only one clip ever saves.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KeyCombo {
    ctrl: bool,
    shift: bool,
    alt: bool,
    win: bool,
    vk: u32,
}

fn parse_combo(accelerator: &str) -> Option<KeyCombo> {
    let trimmed = accelerator.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut ctrl = false;
    let mut shift = false;
    let mut alt = false;
    let mut win = false;
    let mut key_tok: Option<String> = None;
    for part in trimmed.split('+') {
        let p = part.trim();
        match p.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "shift" => shift = true,
            "alt" | "option" => alt = true,
            "super" | "win" | "meta" | "cmd" | "command" => win = true,
            other => key_tok = Some(other.to_string()),
        }
    }
    let k = key_tok?;
    let vk = if k.len() == 1 {
        let b = k.as_bytes()[0];
        if b.is_ascii_alphabetic() {
            b.to_ascii_uppercase() as u32
        } else if b.is_ascii_digit() {
            b as u32
        } else {
            return None;
        }
    } else if k == "space" {
        0x20
    } else if let Some(rest) = k.strip_prefix('f') {
        let n: u32 = rest.parse().ok()?;
        if (1..=24).contains(&n) {
            0x70 + (n - 1)
        } else {
            return None;
        }
    } else if let Some(rest) = k.strip_prefix("digit") {
        let d: u32 = rest.parse().ok()?;
        if d <= 9 { 0x30 + d } else { return None }
    } else if let Some(rest) = k.strip_prefix("numpad") {
        let d: u32 = rest.parse().ok()?;
        if d <= 9 { 0x60 + d } else { return None }
    } else {
        return None;
    };
    if !(ctrl || shift || alt || win) {
        return None;
    }
    Some(KeyCombo { ctrl, shift, alt, win, vk })
}

#[derive(Default)]
struct HookBindings {
    save: Option<(KeyCombo, String)>,
    save2: Option<(KeyCombo, String)>,
    toggle: Option<(KeyCombo, String)>,
}

static HOOK_BINDINGS: std::sync::OnceLock<parking_lot::Mutex<HookBindings>> =
    std::sync::OnceLock::new();

fn hook_bindings() -> &'static parking_lot::Mutex<HookBindings> {
    HOOK_BINDINGS.get_or_init(|| parking_lot::Mutex::new(HookBindings::default()))
}

pub fn sync_hook_bindings(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let s = state.settings.read();
    let mut b = hook_bindings().lock();
    b.save = parse_combo(&s.hotkey_save).map(|c| (c, s.hotkey_save.clone()));
    b.save2 = parse_combo(&s.hotkey_save_2).map(|c| (c, s.hotkey_save_2.clone()));
    b.toggle = parse_combo(&s.hotkey_toggle).map(|c| (c, s.hotkey_toggle.clone()));
}

#[cfg(windows)]
mod ll_hook {
    use super::*;
    use std::sync::mpsc;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
        UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
    };

    enum HookAction {
        Save,
        Toggle,
    }

    static HOOK_TX: std::sync::OnceLock<mpsc::SyncSender<HookAction>> = std::sync::OnceLock::new();

    #[inline]
    unsafe fn down(vk: i32) -> bool {
        (GetAsyncKeyState(vk) as u16 & 0x8000) != 0
    }

    unsafe extern "system" fn ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 && (wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN) {
            let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let vk = kb.vkCode;
            if let Some(guard) = hook_bindings().try_lock() {
                let matches = |combo: KeyCombo| -> bool {
                    combo.vk == vk
                        && combo.ctrl == down(VK_CONTROL.0 as i32)
                        && combo.shift == down(VK_SHIFT.0 as i32)
                        && combo.alt == down(VK_MENU.0 as i32)
                        && combo.win == (down(VK_LWIN.0 as i32) || down(VK_RWIN.0 as i32))
                };
                if guard.save.as_ref().is_some_and(|(c, _)| matches(*c))
                    || guard.save2.as_ref().is_some_and(|(c, _)| matches(*c))
                {
                    if let Some(tx) = HOOK_TX.get() {
                        let _ = tx.try_send(HookAction::Save);
                    }
                } else if guard.toggle.as_ref().is_some_and(|(c, _)| matches(*c)) {
                    if let Some(tx) = HOOK_TX.get() {
                        let _ = tx.try_send(HookAction::Toggle);
                    }
                }
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }

    pub fn start(app: &AppHandle) {
        if HOOK_TX.get().is_some() {
            return;
        }
        sync_hook_bindings(app);
        let (tx, rx) = mpsc::sync_channel::<HookAction>(16);
        let _ = HOOK_TX.set(tx);

        // Dispatcher thread: handles dedup, logging, UI toast & save off the hook thread.
        let handle = app.clone();
        let _ = std::thread::Builder::new()
            .name("subshots-hotkey-dispatch".into())
            .spawn(move || {
                while let Ok(action) = rx.recv() {
                    let Some(state) = handle.try_state::<AppState>() else {
                        continue;
                    };
                    let settings = state.settings.read().clone();
                    match action {
                        HookAction::Save => {
                            if !should_fire(&LAST_SAVE_MS) {
                                continue;
                            }
                            log_event("WH_KEYBOARD_LL", "save", &settings.hotkey_save);
                            let _ = handle.emit(EVT_HOTKEY, settings.hotkey_save.clone());
                            trigger_save(handle.clone());
                        }
                        HookAction::Toggle => {
                            if !should_fire(&LAST_TOGGLE_MS) {
                                continue;
                            }
                            log_event("WH_KEYBOARD_LL", "toggle", &settings.hotkey_toggle);
                            let _ = handle.emit(EVT_HOTKEY, settings.hotkey_toggle.clone());
                            trigger_toggle(handle.clone());
                        }
                    }
                }
            });

        // Dedicated message-pump thread for `WH_KEYBOARD_LL`.
        let _ = std::thread::Builder::new()
            .name("subshots-ll-hook".into())
            .spawn(move || unsafe {
                let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_proc), None, 0) {
                    Ok(h) => h,
                    Err(e) => {
                        log::warn!("[clipflow] WH_KEYBOARD_LL install failed: {e}");
                        return;
                    }
                };
                log::info!("[clipflow] WH_KEYBOARD_LL fallback hook active");
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = UnhookWindowsHookEx(hook);
            });
    }
}

pub fn start_hook_listener(app: &AppHandle) {
    #[cfg(windows)]
    ll_hook::start(app);
    #[cfg(not(windows))]
    let _ = app;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ctrl_shift_8_combo() {
        let c = parse_combo("Ctrl+Shift+8").expect("should parse Ctrl+Shift+8");
        assert!(c.ctrl && c.shift && !c.alt && !c.win);
        assert_eq!(c.vk, b'8' as u32);
    }

    #[test]
    fn rejects_bare_key_combo() {
        assert!(parse_combo("8").is_none());
        assert!(parse_combo("").is_none());
    }
}
