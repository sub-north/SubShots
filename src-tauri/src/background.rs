//! Policies that must keep working when the studio has been closed to the tray.
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};

use crate::{commands, foreground, power};
use commands::AppState;

#[derive(Default)]
struct StableValue {
    desired: Option<(bool, Instant)>,
}

impl StableValue {
    fn settled(&mut self, value: bool, now: Instant, window: Duration) -> bool {
        match self.desired {
            Some((old, since)) if old == value => now.duration_since(since) >= window,
            _ => {
                self.desired = Some((value, now));
                false
            }
        }
    }
}

#[derive(Default)]
struct FocusHistory {
    current: Option<(String, Instant)>,
    last_save: Option<Instant>,
}

impl FocusHistory {
    fn observe(&mut self, exe: Option<&str>, now: Instant) -> Option<String> {
        if self.current.as_ref().map(|(name, _)| name.as_str()) == exe {
            return None;
        }
        let previous = self.current.take();
        self.current = exe.map(|name| (name.to_owned(), now));
        let (name, since) = previous?;
        if commands::is_desktop(&name)
            || now.duration_since(since) <= Duration::from_secs(10)
            || self
                .last_save
                .is_some_and(|last| now.duration_since(last) < Duration::from_secs(60))
        {
            return None;
        }
        self.last_save = Some(now);
        Some(name)
    }
}

pub fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut focus = FocusHistory::default();
        let mut privacy = StableValue::default();
        let mut eco = StableValue::default();
        let mut eco_active = None;
        let mut last_switch = None;
        let mut last_exe = None;
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let state = app.state::<AppState>();
            let (autosave, private, profiles, adaptive) = {
                let s = state.settings.read();
                (
                    s.autosave_on_game_exit,
                    s.privacy_pause_when_unfocused,
                    s.auto_switch_profiles,
                    s.adaptive_eco,
                )
            };
            let now = Instant::now();
            let exe = (autosave || private || profiles)
                .then(foreground::foreground_exe)
                .flatten();
            if autosave {
                if let Some(game) = focus.observe(exe.as_deref(), now) {
                    if state.engine.is_running() {
                        // Start the save on the first focus change. Slow export or
                        // thumbnail generation must not delay the privacy deadline.
                        let handle = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let result = commands::save_instant_replay(
                                handle.state(),
                                handle.clone(),
                                Some(30.0),
                                Some("autosave".into()),
                                Some(game),
                            )
                            .await;
                            if let Err(e) = result {
                                log::warn!("Game-exit save failed: {e}");
                            }
                        });
                    }
                }
            } else {
                focus = FocusHistory::default();
            }
            if private {
                let gate = exe.as_deref().is_some_and(commands::is_desktop);
                if privacy.settled(gate, now, Duration::from_secs(5))
                    && state.engine.privacy_gate() != gate
                {
                    // The preference may have changed while a save was in flight.
                    if state.settings.read().privacy_pause_when_unfocused {
                        state.engine.set_privacy_gate(gate);
                    }
                }
            } else {
                privacy = StableValue::default();
            }
            if profiles {
                if let Some(name) = exe.as_deref() {
                    let cooldown_over = last_switch.map_or(true, |last| {
                        now.duration_since(last) >= Duration::from_secs(4)
                    });
                    if cooldown_over && last_exe.as_deref() != Some(name) {
                        let target = {
                            let s = state.settings.read();
                            let current = state.active_profile.lock();
                            s.profile_for_exe(name)
                                .or_else(|| {
                                    current.as_ref().and_then(|_| s.profile_by_id("default"))
                                })
                                .filter(|p| Some(&p.id) != current.as_ref())
                                .cloned()
                        };
                        if let Some(profile) = target {
                            if let Ok(settings) =
                                commands::apply_profile(state.clone(), profile.id.clone())
                            {
                                last_switch = Some(now);
                                let _ =
                                    app.emit("clipflow://auto-profile", (&profile.id, &settings));
                                crate::notifications::show(
                                    &app,
                                    format!("{} profile active", profile.name),
                                    format!("{name} — buffer {}s", settings.buffer_seconds),
                                    false,
                                );
                            }
                        }
                        last_exe = Some(name.to_owned());
                    }
                }
            } else {
                last_exe = None;
            }
            if adaptive {
                if let Ok(p) = power::read_power_state() {
                    let s = state.settings.read();
                    let low = p.under_pressure(s.eco_battery_threshold_pct, s.eco_ram_free_gbs);
                    if eco.settled(low, now, Duration::from_secs(6)) {
                        eco_active = Some(low);
                    }
                    let Some(limited) = eco_active else { continue };
                    let target = if limited {
                        s.buffer_seconds.min(30)
                    } else {
                        s.buffer_seconds
                    };
                    if state.engine.config().buffer_seconds != target {
                        state.engine.set_buffer_seconds(target);
                    }
                }
            } else if eco.desired.take().is_some() {
                eco_active = None;
                state
                    .engine
                    .set_buffer_seconds(state.settings.read().buffer_seconds);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_polls_preserve_game_dwell_and_respect_cooldown() {
        let mut history = FocusHistory::default();
        let start = Instant::now();
        for second in [0, 2, 4, 6, 8, 10] {
            assert_eq!(
                history.observe(Some("first.exe"), start + Duration::from_secs(second)),
                None
            );
        }
        assert_eq!(
            history
                .observe(Some("second.exe"), start + Duration::from_secs(12))
                .as_deref(),
            Some("first.exe")
        );
        assert_eq!(
            history.observe(Some("explorer.exe"), start + Duration::from_secs(24)),
            None
        );
        assert_eq!(history.observe(None, start + Duration::from_secs(90)), None);
    }

    #[test]
    fn brief_focus_or_memory_changes_do_not_trigger_policy() {
        let mut gate = StableValue::default();
        let start = Instant::now();
        let window = Duration::from_secs(5);
        assert!(!gate.settled(true, start, window));
        assert!(!gate.settled(false, start + Duration::from_secs(4), window));
        assert!(!gate.settled(false, start + Duration::from_secs(8), window));
        assert!(gate.settled(false, start + Duration::from_secs(9), window));
    }
}
