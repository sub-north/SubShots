//! ClipFlow capture engine.
//!
//! Pipeline (all GPU resident, zero CPU readback of pixel data):
//!
//! ```text
//!  IDXGIOutputDuplication ──► ID3D11Texture2D (B8G8R8A8)
//!            │
//!            ├─► ID3D11VideoProcessor  (BGRA ➜ NV12, scale, full/limited range)
//!            │
//!            └─► IMFTransform (hardware H.264/HEVC MFT: NVENC / AMF / QSV)
//!                        │
//!                        └─► EncodedPacket ──► RollingRingBuffer (Arc<[u8]>)
//!                                                        │
//!                          Alt+C ──────────────────────► IMFSinkWriter ➜ .mp4
//! ```
//!
//! Design notes
//! * The ring buffer stores **already encoded** H.264 access units, which is why
//!   120 s of 1080p60 costs ~90 MB of RAM at 6 Mbit/s instead of ~45 GB of raw
//!   BGRA. Idle footprint (buffer disarmed) stays below 20 MB.
//! * Every frame payload lives behind an `Arc<[u8]>`, so flushing the buffer to
//!   disk is a pointer-copy snapshot: the capture thread is blocked for tens of
//!   microseconds, not milliseconds.
//! * All DXGI/D3D11 error paths funnel through [`is_device_lost`] and trigger a
//!   full, allocation-free-ish rebuild of the graphics stack while keeping the
//!   already-captured history intact.

#![allow(clippy::too_many_arguments)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Public data model (mirrored 1:1 by `src/lib/types.ts` on the frontend)
// ---------------------------------------------------------------------------

/// 100-nanosecond units: the native Media Foundation time base.
pub const HNS_PER_SECOND: i64 = 10_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EncoderVendor {
    Nvenc,
    AmdAmf,
    IntelQsv,
    MediaFoundationSoftware,
    Unavailable,
}

impl EncoderVendor {
    pub fn label(self) -> &'static str {
        match self {
            EncoderVendor::Nvenc => "NVIDIA NVENC",
            EncoderVendor::AmdAmf => "AMD AMF (VCE)",
            EncoderVendor::IntelQsv => "Intel Quick Sync",
            EncoderVendor::MediaFoundationSoftware => "Media Foundation (software)",
            EncoderVendor::Unavailable => "Unavailable",
        }
    }

    /// Hardware MFTs get the low-latency + async unlock treatment.
    pub fn is_hardware(self) -> bool {
        matches!(
            self,
            EncoderVendor::Nvenc | EncoderVendor::AmdAmf | EncoderVendor::IntelQsv
        )
    }

    fn from_friendly_name(name: &str) -> Self {
        let n = name.to_ascii_lowercase();
        if n.contains("nvidia") || n.contains("nvenc") {
            EncoderVendor::Nvenc
        } else if n.contains("amd") || n.contains("amf") || n.contains("radeon") {
            EncoderVendor::AmdAmf
        } else if n.contains("intel") || n.contains("quick sync") || n.contains("qsv") {
            EncoderVendor::IntelQsv
        } else {
            EncoderVendor::MediaFoundationSoftware
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncoderInfo {
    pub vendor: EncoderVendor,
    pub friendly_name: String,
    pub codec: String,
    pub hardware: bool,
    pub adapter_name: String,
    pub dedicated_vram_mb: u64,
}

impl Default for EncoderInfo {
    fn default() -> Self {
        Self {
            vendor: EncoderVendor::Unavailable,
            friendly_name: "Not initialised".into(),
            codec: "H.264".into(),
            hardware: false,
            adapter_name: "—".into(),
            dedicated_vram_mb: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Codec {
    H264,
    Hevc,
    Av1,
}

impl Codec {
    pub fn as_str(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::Hevc => "H.265",
            Codec::Av1 => "AV1",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecorderConfig {
    pub buffer_seconds: u32,
    pub target_fps: u32,
    /// 0 = native monitor resolution.
    pub width: u32,
    pub height: u32,
    pub bitrate_kbps: u32,
    pub codec: Codec,
    pub monitor_index: u32,
    pub capture_system_audio: bool,
    pub capture_microphone: bool,
    /// Mix balance for the *system* audio source, 0-100 (100 = unity gain).
    pub game_volume: u32,
    /// Mix balance for the microphone source, 0-100 (100 = unity gain).
    pub mic_volume: u32,
    pub output_dir: PathBuf,
    /// Per-game subfolder the next flush lands in (None = output root).
    pub output_subfolder: Option<String>,
}

impl Default for RecorderConfig {
    fn default() -> Self {
        Self {
            buffer_seconds: 60,
            target_fps: 60,
            width: 0,
            height: 0,
            bitrate_kbps: 12_000,
            codec: Codec::Hevc,
            monitor_index: 0,
            capture_system_audio: true,
            capture_microphone: false,
            game_volume: 100,
            mic_volume: 100,
            output_dir: default_output_dir(),
            output_subfolder: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EngineState {
    Idle,
    Starting,
    Buffering,
    Flushing,
    Recovering,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineStats {
    pub state: EngineState,
    pub encoder: EncoderInfo,
    pub width: u32,
    pub height: u32,
    pub target_fps: u32,
    /// Configured encode bitrate (kbps) — shown on the HUD / deck.
    pub bitrate_kbps: u32,
    pub capture_fps: f32,
    pub buffer_seconds: u32,
    pub buffered_seconds: f32,
    pub ring_bytes: u64,
    pub ring_frames: u32,
    pub process_rss_bytes: u64,
    pub encode_ms_avg: f32,
    pub gpu_submit_ms_avg: f32,
    pub dropped_frames: u64,
    pub device_resets: u32,
    pub audio_system: bool,
    pub audio_mic: bool,
    pub audio_drift_ms: f32,
    /// `Some(reason)` when the WASAPI/AAC audio path could not produce audio
    /// (e.g. the render device is held in exclusive mode by a game). Null when
    /// audio is healthy or disabled. The UI surfaces this on the deck.
    pub audio_error: Option<String>,
    /// Privacy mode: a game is *not* in the foreground, so the engine is
    /// dropping frames and no gameplay is accumulating in the ring buffer.
    pub privacy_active: bool,
    pub uptime_seconds: u64,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipWriteResult {
    pub path: String,
    pub file_name: String,
    pub duration_seconds: f32,
    pub size_bytes: u64,
    pub flush_ms: f32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub has_audio: bool,
}

/// Anything that can go wrong in the engine. Converted to a plain `String` at
/// the IPC boundary so the frontend never has to know about HRESULTs.
#[derive(Debug, thiserror::Error)]
pub enum RecorderError {
    #[error("capture engine is not running")]
    NotRunning,
    #[error("capture engine is already running")]
    AlreadyRunning,
    #[error("no frames in the rolling buffer yet")]
    EmptyBuffer,
    #[error("no compatible hardware encoder found (need NVENC, AMD AMF or Intel QSV)")]
    NoEncoder,
    #[error("monitor index {0} does not exist")]
    NoSuchMonitor(u32),
    #[error("graphics device lost and could not be recreated: {0}")]
    DeviceLost(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("windows api error: {0}")]
    Win(String),
    #[error("{0}")]
    Other(String),
}

pub type RResult<T> = Result<T, RecorderError>;

impl From<std::io::Error> for RecorderError {
    fn from(e: std::io::Error) -> Self {
        RecorderError::Io(e.to_string())
    }
}

// ---------------------------------------------------------------------------
// Rolling ring buffer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Video,
    Audio,
}

/// One encoded access unit. `data` is an `Arc<[u8]>` so a full-buffer snapshot
/// is O(n) pointer copies rather than O(bytes) memcpy.
#[derive(Clone)]
pub struct EncodedPacket {
    pub track: TrackKind,
    pub data: Arc<[u8]>,
    /// Presentation timestamp in 100 ns units on the shared engine clock.
    pub pts_hns: i64,
    pub duration_hns: i64,
    pub keyframe: bool,
    /// Bumped whenever the graphics device is recreated; the muxer never emits
    /// packets from two different generations in one file.
    pub generation: u32,
}

impl EncodedPacket {
    #[inline]
    fn heap_size(&self) -> usize {
        self.data.len() + std::mem::size_of::<EncodedPacket>()
    }
}

/// Fixed-duration FIFO of encoded packets.
///
/// Eviction is GOP aligned: we never leave a buffer whose first video packet is
/// a delta frame, otherwise the flushed MP4 would start with macro-block soup.
pub struct RollingRingBuffer {
    video: VecDeque<EncodedPacket>,
    audio: VecDeque<EncodedPacket>,
    window_hns: i64,
    hard_byte_cap: usize,
    bytes: usize,
    // Odd generations are gated. Both gate transitions invalidate queued audio.
    privacy_epoch: u64,
}

impl RollingRingBuffer {
    pub fn new(window_seconds: u32, hard_byte_cap_mb: usize) -> Self {
        Self {
            video: VecDeque::with_capacity(window_seconds as usize * 120),
            audio: VecDeque::with_capacity(window_seconds as usize * 60),
            window_hns: window_seconds as i64 * HNS_PER_SECOND,
            hard_byte_cap: hard_byte_cap_mb * 1024 * 1024,
            bytes: 0,
            privacy_epoch: 0,
        }
    }

    pub fn set_window(&mut self, window_seconds: u32) {
        self.window_hns = window_seconds as i64 * HNS_PER_SECOND;
        self.prune();
    }

    pub fn push(&mut self, pkt: EncodedPacket) {
        if self.privacy_epoch % 2 != 0 {
            return;
        }
        // A delta is unusable after a device reset or if the memory limit
        // evicted the entire last GOP. Resume with the next random access unit.
        if pkt.track == TrackKind::Video && !pkt.keyframe
            && self.video.back().map(|p| p.generation) != Some(pkt.generation)
        {
            return;
        }
        self.bytes += pkt.heap_size();
        match pkt.track {
            TrackKind::Video => self.video.push_back(pkt),
            TrackKind::Audio => self.audio.push_back(pkt),
        }
        self.prune();
    }

    fn newest_pts(&self) -> i64 {
        self.video.back().map(|p| p.pts_hns).unwrap_or(0)
    }

    /// Drop whole GOPs from the front until the window (and the hard byte cap)
    /// is satisfied.
    fn prune(&mut self) {
        let newest = self.newest_pts();
        let cutoff = newest - self.window_hns;

        loop {
            // Keep the keyframe immediately before the requested start; a
            // steady 180 s buffer should retain the full requested duration.
            let over_time = self.video.iter().skip(1)
                .take_while(|p| p.pts_hns <= cutoff)
                .any(|p| p.keyframe);
            let over_bytes = self.bytes > self.hard_byte_cap;
            if !(over_time || over_bytes) || self.video.is_empty() {
                break;
            }

            // Pop the leading GOP: the current key frame plus every delta frame
            // that depends on it.
            if let Some(front) = self.video.pop_front() {
                self.bytes -= front.heap_size().min(self.bytes);
            }
            while let Some(next) = self.video.front() {
                if next.keyframe {
                    break;
                }
                let p = self.video.pop_front().unwrap();
                self.bytes -= p.heap_size().min(self.bytes);
            }
            self.prune_audio();
        }

        self.prune_audio();
    }

    fn prune_audio(&mut self) {
        // Preserve at most 200 ms of lead-in while waiting for a first keyframe.
        let oldest_video = self.video.front().or_else(|| self.audio.back());
        let audio_cutoff = oldest_video.map_or(i64::MIN, |p| p.pts_hns - HNS_PER_SECOND / 5);
        while let Some(front) = self.audio.front() {
            if front.pts_hns >= audio_cutoff && (self.bytes <= self.hard_byte_cap || !self.video.is_empty()) {
                break;
            }
            let p = self.audio.pop_front().unwrap();
            self.bytes -= p.heap_size().min(self.bytes);
        }
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn video_frames(&self) -> usize {
        self.video.len()
    }

    pub fn span_seconds(&self) -> f32 {
        match (self.video.front(), self.video.back()) {
            (Some(a), Some(b)) => ((b.pts_hns + b.duration_hns - a.pts_hns) as f64
                / HNS_PER_SECOND as f64) as f32,
            _ => 0.0,
        }
    }

    pub fn clear(&mut self) {
        self.video.clear();
        self.audio.clear();
        self.bytes = 0;
    }

    pub(super) fn privacy_epoch(&self) -> u64 {
        self.privacy_epoch
    }

    fn set_privacy_gate(&mut self, gated: bool) {
        if (self.privacy_epoch % 2 != 0) != gated {
            self.privacy_epoch = self.privacy_epoch.wrapping_add(1);
            if gated {
                self.clear();
            }
        }
    }

    /// Cheap snapshot used by the Alt+C flush. Only the newest `generation`
    /// survives and the video track always starts on a key frame.
    pub fn snapshot(&self, max_seconds: Option<f32>) -> (Vec<EncodedPacket>, Vec<EncodedPacket>) {
        if self.video.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let generation = self.video.back().map(|p| p.generation).unwrap_or(0);
        let newest = self.newest_pts();
        let lower_bound = match max_seconds {
            Some(s) => newest - (s as f64 * HNS_PER_SECOND as f64) as i64,
            None => i64::MIN,
        };

        // Find the first key frame at or after the lower bound (walking back so
        // we keep as much history as the user asked for).
        let mut start_idx = 0usize;
        for (i, p) in self.video.iter().enumerate() {
            if p.generation == generation && p.keyframe && p.pts_hns >= lower_bound {
                start_idx = i;
                break;
            }
            if p.generation == generation && p.keyframe {
                start_idx = i; // keep the newest key frame that is still older
            }
        }

        let video: Vec<EncodedPacket> = self
            .video
            .iter()
            .skip(start_idx)
            .filter(|p| p.generation == generation)
            .cloned()
            .collect();

        let audio_start = video.first().map(|p| p.pts_hns).unwrap_or(0);
        let audio_end = video.last().map_or(0, |p| p.pts_hns + p.duration_hns);
        let audio: Vec<EncodedPacket> = self
            .audio
            .iter()
            .filter(|p| p.generation == generation && p.pts_hns + p.duration_hns > audio_start && p.pts_hns < audio_end)
            .cloned()
            .collect();

        (video, audio)
    }
}

// ---------------------------------------------------------------------------
// Shared engine state
// ---------------------------------------------------------------------------

struct SharedState {
    running: AtomicBool,
    stop_requested: AtomicBool,
    pub(super) force_device_reset: AtomicBool,
    /// Set by the frontend when privacy mode is on and no game has focus: the
    /// capture thread stops feeding the encoder, so the ring can never hold
    /// desktop footage.
    privacy_gate: AtomicBool,
    generation: Arc<AtomicU32>,
    dropped_frames: AtomicU64,
    device_resets: AtomicU32,
    frames_encoded: AtomicU64,
    encode_ns_total: AtomicU64,
    submit_ns_total: AtomicU64,
    started_at: Mutex<Option<Instant>>,
    state: RwLock<EngineState>,
    last_error: RwLock<Option<String>>,
    encoder: RwLock<EncoderInfo>,
    dimensions: RwLock<(u32, u32)>,
    capture_fps: RwLock<f32>,
    audio_drift_ms: RwLock<f32>,
    /// Shared with the audio thread, hence the `Arc`.
    ring: Arc<Mutex<RollingRingBuffer>>,
}

impl SharedState {
    fn new(cfg: &RecorderConfig) -> Self {
        Self {
            running: AtomicBool::new(false),
            stop_requested: AtomicBool::new(false),
            force_device_reset: AtomicBool::new(false),
            privacy_gate: AtomicBool::new(false),
            generation: Arc::new(AtomicU32::new(1)),
            dropped_frames: AtomicU64::new(0),
            device_resets: AtomicU32::new(0),
            frames_encoded: AtomicU64::new(0),
            encode_ns_total: AtomicU64::new(0),
            submit_ns_total: AtomicU64::new(0),
            started_at: Mutex::new(None),
            state: RwLock::new(EngineState::Idle),
            last_error: RwLock::new(None),
            encoder: RwLock::new(EncoderInfo::default()),
            dimensions: RwLock::new((0, 0)),
            capture_fps: RwLock::new(0.0),
            audio_drift_ms: RwLock::new(0.0),
            ring: Arc::new(Mutex::new(RollingRingBuffer::new(
                cfg.buffer_seconds,
                ring_cap_mb(cfg.buffer_seconds, cfg.bitrate_kbps),
            ))),
        }
    }

    fn set_state(&self, s: EngineState) {
        *self.state.write() = s;
    }

    fn fail(&self, msg: impl Into<String>) {
        let msg = msg.into();
        log::error!("[clipflow::recorder] {msg}");
        *self.last_error.write() = Some(msg);
        self.set_state(EngineState::Error);
    }
}

fn ring_cap_mb(buffer_seconds: u32, bitrate_kbps: u32) -> usize {
    // 1.6x head room over the nominal bitrate covers VBV overshoot on scene
    // cuts. Clamped so a mis-typed config can never eat the machine's RAM.
    let nominal = (buffer_seconds as u64 * bitrate_kbps as u64) / 8 / 1024;
    ((nominal as f64 * 1.6) as usize).clamp(24, 1536)
}

pub fn default_output_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            return PathBuf::from(profile).join("Videos").join("Sub Shots");
        }
    }
    std::env::temp_dir().join("Sub Shots")
}

// ---------------------------------------------------------------------------
// CaptureEngine - the public facade used by `commands.rs`
// ---------------------------------------------------------------------------

pub struct CaptureEngine {
    shared: Arc<SharedState>,
    export: Mutex<()>,
    config: RwLock<RecorderConfig>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    audio: Mutex<Option<crate::media::audio::AudioCapture>>,
    /// Written by the audio thread: the reason audio is unavailable, if any.
    audio_error: Arc<parking_lot::Mutex<Option<String>>>,
    /// Live mix levels (permille, 0-1000) shared with the audio thread.
    game_gain: Arc<AtomicU32>,
    mic_gain: Arc<AtomicU32>,
    /// Set by the muxer thread once the first flush produced a valid header.
    video_format: Arc<Mutex<Option<VideoFormatHeader>>>,
}

/// Everything the muxer needs to describe the elementary stream without
/// re-negotiating with the encoder (SPS/PPS live in `sequence_header`).
#[derive(Clone, Default)]
pub struct VideoFormatHeader {
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub bitrate: u32,
    pub profile: u32,
    pub codec: u8, // 0 = H.264, 1 = HEVC, 2 = AV1
    pub sequence_header: Vec<u8>,
}

impl CaptureEngine {
    pub fn new() -> Self {
        let cfg = RecorderConfig::default();
        Self {
            shared: Arc::new(SharedState::new(&cfg)),
            export: Mutex::new(()),
            config: RwLock::new(cfg),
            worker: Mutex::new(None),
            audio: Mutex::new(None),
            audio_error: Arc::new(parking_lot::Mutex::new(None)),
            game_gain: Arc::new(AtomicU32::new(1000)),
            mic_gain: Arc::new(AtomicU32::new(1000)),
            video_format: Arc::new(Mutex::new(None)),
        }
    }

    pub fn config(&self) -> RecorderConfig {
        self.config.read().clone()
    }

    pub fn is_running(&self) -> bool {
        self.shared.running.load(Ordering::Acquire)
    }

    pub fn stats(&self) -> EngineStats {
        let cfg = self.config.read().clone();
        let ring = self.shared.ring.lock();
        let frames = self.shared.frames_encoded.load(Ordering::Relaxed).max(1);
        let (w, h) = *self.shared.dimensions.read();

        let state = *self.shared.state.read();
        EngineStats {
            state: if state == EngineState::Buffering && self.export.is_locked() {
                EngineState::Flushing
            } else {
                state
            },
            encoder: self.shared.encoder.read().clone(),
            width: w,
            height: h,
            target_fps: cfg.target_fps,
            bitrate_kbps: cfg.bitrate_kbps,
            capture_fps: *self.shared.capture_fps.read(),
            buffer_seconds: cfg.buffer_seconds,
            buffered_seconds: ring.span_seconds(),
            ring_bytes: ring.bytes() as u64,
            ring_frames: ring.video_frames() as u32,
            process_rss_bytes: process_rss_bytes(),
            encode_ms_avg: (self.shared.encode_ns_total.load(Ordering::Relaxed) as f64
                / frames as f64
                / 1.0e6) as f32,
            gpu_submit_ms_avg: (self.shared.submit_ns_total.load(Ordering::Relaxed) as f64
                / frames as f64
                / 1.0e6) as f32,
            dropped_frames: self.shared.dropped_frames.load(Ordering::Relaxed),
            device_resets: self.shared.device_resets.load(Ordering::Relaxed),
            audio_system: cfg.capture_system_audio,
            audio_mic: cfg.capture_microphone,
            audio_drift_ms: *self.shared.audio_drift_ms.read(),
            audio_error: self.audio_error.lock().clone(),
            privacy_active: self.shared.privacy_gate.load(Ordering::Acquire),
            uptime_seconds: self
                .shared
                .started_at
                .lock()
                .map(|t| t.elapsed().as_secs())
                .unwrap_or(0),
            last_error: self.shared.last_error.read().clone(),
        }
    }

    /// Boots the whole pipeline. Returns as soon as the first key frame has
    /// landed in the ring buffer (or after 2 s, whichever comes first) so the
    /// UI can show "armed" without lying.
    pub fn start(&self, cfg: RecorderConfig) -> RResult<EngineStats> {
        if self.is_running() {
            return Err(RecorderError::AlreadyRunning);
        }
        std::fs::create_dir_all(&cfg.output_dir)?;

        {
            let mut ring = self.shared.ring.lock();
            *ring = RollingRingBuffer::new(cfg.buffer_seconds, ring_cap_mb(cfg.buffer_seconds, cfg.bitrate_kbps));
            ring.set_privacy_gate(self.shared.privacy_gate.load(Ordering::Acquire));
        }
        *self.config.write() = cfg.clone();
        *self.shared.last_error.write() = None;
        self.shared.stop_requested.store(false, Ordering::Release);
        self.shared.running.store(true, Ordering::Release);
        self.shared.frames_encoded.store(0, Ordering::Relaxed);
        self.shared.encode_ns_total.store(0, Ordering::Relaxed);
        self.shared.submit_ns_total.store(0, Ordering::Relaxed);
        self.shared.dropped_frames.store(0, Ordering::Relaxed);
        *self.shared.started_at.lock() = Some(Instant::now());
        self.shared.set_state(EngineState::Starting);

        // Sample one shared QPC origin BEFORE spawning audio or video so both
        // tracks share the exact same monotonic clock from frame zero.
        #[cfg(windows)]
        let (qpc_origin, qpc_freq) = {
            let mut f = 0i64;
            let mut o = 0i64;
            unsafe {
                let _ = windows::Win32::System::Performance::QueryPerformanceFrequency(&mut f);
                let _ = windows::Win32::System::Performance::QueryPerformanceCounter(&mut o);
            }
            (o, if f == 0 { 10_000_000 } else { f })
        };
        #[cfg(not(windows))]
        let (qpc_origin, qpc_freq) = (0i64, 10_000_000i64);

        // Audio first: WASAPI needs a couple of hundred ms to spin up its
        // endpoint, and starting it early keeps A/V aligned from frame zero.
        if cfg.capture_system_audio || cfg.capture_microphone {
            // Fresh engine → clear the previous run's audio error (the thread
            // re-populates it if it still cannot capture).
            *self.audio_error.lock() = None;
            // Volumes are 0-100; the audio thread works in permille so a fresh
            // engine always starts from the saved mix balance.
            self.game_gain.store(
                (cfg.game_volume.min(100) as u32) * 10,
                Ordering::Release,
            );
            self.mic_gain.store(
                (cfg.mic_volume.min(100) as u32) * 10,
                Ordering::Release,
            );
            match crate::media::audio::AudioCapture::start(
                cfg.capture_system_audio,
                cfg.capture_microphone,
                qpc_origin,
                qpc_freq,
                Arc::clone(&self.game_gain),
                Arc::clone(&self.mic_gain),
                Arc::clone(&self.shared.ring),
                Arc::clone(&self.shared.generation),
                Arc::clone(&self.audio_error),
            ) {
                Ok(a) => *self.audio.lock() = Some(a),
                Err(e) => {
                    *self.audio_error.lock() =
                        Some(format!("audio thread could not start: {e}"));
                    log::warn!("[clipflow::audio] disabled: {e}");
                }
            }
        } else {
            *self.audio_error.lock() = None;
        }

        let shared = Arc::clone(&self.shared);
        let fmt = Arc::clone(&self.video_format);
        let thread_cfg = cfg.clone();
        let handle = std::thread::Builder::new()
            .name("clipflow-capture".into())
            .spawn(move || {
                // The capture thread must never be starved by the game, but it
                // must also never starve the game: "above normal" is the sweet
                // spot measured across NVENC/AMF/QSV on 6-16 core parts.
                capture_thread_main(shared, thread_cfg, fmt, qpc_origin, qpc_freq);
            })
            .map_err(|e| RecorderError::Other(format!("failed to spawn capture thread: {e}")))?;
        *self.worker.lock() = Some(handle);

        // Wait (bounded) for the pipeline to produce its first key frame.
        let deadline = Instant::now() + Duration::from_millis(2_000);
        while Instant::now() < deadline {
            if matches!(*self.shared.state.read(), EngineState::Buffering) {
                break;
            }
            if matches!(*self.shared.state.read(), EngineState::Error) {
                let msg = self
                    .shared
                    .last_error
                    .read()
                    .clone()
                    .unwrap_or_else(|| "unknown capture failure".into());
                self.stop();
                return Err(RecorderError::Other(msg));
            }
            std::thread::sleep(Duration::from_millis(15));
        }

        Ok(self.stats())
    }

    pub fn stop(&self) {
        self.shared.stop_requested.store(true, Ordering::Release);
        if let Some(a) = self.audio.lock().take() {
            a.stop();
        }
        if let Some(h) = self.worker.lock().take() {
            let _ = h.join();
        }
        self.shared.running.store(false, Ordering::Release);
        self.shared.set_state(EngineState::Idle);
        self.shared.ring.lock().clear();
    }

    pub fn set_buffer_seconds(&self, seconds: u32) {
        let seconds = seconds.clamp(5, 600);
        let mut cfg = self.config.write();
        cfg.buffer_seconds = seconds;
        let mut ring = self.shared.ring.lock();
        ring.hard_byte_cap = ring_cap_mb(seconds, cfg.bitrate_kbps) * 1024 * 1024;
        ring.set_window(seconds);
    }

    /// Lets the running engine follow a folder change without a full restart.
    pub fn set_output_dir(&self, dir: PathBuf) {
        self.config.write().output_dir = dir;
    }

    /// Routes Alt+C flushes into `output_dir/<sub>/` (per-game folders). The
    /// commands layer recomputes this on every save, so it can never go stale.
    pub fn set_output_subfolder(&self, sub: Option<String>) {
        self.config.write().output_subfolder = sub;
    }

    pub fn privacy_gate(&self) -> bool {
        self.shared.privacy_gate.load(Ordering::Acquire)
    }

    /// Privacy mode: when `gate` turns on (no game focused), the ring history
    /// is dropped and the capture thread stops feeding the encoder, so the
    /// buffer can never hold desktop footage. Turning it off resumes capture
    /// from a clean slate (next frame is forced to a key frame).
    pub fn set_privacy_gate(&self, gate: bool) {
        // Store the gate BEFORE clearing: once the capture thread sees it, it
        // stops feeding the encoder, so nothing can be pushed after the clear.
        let mut ring = self.shared.ring.lock();
        self.shared.privacy_gate.store(gate, Ordering::Release);
        ring.set_privacy_gate(gate);
    }

    /// Live mix balance (0-100 each). The audio thread picks the new gains up
    /// on its next loop — no engine restart needed.
    pub fn set_audio_volumes(&self, game: u32, mic: u32) {
        self.game_gain.store(game.min(100) * 10, Ordering::Release);
        self.mic_gain.store(mic.min(100) * 10, Ordering::Release);
    }

    pub fn simulate_device_loss(&self) {
        self.shared.force_device_reset.store(true, Ordering::Release);
    }

    /// The Alt+C path. Target: < 50 ms wall clock for a 60 s 1080p60 buffer.
    pub fn flush_to_disk(&self, max_seconds: Option<f32>) -> RResult<ClipWriteResult> {
        if !self.is_running() {
            return Err(RecorderError::NotRunning);
        }
        let t0 = Instant::now();
        let _export = self.export.try_lock()
            .ok_or_else(|| RecorderError::Other("Save replay already in progress".into()))?;
        let cfg = self.config.read().clone();

        // --- critical section: pointer-copy snapshot only ---------------
        let (video, audio) = {
            let ring = self.shared.ring.lock();
            if ring.video_frames() == 0 {
                return Err(RecorderError::EmptyBuffer);
            }
            ring.snapshot(max_seconds)
        };
        // ----------------------------------------------------------------

        let header = self
            .video_format
            .lock()
            .clone()
            .ok_or_else(|| RecorderError::Other("encoder header not ready yet".into()))?;

        let out_dir = match &cfg.output_subfolder {
            Some(sub) => cfg.output_dir.join(sub),
            None => cfg.output_dir.clone(),
        };
        std::fs::create_dir_all(&out_dir)?;
        let stem = format!("SubShots_{}", chrono::Local::now().format("%Y-%m-%d_%H-%M-%S"));
        let (file_name, path) = reserve_replay_file(&out_dir, &stem)?;

        let duration_hns = match (video.first(), video.last()) {
            (Some(a), Some(b)) => (b.pts_hns + b.duration_hns - a.pts_hns).max(0),
            _ => 0,
        };

        let has_audio = !audio.is_empty();
        if let Err(error) = mux_packets_to_mp4(&path, &header, &video, &audio) {
            if let Err(cleanup) = std::fs::remove_file(&path) {
                log::warn!("Could not remove unfinished replay {}: {cleanup}", path.display());
            }
            return Err(error);
        }

        let size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);

        Ok(ClipWriteResult {
            path: path.to_string_lossy().to_string(),
            file_name,
            duration_seconds: duration_hns as f32 / HNS_PER_SECOND as f32,
            size_bytes,
            flush_ms: t0.elapsed().as_secs_f32() * 1000.0,
            width: header.width,
            height: header.height,
            fps: cfg.target_fps,
            has_audio,
        })
    }
}

fn reserve_replay_file(dir: &Path, stem: &str) -> std::io::Result<(String, PathBuf)> {
    for suffix in 0u64.. {
        let name = if suffix == 0 { format!("{stem}.mp4") } else { format!("{stem}_{suffix}.mp4") };
        let path = dir.join(&name);
        match std::fs::OpenOptions::new().create_new(true).write(true).open(&path) {
            Ok(_) => return Ok((name, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

#[cfg(test)]
mod replay_tests {
    use super::*;

    fn packet(track: TrackKind, pts: i64, keyframe: bool, data: &Arc<[u8]>) -> EncodedPacket {
        EncodedPacket {
            track,
            pts_hns: pts,
            duration_hns: HNS_PER_SECOND / 60,
            keyframe,
            data: Arc::clone(data),
            generation: 1,
        }
    }

    #[test]
    fn expanding_live_replay_preserves_three_minutes_at_ten_megabits() {
        let engine = CaptureEngine::new();
        engine.config.write().bitrate_kbps = 10_000;
        engine.set_buffer_seconds(15);
        let old_cap = engine.shared.ring.lock().hard_byte_cap;
        engine.set_buffer_seconds(180);
        let mut ring = engine.shared.ring.lock();
        let data: Arc<[u8]> = Arc::from(vec![0; 10_000_000 / 8 / 60]);
        for i in 0..(185 * 60 + 30) {
            ring.push(packet(TrackKind::Video, i * HNS_PER_SECOND / 60, i % 60 == 0, &data));
        }
        assert!(ring.bytes() > old_cap && ring.bytes() <= ring.hard_byte_cap);
        assert!((180.0..181.0).contains(&ring.span_seconds()));
        let (snapshot, _) = ring.snapshot(None);
        assert!(snapshot[0].keyframe);
        assert!(Arc::ptr_eq(&snapshot[0].data, &data));
    }

    #[test]
    fn audio_only_and_oversize_gops_stay_bounded_and_resume_on_keyframes() {
        let mut ring = RollingRingBuffer::new(180, 1);
        let payload: Arc<[u8]> = Arc::from(vec![0; 2048]);
        for i in 0..2000 {
            ring.push(packet(TrackKind::Audio, i * HNS_PER_SECOND / 50, true, &payload));
        }
        assert!(ring.audio.len() <= 11);
        assert!(ring.snapshot(None).1.is_empty());
        let large: Arc<[u8]> = Arc::from(vec![0; 1024 * 1024 + 1]);
        ring.push(packet(TrackKind::Video, 0, true, &large));
        ring.push(packet(TrackKind::Video, 100, false, &payload));
        assert_eq!(ring.video_frames(), 0);
        assert!(ring.bytes() <= ring.hard_byte_cap);
        ring.push(packet(TrackKind::Video, 200, true, &payload));
        assert_eq!(ring.video_frames(), 1);
    }

    #[test]
    fn privacy_transitions_invalidate_delayed_audio_and_clear_both_tracks() {
        let mut ring = RollingRingBuffer::new(180, 1);
        let data = Arc::from([0; 8]);
        let initial = ring.privacy_epoch();
        ring.push(packet(TrackKind::Video, 0, true, &data));
        ring.push(packet(TrackKind::Audio, 0, true, &data));
        ring.set_privacy_gate(true);
        ring.push(packet(TrackKind::Audio, 10, true, &data));
        ring.push(packet(TrackKind::Video, 10, true, &data));
        assert_eq!(ring.bytes(), 0);
        let paused = ring.privacy_epoch();
        ring.set_privacy_gate(true);
        assert_eq!(paused, ring.privacy_epoch());
        ring.set_privacy_gate(false);
        assert_ne!(initial, ring.privacy_epoch());
        assert_eq!(ring.privacy_epoch() % 2, 0);
        ring.push(packet(TrackKind::Video, 20, true, &data));
        assert!(ring.snapshot(None).1.is_empty());
    }

    #[test]
    fn saving_twice_in_same_second_preserves_first_file_and_recovers_from_error() {
        let unique = format!("clipflow-replay-test-{}-{}", std::process::id(), chrono::Utc::now().timestamp_nanos_opt().unwrap());
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir(&dir).unwrap();
        let (_, first) = reserve_replay_file(&dir, "ClipFlow_same_second").unwrap();
        std::fs::write(&first, b"first saved replay").unwrap();
        let (_, second) = reserve_replay_file(&dir, "ClipFlow_same_second").unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), b"first saved replay");

        let engine = CaptureEngine::new();
        engine.shared.running.store(true, Ordering::Release);
        engine.shared.set_state(EngineState::Buffering);
        engine.config.write().output_dir = first.clone(); // an existing file is not an output directory
        engine.shared.ring.lock().push(packet(TrackKind::Video, 0, true, &Arc::from([0])));
        *engine.video_format.lock() = Some(VideoFormatHeader::default());
        assert!(engine.flush_to_disk(None).is_err());
        assert_eq!(engine.stats().state, EngineState::Buffering);
        std::fs::remove_file(first).unwrap();
        std::fs::remove_file(second).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}

impl Default for CaptureEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for CaptureEngine {
    fn drop(&mut self) {
        if self.is_running() {
            self.stop();
        }
    }
}

// ===========================================================================
//                        WINDOWS IMPLEMENTATION
// ===========================================================================

#[cfg(all(windows, not(feature = "headless-sim")))]
mod win {
    use super::*;
    use windows::core::{Interface, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{HANDLE, HMODULE, TRUE};
    use windows::Win32::Graphics::Direct3D::{
        D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    use windows::Win32::System::Performance::{
        QueryPerformanceCounter, QueryPerformanceFrequency,
    };
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    };

    pub(super) fn hr(e: windows::core::Error) -> RecorderError {
        RecorderError::Win(format!("{} (0x{:08X})", e.message(), e.code().0 as u32))
    }

    /// The four HRESULTs that mean "throw everything away and start over".
    pub(super) fn is_device_lost(e: &windows::core::Error) -> bool {
        let c = e.code();
        c == DXGI_ERROR_DEVICE_REMOVED
            || c == DXGI_ERROR_DEVICE_RESET
            || c == DXGI_ERROR_ACCESS_LOST
            || c == DXGI_ERROR_DEVICE_HUNG
            || c == DXGI_ERROR_DRIVER_INTERNAL_ERROR
    }

    // -------------------------------------------------------------- clock
    pub(super) struct QpcClock {
        freq: i64,
        origin: i64,
    }

    impl QpcClock {
        pub fn from_origin(origin: i64, freq: i64) -> Self {
            if origin != 0 && freq != 0 {
                return Self { freq, origin };
            }
            Self::new()
        }

        pub fn new() -> Self {
            let mut freq = 0i64;
            let mut now = 0i64;
            unsafe {
                let _ = QueryPerformanceFrequency(&mut freq);
                let _ = QueryPerformanceCounter(&mut now);
            }
            Self {
                freq: if freq == 0 { 10_000_000 } else { freq },
                origin: now,
            }
        }

        /// Converts a raw QPC stamp (as handed out by DXGI/WASAPI) into engine
        /// time. Both A and V use this, which is what kills drift.
        pub fn to_hns(&self, qpc: i64) -> i64 {
            ((qpc - self.origin) as i128 * HNS_PER_SECOND as i128 / self.freq as i128) as i64
        }

        pub fn now_hns(&self) -> i64 {
            let mut now = 0i64;
            unsafe {
                let _ = QueryPerformanceCounter(&mut now);
            }
            self.to_hns(now)
        }
    }

    // ------------------------------------------------------- MF lifecycle
    pub(super) struct MfSession;

    impl MfSession {
        pub fn new() -> RResult<Self> {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).map_err(hr)?;
            }
            Ok(Self)
        }
    }

    impl Drop for MfSession {
        fn drop(&mut self) {
            unsafe {
                let _ = MFShutdown();
                CoUninitialize();
            }
        }
    }

    // ----------------------------------------------------- D3D11 + DXGI
    pub(super) struct GraphicsStack {
        pub device: ID3D11Device,
        pub context: ID3D11DeviceContext,
        pub duplication: IDXGIOutputDuplication,
        pub desc: DXGI_OUTDUPL_DESC,
        pub adapter_name: String,
        pub vram_mb: u64,
        pub src_width: u32,
        pub src_height: u32,
    }

    impl GraphicsStack {
        pub fn create(monitor_index: u32) -> RResult<Self> {
            unsafe {
                let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(hr)?;

                // Walk adapters/outputs to find the requested monitor. Index is
                // flattened across adapters so a 2-GPU laptop behaves sanely.
                let mut flat = 0u32;
                let mut adapter_idx = 0u32;
                loop {
                    let adapter: IDXGIAdapter1 = match factory.EnumAdapters1(adapter_idx) {
                        Ok(a) => a,
                        Err(_) => break,
                    };
                    let adesc = adapter.GetDesc1().map_err(hr)?;

                    // Skip the Microsoft Basic Render Driver.
                    if (adesc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                        adapter_idx += 1;
                        continue;
                    }

                    let mut output_idx = 0u32;
                    loop {
                        let output: IDXGIOutput = match adapter.EnumOutputs(output_idx) {
                            Ok(o) => o,
                            Err(_) => break,
                        };
                        if flat == monitor_index {
                            return Self::build(&adapter, &adesc, &output);
                        }
                        flat += 1;
                        output_idx += 1;
                    }
                    adapter_idx += 1;
                }
                Err(RecorderError::NoSuchMonitor(monitor_index))
            }
        }

        unsafe fn build(
            adapter: &IDXGIAdapter1,
            adesc: &DXGI_ADAPTER_DESC1,
            output: &IDXGIOutput,
        ) -> RResult<Self> {
            let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let mut level = D3D_FEATURE_LEVEL::default();

            D3D11CreateDevice(
                adapter,
                // Must be UNKNOWN when an adapter is supplied.
                windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut level),
                Some(&mut context),
            )
            .map_err(hr)?;

            let device = device.ok_or_else(|| RecorderError::Other("no d3d11 device".into()))?;
            let context = context.ok_or_else(|| RecorderError::Other("no d3d11 context".into()))?;

            // Desktop Duplication + MF both call into the device from several
            // threads; without this the driver will happily corrupt itself.
            let mt: ID3D11Multithread = device.cast().map_err(hr)?;
            let _ = mt.SetMultithreadProtected(TRUE);

            let output1: IDXGIOutput1 = output.cast().map_err(hr)?;
            let duplication = output1.DuplicateOutput(&device).map_err(|e| {
                if e.code() == DXGI_ERROR_UNSUPPORTED {
                    RecorderError::Other(
                        "Desktop Duplication is unavailable on this output (hybrid-GPU: run Sub Shots on the GPU driving the display)".into(),
                    )
                } else {
                    hr(e)
                }
            })?;

            let desc = duplication.GetDesc();

            let adapter_name = String::from_utf16_lossy(
                &adesc.Description[..adesc
                    .Description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(adesc.Description.len())],
            );

            let _ = adapter; // adapter kept alive through `device`

            Ok(Self {
                src_width: desc.ModeDesc.Width,
                src_height: desc.ModeDesc.Height,
                device,
                context,
                duplication,
                desc,
                adapter_name,
                vram_mb: (adesc.DedicatedVideoMemory / (1024 * 1024)) as u64,
            })
        }

        /// Re-arms Desktop Duplication after another process took the lock
        /// (full-screen mode switch, UAC prompt, Ctrl+Alt+Del, driver TDR...).
        pub fn reacquire_duplication(&mut self, monitor_index: u32) -> RResult<()> {
            let rebuilt = Self::create(monitor_index)?;
            *self = rebuilt;
            Ok(())
        }
    }

    // --------------------------------------------- BGRA ➜ NV12 on the GPU
    pub(super) struct ColorConverter {
        vdevice: ID3D11VideoDevice,
        vcontext: ID3D11VideoContext,
        processor: ID3D11VideoProcessor,
        enumerator: ID3D11VideoProcessorEnumerator,
        pub nv12: ID3D11Texture2D,
        out_view: ID3D11VideoProcessorOutputView,
        _dst_w: u32,
        _dst_h: u32,
    }

    impl ColorConverter {
        pub fn size(&self) -> (u32, u32) {
            (self._dst_w, self._dst_h)
        }
        pub fn new(
            device: &ID3D11Device,
            context: &ID3D11DeviceContext,
            src_w: u32,
            src_h: u32,
            dst_w: u32,
            dst_h: u32,
            fps: u32,
        ) -> RResult<Self> {
            unsafe {
                let vdevice: ID3D11VideoDevice = device.cast().map_err(hr)?;
                let vcontext: ID3D11VideoContext = context.cast().map_err(hr)?;

                let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                    InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                    InputFrameRate: DXGI_RATIONAL { Numerator: fps, Denominator: 1 },
                    InputWidth: src_w,
                    InputHeight: src_h,
                    OutputFrameRate: DXGI_RATIONAL { Numerator: fps, Denominator: 1 },
                    OutputWidth: dst_w,
                    OutputHeight: dst_h,
                    Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                };

                let enumerator = vdevice
                    .CreateVideoProcessorEnumerator(&content_desc)
                    .map_err(hr)?;
                let processor = vdevice
                    .CreateVideoProcessor(&enumerator, 0)
                    .map_err(hr)?;

                // Game capture is full-range RGB going to limited-range NV12;
                // getting this wrong is the classic "washed out clip" bug.
                let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: 0x0000_0001, // Usage = playback, RGB_Range = full
                };
                let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: 0x0000_0004, // Nominal_Range = 16-235, BT.709
                };
                vcontext.VideoProcessorSetStreamColorSpace(&processor, 0, &in_cs);
                vcontext.VideoProcessorSetOutputColorSpace(&processor, &out_cs);
                vcontext.VideoProcessorSetStreamFrameFormat(
                    &processor,
                    0,
                    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                );

                let nv12_desc = D3D11_TEXTURE2D_DESC {
                    Width: dst_w,
                    Height: dst_h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let mut nv12: Option<ID3D11Texture2D> = None;
                device
                    .CreateTexture2D(&nv12_desc, None, Some(&mut nv12))
                    .map_err(hr)?;
                let nv12 = nv12.ok_or_else(|| RecorderError::Other("no nv12 texture".into()))?;

                let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                    },
                };
                let mut out_view: Option<ID3D11VideoProcessorOutputView> = None;
                vdevice
                    .CreateVideoProcessorOutputView(&nv12, &enumerator, &ovd, Some(&mut out_view))
                    .map_err(hr)?;
                let out_view =
                    out_view.ok_or_else(|| RecorderError::Other("no vp output view".into()))?;

                Ok(Self {
                    vdevice,
                    vcontext,
                    processor,
                    enumerator,
                    nv12,
                    out_view,
                    _dst_w: dst_w,
                    _dst_h: dst_h,
                })
            }
        }

        /// One `VideoProcessorBlt` = colour convert + scale + (optional) crop.
        pub fn convert(&self, src: &ID3D11Texture2D) -> RResult<()> {
            unsafe {
                let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV {
                            MipSlice: 0,
                            ArraySlice: 0,
                        },
                    },
                };
                let mut in_view: Option<ID3D11VideoProcessorInputView> = None;
                self.vdevice
                    .CreateVideoProcessorInputView(src, &self.enumerator, &ivd, Some(&mut in_view))
                    .map_err(hr)?;
                let in_view =
                    in_view.ok_or_else(|| RecorderError::Other("no vp input view".into()))?;

                let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                    Enable: TRUE,
                    OutputIndex: 0,
                    InputFrameOrField: 0,
                    PastFrames: 0,
                    FutureFrames: 0,
                    pInputSurface: std::mem::ManuallyDrop::new(Some(in_view)),
                    ..Default::default()
                };

                let result = self
                    .vcontext
                    .VideoProcessorBlt(&self.processor, &self.out_view, 0, std::slice::from_ref(&stream));
                // The Win32 struct has no destructor. Blt borrows the view.
                std::mem::ManuallyDrop::drop(&mut stream.pInputSurface);

                result.map_err(hr)
            }
        }
    }

    // ------------------------------------------------ hardware H.264 MFT
    pub(super) struct HardwareEncoder {
        transform: IMFTransform,
        events: Option<IMFMediaEventGenerator>,
        _dxgi_manager: IMFDXGIDeviceManager,
        pub info: EncoderInfo,
        pub header: VideoFormatHeader,
        async_mode: bool,
        pending_input: u32,
        pending_output: u32,
        width: u32,
        height: u32,
        fps: u32,
    }

    impl HardwareEncoder {
        pub fn create(
            device: &ID3D11Device,
            width: u32,
            height: u32,
            fps: u32,
            bitrate_kbps: u32,
            codec: Codec,
            adapter_name: &str,
            vram_mb: u64,
        ) -> RResult<Self> {
            unsafe {
                let subtype = match codec {
                    Codec::H264 => MFVideoFormat_H264,
                    Codec::Hevc => MFVideoFormat_HEVC,
                    Codec::Av1 => MFVideoFormat_AV1,
                };

                // 1. Enumerate hardware encoders, preferring the vendor MFT that
                //    lives on the same adapter as our D3D device.
                let in_info = MFT_REGISTER_TYPE_INFO {
                    guidMajorType: MFMediaType_Video,
                    guidSubtype: MFVideoFormat_NV12,
                };
                let out_info = MFT_REGISTER_TYPE_INFO {
                    guidMajorType: MFMediaType_Video,
                    guidSubtype: subtype,
                };

                let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
                let mut count: u32 = 0;
                MFTEnumEx(
                    MFT_CATEGORY_VIDEO_ENCODER,
                    MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                    Some(&in_info),
                    Some(&out_info),
                    &mut activates,
                    &mut count,
                )
                .map_err(hr)?;

                let mut chosen: Option<(IMFActivate, String)> = None;
                if !activates.is_null() {
                    let entries = std::slice::from_raw_parts_mut(activates, count as usize);
                    // MFTEnumEx transfers a COM reference for every entry as
                    // well as ownership of the separately allocated array.
                    let first = entries.iter_mut().find_map(Option::take);
                    std::ptr::drop_in_place(entries);
                    windows::Win32::System::Com::CoTaskMemFree(Some(
                        activates as *const std::ffi::c_void,
                    ));
                    if let Some(act) = first {
                        let mut name = PWSTR::null();
                        let mut len = 0u32;
                        let friendly = if act
                            .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut name, &mut len)
                            .is_ok()
                        {
                            let s = name.to_string().unwrap_or_default();
                            windows::Win32::System::Com::CoTaskMemFree(Some(
                                name.0 as *const std::ffi::c_void,
                            ));
                            s
                        } else {
                            "Hardware Encoder".to_string()
                        };
                        chosen = Some((act, friendly));
                    }
                }

                // 2. Software fallback keeps H.264/HEVC usable on old iGPUs
                //    (rewriting effective_codec so header/muxer match actual
                //    packets). AV1 is optional hardware-only.
                let (transform, friendly, hardware, effective_codec) = match chosen {
                    Some((act, name)) => {
                        let t: IMFTransform = act.ActivateObject().map_err(hr)?;
                        (t, name, true, codec)
                    }
                    None if codec == Codec::Av1 => {
                        return Err(RecorderError::NoEncoder);
                    }
                    None => {
                        let t: IMFTransform = windows::Win32::System::Com::CoCreateInstance(
                            &CLSID_MSH264EncoderMFT,
                            None,
                            windows::Win32::System::Com::CLSCTX_INPROC_SERVER,
                        )
                        .map_err(|_| RecorderError::NoEncoder)?;
                        (t, "Microsoft H.264 Encoder MFT".to_string(), false, Codec::H264)
                    }
                };

                // 3. Async unlock + low latency BEFORE any type negotiation.
                let attrs = transform.GetAttributes().ok();
                let mut async_mode = false;
                if let Some(a) = attrs.as_ref() {
                    if a.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) == 1 {
                        a.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).map_err(hr)?;
                        async_mode = true;
                    }
                    let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
                    let _ = a.SetUINT32(&MF_SA_D3D11_AWARE, 1);
                }

                // 4. Bind our D3D11 device so the MFT reads the NV12 texture in
                //    place (true zero-copy; no staging, no PCIe round trip).
                let mut reset_token = 0u32;
                let mut manager: Option<IMFDXGIDeviceManager> = None;
                MFCreateDXGIDeviceManager(&mut reset_token, &mut manager).map_err(hr)?;
                let manager =
                    manager.ok_or_else(|| RecorderError::Other("no dxgi manager".into()))?;
                manager.ResetDevice(device, reset_token).map_err(hr)?;
                transform
                    .ProcessMessage(
                        MFT_MESSAGE_SET_D3D_MANAGER,
                        manager.as_raw() as usize,
                    )
                    .map_err(hr)?;

                // 5. Output type first - that is the MFT contract.
                let out_type = MFCreateMediaType().map_err(hr)?;
                out_type
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .map_err(hr)?;
                out_type.SetGUID(&MF_MT_SUBTYPE, &subtype).map_err(hr)?;
                out_type
                    .SetUINT32(&MF_MT_AVG_BITRATE, bitrate_kbps * 1000)
                    .map_err(hr)?;
                out_type
                    .SetUINT32(
                        &MF_MT_INTERLACE_MODE,
                        MFVideoInterlace_Progressive.0 as u32,
                    )
                    .map_err(hr)?;
                set_attr_size(&out_type, &MF_MT_FRAME_SIZE, width, height)?;
                set_attr_ratio(&out_type, &MF_MT_FRAME_RATE, fps, 1)?;
                set_attr_ratio(&out_type, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
                if codec == Codec::H264 {
                    out_type
                        .SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)
                        .map_err(hr)?;
                }
                // 1 key frame per second: fine-grained ring eviction + fast seek.
                let _ = out_type.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, fps);
                transform.SetOutputType(0, &out_type, 0).map_err(hr)?;

                // 6. Input type: NV12 straight from the video processor.
                let in_type = MFCreateMediaType().map_err(hr)?;
                in_type
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .map_err(hr)?;
                in_type
                    .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                    .map_err(hr)?;
                in_type
                    .SetUINT32(
                        &MF_MT_INTERLACE_MODE,
                        MFVideoInterlace_Progressive.0 as u32,
                    )
                    .map_err(hr)?;
                set_attr_size(&in_type, &MF_MT_FRAME_SIZE, width, height)?;
                set_attr_ratio(&in_type, &MF_MT_FRAME_RATE, fps, 1)?;
                set_attr_ratio(&in_type, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
                transform.SetInputType(0, &in_type, 0).map_err(hr)?;

                // 7. Rate control - CBR keeps VBV predictable, which keeps the
                //    ring buffer's memory ceiling predictable.
                if let Ok(codec_api) = transform.cast::<ICodecAPI>() {
                    let _ = set_codec_u32(&codec_api, &CODECAPI_AVEncCommonRateControlMode, 0);
                    let _ = set_codec_u32(
                        &codec_api,
                        &CODECAPI_AVEncCommonMeanBitRate,
                        bitrate_kbps * 1000,
                    );
                    let _ = set_codec_u32(&codec_api, &CODECAPI_AVEncCommonLowLatency, 1);
                    let _ = set_codec_u32(&codec_api, &CODECAPI_AVEncMPVGOPSize, fps);
                    let _ = set_codec_u32(&codec_api, &CODECAPI_AVEncVideoMaxNumRefFrame, 1);
                }

                let events: Option<IMFMediaEventGenerator> = if async_mode {
                    Some(transform.cast().map_err(hr)?)
                } else {
                    None
                };

                transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                    .map_err(hr)?;
                transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                    .map_err(hr)?;

                // Grab SPS/PPS for the muxer (present after type negotiation).
                let negotiated = transform.GetOutputCurrentType(0).map_err(hr)?;
                let mut sequence_header = Vec::new();
                if let Ok(size) = negotiated.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) {
                    if size > 0 {
                        sequence_header.resize(size as usize, 0u8);
                        let _ = negotiated
                            .GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut sequence_header, None);
                    }
                }

                let vendor = if hardware {
                    EncoderVendor::from_friendly_name(&friendly)
                } else {
                    EncoderVendor::MediaFoundationSoftware
                };

                Ok(Self {
                    transform,
                    events,
                    _dxgi_manager: manager,
                    info: EncoderInfo {
                        vendor,
                        friendly_name: friendly,
                        codec: effective_codec.as_str().to_string(),
                        hardware,
                        adapter_name: adapter_name.to_string(),
                        dedicated_vram_mb: vram_mb,
                    },
                    header: VideoFormatHeader {
                        width,
                        height,
                        fps_num: fps,
                        fps_den: 1,
                        bitrate: bitrate_kbps * 1000,
                        profile: match effective_codec {
                            Codec::H264 => eAVEncH264VProfile_High.0 as u32,
                            Codec::Av1 => eAVEncAV1VProfile_Main_420_8.0 as u32,
                            Codec::Hevc => 0,
                        },
                        codec: match effective_codec {
                            Codec::H264 => 0,
                            Codec::Hevc => 1,
                            Codec::Av1 => 2,
                        },
                        sequence_header,
                    },
                    async_mode,
                    pending_input: 0,
                    pending_output: 0,
                    width,
                    height,
                    fps,
                })
            }
        }

        /// Feeds one NV12 texture. `force_key` is used right after a device
        /// reset so the new generation always begins with an IDR.
        pub fn submit(
            &mut self,
            texture: &ID3D11Texture2D,
            pts_hns: i64,
            duration_hns: i64,
            force_key: bool,
        ) -> RResult<bool> {
            unsafe {
                if self.async_mode {
                    self.poll_events()?;
                    if self.pending_input == 0 {
                        return Ok(false);
                    }
                }

                let buffer = MFCreateDXGISurfaceBuffer(
                    &ID3D11Texture2D::IID,
                    texture,
                    0,
                    false,
                )
                .map_err(hr)?;

                // 2D buffers report their length lazily; the MFT needs it set.
                if let Ok(b2d) = buffer.cast::<IMF2DBuffer>() {
                    if let Ok(len) = b2d.GetContiguousLength() {
                        let _ = buffer.SetCurrentLength(len);
                    }
                }

                let sample = MFCreateSample().map_err(hr)?;
                sample.AddBuffer(&buffer).map_err(hr)?;
                sample.SetSampleTime(pts_hns).map_err(hr)?;
                sample.SetSampleDuration(duration_hns).map_err(hr)?;
                if force_key {
                    let _ = sample.SetUINT32(&MFSampleExtension_CleanPoint, 1);
                }

                if self.async_mode {
                    self.pending_input -= 1;
                }
                match self.transform.ProcessInput(0, &sample, 0) {
                    Ok(()) => Ok(true),
                    Err(e) if e.code() == MF_E_NOTACCEPTING => Ok(false),
                    Err(e) => Err(hr(e)),
                }
            }
        }

        /// Drains every ready access unit into `sink`.
        pub fn drain(&mut self, mut sink: impl FnMut(Arc<[u8]>, i64, i64, bool)) -> RResult<()> {
            unsafe {
                if self.async_mode {
                    self.poll_events()?;
                }

                while !self.async_mode || self.pending_output > 0 {
                    let mut status = 0u32;
                    let mut out = [MFT_OUTPUT_DATA_BUFFER {
                        dwStreamID: 0,
                        pSample: std::mem::ManuallyDrop::new(None),
                        dwStatus: 0,
                        pEvents: std::mem::ManuallyDrop::new(None),
                    }];

                    let result = self.transform.ProcessOutput(0, &mut out, &mut status);
                    let sample = std::mem::ManuallyDrop::take(&mut out[0].pSample);
                    let _events = std::mem::ManuallyDrop::take(&mut out[0].pEvents);
                    if self.async_mode {
                        self.pending_output -= 1;
                    }
                    if matches!(&result, Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE) {
                        self.renegotiate_output()?;
                        continue;
                    }
                    match result {
                        Ok(()) => {}
                        Err(e) if !self.async_mode && e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                            return Ok(());
                        }
                        Err(e) => return Err(hr(e)),
                    }

                    let Some(sample) = sample else {
                        if self.async_mode {
                            continue;
                        }
                        return Ok(());
                    };

                    let pts = sample.GetSampleTime().unwrap_or(0);
                    let dur = sample
                        .GetSampleDuration()
                        .unwrap_or(HNS_PER_SECOND / self.fps.max(1) as i64);
                    let keyframe = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) == 1;

                    let payload = crate::media::copy_encoded_sample(&sample).map_err(hr)?;
                    sink(payload, pts, dur, keyframe);
                }
            }
            Ok(())
        }

        /// Each async event permits one input or output call.
        unsafe fn poll_events(&mut self) -> RResult<()> {
            let Some(gen) = self.events.as_ref() else {
                return Ok(());
            };

            let flags = MF_EVENT_FLAG_NO_WAIT.0 as u32;
            loop {
                let evt = match gen.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(flags)) {
                    Ok(e) => e,
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                    Err(e) => return Err(hr(e)),
                };
                evt.GetStatus().map_err(hr)?.ok().map_err(hr)?;
                let kind = evt.GetType().map_err(hr)?;
                match me_transform_need_input_or(kind) {
                    EventKind::NeedInput => self.pending_input += 1,
                    EventKind::HaveOutput => self.pending_output += 1,
                    EventKind::DrainComplete | EventKind::Other => {}
                }
            }
        }

        unsafe fn renegotiate_output(&mut self) -> RResult<()> {
            let available = self.transform.GetOutputAvailableType(0, 0).map_err(hr)?;
            self.transform.SetOutputType(0, &available, 0).map_err(hr)?;
            if let Ok(size) = available.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) {
                if size > 0 {
                    let mut hdr = vec![0u8; size as usize];
                    if available
                        .GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut hdr, None)
                        .is_ok()
                    {
                        self.header.sequence_header = hdr;
                    }
                }
            }
            Ok(())
        }

        pub fn flush(&mut self) {
            unsafe {
                let _ = self
                    .transform
                    .ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            }
        }

        pub fn dimensions(&self) -> (u32, u32) {
            (self.width, self.height)
        }
    }

    impl Drop for HardwareEncoder {
        fn drop(&mut self) {
            unsafe {
                let _ = self
                    .transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
                let _ = self
                    .transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            }
        }
    }

    pub(super) enum EventKind {
        NeedInput,
        HaveOutput,
        DrainComplete,
        Other,
    }

    fn me_transform_need_input_or(kind: u32) -> EventKind {
        const NEED_INPUT: u32 = 601; // METransformNeedInput
        const HAVE_OUTPUT: u32 = 602; // METransformHaveOutput
        const DRAIN_COMPLETE: u32 = 603; // METransformDrainComplete
        match kind {
            NEED_INPUT => EventKind::NeedInput,
            HAVE_OUTPUT => EventKind::HaveOutput,
            DRAIN_COMPLETE => EventKind::DrainComplete,
            _ => EventKind::Other,
        }
    }

    // ------------------------------------------------------ MF attr helpers
    pub(super) fn set_attr_size(
        t: &IMFMediaType,
        key: &windows::core::GUID,
        w: u32,
        h: u32,
    ) -> RResult<()> {
        unsafe {
            t.SetUINT64(key, ((w as u64) << 32) | h as u64).map_err(hr)
        }
    }

    pub(super) fn set_attr_ratio(
        t: &IMFMediaType,
        key: &windows::core::GUID,
        num: u32,
        den: u32,
    ) -> RResult<()> {
        unsafe {
            t.SetUINT64(key, ((num as u64) << 32) | den as u64)
                .map_err(hr)
        }
    }

    unsafe fn set_codec_u32(
        api: &ICodecAPI,
        key: &windows::core::GUID,
        value: u32,
    ) -> windows::core::Result<()> {
        let v = windows::core::VARIANT::from(value);
        api.SetValue(key, &v)
    }

    // ------------------------------------------------------------- muxing
    /// Remuxes ring-buffer packets into a fragmented-friendly MP4 with a
    /// pass-through sink writer (no re-encode, ~1 GB/s effective throughput).
    pub(super) fn mux(
        path: &Path,
        header: &VideoFormatHeader,
        video: &[EncodedPacket],
        audio: &[EncodedPacket],
    ) -> RResult<()> {
        unsafe {
            let _session = MfSession::new()?;
            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();

            let attrs = {
                let mut a: Option<IMFAttributes> = None;
                MFCreateAttributes(&mut a, 6).map_err(hr)?;
                a.ok_or_else(|| RecorderError::Other("no sink attributes".into()))?
            };
            attrs
                .SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)
                .map_err(hr)?;
            // Loopback can stop producing AAC during silence. A throttled MP4 sink
            // can block on the missing track before we can submit its next packet.
            let _ = attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1);
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 0);
            let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);

            let writer =
                MFCreateSinkWriterFromURL(PCWSTR(wide.as_ptr()), None, &attrs).map_err(hr)?;

            // ---- video stream (pass-through) ----
            let subtype = match header.codec {
                0 => MFVideoFormat_H264,
                2 => MFVideoFormat_AV1,
                _ => MFVideoFormat_HEVC,
            };
            let vtype = MFCreateMediaType().map_err(hr)?;
            vtype
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(hr)?;
            vtype.SetGUID(&MF_MT_SUBTYPE, &subtype).map_err(hr)?;
            vtype
                .SetUINT32(&MF_MT_AVG_BITRATE, header.bitrate)
                .map_err(hr)?;
            vtype
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(hr)?;
            set_attr_size(&vtype, &MF_MT_FRAME_SIZE, header.width, header.height)?;
            set_attr_ratio(&vtype, &MF_MT_FRAME_RATE, header.fps_num, header.fps_den)?;
            set_attr_ratio(&vtype, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
            if !header.sequence_header.is_empty() {
                let _ = vtype.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &header.sequence_header);
            }
            if header.codec == 0 {
                let _ = vtype.SetUINT32(&MF_MT_MPEG2_PROFILE, header.profile);
            }
            let vstream = writer.AddStream(&vtype).map_err(hr)?;
            // Identical in/out type ⇒ the sink writer inserts no transform.
            writer.SetInputMediaType(vstream, &vtype, None).map_err(hr)?;

            // ---- audio stream (AAC pass-through) ----
            let astream = if !audio.is_empty() {
                let atype = MFCreateMediaType().map_err(hr)?;
                atype
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                    .map_err(hr)?;
                atype.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC).map_err(hr)?;
                atype
                    .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)
                    .map_err(hr)?;
                atype.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).map_err(hr)?;
                atype
                    .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
                    .map_err(hr)?;
                atype
                    .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)
                    .map_err(hr)?;
                atype
                    .SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)
                    .map_err(hr)?;
                atype
                    .SetUINT32(
                        &MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION,
                        0x29, // AAC-LC L2
                    )
                    .map_err(hr)?;
                let s = writer.AddStream(&atype).map_err(hr)?;
                writer.SetInputMediaType(s, &atype, None).map_err(hr)?;
                Some(s)
            } else {
                None
            };

            writer.BeginWriting().map_err(hr)?;

            let base_pts = video.first().map(|p| p.pts_hns).unwrap_or(0);
            let write_audio = |stream, pkt: &EncodedPacket| -> RResult<()> {
                if pkt.pts_hns < base_pts {
                    return Ok(());
                }
                let t = pkt.pts_hns - base_pts;
                let sample = make_sample(&pkt.data, t, pkt.duration_hns, true)?;
                writer.WriteSample(stream, &sample).map_err(hr)
            };
            // Submit in timeline order so the MP4 sink can flush both tracks
            // progressively, even when saving a full three-minute replay.
            let mut audio = audio.iter().peekable();
            for pkt in video {
                if let Some(stream) = astream {
                    while let Some(pkt) = audio.next_if(|a| a.pts_hns <= pkt.pts_hns) {
                        write_audio(stream, pkt)?;
                    }
                }
                let sample = make_sample(&pkt.data, pkt.pts_hns - base_pts, pkt.duration_hns, pkt.keyframe)?;
                writer.WriteSample(vstream, &sample).map_err(hr)?;
            }
            if let Some(stream) = astream {
                for pkt in audio {
                    write_audio(stream, pkt)?;
                }
            }

            writer.Finalize().map_err(hr)?;
            Ok(())
        }
    }

    unsafe fn make_sample(
        data: &[u8],
        pts: i64,
        dur: i64,
        keyframe: bool,
    ) -> RResult<IMFSample> {
        let buffer = MFCreateMemoryBuffer(data.len() as u32).map_err(hr)?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        buffer.Lock(&mut ptr, None, None).map_err(hr)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        buffer.Unlock().map_err(hr)?;
        buffer.SetCurrentLength(data.len() as u32).map_err(hr)?;

        let sample = MFCreateSample().map_err(hr)?;
        sample.AddBuffer(&buffer).map_err(hr)?;
        sample.SetSampleTime(pts).map_err(hr)?;
        sample.SetSampleDuration(dur).map_err(hr)?;
        if keyframe {
            let _ = sample.SetUINT32(&MFSampleExtension_CleanPoint, 1);
        }
        Ok(sample)
    }

    // -------------------------------------------------------------- misc
    pub(super) fn rss_bytes() -> u64 {
        unsafe {
            let mut pmc = PROCESS_MEMORY_COUNTERS::default();
            let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, size).is_ok() {
                pmc.WorkingSetSize as u64
            } else {
                0
            }
        }
    }

    struct MmcssRegistration(HANDLE);

    impl Drop for MmcssRegistration {
        fn drop(&mut self) {
            unsafe {
                // MMCSS requires this call on the thread that registered.
                let _ = AvRevertMmThreadCharacteristics(self.0);
            }
        }
    }

    fn boost_thread() -> Option<MmcssRegistration> {
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        }
        // MMCSS "Capture" class prevents the scheduler from parking us while a
        // full-screen game hogs the CPU.
        unsafe {
            let mut task_index = 0u32;
            let class: Vec<u16> = "Capture\0".encode_utf16().collect();
            AvSetMmThreadCharacteristicsW(
                PCWSTR(class.as_ptr()),
                &mut task_index,
            )
            .ok()
            .map(MmcssRegistration)
        }
    }

    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::System::Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW};

    #[derive(Default)]
    struct CaptureTrace {
        desktop: u32,
        repeated: u32,
        submitted: u32,
        encoded: u32,
        window: Duration,
        skipped: u32,
    }

    fn trace_worker(
        write: impl Fn(CaptureTrace) + Send + 'static,
    ) -> Option<std::sync::mpsc::SyncSender<CaptureTrace>> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new().name("clipflow-capture-trace".into()).spawn(move || {
            for report in rx { write(report); }
        }).ok()?;
        Some(tx)
    }

    fn capture_trace() -> Option<&'static std::sync::mpsc::SyncSender<CaptureTrace>> {
        use std::sync::{mpsc::SyncSender, OnceLock};
        static TRACE: OnceLock<Option<SyncSender<CaptureTrace>>> = OnceLock::new();
        if !log::log_enabled!(log::Level::Trace) {
            return None;
        }
        // At most one logger for the process, even if stderr is blocked while
        // the user disarms and rearms. It sleeps without polling between reports.
        TRACE.get_or_init(|| trace_worker(|r| {
            log::trace!(
                "[clipflow] desktop frames={}, repeat ticks={}, submitted={}, encoded={}, window_ms={:.2}, skipped_reports={}",
                r.desktop, r.repeated, r.submitted, r.encoded, r.window.as_secs_f64() * 1000., r.skipped
            );
        })).as_ref()
    }

    #[cfg(test)]
    #[test]
    fn blocked_logger_cannot_block_capture_or_disarm() {
        use std::sync::mpsc::{channel, TrySendError};
        let (entered, consumer_entered) = channel();
        let (release, consumer_release) = channel::<()>();
        let (finished, consumer_finished) = channel();
        let tx = trace_worker(move |_| {
            if entered.send(()).is_ok() {
                let _ = consumer_release.recv();
            }
            let _ = finished.send(());
        }).unwrap();
        assert!(tx.try_send(CaptureTrace::default()).is_ok());
        consumer_entered.recv_timeout(Duration::from_secs(2)).unwrap();
        // The worker is still in the output call. A single pending report fits.
        assert!(tx.try_send(CaptureTrace::default()).is_ok());
        assert!(matches!(tx.try_send(CaptureTrace::default()), Err(TrySendError::Full(_))));
        drop(tx);
        drop(release);
        consumer_finished.recv_timeout(Duration::from_secs(2)).unwrap();
        consumer_finished.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    // ------------------------------------------------------- capture loop
    pub(super) fn capture_loop(
        shared: Arc<SharedState>,
        cfg: RecorderConfig,
        fmt: Arc<Mutex<Option<VideoFormatHeader>>>,
        qpc_origin: i64,
        qpc_freq: i64,
    ) {
        let _mmcss = boost_thread();
        let trace = capture_trace();
        let mut skipped_reports = 0u32;
        let _session = match MfSession::new() {
            Ok(s) => s,
            Err(e) => {
                shared.fail(format!("Media Foundation unavailable: {e}"));
                return;
            }
        };

        let clock = QpcClock::from_origin(qpc_origin, qpc_freq);
        let mut backoff_ms = 40u64;

        'outer: while !shared.stop_requested.load(Ordering::Acquire) {
            // ---------------- build (or rebuild) the graphics stack -------
            let mut gfx = match GraphicsStack::create(cfg.monitor_index) {
                Ok(g) => g,
                Err(e) => {
                    shared.set_state(EngineState::Recovering);
                    shared.fail(format!("{e}"));
                    std::thread::sleep(Duration::from_millis(backoff_ms));
                    backoff_ms = (backoff_ms * 2).min(2_000);
                    continue 'outer;
                }
            };

            let dst_w = if cfg.width == 0 { gfx.src_width } else { cfg.width } & !1;
            let dst_h = if cfg.height == 0 { gfx.src_height } else { cfg.height } & !1;

            let converter = match ColorConverter::new(
                &gfx.device,
                &gfx.context,
                gfx.src_width,
                gfx.src_height,
                dst_w,
                dst_h,
                cfg.target_fps,
            ) {
                Ok(c) => c,
                Err(e) => {
                    shared.fail(format!("video processor: {e}"));
                    std::thread::sleep(Duration::from_millis(backoff_ms));
                    backoff_ms = (backoff_ms * 2).min(2_000);
                    continue 'outer;
                }
            };

            let mut encoder = match HardwareEncoder::create(
                &gfx.device,
                dst_w,
                dst_h,
                cfg.target_fps,
                cfg.bitrate_kbps,
                cfg.codec,
                &gfx.adapter_name,
                gfx.vram_mb,
            ) {
                Ok(e) => e,
                Err(e) => {
                    shared.fail(format!("encoder: {e}"));
                    std::thread::sleep(Duration::from_millis(backoff_ms));
                    backoff_ms = (backoff_ms * 2).min(2_000);
                    continue 'outer;
                }
            };

            *shared.encoder.write() = encoder.info.clone();
            *shared.dimensions.write() = encoder.dimensions();
            *fmt.lock() = Some(encoder.header.clone());
            *shared.last_error.write() = None;
            shared.set_state(EngineState::Buffering);
            backoff_ms = 40;

            let generation = shared.generation.load(Ordering::Acquire);
            let frame_interval = Duration::from_secs_f64(1.0 / cfg.target_fps.max(1) as f64);
            let frame_hns = HNS_PER_SECOND / cfg.target_fps.max(1) as i64;

            let mut next_deadline = Instant::now();
            let mut force_key = true;
            let mut was_gated = false;
            let mut resume_pts = 0;
            let mut has_converted_frame = false;
            let mut fps_window = Instant::now();
            let mut fps_frames = 0u32;
            let mut desktop_frames = 0u32;
            let mut repeated_ticks = 0u32;
            let mut submitted_frames = 0u32;

            // ---------------------------- steady-state capture ------------
            loop {
                if shared.stop_requested.load(Ordering::Acquire) {
                    break 'outer;
                }

                if shared.force_device_reset.swap(false, Ordering::AcqRel) {
                    log::warn!("[clipflow] simulated device reset requested via IPC");
                    shared.device_resets.fetch_add(1, Ordering::Relaxed);
                    shared.generation.fetch_add(1, Ordering::AcqRel);
                    shared.set_state(EngineState::Recovering);
                    encoder.flush();
                    drop(encoder);
                    drop(converter);
                    if gfx.reacquire_duplication(cfg.monitor_index).is_err() {
                        std::thread::sleep(Duration::from_millis(backoff_ms));
                    }
                    continue 'outer;
                }

                // Windows Rust uses a high-resolution waitable timer for sleep.
                // Keep an absolute deadline so scheduler jitter does not accrue.
                let now = Instant::now();
                if now < next_deadline {
                    std::thread::sleep(next_deadline - now);
                }
                next_deadline += frame_interval;
                if Instant::now() > next_deadline + frame_interval * 4 {
                    // We fell badly behind (machine suspended, GPU stalled):
                    // resync rather than trying to catch up frame by frame.
                    next_deadline = Instant::now() + frame_interval;
                    shared.dropped_frames.fetch_add(1, Ordering::Relaxed);
                }

                let submit_start = Instant::now();
                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource: Option<IDXGIResource> = None;

                let acquire = unsafe {
                    gfx.duplication
                        .AcquireNextFrame(0, &mut frame_info, &mut resource)
                };

                let frame_acquired = acquire.is_ok();
                let repeat_frame = matches!(&acquire, Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT);
                let mut texture: Option<ID3D11Texture2D> = None;
                match acquire {
                    Ok(()) => {
                        if let Some(res) = resource.as_ref() {
                            match res.cast::<ID3D11Texture2D>() {
                                Ok(t) => {
                                    if frame_info.LastPresentTime != 0 {
                                        desktop_frames += 1;
                                    }
                                    texture = Some(t);
                                }
                                Err(e) => {
                                    log::warn!("[clipflow] frame cast failed: {e}");
                                }
                            }
                        }
                    }
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        // Reuse the converted NV12 frame. The previous DXGI
                        // surface is no longer valid after ReleaseFrame.
                    }
                    Err(e) if is_device_lost(&e) => {
                        log::warn!("[clipflow] device lost during acquire: {e}");
                        shared.device_resets.fetch_add(1, Ordering::Relaxed);
                        shared.generation.fetch_add(1, Ordering::AcqRel);
                        shared.set_state(EngineState::Recovering);
                        encoder.flush();
                        drop(encoder);
                        drop(converter);
                        if gfx.reacquire_duplication(cfg.monitor_index).is_err() {
                            std::thread::sleep(Duration::from_millis(backoff_ms));
                        }
                        continue 'outer;
                    }
                    Err(e) => {
                        log::warn!("[clipflow] acquire error: {e}");
                        shared.dropped_frames.fetch_add(1, Ordering::Relaxed);
                    }
                }

                let may_submit = if shared.privacy_gate.load(Ordering::Acquire) {
                    was_gated = true;
                    has_converted_frame = false;
                    false
                } else if let Some(tex) = texture.as_ref() {
                    has_converted_frame = match converter.convert(tex) {
                        Ok(()) => true,
                        Err(e) => {
                            log::warn!("[clipflow] color convert failed: {e}");
                            shared.dropped_frames.fetch_add(1, Ordering::Relaxed);
                            false
                        }
                    };
                    has_converted_frame
                } else {
                    repeat_frame && has_converted_frame
                };

                if may_submit {
                    if texture.is_none() {
                        repeated_ticks += 1;
                    }
                    let pts = clock.now_hns();
                    if was_gated {
                        force_key = true;
                        resume_pts = pts;
                        was_gated = false;
                    }
                    let submit_ns = submit_start.elapsed().as_nanos() as u64;
                    let encode_start = Instant::now();

                    let mut encoded_frames = 0;
                    let mut drain_into_ring = |encoder: &mut HardwareEncoder| {
                        let result = encoder.drain(|payload, pts, dur, key| {
                            let mut ring = shared.ring.lock();
                            if pts < resume_pts || shared.privacy_gate.load(Ordering::Acquire) {
                                return;
                            }
                            let pkt = EncodedPacket {
                                track: TrackKind::Video,
                                data: payload,
                                pts_hns: pts,
                                duration_hns: dur,
                                keyframe: key,
                                generation,
                            };
                            ring.push(pkt);
                            encoded_frames += 1;
                        });
                        if let Err(e) = result {
                            log::warn!("[clipflow] encoder drain failed: {e}");
                        }
                    };

                    // Collecting async output can let the encoder accept this frame.
                    if encoder.async_mode {
                        drain_into_ring(&mut encoder);
                    }
                    match encoder.submit(&converter.nv12, pts, frame_hns, force_key) {
                        Ok(true) => {
                            submitted_frames += 1;
                            force_key = false;
                        }
                        Ok(false) => {
                            shared.dropped_frames.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(e) => {
                            log::warn!("[clipflow] encoder submit failed: {e}");
                            shared.dropped_frames.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    if !encoder.async_mode {
                        drain_into_ring(&mut encoder);
                    }

                    shared
                        .frames_encoded
                        .fetch_add(u64::from(encoded_frames), Ordering::Relaxed);
                    shared
                        .encode_ns_total
                        .fetch_add(encode_start.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    shared.submit_ns_total.fetch_add(submit_ns, Ordering::Relaxed);
                    fps_frames += encoded_frames;
                }

                if frame_acquired {
                    unsafe {
                        let _ = gfx.duplication.ReleaseFrame();
                    }
                }

                let now = Instant::now();
                let elapsed = now - fps_window;
                if elapsed >= Duration::from_millis(500) {
                    *shared.capture_fps.write() = fps_frames as f32 / elapsed.as_secs_f32();
                    if let Some(trace) = trace {
                        let report = CaptureTrace {
                            desktop: desktop_frames, repeated: repeated_ticks, submitted: submitted_frames,
                            encoded: fps_frames, window: elapsed, skipped: skipped_reports,
                        };
                        skipped_reports = if trace.try_send(report).is_ok() { 0 } else {
                            skipped_reports.saturating_add(1)
                        };
                    }
                    fps_frames = 0;
                    desktop_frames = 0;
                    repeated_ticks = 0;
                    submitted_frames = 0;
                    fps_window = now;
                }
            }
        }

        shared.set_state(EngineState::Idle);
        shared.running.store(false, Ordering::Release);
    }
}

// ===========================================================================
//                  CROSS-PLATFORM / SIMULATION IMPLEMENTATION
// ===========================================================================
//
// Compiled on non-Windows hosts (or with `--features headless-sim`) so the IPC
// surface, ring-buffer logic and the entire UI remain testable off-Windows.

#[cfg(any(not(windows), feature = "headless-sim"))]
mod sim {
    use super::*;

    pub(super) fn rss_bytes() -> u64 {
        18 * 1024 * 1024
    }


    pub(super) fn mux(
        path: &Path,
        header: &VideoFormatHeader,
        video: &[EncodedPacket],
        _audio: &[EncodedPacket],
    ) -> RResult<()> {
        // Emit a structurally valid (if tiny) file so downstream code paths -
        // metadata scan, trimming, deletion - all still exercise real IO.
        let mut bytes = Vec::with_capacity(1024 + video.len() * 32);
        bytes.extend_from_slice(&[
            0x00, 0x00, 0x00, 0x18, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm', 0x00, 0x00,
            0x02, 0x00, b'i', b's', b'o', b'm', b'i', b's', b'o', b'2',
        ]);
        bytes.extend_from_slice(&header.sequence_header);
        for p in video {
            bytes.extend_from_slice(&p.data);
        }
        std::fs::write(path, bytes)?;
        Ok(())
    }

    pub(super) fn capture_loop(
        shared: Arc<SharedState>,
        cfg: RecorderConfig,
        fmt: Arc<Mutex<Option<VideoFormatHeader>>>,
        _qpc_origin: i64,
        _qpc_freq: i64,
    ) {
        let w = if cfg.width == 0 { 1920 } else { cfg.width };
        let h = if cfg.height == 0 { 1080 } else { cfg.height };

        *shared.encoder.write() = EncoderInfo {
            vendor: EncoderVendor::MediaFoundationSoftware,
            friendly_name: "Synthetic pipeline (headless-sim)".into(),
            codec: cfg.codec.as_str().into(),
            hardware: false,
            adapter_name: "Virtual Adapter".into(),
            dedicated_vram_mb: 0,
        };
        *shared.dimensions.write() = (w, h);
        *fmt.lock() = Some(VideoFormatHeader {
            width: w,
            height: h,
            fps_num: cfg.target_fps,
            fps_den: 1,
            bitrate: cfg.bitrate_kbps * 1000,
            profile: 100,
            codec: 0,
            sequence_header: vec![0, 0, 0, 1, 0x67, 0x64, 0x00, 0x2A],
        });
        shared.set_state(EngineState::Buffering);

        let frame_hns = HNS_PER_SECOND / cfg.target_fps.max(1) as i64;
        let bytes_per_frame = (cfg.bitrate_kbps as usize * 1000 / 8) / cfg.target_fps.max(1) as usize;
        let interval = Duration::from_secs_f64(1.0 / cfg.target_fps.max(1) as f64);
        let mut pts = 0i64;
        let mut n = 0u64;
        let mut was_gated = false;
        let generation = shared.generation.load(Ordering::Acquire);
        let start = Instant::now();

        while !shared.stop_requested.load(Ordering::Acquire) {
            // Privacy mode: no game focused → nothing enters the ring buffer.
            if shared.privacy_gate.load(Ordering::Acquire) {
                was_gated = true;
                std::thread::sleep(interval);
                continue;
            }
            // Resuming from a gate: restart the GOP cadence so the buffer
            // begins on a key frame again.
            if was_gated {
                was_gated = false;
                n = 0;
            }
            let key = n % cfg.target_fps.max(1) as u64 == 0;
            let size = if key { bytes_per_frame * 6 } else { bytes_per_frame };
            let pkt = EncodedPacket {
                track: TrackKind::Video,
                data: Arc::from(vec![(n % 251) as u8; size.max(64)].into_boxed_slice()),
                pts_hns: pts,
                duration_hns: frame_hns,
                keyframe: key,
                generation,
            };
            shared.ring.lock().push(pkt);
            shared.frames_encoded.fetch_add(1, Ordering::Relaxed);
            shared.encode_ns_total.fetch_add(1_400_000, Ordering::Relaxed);
            shared.submit_ns_total.fetch_add(300_000, Ordering::Relaxed);
            pts += frame_hns;
            n += 1;
            if n % 30 == 0 {
                *shared.capture_fps.write() = n as f32 / start.elapsed().as_secs_f32().max(0.001);
            }
            std::thread::sleep(interval);
        }

        shared.set_state(EngineState::Idle);
        shared.running.store(false, Ordering::Release);
    }
}

// ---------------------------------------------------------------------------
// Platform dispatch
// ---------------------------------------------------------------------------

#[cfg(all(windows, not(feature = "headless-sim")))]
use win as platform;
#[cfg(any(not(windows), feature = "headless-sim"))]
use sim as platform;

fn capture_thread_main(
    shared: Arc<SharedState>,
    cfg: RecorderConfig,
    fmt: Arc<Mutex<Option<VideoFormatHeader>>>,
    qpc_origin: i64,
    qpc_freq: i64,
) {
    platform::capture_loop(shared, cfg, fmt, qpc_origin, qpc_freq);
}

fn mux_packets_to_mp4(
    path: &Path,
    header: &VideoFormatHeader,
    video: &[EncodedPacket],
    audio: &[EncodedPacket],
) -> RResult<()> {
    platform::mux(path, header, video, audio)
}

pub fn process_rss_bytes() -> u64 {
    platform::rss_bytes()
}

// ---------------------------------------------------------------------------
// Monitor enumeration (used by the settings panel)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub index: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub primary: bool,
    pub adapter: String,
}

pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    #[cfg(all(windows, not(feature = "headless-sim")))]
    {
        use windows::Win32::Graphics::Dxgi::*;
        let mut out = Vec::new();
        unsafe {
            let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
                return out;
            };
            let mut flat = 0u32;
            let mut ai = 0u32;
            while let Ok(adapter) = factory.EnumAdapters1(ai) {
                let Ok(adesc) = adapter.GetDesc1() else {
                    ai += 1;
                    continue;
                };
                let adapter_name = String::from_utf16_lossy(
                    &adesc.Description[..adesc
                        .Description
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(adesc.Description.len())],
                );
                let mut oi = 0u32;
                while let Ok(output) = adapter.EnumOutputs(oi) {
                    if let Ok(odesc) = output.GetDesc() {
                        let r = odesc.DesktopCoordinates;
                        out.push(MonitorInfo {
                            index: flat,
                            name: String::from_utf16_lossy(
                                &odesc.DeviceName[..odesc
                                    .DeviceName
                                    .iter()
                                    .position(|&c| c == 0)
                                    .unwrap_or(odesc.DeviceName.len())],
                            ),
                            width: (r.right - r.left) as u32,
                            height: (r.bottom - r.top) as u32,
                            refresh_hz: 0,
                            primary: r.left == 0 && r.top == 0,
                            adapter: adapter_name.clone(),
                        });
                    }
                    flat += 1;
                    oi += 1;
                }
                ai += 1;
            }
        }
        out
    }

    #[cfg(any(not(windows), feature = "headless-sim"))]
    {
        vec![MonitorInfo {
            index: 0,
            name: "\\\\.\\DISPLAY1 (virtual)".into(),
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            primary: true,
            adapter: "Virtual Adapter".into(),
        }]
    }
}
