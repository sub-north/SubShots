//! Recorder operations accepted on the child Studio's inherited pipes.
//! Native Tauri calls (dialogs, decoding, clipboard and window controls) stay
//! in Studio. Do not route arbitrary Tauri commands or plugins to the recorder.

use crate::commands::{self, SettingsPatch};
use crate::settings::{CaptureProfile, ProfileMapEntry};
use crate::updates;
use serde::Deserialize;
use serde_json::Value;
use tauri::{AppHandle, Manager};

// Define each wire name and its exact argument schema alongside the native
// operation it calls. The same table controls routing on both sides of the pipe.
macro_rules! recorder_commands {
    (|$app:ident| $($name:ident ($($arg:ident: $ty:ty),*) => $call:expr;)+) => {
        pub(crate) fn handles(command: &str) -> bool {
            matches!(command, $(stringify!($name))|+)
        }

        // Variant names are the existing, externally visible Tauri wire names.
        #[allow(non_camel_case_types)]
        #[derive(Deserialize)]
        #[serde(tag = "command", content = "args", rename_all_fields = "camelCase", deny_unknown_fields)]
        enum Request {
            $($name { $($arg: $ty,)* },)+
        }

        pub(crate) async fn dispatch($app: AppHandle, command: String, args: Value) -> Result<Value, String> {
            match parse_request(command, args)? {
                $(Request::$name { $($arg),* } => serde_json::to_value($call).map_err(|e| e.to_string()),)+
            }
        }
    }
}

fn parse_request(command: String, args: Value) -> Result<Request, String> {
    if !handles(&command) {
        return Err(format!("Unknown recorder command '{command}'"));
    }
    // A Tauri invocation without an argument object means an empty object.
    let args = if args.is_null() {
        Value::Object(Default::default())
    } else {
        args
    };
    let envelope = serde_json::Map::from_iter([
        ("command".into(), Value::String(command)),
        ("args".into(), args),
    ]);
    serde_json::from_value(Value::Object(envelope))
        .map_err(|e| format!("Invalid recorder request: {e}"))
}

recorder_commands! { |app|
    start_replay_buffer(buffer_seconds: u32, target_fps: u32) =>
        commands::start_replay_buffer(app.state(), app.clone(), buffer_seconds, target_fps).await?;
    stop_replay_buffer() => commands::stop_replay_buffer(app.state(), app.clone()).await?;
    get_engine_stats() => commands::get_engine_stats(app.state())?;
    set_buffer_seconds(seconds: u32) => commands::set_buffer_seconds(app.state(), seconds)?;
    save_instant_replay(max_seconds: Option<f32>, triggered_by: Option<String>, game_override: Option<String>) =>
        commands::save_instant_replay(app.state(), app.clone(), max_seconds, triggered_by, game_override).await?;
    get_save_session() => commands::get_save_session(app.state());
    take_pending_hotkey_trimmer() => commands::take_pending_hotkey_trimmer(app.state());
    claim_studio_startup() => updates::claim_studio_startup(app.state());
    install_latest_update() => updates::install_latest_update(app).await;
    update_status() => updates::update_status(app.state());
    studio_library_metadata() => commands::scan_recorded_clips(app.state(), false).await?;
    trim_clip(source_path: String, start_time: f32, end_time: f32, overwrite: Option<bool>) =>
        commands::trim_clip(source_path, start_time, end_time, overwrite).await?;
    split_clip(source_path: String, at_seconds: f32) => commands::split_clip(source_path, at_seconds).await?;
    upload_temp_link(path: String, expiry: Option<String>) =>
        commands::upload_temp_link(app.state(), path, expiry).await?;
    export_clip_gif(source_path: String, start_seconds: f32, end_seconds: f32, width: Option<u32>, fps: Option<u32>) =>
        commands::export_clip_gif(source_path, start_seconds, end_seconds, width, fps).await?;
    delete_clip(path: String) => commands::delete_clip(path)?;
    delete_clips(paths: Vec<String>) => commands::delete_clips(paths)?;
    delete_all_clips() => commands::delete_all_clips(app.state())?;
    rename_clip(path: String, new_name: String) => commands::rename_clip(app.state(), path, new_name)?;
    set_clips_favorite(paths: Vec<String>, favorite: bool) =>
        commands::set_clips_favorite(app.state(), paths, favorite)?;
    add_clips_tag(paths: Vec<String>, tag: String) => commands::add_clips_tag(app.state(), paths, tag)?;
    remove_clips_tag(paths: Vec<String>, tag: String) => commands::remove_clips_tag(app.state(), paths, tag)?;
    set_clip_favorite(path: String, favorite: bool) => commands::set_clip_favorite(app.state(), path, favorite)?;
    set_clip_tags(path: String, tags: Vec<String>) => commands::set_clip_tags(app.state(), path, tags)?;
    open_output_folder() => commands::open_output_folder(app.clone(), app.state())?;
    get_settings() => commands::get_settings(app.state())?;
    update_settings(patch: SettingsPatch) => commands::update_settings(app.state(), app.clone(), patch)?;
    get_profiles() => commands::get_profiles(app.state())?;
    save_profile(profile: CaptureProfile) => commands::save_profile(app.state(), profile)?;
    delete_profile(profile_id: String) => commands::delete_profile(app.state(), profile_id)?;
    set_profile_map(map: Vec<ProfileMapEntry>) => commands::set_profile_map(app.state(), map)?;
    apply_profile(profile_id: String) => commands::apply_profile(app.state(), profile_id)?;
    active_profile_id() => commands::active_profile_id(app.state());
    cleanup_old_clips(days: u32) => commands::cleanup_old_clips(app.state(), days).await?;
    get_output_dir() => commands::get_output_dir(app.state())?;
    set_hud_visible(visible: bool) => commands::set_hud_visible(app, visible)?;
    set_privacy_gate(gate: bool) => commands::set_privacy_gate(app.state(), gate)?;
    set_save_hotkey(accelerator: String) => commands::set_save_hotkey(app.clone(), app.state(), accelerator)?;
    set_toggle_hotkey(accelerator: String) => commands::set_toggle_hotkey(app.clone(), app.state(), accelerator)?;
    get_system_report() => commands::get_system_report(app.state())?;
    simulate_device_loss() => commands::simulate_device_loss(app.state());
    quit_app() => commands::quit_app(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorder_routes_exclude_local_media_and_plugins() {
        for command in [
            "set_save_hotkey",
            "get_settings",
            "save_instant_replay",
            "studio_library_metadata",
            "trim_clip",
            "split_clip",
            "export_clip_gif",
            "delete_clips",
        ] {
            assert!(handles(command));
        }
        for command in [
            "get_recorded_clips",
            "save_png_snapshot",
            "get_clip_thumbnail",
            "read_clip_as_data_url",
            "plugin:opener|open_url",
            "unknown",
        ] {
            assert!(!handles(command));
        }
    }

    #[test]
    fn validates_actual_frontend_wire_arguments_before_dispatch() {
        use serde_json::json;
        assert!(matches!(
            parse_request(
                "start_replay_buffer".into(),
                json!({"targetFps":60,"bufferSeconds":180})
            ),
            Ok(Request::start_replay_buffer {
                target_fps: 60,
                buffer_seconds: 180
            })
        ));
        assert!(matches!(
            parse_request("get_engine_stats".into(), Value::Null),
            Ok(Request::get_engine_stats {})
        ));
        assert!(matches!(
            parse_request("save_instant_replay".into(), json!({})),
            Ok(Request::save_instant_replay {
                max_seconds: None,
                ..
            })
        ));
        assert!(parse_request("start_replay_buffer".into(), json!({"targetFps":"60"})).is_err());
        assert!(parse_request("get_settings".into(), json!({"path":"unexpected"})).is_err());
        assert!(parse_request("plugin:fs|read_file".into(), json!({})).is_err());
    }
}
