//! Every Tauri IPC handler lives here. Each one returns `Result<T, String>` so
//! the frontend gets a plain, user-presentable message instead of an HRESULT.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::clipmeta::{ClipMetaEntry, ClipMetaStore};
use crate::foreground::ForegroundGame;
use crate::media::library::{self, ClipMetadata, TrimResult};
use crate::media::recorder::{
    enumerate_monitors, CaptureEngine, ClipWriteResult, Codec, EngineStats, MonitorInfo,
};
use crate::settings::{CaptureProfile, ProfileMapEntry, Settings};

// ---------------------------------------------------------------------------
// Shared application state
// ---------------------------------------------------------------------------

pub struct AppState {
    pub engine: Arc<CaptureEngine>,
    pub settings: RwLock<Settings>,
    pub active_profile: Mutex<Option<String>>,
    /// Favourites + custom tags, persisted to `clip_meta.json` in AppData.
    pub clip_meta: Mutex<ClipMetaStore>,
    /// Guards against two Alt+C flushes racing each other.
    pub flush_lock: Arc<parking_lot::Mutex<()>>,
    /// A freshly created Studio can subscribe after a hotkey save completes.
    pending_trimmer: Mutex<Option<ClipSavedPayload>>,
    save_session: Mutex<SaveSession>,
}

impl AppState {
    pub fn new() -> Self {
        let mut settings = Settings::load();
        settings.seed_default_profiles();
        let _ = settings.save(); // persist the stock profiles once
        Self {
            engine: Arc::new(CaptureEngine::new()),
            settings: RwLock::new(settings),
            active_profile: Mutex::new(None),
            clip_meta: Mutex::new(ClipMetaStore::load()),
            flush_lock: Arc::new(parking_lot::Mutex::new(())),
            pending_trimmer: Mutex::new(None),
            save_session: Mutex::new(SaveSession::default()),
        }
    }

    pub fn output_dir(&self) -> PathBuf {
        PathBuf::from(self.settings.read().output_dir.clone())
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Event payloads
// ---------------------------------------------------------------------------

pub const EVT_CLIP_SAVED: &str = "clipflow://clip-saved";
pub const EVT_STATS: &str = "clipflow://stats";
pub const EVT_ERROR: &str = "clipflow://error";
pub const EVT_HOTKEY: &str = "clipflow://hotkey";
pub const EVT_BUFFER_STATE: &str = "clipflow://buffer-state";

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveSession {
    saves: u64,
    bytes: u64,
    flush_history: std::collections::VecDeque<f32>,
}

impl SaveSession {
    fn record(&mut self, bytes: u64, flush_ms: f32) {
        self.saves += 1;
        self.bytes += bytes;
        if self.flush_history.len() == 20 {
            self.flush_history.pop_front();
        }
        self.flush_history.push_back(flush_ms);
    }
}

#[tauri::command]
pub fn get_save_session(state: State<'_, AppState>) -> SaveSession {
    state.save_session.lock().clone()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipSavedPayload {
    pub clip: ClipMetadata,
    pub flush_ms: f32,
    pub triggered_by: String,
    /// Whether the frontend should open the trimmer automatically. The Rust
    /// side decides so the hotkey path never raises the deck mid-game (that
    /// would steal focus from a fullscreen-exclusive game).
    #[serde(default)]
    pub open_trimmer: bool,
    /// The sound decision is captured even if a new Studio is still loading
    /// its settings. The shell consumes it for background saves.
    pub play_save_sound: bool,
    pub session: SaveSession,
}

#[tauri::command]
pub fn take_pending_hotkey_trimmer(state: State<'_, AppState>) -> Option<ClipSavedPayload> {
    state.pending_trimmer.lock().take()
}

// ---------------------------------------------------------------------------
// Buffer lifecycle
// ---------------------------------------------------------------------------

/// Initialises DXGI Desktop Duplication + the hardware encoder and starts
/// filling the in-memory ring buffer.
#[tauri::command]
pub async fn start_replay_buffer(
    state: State<'_, AppState>,
    app: AppHandle,
    buffer_seconds: u32,
    target_fps: u32,
) -> Result<EngineStats, String> {
    let cfg = {
        let mut s = state.settings.write();
        s.buffer_seconds = buffer_seconds.clamp(5, 600);
        s.target_fps = target_fps.clamp(24, 240);
        let _ = s.save();
        s.to_recorder_config()
    };
    std::fs::create_dir_all(&cfg.output_dir).map_err(|e| e.to_string())?;

    let engine = Arc::clone(&state.engine);
    let stats = tauri::async_runtime::spawn_blocking(move || engine.start(cfg))
        .await
        .map_err(|e| format!("engine task panicked: {e}"))?
        .map_err(|e| e.to_string())?;

    let _ = app.emit(EVT_BUFFER_STATE, &stats);
    Ok(stats)
}

#[tauri::command]
pub async fn stop_replay_buffer(
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<EngineStats, String> {
    let engine = Arc::clone(&state.engine);
    let stats = tauri::async_runtime::spawn_blocking(move || {
        engine.stop();
        engine.stats()
    })
    .await
    .map_err(|e| format!("engine task panicked: {e}"))?;

    let _ = app.emit(EVT_BUFFER_STATE, &stats);
    Ok(stats)
}

#[tauri::command]
pub fn get_engine_stats(state: State<'_, AppState>) -> Result<EngineStats, String> {
    Ok(state.engine.stats())
}

#[tauri::command]
pub fn set_buffer_seconds(state: State<'_, AppState>, seconds: u32) -> Result<(), String> {
    // Live-only apply: the engine's rolling window changes without touching the
    // persisted setting — persisting is `update_settings`' job. Adaptive ECO
    // mode relies on this: it shrinks the ring on battery/RAM pressure and
    // restores it afterwards without clobbering the user's configured value.
    state.engine.set_buffer_seconds(seconds.clamp(5, 600));
    Ok(())
}

// ---------------------------------------------------------------------------
// The Alt+C path
// ---------------------------------------------------------------------------

/// Sanitises a foreground exe into a safe per-game folder name. Returns `None`
/// for our own process so pressing Alt+C on the deck never creates a "clipflow"
/// folder.
fn game_folder_name(exe: &str) -> Option<String> {
    let exe = exe.to_ascii_lowercase();
    if exe.starts_with("clipflow") || exe.starts_with("sub-shots") || exe.starts_with("subshots") || exe.starts_with("sub shots") {
        return None;
    }
    let stem = match exe.rfind('.') {
        Some(i) if i > 0 => &exe[..i],
        _ => exe.as_str(),
    };
    let sanitized: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let name = sanitized.trim_matches('-').to_string();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

/// Resolves the per-game subfolder for the next flush: the game in the
/// foreground, or `game_override` when the caller already knows the game (the
/// auto-save-on-game-exit flow). Returns `None` when per-game organisation is
/// off or no game applies — the clip then lands in the output root.
pub fn resolve_game_folder(state: &AppState, game_override: Option<&str>) -> Option<String> {
    let s = state.settings.read();
    if !s.organize_by_game {
        return None;
    }
    if let Some(g) = game_override {
        return game_folder_name(g);
    }
    crate::foreground::get_foreground_game().and_then(|g| game_folder_name(&g.exe))
}

/// The single source of truth for the privacy gate: pause only when the
/// foreground is *positively* our own deck or the desktop. When the query
/// returns `None` (elevated game, protected process, lock screen) we keep
/// recording — breaking Alt+C for an undetected game is worse than a rare
/// ambiguous frame. Mirrored by the deck's `gated` computation in App.tsx.
/// Uses the title-less [`crate::foreground::foreground_exe`] so it is safe on
/// the main thread (no blocking `GetWindowTextW`).
pub fn privacy_should_gate() -> bool {
    crate::foreground::foreground_exe().as_deref().is_some_and(is_desktop)
}

pub(crate) fn is_desktop(exe: &str) -> bool {
    (exe.starts_with("clipflow") || exe.starts_with("sub-shots") || exe.starts_with("subshots") || exe.starts_with("sub shots")) || exe.starts_with("explorer")
}

/// When privacy mode is on and the foreground is positively the desktop or
/// our own deck, saving would flush desktop footage (or an empty buffer).
/// Returns the message to surface to the user, or `None` when saving is fine.
pub fn privacy_blocked_message(state: &AppState, game_override: Option<&str>) -> Option<String> {
    let s = state.settings.read();
    if !s.privacy_pause_when_unfocused {
        return None;
    }
    if game_override.is_some() {
        return None; // auto-save tags a game that just lost focus: gameplay
    }
    if privacy_should_gate() {
        Some(
            "Privacy mode: nothing recorded — no game is focused. Focus a game to arm the buffer again."
                .to_string(),
        )
    } else {
        None
    }
}

/// Flushes the ring buffer to a finalised `.mp4`, then returns its metadata.
/// `max_seconds` lets the UI (or the tray menu) ask for "last 30 s" out of a
/// 120 s buffer without re-configuring the engine. `game_override` is used by
/// the auto-save-on-game-exit flow: the game that just lost focus is tagged
/// even though it is no longer the foreground process at flush time.
#[tauri::command]
pub async fn save_instant_replay(
    state: State<'_, AppState>,
    app: AppHandle,
    max_seconds: Option<f32>,
    triggered_by: Option<String>,
    game_override: Option<String>,
) -> Result<ClipMetadata, String> {
    // Privacy mode: never save desktop content. If no game has focus, the ring
    // is empty anyway — fail with a message instead of a bare "empty buffer".
    if let Some(msg) = privacy_blocked_message(&state, game_override.as_deref()) {
        return Err(msg);
    }
    // Per-game organisation: route the flush into output_dir/<game>/. The
    // subfolder is recomputed on every save so it can never go stale.
    let game_folder = resolve_game_folder(&state, game_override.as_deref());
    let engine = Arc::clone(&state.engine);
    let flush_lock = Arc::clone(&state.flush_lock);
    let subfolder = game_folder.clone();
    let result: ClipWriteResult = tauri::async_runtime::spawn_blocking(move || {
        let _guard = flush_lock.try_lock().ok_or("Save replay already in progress")?;
        engine.set_output_subfolder(subfolder);
        engine.flush_to_disk(max_seconds).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("flush task panicked: {e}"))??;

    let triggered_by = triggered_by.as_deref().unwrap_or("ui");
    let open_trimmer = triggered_by == "ui" && state.settings.read().open_trimmer_after_save;
    Ok(finish_clip_save(&app, &state, result, game_folder, triggered_by, open_trimmer).await)
}

pub(crate) async fn finish_clip_save(
    app: &AppHandle,
    state: &AppState,
    result: ClipWriteResult,
    game_folder: Option<String>,
    triggered_by: &str,
    open_trimmer: bool,
) -> ClipMetadata {
    // A background save needs only its filename. The gallery loads missing
    // thumbnails from the finalized MP4 when the user later opens it.
    let thumbnail = if open_trimmer || crate::studio::is_open(app) {
        let path = PathBuf::from(&result.path);
        let seconds = (result.duration_seconds * 0.35).clamp(0.2, 6.0);
        tauri::async_runtime::spawn_blocking(move || library::extract_thumbnail(&path, seconds).ok())
            .await.ok().flatten()
    } else {
        None
    };

    let clip = ClipMetadata {
        id: format!("{}-{}", result.file_name, chrono::Utc::now().timestamp_millis()),
        path: result.path.clone(),
        file_name: result.file_name.clone(),
        title: result.file_name.trim_end_matches(".mp4").replace('_', " "),
        duration_seconds: result.duration_seconds,
        size_bytes: result.size_bytes,
        created_unix_ms: chrono::Utc::now().timestamp_millis(),
        width: result.width,
        height: result.height,
        fps: result.fps,
        has_audio: result.has_audio,
        game: game_folder,
        thumbnail,
        favorite: false,
        tags: Vec::new(),
    };

    // Saving and thumbnail extraction can outlast a foreground switch. Check
    // again before raising a window so a returning game keeps its focus.
    let open_trimmer = open_trimmer && match triggered_by {
        "hotkey" => crate::foreground::foreground_exe().as_deref().is_some_and(is_desktop),
        _ => crate::studio::is_open(app),
    };
    let mut payload = ClipSavedPayload {
        clip: clip.clone(),
        flush_ms: result.flush_ms,
        triggered_by: triggered_by.into(),
        open_trimmer,
        play_save_sound: state.settings.read().play_save_sound,
        session: {
            let mut session = state.save_session.lock();
            session.record(clip.size_bytes, result.flush_ms);
            session.clone()
        },
    };
    if open_trimmer && triggered_by == "hotkey" {
        *state.pending_trimmer.lock() = Some(payload.clone());
        let handle = app.clone();
        let opened = tauri::async_runtime::spawn_blocking(move || crate::studio::show(&handle)).await;
        if !matches!(opened, Ok(Ok(()))) {
            log::warn!("could not open the trimmer: {opened:?}");
            let mut pending = state.pending_trimmer.lock();
            if pending.as_ref().is_some_and(|p| p.clip.id == clip.id) {
                pending.take();
            }
            payload.open_trimmer = false;
        }
    }
    crate::notifications::remember_saved_clip(app, &clip.file_name);
    if !payload.open_trimmer && !crate::notifications::studio_focused(app) {
        crate::notifications::show(
            app, "Clip saved", format!("{} · {:.1} s", clip.file_name, clip.duration_seconds),
            payload.play_save_sound,
        );
        payload.play_save_sound = false;
    }
    let _ = app.emit(EVT_CLIP_SAVED, &payload);

    log::info!(
        "[clipflow] saved {} ({:.1}s, {:.1} MB) in {:.1} ms",
        clip.file_name,
        clip.duration_seconds,
        clip.size_bytes as f32 / 1_048_576.0,
        result.flush_ms
    );

    clip
}

// ---------------------------------------------------------------------------
// Library
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn authorize_clip_preview(app: AppHandle, path: String) -> Result<(), String> {
    let scope = app.asset_protocol_scope();
    if scope.is_allowed(&path) {
        return Ok(());
    }
    let root = if let Some(state) = app.try_state::<AppState>() {
        state.output_dir()
    } else {
        #[cfg(windows)]
        {
            let reply = crate::studio::request(&app, "get_output_dir", serde_json::json!({})).await?;
            PathBuf::from(reply.as_str().ok_or("Missing recorder output directory")?)
        }
        #[cfg(not(windows))]
        return Err("Recorder state unavailable".into());
    };
    tauri::async_runtime::spawn_blocking(move || {
        let file = library_preview_file(&root, Path::new(&path))?;
        scope.allow_file(file).map_err(|e| e.to_string())
    }).await.map_err(|e| e.to_string())?
}

pub(crate) fn library_preview_file(root: &Path, path: &Path) -> Result<PathBuf, String> {
    // A draft/request may name an arbitrary file. Validate the actual target,
    // including junctions, before granting this Studio access to just that file.
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let file = path.canonicalize().map_err(|e| e.to_string())?;
    let relative = file.strip_prefix(&root).map_err(|_| "Clip outside output directory")?;
    let supported = file.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["mp4", "mov", "mkv"].iter().any(|ext| e.eq_ignore_ascii_case(ext))
    });
    if relative.components().count() > 3 || !supported || !file.is_file() {
        return Err("Not a library video".into());
    }
    Ok(file)
}

#[tauri::command]
pub async fn get_recorded_clips(
    app: AppHandle,
    with_thumbnails: Option<bool>,
) -> Result<Vec<ClipMetadata>, String> {
    let thumbs = with_thumbnails.unwrap_or(true);
    if let Some(state) = app.try_state::<AppState>() {
        return scan_recorded_clips(state, thumbs).await;
    }
    #[cfg(windows)]
    {
        // The recorder owns tags and the scan cache. Decode optional previews
        // beside the UI so large image payloads never travel through the pipe.
        let reply = crate::studio::request(&app, "studio_library_metadata", serde_json::json!({})).await?;
        let mut clips: Vec<ClipMetadata> = serde_json::from_value(reply).map_err(|e| e.to_string())?;
        if thumbs {
            return tauri::async_runtime::spawn_blocking(move || {
                for clip in &mut clips {
                    let seek = (clip.duration_seconds * 0.25).clamp(0.2, 8.0);
                    clip.thumbnail = library::extract_thumbnail(Path::new(&clip.path), seek).ok();
                }
                clips
            }).await.map_err(|e| format!("thumbnail task panicked: {e}"));
        }
        Ok(clips)
    }
    #[cfg(not(windows))]
    Err("Recorder state unavailable".into())
}

pub(crate) async fn scan_recorded_clips(
    state: State<'_, AppState>,
    thumbs: bool,
) -> Result<Vec<ClipMetadata>, String> {
    let dir = state.output_dir();
    let mut clips = tauri::async_runtime::spawn_blocking(move || {
        library::scan_directory(&dir, thumbs).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("scan task panicked: {e}"))??;
    // Fold in favourites + tags from the sidecar and prune deleted entries.
    state.clip_meta.lock().merge_into(&mut clips);
    Ok(clips)
}

#[tauri::command]
pub async fn get_clip_thumbnail(path: String, at_seconds: Option<f32>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        library::extract_thumbnail(Path::new(&path), at_seconds.unwrap_or(1.0))
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("thumbnail task panicked: {e}"))?
}

/// Pure split-point policy, shared with the unit tests: validates the clip is
/// long enough to be split in two and clamps the requested playhead so both
/// halves are at least 200 ms long (stream copy can only cut on key frames,
/// so the clamp also gives the encoder room to snap to a real cut point).
fn split_at_seconds(duration_seconds: f32, at_seconds: f32) -> Result<f32, String> {
    if duration_seconds <= 0.4 {
        return Err("clip is too short to split".to_string());
    }
    Ok(at_seconds.clamp(0.2, duration_seconds - 0.2))
}

/// Result of a GIF export (the trimmer's EXPORT GIF button).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GifExportResult {
    pub path: String,
    pub file_name: String,
    pub width: u32,
    pub height: u32,
    pub frame_count: u32,
    /// The frame rate the GIF actually plays at (100 / rounded delay).
    pub fps: f32,
    /// Real play duration in seconds (`frame_count * delay / 100`).
    pub duration_seconds: f32,
    pub size_bytes: u64,
    pub elapsed_ms: f32,
}

/// Exports the trimmed selection (`start_seconds`..`end_seconds`) as an
/// animated GIF next to the source clip. Frames are decoded through the
/// existing Media Foundation SourceReader, quantised to a 256-colour palette
/// and encoded with the pure-Rust `gif` crate — no ffmpeg, one-shot export.
#[tauri::command]
pub async fn export_clip_gif(
    source_path: String,
    start_seconds: f32,
    end_seconds: f32,
    width: Option<u32>,
    fps: Option<u32>,
) -> Result<GifExportResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = PathBuf::from(&source_path);
        if !source.exists() {
            return Err(format!("source clip not found: {source_path}"));
        }
        let width = width.unwrap_or(480).clamp(160, 1920);
        let fps = fps.unwrap_or(15).clamp(5, 30);
        let dest = crate::media::gif::suggested_gif_path(&source);
        let stats = crate::media::gif::export_gif(
            &source,
            &dest,
            start_seconds,
            end_seconds,
            width,
            fps,
        )
        .map_err(|e| e.to_string())?;
        let size_bytes = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
        Ok(GifExportResult {
            path: dest.to_string_lossy().to_string(),
            file_name: dest
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default(),
            width: stats.width,
            height: stats.height,
            frame_count: stats.frame_count,
            fps: stats.fps_actual,
            duration_seconds: stats.duration_seconds,
            size_bytes,
            elapsed_ms: stats.elapsed_ms,
        })
    })
    .await
    .map_err(|e| format!("gif task panicked: {e}"))?
}

/// Splits a clip in two at `at_seconds` with two stream-copy trims.
///
/// Both halves run inside ONE blocking task so the Media Foundation sessions
/// (startup/shutdown per trim) never overlap or race — back-to-back separate
/// `trim_clip` invokes were flaky. A short pause between the two sessions
/// lets the first MF instance tear down fully before the second starts.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitResult {
    pub part_a: TrimResult,
    pub part_b: TrimResult,
}

#[tauri::command]
pub async fn split_clip(source_path: String, at_seconds: f32) -> Result<SplitResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = PathBuf::from(&source_path);
        if !source.exists() {
            return Err(format!("source clip not found: {source_path}"));
        }
        // Use the probed duration so both halves stay inside the media even if
        // the gallery's cached duration is stale.
        let duration = library::probe(&source).map_err(|e| e.to_string())?.duration_seconds;
        let at = split_at_seconds(duration, at_seconds)?;

        let part_a = library::trim_stream_copy(
            &source,
            &library::suggested_trim_path(&source),
            0.0,
            at,
        )
        .map_err(|e| e.to_string())?;

        // Beat for the first MF session to fully tear down (rapid
        // MFStartup/MFShutdown churn is a known source of flaky failures).
        std::thread::sleep(std::time::Duration::from_millis(40));

        let dest_b = library::suggested_trim_path(&source);
        let part_b = match library::trim_stream_copy(&source, &dest_b, at, duration) {
            Ok(b) => b,
            Err(e) => {
                // A failed split must not leave stray files — remove the
                // already-written part A and any partial part B so the library
                // stays consistent.
                let _ = std::fs::remove_file(PathBuf::from(&part_a.path));
                let _ = std::fs::remove_file(&dest_b);
                return Err(e.to_string());
            }
        };

        Ok(SplitResult { part_a, part_b })
    })
    .await
    .map_err(|e| format!("split task panicked: {e}"))?
}

/// Lossless key-frame accurate cut. No re-encode, so a 60 s clip trims in
/// roughly the time it takes to copy the bytes.
#[tauri::command]
pub async fn trim_clip(
    source_path: String,
    start_time: f32,
    end_time: f32,
    overwrite: Option<bool>,
) -> Result<TrimResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = PathBuf::from(&source_path);
        let overwrite = overwrite.unwrap_or(false);
        let dest = if overwrite {
            source.with_extension("trim.tmp.mp4")
        } else {
            library::suggested_trim_path(&source)
        };

        let mut result = library::trim_stream_copy(&source, &dest, start_time, end_time)
            .map_err(|e| e.to_string())?;

        if overwrite {
            std::fs::rename(&dest, &source).map_err(|e| e.to_string())?;
            result.path = source.to_string_lossy().to_string();
            result.file_name = source
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
        }
        Ok(result)
    })
    .await
    .map_err(|e| format!("trim task panicked: {e}"))?
}

#[tauri::command]
pub fn delete_clip(path: String) -> Result<(), String> {
    library::delete_clip(Path::new(&path)).map_err(|e| e.to_string())
}

/// Removes every recorded clip from the output folder. Returns how many were
/// deleted so the UI can toast a precise count.
#[tauri::command]
pub fn delete_all_clips(state: State<'_, AppState>) -> Result<u32, String> {
    let dir = state.output_dir();
    let clips = library::scan_directory(&dir, false).map_err(|e| e.to_string())?;
    let mut deleted = 0u32;
    for c in &clips {
        if library::delete_clip(Path::new(&c.path)).is_ok() {
            deleted += 1;
        }
    }
    Ok(deleted)
}

#[tauri::command]
pub fn rename_clip(
    state: State<'_, AppState>,
    path: String,
    new_name: String,
) -> Result<String, String> {
    let src = PathBuf::from(&path);
    let sanitized: String = new_name
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();
    let stem = sanitized.trim().trim_end_matches('.');
    if stem.is_empty() {
        return Err("clip name cannot be empty".to_string());
    }
    let name = if stem.to_ascii_lowercase().ends_with(".mp4") {
        stem.to_string()
    } else {
        format!("{stem}.mp4")
    };
    let dest = src
        .parent()
        .ok_or_else(|| "clip has no parent directory".to_string())?
        .join(name);
    if dest != src && dest.exists() {
        return Err(format!("a clip named '{}' already exists", dest.file_name().unwrap_or_default().to_string_lossy()));
    }
    std::fs::rename(&src, &dest).map_err(|e| e.to_string())?;
    // Keep favourites/tags attached to the clip across the rename: the sidecar
    // is keyed by path, so the entry moves to the new path.
    state
        .clip_meta
        .lock()
        .migrate(&src.to_string_lossy(), &dest.to_string_lossy());
    Ok(dest.to_string_lossy().to_string())
}

/// Puts the clip on the clipboard as a CF_HDROP file drop, which is what
/// Discord / Explorer / Slack / Teams paste handlers expect for a video.
#[tauri::command]
pub fn copy_clip_to_clipboard(path: String) -> Result<(), String> {
    clipboard::copy_files(&[PathBuf::from(path)])
}

/// Puts several clips on the clipboard as one multi-file CF_HDROP drop
/// (batch library management — paste the whole selection into Discord).
#[tauri::command]
pub fn copy_clips_to_clipboard(paths: Vec<String>) -> Result<(), String> {
    let clips: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    clipboard::copy_files(&clips)
}

/// Deletes several clips at once (batch library management). Returns how many
/// were actually removed so the UI can toast a precise count.
#[tauri::command]
pub fn delete_clips(paths: Vec<String>) -> Result<u32, String> {
    let mut deleted = 0u32;
    for p in &paths {
        if library::delete_clip(Path::new(p)).is_ok() {
            deleted += 1;
        }
    }
    Ok(deleted)
}

/// Stars / unstars many clips in one sidecar persist. Returns how many
/// entries actually changed.
#[tauri::command]
pub fn set_clips_favorite(
    state: State<'_, AppState>,
    paths: Vec<String>,
    favorite: bool,
) -> Result<u32, String> {
    Ok(state.clip_meta.lock().set_favorite_many(&paths, favorite))
}

/// Adds one tag to many clips (dedup + caps, single persist). Returns how
/// many clips actually gained the tag.
#[tauri::command]
pub fn add_clips_tag(
    state: State<'_, AppState>,
    paths: Vec<String>,
    tag: String,
) -> Result<u32, String> {
    Ok(state.clip_meta.lock().add_tag_many(&paths, &tag))
}

/// Removes one tag from many clips (single persist). Returns how many clips
/// actually lost the tag.
#[tauri::command]
pub fn remove_clips_tag(
    state: State<'_, AppState>,
    paths: Vec<String>,
    tag: String,
) -> Result<u32, String> {
    Ok(state.clip_meta.lock().remove_tag_many(&paths, &tag))
}

#[tauri::command]
pub fn reveal_clip_in_folder(app: AppHandle, path: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .reveal_item_in_dir(&path)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn open_output_folder(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let dir = state.output_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    app.opener()
        .open_path(dir.to_string_lossy().to_string(), None::<&str>)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn open_clip_external(app: AppHandle, path: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_path(path, None::<&str>)
        .map_err(|e| e.to_string())
}

/// Manual "check for updates" — just opens the GitHub Releases page. No
/// background updater, no telemetry: ClipFlow stays true to its privacy model.
#[tauri::command]
pub fn open_releases_page(app: AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_url(
            "https://github.com/jaimitus/ClipFlow/releases",
            None::<&str>,
        )
        .map_err(|e| e.to_string())
}

/// Decodes one frame of a clip (hardware accelerated) into a full-resolution
/// PNG data URL — powers the "snapshot" button in the trimmer without ever
/// touching the webview's canvas (which asset-protocol media would taint).
#[tauri::command]
pub async fn extract_png_frame(
    path: String,
    at_seconds: Option<f32>,
    max_width: Option<u32>,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        library::extract_frame_png(
            Path::new(&path),
            at_seconds.unwrap_or(0.0),
            max_width.unwrap_or(0),
        )
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("snapshot task panicked: {e}"))?
}

/// Writes a PNG (base64 data URL) into the ClipFlow output folder. Only accepts
/// valid PNG bytes so the webview can never write arbitrary files.
#[tauri::command]
pub async fn save_png_snapshot(
    app: AppHandle,
    png_base64: String,
    base_name: String,
) -> Result<String, String> {
    #[cfg(windows)]
    let _studio_write = crate::studio::local_write(&app).await?;
    use base64::Engine;
    let raw = png_base64.trim_start_matches("data:image/png;base64,");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(raw)
        .map_err(|e| format!("invalid png data: {e}"))?;
    if bytes.len() < 8 || bytes[..8] != [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Err("payload is not a PNG image".into());
    }
    let sanitized: String = base_name
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();
    let stem = if sanitized.is_empty() {
        "snapshot".to_string()
    } else {
        sanitized.trim_end_matches(".png").to_string()
    };
    let dir = if let Some(state) = app.try_state::<AppState>() {
        state.output_dir()
    } else {
        #[cfg(windows)]
        {
            let reply = crate::studio::request(&app, "get_output_dir", serde_json::json!({})).await?;
            serde_json::from_value::<PathBuf>(reply).map_err(|e| e.to_string())?
        }
        #[cfg(not(windows))]
        return Err("Recorder state unavailable".into());
    };
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{stem}.png"));
    write_snapshot(&dir, &path, &bytes).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

fn write_snapshot(dir: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    // Stage on the destination volume. Disk-full errors or a terminated Studio
    // cannot truncate a previous snapshot at the same filename.
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.persist(path)?;
    Ok(())
}

/// Reads a clip into memory and returns it as a base64 data URL so the webview
/// can preview it without granting broad filesystem scope.
#[tauri::command]
pub async fn read_clip_as_data_url(path: String, max_bytes: Option<u64>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let p = PathBuf::from(&path);
        let len = std::fs::metadata(&p).map_err(|e| e.to_string())?.len();
        let cap = max_bytes.unwrap_or(256 * 1024 * 1024);
        if len > cap {
            return Err(format!(
                "clip is {:.0} MB which exceeds the {:.0} MB inline preview limit",
                len as f64 / 1_048_576.0,
                cap as f64 / 1_048_576.0
            ));
        }
        let bytes = std::fs::read(&p).map_err(|e| e.to_string())?;
        use base64::Engine;
        Ok(format!(
            "data:video/mp4;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        ))
    })
    .await
    .map_err(|e| format!("read task panicked: {e}"))?
}

// ---------------------------------------------------------------------------
// Settings / system
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Result<Settings, String> {
    Ok(state.settings.read().clone())
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    pub buffer_seconds: Option<u32>,
    pub target_fps: Option<u32>,
    pub bitrate_kbps: Option<u32>,
    pub codec: Option<Codec>,
    pub monitor_index: Option<u32>,
    pub capture_system_audio: Option<bool>,
    pub capture_microphone: Option<bool>,
    pub output_dir: Option<String>,
    pub open_trimmer_after_save: Option<bool>,
    pub minimize_to_tray: Option<bool>,
    pub autostart_buffer: Option<bool>,
    pub play_save_sound: Option<bool>,
    pub hotkey_save: Option<String>,
    pub hotkey_save_2: Option<String>,
    pub hotkey_toggle: Option<String>,
    pub always_on_top: Option<bool>,
    pub auto_switch_profiles: Option<bool>,
    pub launch_at_startup: Option<bool>,
    pub startup_delay_seconds: Option<u32>,
    pub auto_cleanup_days: Option<u32>,
    pub organize_by_game: Option<bool>,
    pub autosave_on_game_exit: Option<bool>,
    pub rec_dot_enabled: Option<bool>,
    pub rec_dot_corner: Option<String>,
    pub rec_dot_color: Option<String>,
    pub privacy_pause_when_unfocused: Option<bool>,
    pub game_volume: Option<u32>,
    pub mic_volume: Option<u32>,
    pub adaptive_eco: Option<bool>,
    pub eco_battery_threshold_pct: Option<u32>,
    pub eco_ram_free_gbs: Option<u32>,
    pub share_upload_timeout_secs: Option<u32>,
    pub share_expiry: Option<String>,
}

#[tauri::command]
pub fn update_settings(
    state: State<'_, AppState>,
    app: AppHandle,
    patch: SettingsPatch,
) -> Result<Settings, String> {
    let mut s = state.settings.write();

    // Hotkeys must be re-registered with the OS before we persist them — if
    // another app owns the combo the whole patch fails and nothing is written.
    // Conflicts are rejected up front so one combo can never drive both actions.
    let next_save = patch.hotkey_save.as_deref().unwrap_or(&s.hotkey_save).trim();
    let next_save_2 = patch.hotkey_save_2.as_deref().unwrap_or(&s.hotkey_save_2).trim();
    let next_toggle = patch.hotkey_toggle.as_deref().unwrap_or(&s.hotkey_toggle).trim();
    if next_save.is_empty() {
        return Err("primary save hotkey cannot be empty".to_string());
    }
    if next_toggle.is_empty() {
        return Err("arm/disarm hotkey cannot be empty".to_string());
    }
    let sc_save = crate::hotkeys::validate(next_save)?;
    let sc_toggle = crate::hotkeys::validate(next_toggle)?;
    let sc_save_2 = if next_save_2.is_empty() {
        None
    } else {
        Some(crate::hotkeys::validate(next_save_2)?)
    };
    if sc_save == sc_toggle {
        return Err(format!("save and arm/disarm hotkeys cannot share '{next_save}'"));
    }
    if sc_save_2.as_ref() == Some(&sc_save) {
        return Err(format!("alternate save hotkey cannot match primary '{next_save}'"));
    }
    if sc_save_2.as_ref() == Some(&sc_toggle) {
        return Err(format!("alternate save hotkey cannot match arm/disarm '{next_toggle}'"));
    }
    if let Some(v) = patch.hotkey_save {
        let v = v.trim().to_string();
        crate::hotkeys::rebind(&app, &s.hotkey_save, &v)?;
        s.hotkey_save = v;
    }
    if let Some(v) = patch.hotkey_save_2 {
        let v = v.trim().to_string();
        crate::hotkeys::rebind(&app, &s.hotkey_save_2, &v)?;
        s.hotkey_save_2 = v;
    }
    if let Some(v) = patch.hotkey_toggle {
        let v = v.trim().to_string();
        crate::hotkeys::rebind(&app, &s.hotkey_toggle, &v)?;
        s.hotkey_toggle = v;
    }
    drop(s);
    crate::hotkeys::sync_hook_bindings(&app);
    let mut s = state.settings.write();

    if patch.buffer_seconds.is_some() || patch.target_fps.is_some()
        || patch.bitrate_kbps.is_some() || patch.codec.is_some() {
        *state.active_profile.lock() = None;
    }
    if let Some(v) = patch.buffer_seconds {
        s.buffer_seconds = v.clamp(5, 600);
        state.engine.set_buffer_seconds(s.buffer_seconds);
    }
    if let Some(v) = patch.target_fps {
        s.target_fps = v.clamp(24, 240);
    }
    if let Some(v) = patch.bitrate_kbps {
        s.bitrate_kbps = v.clamp(1_000, 150_000);
    }
    if let Some(v) = patch.codec {
        s.codec = v;
    }
    if let Some(v) = patch.monitor_index {
        s.monitor_index = v;
    }
    if let Some(v) = patch.capture_system_audio {
        s.capture_system_audio = v;
    }
    if let Some(v) = patch.capture_microphone {
        s.capture_microphone = v;
    }
    if let Some(v) = patch.output_dir {
        std::fs::create_dir_all(&v).map_err(|e| e.to_string())?;
        // Point the running engine at the new folder so the next Alt+C flush
        // lands where the gallery is scanning — no restart required.
        state.engine.set_output_dir(std::path::PathBuf::from(&v));
        s.output_dir = v;
    }
    if let Some(v) = patch.open_trimmer_after_save {
        s.open_trimmer_after_save = v;
    }
    if let Some(v) = patch.minimize_to_tray {
        s.minimize_to_tray = v;
    }
    if let Some(v) = patch.autostart_buffer {
        s.autostart_buffer = v;
    }
    if let Some(v) = patch.play_save_sound {
        s.play_save_sound = v;
    }
    if let Some(v) = patch.always_on_top {
        s.always_on_top = v;
    }
    if let Some(v) = patch.auto_switch_profiles {
        s.auto_switch_profiles = v;
    }
    if let Some(v) = patch.startup_delay_seconds {
        s.startup_delay_seconds = v.min(600);
    }
    if let Some(v) = patch.launch_at_startup {
        // Registry Run key lives with the OS; keep it in sync with the setting
        // so a corrupt settings.json can never leave an unwanted autostart.
        s.launch_at_startup = v;
        use tauri_plugin_autostart::ManagerExt;
        if v {
            if let Err(e) = app.autolaunch().enable() {
                return Err(format!("could not enable launch at startup: {e}"));
            }
        } else if let Err(e) = app.autolaunch().disable() {
            return Err(format!("could not disable launch at startup: {e}"));
        }
    }
    if let Some(v) = patch.auto_cleanup_days {
        s.auto_cleanup_days = v;
    }
    if let Some(v) = patch.organize_by_game {
        s.organize_by_game = v;
    }
    if let Some(v) = patch.autosave_on_game_exit {
        s.autosave_on_game_exit = v;
    }
    if let Some(v) = patch.rec_dot_enabled {
        s.rec_dot_enabled = v;
    }
    if let Some(ref c) = patch.rec_dot_corner {
        let valid = matches!(
            c.as_str(),
            "top-left" | "top-right" | "bottom-left" | "bottom-right"
        );
        if valid {
            s.rec_dot_corner = c.clone();
        }
    }
    if let Some(ref color) = patch.rec_dot_color {
        let trimmed = color.trim();
        let hex = trimmed.trim_start_matches('#');
        if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            s.rec_dot_color = format!("#{hex}");
        }
    }
    if let Some(v) = patch.privacy_pause_when_unfocused {
        s.privacy_pause_when_unfocused = v;
        // If privacy just turned on while no game is focused, gate the engine
        // immediately instead of waiting for the next 2 s foreground poll.
        // Turning it off un-gates right away too.
        if v {
            state.engine.set_privacy_gate(privacy_should_gate());
        } else {
            state.engine.set_privacy_gate(false);
        }
    }
    if let Some(v) = patch.game_volume {
        s.game_volume = v.clamp(0, 100);
        state.engine.set_audio_volumes(s.game_volume, s.mic_volume);
    }
    if let Some(v) = patch.mic_volume {
        s.mic_volume = v.clamp(0, 100);
        state.engine.set_audio_volumes(s.game_volume, s.mic_volume);
    }
    if let Some(v) = patch.adaptive_eco {
        s.adaptive_eco = v;
        // Re-evaluate immediately so enabling ECO reacts now, not at the next
        // poll. The deck applies the resulting buffer change itself.
    }
    if let Some(v) = patch.eco_battery_threshold_pct {
        s.eco_battery_threshold_pct = v.clamp(5, 100);
    }
    if let Some(v) = patch.eco_ram_free_gbs {
        s.eco_ram_free_gbs = v.clamp(1, 32);
    }
    if let Some(v) = patch.share_upload_timeout_secs {
        s.share_upload_timeout_secs = v.clamp(30, 3600);
    }
    if let Some(v) = patch.share_expiry {
        if !matches!(v.as_str(), "1h" | "12h" | "24h" | "72h") {
            return Err(format!("invalid share expiry '{v}'"));
        }
        s.share_expiry = v;
    }
    s.save()?;
    let updated = s.clone();
    drop(s);
    #[cfg(not(windows))]
    if let Some(pinned) = patch.always_on_top {
        crate::studio::set_pinned(&app, pinned);
    }
    #[cfg(windows)]
    if patch.rec_dot_enabled.is_some()
        || patch.rec_dot_corner.is_some()
        || patch.rec_dot_color.is_some()
    {
        crate::rec_dot::sync(&app);
    }
    Ok(updated)
}

/// Battery + RAM snapshot for the adaptive ECO capture mode. Cheap local
/// reads (one syscall each) — safe to poll every few seconds.
#[tauri::command]
pub fn get_power_state() -> Result<crate::power::PowerState, String> {
    crate::power::read_power_state()
}

// ---------------------------------------------------------------------------
// Clip metadata (favourites + tags)
// ---------------------------------------------------------------------------

/// Stars / unstars a clip (persisted in the sidecar store).
#[tauri::command]
pub fn set_clip_favorite(
    state: State<'_, AppState>,
    path: String,
    favorite: bool,
) -> Result<ClipMetaEntry, String> {
    if !std::path::Path::new(&path).exists() {
        return Err(format!("clip not found: {path}"));
    }
    state.clip_meta.lock().set_favorite(&path, favorite)
}

/// Replaces the custom tags of a clip (persisted in the sidecar store).
#[tauri::command]
pub fn set_clip_tags(
    state: State<'_, AppState>,
    path: String,
    tags: Vec<String>,
) -> Result<ClipMetaEntry, String> {
    if !std::path::Path::new(&path).exists() {
        return Err(format!("clip not found: {path}"));
    }
    state.clip_meta.lock().set_tags(&path, tags)
}

/// Privacy mode: tells the engine whether a game is currently focused. When
/// gated, the ring is cleared and capture stops feeding the encoder.
#[tauri::command]
pub fn set_privacy_gate(state: State<'_, AppState>, gate: bool) -> Result<(), String> {
    state.engine.set_privacy_gate(gate);
    Ok(())
}

/// Deletes clips older than `days` from the output folder. Returns how many
/// were removed so the UI can toast an exact count. Runs off the main thread.
#[tauri::command]
pub async fn cleanup_old_clips(state: State<'_, AppState>, days: u32) -> Result<u32, String> {
    let dir = state.output_dir();
    let days = days.max(1);
    let cutoff = chrono::Utc::now() - chrono::Duration::days(days as i64);
    tauri::async_runtime::spawn_blocking(move || {
        let clips = library::scan_directory(&dir, false).map_err(|e| e.to_string())?;
        let mut deleted = 0u32;
        for c in &clips {
            let created = chrono::DateTime::from_timestamp_millis(c.created_unix_ms as i64);
            if let Some(created) = created {
                if created < cutoff && library::delete_clip(Path::new(&c.path)).is_ok() {
                    deleted += 1;
                }
            }
        }
        Ok(deleted)
    })
    .await
    .map_err(|e| format!("cleanup task panicked: {e}"))?
}

// ---------------------------------------------------------------------------
// Capture profiles (per-game presets)
// ---------------------------------------------------------------------------

/// The game currently in the foreground, if any. The UI polls this at ~2 Hz
/// to drive profile auto-switching. Runs off the main thread because
/// `GetWindowTextW` sends a cross-process message that can block while a
/// hung foreground app ignores it.
#[tauri::command]
pub async fn get_foreground_game() -> Result<Option<ForegroundGame>, String> {
    tauri::async_runtime::spawn_blocking(crate::foreground::get_foreground_game)
        .await
        .map_err(|e| format!("foreground query panicked: {e}"))
}

#[tauri::command]
pub fn get_profiles(state: State<'_, AppState>) -> Result<Vec<CaptureProfile>, String> {
    Ok(state.settings.read().profiles.clone())
}

/// Creates or updates a profile (matched by `id`). Returns the full settings
/// so the UI can re-render from a single source of truth.
#[tauri::command]
pub fn save_profile(
    state: State<'_, AppState>,
    profile: CaptureProfile,
) -> Result<Settings, String> {
    let mut s = state.settings.write();
    let id = profile.id.trim().to_ascii_lowercase();
    if id.is_empty() {
        return Err("profile id cannot be empty".into());
    }
    let mut profile = profile;
    profile.id = id.clone();
    if profile.name.trim().is_empty() {
        profile.name = id.clone();
    } else {
        profile.name = profile.name.trim().to_string();
    }
    profile.buffer_seconds = profile.buffer_seconds.clamp(5, 600);
    profile.target_fps = profile.target_fps.clamp(24, 240);
    profile.bitrate_kbps = profile.bitrate_kbps.clamp(1_000, 150_000);

    if let Some(existing) = s.profiles.iter_mut().find(|p| p.id == id) {
        *existing = profile;
    } else {
        s.profiles.push(profile);
    }
    s.save()?;
    Ok(s.clone())
}

/// Removes a profile and any mappings that pointed at it.
#[tauri::command]
pub fn delete_profile(
    state: State<'_, AppState>,
    profile_id: String,
) -> Result<Settings, String> {
    let mut s = state.settings.write();
    let before = s.profiles.len();
    s.profiles.retain(|p| p.id != profile_id);
    if s.profiles.len() == before {
        return Err(format!("profile '{profile_id}' not found"));
    }
    s.profile_map.retain(|m| m.profile_id != profile_id);
    let mut active = state.active_profile.lock();
    if active.as_deref() == Some(profile_id.as_str()) {
        *active = None;
    }
    s.save()?;
    Ok(s.clone())
}

/// Replaces the whole exe → profile map. Rows with empty exes or unknown
/// profile ids are dropped; duplicate exes keep the first entry.
#[tauri::command]
pub fn set_profile_map(
    state: State<'_, AppState>,
    map: Vec<ProfileMapEntry>,
) -> Result<Settings, String> {
    let mut s = state.settings.write();
    let mut seen = std::collections::HashSet::new();
    let cleaned: Vec<ProfileMapEntry> = map
        .into_iter()
        .filter_map(|m| {
            let exe = m.exe_name.trim().to_ascii_lowercase();
            if exe.is_empty() || s.profile_by_id(&m.profile_id).is_none() {
                return None;
            }
            if !seen.insert(exe.clone()) {
                return None;
            }
            Some(ProfileMapEntry {
                profile_id: m.profile_id,
                exe_name: exe,
            })
        })
        .collect();
    s.profile_map = cleaned;
    s.save()?;
    Ok(s.clone())
}

/// Applies a profile right now: the buffer window changes live on the running
/// engine, fps/bitrate/codec are persisted and take effect on the next engine
/// start (same contract as the APPLY & RESTART ENGINE button).
#[tauri::command]
pub fn apply_profile(
    state: State<'_, AppState>,
    profile_id: String,
) -> Result<Settings, String> {
    let mut s = state.settings.write();
    let profile = s
        .profile_by_id(&profile_id)
        .cloned()
        .ok_or_else(|| format!("profile '{profile_id}' not found"))?;
    s.apply_profile_values(&profile);
    state.engine.set_buffer_seconds(s.buffer_seconds);
    s.save()?;
    *state.active_profile.lock() = Some(profile.id);
    Ok(s.clone())
}

#[tauri::command]
pub fn active_profile_id(state: State<'_, AppState>) -> Option<String> {
    state.active_profile.lock().clone()
}

#[tauri::command]
pub fn get_monitors() -> Result<Vec<MonitorInfo>, String> {
    Ok(enumerate_monitors())
}

#[tauri::command]
pub fn get_output_dir(state: State<'_, AppState>) -> Result<String, String> {
    Ok(state.settings.read().output_dir.clone())
}

/// Re-registers the save hotkey at runtime (kept for API symmetry; the UI goes
/// through `update_settings` so save + toggle rebind through the same path).
#[tauri::command]
pub fn set_save_hotkey(
    app: AppHandle,
    state: State<'_, AppState>,
    accelerator: String,
) -> Result<String, String> {
    let previous = state.settings.read().hotkey_save.clone();
    crate::hotkeys::rebind(&app, &previous, &accelerator)?;
    let mut s = state.settings.write();
    s.hotkey_save = accelerator.clone();
    s.save()?;
    Ok(accelerator)
}

/// Re-registers the arm/disarm hotkey at runtime.
#[tauri::command]
pub fn set_toggle_hotkey(
    app: AppHandle,
    state: State<'_, AppState>,
    accelerator: String,
) -> Result<String, String> {
    let previous = state.settings.read().hotkey_toggle.clone();
    crate::hotkeys::rebind(&app, &previous, &accelerator)?;
    let mut s = state.settings.write();
    s.hotkey_toggle = accelerator.clone();
    s.save()?;
    Ok(accelerator)
}

#[tauri::command]
pub async fn show_main_window(app: AppHandle) -> Result<(), String> {
    crate::studio::show(&app).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn hide_main_window(app: AppHandle) -> Result<(), String> {
    crate::studio::close(&app).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn quit_app(app: AppHandle) {
    app.exit(0);
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemReport {
    pub os: String,
    pub app_version: String,
    pub process_rss_bytes: u64,
    pub output_dir: String,
    pub monitors: Vec<MonitorInfo>,
}

#[tauri::command]
pub fn get_system_report(state: State<'_, AppState>) -> Result<SystemReport, String> {
    Ok(SystemReport {
        os: std::env::consts::OS.to_string(),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        process_rss_bytes: crate::media::recorder::process_rss_bytes(),
        output_dir: state.settings.read().output_dir.clone(),
        monitors: enumerate_monitors(),
    })
}

// ---------------------------------------------------------------------------
// Clipboard (CF_HDROP)
// ---------------------------------------------------------------------------

mod clipboard {
    use std::path::PathBuf;

    /// Multi-file CF_HDROP: a double-NUL terminated list of wide paths, each
    /// file its own NUL-terminated string. Discord / Explorer / Teams paste
    /// handlers read exactly this shape.
    #[cfg(all(windows, not(feature = "headless-sim")))]
    pub fn copy_files(paths: &[PathBuf]) -> Result<(), String> {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
        };
        use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
        use windows::Win32::System::Ole::CF_HDROP;
        use windows::Win32::UI::Shell::DROPFILES;

        for p in paths {
            if !p.exists() {
                return Err(format!("clip not found: {}", p.display()));
            }
        }

        let mut wide: Vec<u16> = Vec::new();
        for p in paths {
            wide.extend(p.as_os_str().encode_wide());
            wide.push(0);
        }
        wide.push(0); // second NUL terminates the whole list

        let header = std::mem::size_of::<DROPFILES>();
        let total = header + wide.len() * 2;

        unsafe {
            OpenClipboard(None).map_err(|e| format!("OpenClipboard: {e}"))?;
            let result = (|| -> Result<(), String> {
                EmptyClipboard().map_err(|e| format!("EmptyClipboard: {e}"))?;
                let hmem =
                    GlobalAlloc(GMEM_MOVEABLE, total).map_err(|e| format!("GlobalAlloc: {e}"))?;
                let ptr = GlobalLock(hmem);
                if ptr.is_null() {
                    return Err("GlobalLock returned null".into());
                }
                std::ptr::write_bytes(ptr as *mut u8, 0, total);
                let df = ptr as *mut DROPFILES;
                (*df).pFiles = header as u32;
                (*df).fWide = true.into();
                std::ptr::copy_nonoverlapping(
                    wide.as_ptr(),
                    (ptr as *mut u8).add(header) as *mut u16,
                    wide.len(),
                );
                let _ = GlobalUnlock(hmem);
                SetClipboardData(CF_HDROP.0 as u32, HANDLE(hmem.0))
                    .map_err(|e| format!("SetClipboardData: {e}"))?;
                Ok(())
            })();
            let _ = CloseClipboard();
            result
        }
    }

    #[cfg(any(not(windows), feature = "headless-sim"))]
    pub fn copy_files(paths: &[PathBuf]) -> Result<(), String> {
        for p in paths {
            if !p.exists() {
                return Err(format!("clip not found: {}", p.display()));
            }
        }
        let names: Vec<String> = paths
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        log::info!("[clipflow] (stub) copied {} to clipboard", names.join(", "));
        Ok(())
    }
}

#[tauri::command]
pub fn simulate_device_loss(state: State<'_, AppState>) {
    state.engine.simulate_device_loss();
}

#[tauri::command]
pub fn set_window_backdrop(app: AppHandle, mode: String) -> Result<(), String> {
    use tauri::window::{Effect, EffectsBuilder};
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "main window not open".to_string())?;
    let effects = match mode.as_str() {
        "micaDark" => Some(EffectsBuilder::new().effect(Effect::MicaDark).build()),
        "tabbedDark" => Some(EffectsBuilder::new().effect(Effect::TabbedDark).build()),
        "none" => None,
        other => return Err(format!("unknown backdrop mode: {other}")),
    };
    window.set_effects(effects).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_mini_mode(app: AppHandle, mini: bool) -> Result<(), String> {
    use tauri::{LogicalSize, PhysicalPosition};
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "main window not open".to_string())?;
    if window.is_maximized().unwrap_or(false) {
        let _ = window.unmaximize();
    }
    if mini {
        let _ = window.set_min_size(Some(LogicalSize::new(320.0_f64, 420.0_f64)));
        let _ = window.set_size(LogicalSize::new(360.0_f64, 540.0_f64));
        if let Ok(Some(monitor)) = window.current_monitor() {
            let work = monitor.work_area();
            let scale = monitor.scale_factor();
            let w_px = (360.0 * scale).round() as i32;
            let h_px = (540.0 * scale).round() as i32;
            let margin = (12.0 * scale).round() as i32;
            let x = work.position.x + work.size.width as i32 - w_px - margin;
            let y = work.position.y + work.size.height as i32 - h_px - margin;
            let _ = window.set_position(PhysicalPosition::new(
                x.max(work.position.x),
                y.max(work.position.y),
            ));
        }
    } else {
        let _ = window.set_min_size(Some(LogicalSize::new(1040.0_f64, 680.0_f64)));
        let _ = window.set_size(LogicalSize::new(1280.0_f64, 820.0_f64));
        let _ = window.center();
    }
    Ok(())
}

pub const EVT_SHARE_UPLOAD: &str = "clipflow://share-upload";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareUploadProgress {
    pub job_id: String,
    pub source_path: String,
    pub file_name: String,
    pub stage: String,
    pub percent: u8,
    pub url: Option<String>,
    pub error: Option<String>,
    pub clips_changed: bool,
}

fn emit_share(app: &AppHandle, payload: ShareUploadProgress) {
    let _ = app.emit(EVT_SHARE_UPLOAD, payload);
}

fn curl_bar_percent(segment: &str) -> Option<u8> {
    let s = segment.trim_matches(['\r', '\n']);
    if s.is_empty() || !s.chars().all(|c| c == '#' || c == ' ') {
        return None;
    }
    let total = s.chars().count();
    let done = s.chars().filter(|c| *c == '#').count();
    Some(((done * 100) / total) as u8)
}

fn run_litterbox_upload(
    canonical: &Path,
    expiry: &str,
    timeout_secs: u32,
    mut on_percent: impl FnMut(u8),
) -> Result<String, String> {
    use std::io::Read;

    let raw_path = canonical.to_string_lossy();
    let clean_path = raw_path.strip_prefix(r"\\?\").unwrap_or(&raw_path);
    let curl = std::env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join("System32").join("curl.exe"))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("curl.exe"));
    let mut cmd = std::process::Command::new(curl);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let file_arg = format!("fileToUpload=@{clean_path}");
    let mut child = cmd
        .args([
            "--fail",
            "--progress-bar",
            "--max-time",
            &timeout_secs.max(30).to_string(),
            "-F",
            "reqtype=fileupload",
            "-F",
            &format!("time={expiry}"),
            "-F",
            &file_arg,
            "https://litterbox.catbox.moe/resources/internals/api.php",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("upload failed to start: {e}"))?;

    let mut stderr_tail = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let mut chunk = [0u8; 2048];
        let mut last_pct = None;
        while let Ok(n) = stderr.read(&mut chunk) {
            if n == 0 {
                break;
            }
            stderr_tail.push_str(&String::from_utf8_lossy(&chunk[..n]));
            while let Some(idx) = stderr_tail.find(['\r', '\n']) {
                let segment: String = stderr_tail.drain(..=idx).collect();
                if let Some(pct) = curl_bar_percent(&segment.trim_end_matches(['\r', '\n'])) {
                    if last_pct != Some(pct) {
                        last_pct = Some(pct);
                        on_percent(pct);
                    }
                }
            }
            if stderr_tail.len() > 8192 {
                let keep = stderr_tail.split(['\r', '\n']).next_back().unwrap_or("").to_string();
                stderr_tail = keep;
            }
        }
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("upload wait failed: {e}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let tail_err = stderr_tail.trim();
        return Err(if !err.is_empty() {
            err
        } else if !tail_err.is_empty() {
            tail_err.to_string()
        } else {
            "upload failed — check connection".to_string()
        });
    }
    let url = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !url.starts_with("https://") {
        return Err(format!("unexpected response: {url}"));
    }
    Ok(url)
}

fn valid_share_expiry(value: &str) -> Result<String, String> {
    match value {
        "1h" | "12h" | "24h" | "72h" => Ok(value.to_string()),
        other => Err(format!("invalid expiry '{other}' (expected 1h, 12h, 24h, or 72h)")),
    }
}

/// Starts trim (if a range is given) + Litterbox upload off the UI thread and
/// returns immediately. Progress, completion and errors arrive on EVT_SHARE_UPLOAD.
#[tauri::command]
pub fn start_share_upload(
    state: State<'_, AppState>,
    app: AppHandle,
    path: String,
    start_time: Option<f32>,
    end_time: Option<f32>,
    expiry: Option<String>,
) -> Result<String, String> {
    static NEXT_UPLOAD_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let root = state.output_dir();
    let target = PathBuf::from(&path);
    let canonical = library_preview_file(&root, &target)?;
    let settings = state.settings.read();
    let timeout_secs = settings.share_upload_timeout_secs;
    let expiry = valid_share_expiry(expiry.as_deref().unwrap_or(&settings.share_expiry))?;
    drop(settings);

    let source_path = canonical.to_string_lossy().to_string();
    let file_name = canonical
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "clip.mp4".into());
    let job_id = format!(
        "upload-{}",
        NEXT_UPLOAD_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let job_for_thread = job_id.clone();
    let range = match (start_time, end_time) {
        (Some(s), Some(e)) if e > s + 0.01 => Some((s.max(0.0), e)),
        _ => None,
    };

    std::thread::spawn(move || {
        let make_payload = |stage: &str, percent: u8, url: Option<String>, error: Option<String>, clips_changed: bool| {
            ShareUploadProgress {
                job_id: job_for_thread.clone(),
                source_path: source_path.clone(),
                file_name: file_name.clone(),
                stage: stage.to_string(),
                percent,
                url,
                error,
                clips_changed,
            }
        };
        let mut upload_path = target.clone();
        if let Some((s, e)) = range {
            emit_share(&app, make_payload("trimming", 0, None, None, false));
            let dest = library::suggested_trim_path(&target);
            match library::trim_stream_copy(&target, &dest, s, e) {
                Ok(res) => upload_path = PathBuf::from(res.path),
                Err(err) => {
                    emit_share(&app, make_payload("error", 0, None, Some(err.to_string()), false));
                    return;
                }
            }
        }
        emit_share(&app, make_payload("uploading", 0, None, None, range.is_some()));
        let mut last_pct = 0u8;
        let result = run_litterbox_upload(&upload_path, &expiry, timeout_secs, |pct| {
            last_pct = pct;
            emit_share(&app, make_payload("uploading", pct, None, None, false));
        });
        match result {
            Ok(url) => emit_share(&app, make_payload("done", last_pct.max(100), Some(url), None, false)),
            Err(err) => emit_share(&app, make_payload("error", last_pct, None, Some(err), false)),
        }
    });

    Ok(job_id)
}

/// Uploads a local clip to Litterbox (free, zero-account, up to 1 GB, auto-expiring)
/// and returns the direct MP4 URL so users can bypass Discord's upload limit in 1 click.
#[tauri::command]
pub async fn upload_temp_link(
    state: State<'_, AppState>,
    path: String,
    expiry: Option<String>,
) -> Result<String, String> {
    let root = state.output_dir();
    let (timeout_secs, expiry) = {
        let settings = state.settings.read();
        (
            settings.share_upload_timeout_secs,
            valid_share_expiry(expiry.as_deref().unwrap_or(&settings.share_expiry))?,
        )
    };
    let target = PathBuf::from(&path);

    tauri::async_runtime::spawn_blocking(move || {
        let canonical = library_preview_file(&root, &target)?;
        run_litterbox_upload(&canonical, &expiry, timeout_secs, |_| {})
    })
    .await
    .map_err(|e| format!("upload task panicked: {e}"))?
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    #[test]
    fn preview_grants_only_individual_library_videos_in_the_selected_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("recordings");
        let game = root.join("game");
        std::fs::create_dir_all(&game).unwrap();
        let video = game.join("clip.MP4");
        std::fs::write(&video, b"fixture").unwrap();
        assert_eq!(super::library_preview_file(&root, &video).unwrap(), video.canonicalize().unwrap());
        let outside = dir.path().join("unrelated.mp4");
        std::fs::write(&outside, b"fixture").unwrap();
        assert!(super::library_preview_file(&root, &root.join("..").join("unrelated.mp4")).is_err());
        let other = root.join("settings.json");
        std::fs::write(&other, b"{}").unwrap();
        assert!(super::library_preview_file(&root, &other).is_err());
        assert!(super::library_preview_file(&root, &game.join("missing.mp4")).is_err());
    }

    #[test]
    fn snapshot_replacement_publishes_complete_bytes_and_cleans_up_failed_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.png");
        super::write_snapshot(dir.path(), &path, b"old image").unwrap();
        super::write_snapshot(dir.path(), &path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert!(super::write_snapshot(dir.path(), dir.path(), b"unpublishable").is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
    }

    use super::split_at_seconds;

    #[test]
    fn session_totals_survive_history_eviction() {
        let mut session = super::SaveSession::default();
        for i in 1..=24 {
            session.record(i * 10, i as f32);
        }
        assert_eq!((session.saves, session.bytes), (24, 3000));
        assert_eq!(session.flush_history.len(), 20);
        assert_eq!(session.flush_history.front(), Some(&5.0));
        assert_eq!(session.flush_history.back(), Some(&24.0));
    }

    #[test]
    fn rejects_clips_too_short_to_split() {
        // 0.4 s is the minimum *total* length: it cannot produce two real
        // halves, and everything shorter is rejected too.
        assert!(split_at_seconds(0.4, 0.2).is_err());
        assert!(split_at_seconds(0.3, 0.1).is_err());
        assert!(split_at_seconds(0.0, 0.0).is_err());
    }

    #[test]
    fn passes_through_playheads_inside_the_media() {
        assert_eq!(split_at_seconds(10.0, 5.0).unwrap(), 5.0);
        assert_eq!(split_at_seconds(60.0, 30.0).unwrap(), 30.0);
        assert_eq!(split_at_seconds(10.0, 3.14159).unwrap(), 3.14159);
    }

    #[test]
    fn clamps_playhead_to_a_minimum_half_length() {
        // At the very start -> pushed to 0.2 s so part A is non-empty.
        assert_eq!(split_at_seconds(10.0, 0.0).unwrap(), 0.2);
        assert_eq!(split_at_seconds(10.0, -5.0).unwrap(), 0.2);
        // At/after the end -> pushed to duration - 0.2 s so part B is non-empty.
        assert_eq!(split_at_seconds(10.0, 9.9).unwrap(), 9.8);
        assert_eq!(split_at_seconds(10.0, 999.0).unwrap(), 9.8);
    }

    #[test]
    fn parses_curl_progress_bar_lines() {
        assert_eq!(super::curl_bar_percent("\r#####     "), Some(50));
        assert_eq!(super::curl_bar_percent("##########"), Some(100));
        assert_eq!(super::curl_bar_percent("curl: (28) timed out"), None);
    }

    #[test]
    fn clamp_keeps_both_halves_inside_the_media() {
        // Whatever the playhead, both halves must be within [0, duration].
        for at in [-100.0, -0.1, 0.0, 0.2, 1.0, 5.0, 9.8, 10.0, 100.0] {
            let cut = split_at_seconds(10.0, at).unwrap();
            assert!(cut >= 0.2, "cut {cut} below 0.2");
            assert!(cut <= 9.8, "cut {cut} above duration - 0.2");
        }
    }
}
