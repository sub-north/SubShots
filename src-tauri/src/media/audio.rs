//! WASAPI loopback + microphone capture, mixed and AAC-encoded into the same
//! rolling ring buffer that holds the video packets.
//!
//! Drift avoidance
//! ---------------
//! WASAPI hands every packet a QPC timestamp taken by the audio engine itself.
//! We convert that stamp with exactly the same [`QpcClock`] epoch the capture
//! thread uses for video, so A/V share one monotonic timeline. No resampling
//! guesswork, no "add 40 ms and hope" - the muxer just writes the stamps.
//!
//! The mic is mixed into the loopback stream in the float domain with a -3 dB
//! pad on both sources to avoid inter-sample clipping. The mix balance is
//! user-controlled: `game_gain`/`mic_gain` carry the permille volumes (0-1000)
//! set in Settings, read fresh on every loop so changes apply live without an
//! engine restart.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use parking_lot::Mutex;

use super::recorder::{EncodedPacket, RecorderError, RollingRingBuffer, TrackKind, HNS_PER_SECOND};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;
pub const AAC_BYTES_PER_SECOND: u32 = 24_000; // 192 kbit/s stereo

pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    handles: Vec<std::thread::JoinHandle<()>>,
}

impl AudioCapture {
    /// `status` is the engine's shared audio-error slot: the thread writes the
    /// reason it cannot capture (endpoint busy, AAC missing...) so the UI can
    /// show *why* clips come out without audio instead of guessing.
    pub fn start(
        system: bool,
        mic: bool,
        qpc_origin: i64,
        qpc_freq: i64,
        game_gain: Arc<AtomicU32>,
        mic_gain: Arc<AtomicU32>,
        ring: Arc<Mutex<RollingRingBuffer>>,
        generation: Arc<AtomicU32>,
        status: Arc<Mutex<Option<String>>>,
    ) -> Result<Self, RecorderError> {
        let stop = Arc::new(AtomicBool::new(false));
        let mut handles = Vec::new();

        if system || mic {
            let stop_c = Arc::clone(&stop);
            let gg_c = Arc::clone(&game_gain);
            let mg_c = Arc::clone(&mic_gain);
            let ring_c = Arc::clone(&ring);
            let gen_c = Arc::clone(&generation);
            let status_c = Arc::clone(&status);
            let h = std::thread::Builder::new()
                .name("clipflow-audio".into())
                .spawn(move || {
                    imp::run(
                        system,
                        mic,
                        qpc_origin,
                        qpc_freq,
                        gg_c,
                        mg_c,
                        stop_c,
                        ring_c,
                        gen_c,
                        status_c,
                    );
                })
                .map_err(|e| RecorderError::Other(format!("audio thread: {e}")))?;
            handles.push(h);
        }

        Ok(Self { stop, handles })
    }

    pub fn stop(self) {
        self.stop.store(true, Ordering::Release);
        for h in self.handles {
            let _ = h.join();
        }
    }
}

// ---------------------------------------------------------------------------
// Windows implementation
// ---------------------------------------------------------------------------

#[cfg(all(windows, not(feature = "headless-sim")))]
mod imp {
    use super::*;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Media::Audio::*;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    use windows::Win32::System::Threading::{CreateEventW, WaitForMultipleObjects};

    const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: windows::core::GUID =
        windows::core::GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

    struct Endpoint {
        client: IAudioClient,
        capture: IAudioCaptureClient,
        channels: u32,
        float: bool,
        bits: u32,
        ready: Option<OwnedHandle>,
        signaled: bool,
    }

    unsafe fn open_endpoint(loopback: bool) -> windows::core::Result<Endpoint> {
        open_endpoint_mode(loopback, true).or_else(|_| open_endpoint_mode(loopback, false))
    }

    unsafe fn open_endpoint_mode(loopback: bool, event_driven: bool) -> windows::core::Result<Endpoint> {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDefaultAudioEndpoint(
            if loopback { eRender } else { eCapture },
            eConsole,
        )?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let mix = client.GetMixFormat()?;
        let wf = &mut *mix;

        let mut flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM;
        if wf.nSamplesPerSec != SAMPLE_RATE {
            // Keep the endpoint's sample/channel representation and let the
            // Windows shared-mode mixer resample to the AAC clock.
            wf.nSamplesPerSec = SAMPLE_RATE;
            wf.nAvgBytesPerSec = SAMPLE_RATE * u32::from(wf.nBlockAlign);
            flags |= AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        }
        if loopback {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        if event_driven {
            flags |= AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
        }

        let initialized = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            1_000_000, // 100 ms buffer in 100 ns units (prevents underruns/chopping)
            0,
            mix,
            None,
        );
        let channels = wf.nChannels as u32;
        let bits = wf.wBitsPerSample as u32;

        // Determine sample encoding (mix format is virtually always 32-bit float).
        let float = if wf.wFormatTag == 0xFFFE {
            let ext = mix as *const WAVEFORMATEXTENSIBLE;
            let subformat = unsafe { std::ptr::addr_of!((*ext).SubFormat).read_unaligned() };
            subformat == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        } else {
            wf.wFormatTag == 3
        };

        CoTaskMemFree(Some(mix as *const std::ffi::c_void));
        initialized?;
        let capture: IAudioCaptureClient = client.GetService()?;
        let ready = if event_driven {
            let event = CreateEventW(None, false, false, None)?;
            let owned = OwnedHandle::from_raw_handle(event.0);
            client.SetEventHandle(event)?;
            Some(owned)
        } else {
            None
        };
        client.Start()?;

        Ok(Endpoint {
            client,
            capture,
            channels,
            float,
            bits,
            ready,
            signaled: false,
        })
    }

    // Drain both devices after either one signals. Stay on the old polling
    // cadence until each device proves its event works (including old loopback
    // drivers), then allow silence to sleep. Bound shutdown/retry latency.
    unsafe fn wait_for_audio(mut endpoints: [Option<&mut Endpoint>; 2]) {
        let mut handles = [HANDLE::default(); 2];
        let mut count = 0;
        let mut timeout = 16;
        for ep in endpoints.iter().flatten() {
            if !ep.signaled {
                timeout = 8;
            }
            if let Some(ready) = ep.ready.as_ref() {
                handles[count] = HANDLE(ready.as_raw_handle());
                count += 1;
            }
        }
        if count == 0 {
            std::thread::sleep(std::time::Duration::from_millis(timeout as u64));
            return;
        }
        let result = WaitForMultipleObjects(&handles[..count], false, timeout);
        let index = result.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
        if let Some(handle) = handles[..count].get(index) {
            for ep in endpoints.iter_mut().flatten() {
                if ep.ready.as_ref().is_some_and(|ready| ready.as_raw_handle() == handle.0) {
                    ep.signaled = true;
                }
            }
        }
    }

    /// Drains all ready packets from a WASAPI capture endpoint.
    /// Returns `false` if the endpoint returned an error (e.g. invalidated on
    /// unplug or default-device change) so the caller can reopen it.
    unsafe fn drain_endpoint(ep: &Endpoint, out: &mut Vec<f32>, qpc_first: &mut Option<i64>) -> bool {
        loop {
            let packet = match ep.capture.GetNextPacketSize() {
                Ok(p) => p,
                Err(_) => return false,
            };
            if packet == 0 {
                return true;
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            let mut dev_pos = 0u64;
            let mut qpc = 0u64;
            if ep
                .capture
                .GetBuffer(
                    &mut data,
                    &mut frames,
                    &mut flags,
                    Some(&mut dev_pos),
                    Some(&mut qpc),
                )
                .is_err()
            {
                return false;
            }
            if qpc_first.is_none() && qpc != 0 && flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 == 0 {
                *qpc_first = Some(qpc as i64);
            }

            let silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
            let n = frames as usize * ep.channels as usize;
            if silent || data.is_null() {
                out.extend(std::iter::repeat(0.0).take(frames as usize * CHANNELS as usize));
            } else if ep.float {
                let src = std::slice::from_raw_parts(data as *const f32, n);
                downmix(src, ep.channels, out);
            } else if ep.bits == 16 {
                let src = std::slice::from_raw_parts(data as *const i16, n);
                let tmp: Vec<f32> = src.iter().map(|s| *s as f32 / 32768.0).collect();
                downmix(&tmp, ep.channels, out);
            } else {
                out.extend(std::iter::repeat(0.0).take(frames as usize * CHANNELS as usize));
            }
            let _ = ep.capture.ReleaseBuffer(frames);
        }
    }

    /// Any channel layout ➜ interleaved stereo.
    fn downmix(src: &[f32], channels: u32, out: &mut Vec<f32>) {
        match channels {
            1 => {
                for s in src {
                    out.push(*s);
                    out.push(*s);
                }
            }
            2 => out.extend_from_slice(src),
            n => {
                let n = n as usize;
                for frame in src.chunks_exact(n) {
                    // L = FL + 0.707*C + 0.707*SL, R = FR + 0.707*C + 0.707*SR
                    let c = frame.get(2).copied().unwrap_or(0.0) * 0.707;
                    let l = frame[0] + c + frame.get(4).copied().unwrap_or(0.0) * 0.707;
                    let r = frame[1] + c + frame.get(5).copied().unwrap_or(0.0) * 0.707;
                    out.push(l.clamp(-1.0, 1.0));
                    out.push(r.clamp(-1.0, 1.0));
                }
            }
        }
    }

    /// Media Foundation AAC encoder MFT wrapper (PCM16 stereo 48 k ➜ AAC-LC).
    struct AacEncoder {
        transform: IMFTransform,
    }

    impl AacEncoder {
        unsafe fn new() -> windows::core::Result<Self> {
            let transform: IMFTransform = CoCreateInstance(
                &AACMFTEncoder,
                None,
                windows::Win32::System::Com::CLSCTX_INPROC_SERVER,
            )?;

            let in_type = MFCreateMediaType()?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            in_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
            in_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS)?;
            in_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            in_type.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, CHANNELS * 2)?;
            in_type.SetUINT32(
                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                SAMPLE_RATE * CHANNELS * 2,
            )?;

            let out_type = MFCreateMediaType()?;
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            out_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
            out_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS)?;
            out_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            out_type.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AAC_BYTES_PER_SECOND)?;
            out_type.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
            out_type.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)?;

            transform.SetOutputType(0, &out_type, 0)?;
            transform.SetInputType(0, &in_type, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            Ok(Self { transform })
        }

        unsafe fn encode(
            &self,
            pcm: &[i16],
            pts_hns: i64,
            mut sink: impl FnMut(Arc<[u8]>, i64, i64),
        ) -> windows::core::Result<()> {
            let bytes = pcm.len() * 2;
            let buffer = MFCreateMemoryBuffer(bytes as u32)?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            std::ptr::copy_nonoverlapping(pcm.as_ptr() as *const u8, ptr, bytes);
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes as u32)?;

            let duration = (pcm.len() as i64 / CHANNELS as i64) * HNS_PER_SECOND
                / SAMPLE_RATE as i64;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(pts_hns)?;
            sample.SetSampleDuration(duration)?;
            self.transform.ProcessInput(0, &sample, 0)?;

            loop {
                let mut status = 0u32;
                let info = self.transform.GetOutputStreamInfo(0)?;
                let out_buffer = MFCreateMemoryBuffer(info.cbSize.max(4096))?;
                let out_sample = MFCreateSample()?;
                out_sample.AddBuffer(&out_buffer)?;

                let mut out = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: std::mem::ManuallyDrop::new(Some(out_sample)),
                    dwStatus: 0,
                    pEvents: std::mem::ManuallyDrop::new(None),
                }];

                let result = self.transform.ProcessOutput(0, &mut out, &mut status);
                // Take both COM pointers before any return, including the
                // normal NEED_MORE_INPUT result at the end of each drain.
                let sample = std::mem::ManuallyDrop::take(&mut out[0].pSample);
                let _events = std::mem::ManuallyDrop::take(&mut out[0].pEvents);
                match result {
                    Ok(()) => {}
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(e) => return Err(e),
                }

                let Some(out_sample) = sample else { break };
                let t = out_sample.GetSampleTime().unwrap_or(pts_hns);
                let d = out_sample.GetSampleDuration().unwrap_or(duration);
                let payload = crate::media::copy_encoded_sample(&out_sample)?;
                if !payload.is_empty() {
                    sink(payload, t, d);
                }
            }
            Ok(())
        }
    }

    /// Opens an endpoint, reporting the failure reason into `status`. Returns
    /// `Ok(Some(ep))` on success, `Ok(None)` when the feature is disabled, and
    /// `Err` when the endpoint could not be opened (the shared `status` slot
    /// already carries the human-readable reason).
    unsafe fn open_reported(
        loopback: bool,
        status: &Mutex<Option<String>>,
    ) -> Result<Option<Endpoint>, ()> {
        match open_endpoint(loopback) {
            Ok(ep) => Ok(Some(ep)),
            Err(e) => {
                let msg = if loopback {
                    format!("system audio loopback unavailable: {e}")
                } else {
                    format!("microphone unavailable: {e}")
                };
                *status.lock() = Some(msg.clone());
                log::warn!("[clipflow::audio] {msg}");
                Err(())
            }
        }
    }

    pub(super) fn run(
        system: bool,
        mic: bool,
        qpc_origin: i64,
        qpc_freq: i64,
        game_gain: Arc<AtomicU32>,
        mic_gain: Arc<AtomicU32>,
        stop: Arc<AtomicBool>,
        ring: Arc<Mutex<RollingRingBuffer>>,
        generation: Arc<AtomicU32>,
        status: Arc<Mutex<Option<String>>>,
    ) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).is_err() {
                *status.lock() = Some("Media Foundation failed to start".into());
                CoUninitialize();
                return;
            }

            // Loopback + the AAC encoder are both *retried* forever: a game
            // holding the render device in exclusive mode makes the very first
            // `Initialize` fail with AUDCLNT_E_DEVICE_IN_USE (0x8889000A), and
            // the AAC MFT can briefly be contended on system wake. ClipFlow
            // must keep the buffer armed with video while audio sorts itself
            // out, then join seamlessly — never silently produce audio-less
            // clips for the whole session.
            let mut loopback: Option<Endpoint> = None;
            let mut microphone: Option<Endpoint> = None;
            let mut encoder: Option<AacEncoder> = None;
            let mut last_attempt = std::time::Instant::now() - std::time::Duration::from_secs(1);

            let freq = if qpc_freq == 0 {
                let mut f = 0i64;
                let _ = QueryPerformanceFrequency(&mut f);
                if f == 0 { HNS_PER_SECOND } else { f }
            } else {
                qpc_freq
            };
            let origin = if qpc_origin == 0 {
                let mut o = 0i64;
                let _ = QueryPerformanceCounter(&mut o);
                o
            } else {
                qpc_origin
            };
            // WASAPI GetBuffer already expresses QPC positions in 100 ns units.
            let origin_hns = (origin as i128 * HNS_PER_SECOND as i128 / freq as i128) as i64;

            // AAC-LC frames are 1024 samples; feed the MFT in exact multiples.
            const FRAME_SAMPLES: usize = 1024 * CHANNELS as usize;
            let mut pending: Vec<f32> = Vec::with_capacity(FRAME_SAMPLES * 8);
            let mut mic_pending: Vec<f32> = Vec::with_capacity(FRAME_SAMPLES * 8);
            let mut pcm = Vec::<i16>::with_capacity(FRAME_SAMPLES);
            let mut samples_written: i64 = 0;
            let mut qpc_first: Option<i64> = None;
            let mut last_loopback_rx = std::time::Instant::now();
            let mut last_privacy_epoch = ring.lock().privacy_epoch();

            while !stop.load(Ordering::Acquire) {
                let privacy_epoch = ring.lock().privacy_epoch();
                if privacy_epoch != last_privacy_epoch {
                    // Releasing the endpoints discards unread packets. Replacing
                    // the AAC transform also discards its delayed access units.
                    loopback = None;
                    microphone = None;
                    encoder = None;
                    pending.clear();
                    mic_pending.clear();
                    qpc_first = None;
                    samples_written = 0;
                    last_attempt = std::time::Instant::now() - std::time::Duration::from_secs(1);
                    last_privacy_epoch = privacy_epoch;
                }
                if privacy_epoch % 2 != 0 {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    continue;
                }
                // (Re)open endpoints every second until the device is free.
                if last_attempt.elapsed() >= std::time::Duration::from_secs(1) {
                    last_attempt = std::time::Instant::now();
                    if system && loopback.is_none() {
                        match open_reported(true, &status) {
                            Ok(Some(ep)) => loopback = Some(ep),
                            Ok(None) => {}
                            Err(()) => {}
                        }
                    }
                    if mic && microphone.is_none() {
                        match open_reported(false, &status) {
                            Ok(Some(ep)) => microphone = Some(ep),
                            Ok(None) => {}
                            Err(()) => {}
                        }
                    }
                    if encoder.is_none() && (loopback.is_some() || microphone.is_some()) {
                        match AacEncoder::new() {
                            Ok(e) => {
                                encoder = Some(e);
                                *status.lock() = None;
                            }
                            Err(e) => {
                                *status.lock() =
                                    Some(format!("AAC encoder unavailable: {e}"));
                                log::warn!("[clipflow::audio] AAC MFT: {e}");
                            }
                        }
                    }
                }

                wait_for_audio([loopback.as_mut(), microphone.as_mut()]);
                if loopback.is_none() && microphone.is_none() {
                    continue;
                }

                let mut packet_time = None;
                let mut mic_time = None;
                let mut loopback_before = pending.len();
                let mut loopback_ok = true;
                if let Some(ep) = loopback.as_ref() {
                    loopback_ok = drain_endpoint(ep, &mut pending, &mut packet_time);
                }
                if !loopback_ok {
                    log::warn!("[clipflow::audio] loopback endpoint invalidated; will reopen");
                    loopback = None;
                }
                if pending.len() > loopback_before {
                    last_loopback_rx = std::time::Instant::now();
                }
                let mut mic_before = mic_pending.len();
                let mut mic_ok = true;
                if let Some(ep) = microphone.as_ref() {
                    mic_ok = drain_endpoint(ep, &mut mic_pending, &mut mic_time);
                }
                if !mic_ok {
                    log::warn!("[clipflow::audio] microphone endpoint invalidated; will reopen");
                    microphone = None;
                }
                if loopback.is_none() || (packet_time.is_none() && last_loopback_rx.elapsed() >= std::time::Duration::from_millis(60)) {
                    if loopback.is_none() {
                        packet_time = mic_time;
                    }
                }
                if let Some(stamp) = packet_time {
                    let queued_frames = loopback_before as i64 / CHANNELS as i64;
                    let expected = qpc_first.map(|first| first + (samples_written + queued_frames) * HNS_PER_SECOND / SAMPLE_RATE as i64);
                    if expected.map_or(true, |expected| stamp.abs_diff(expected) > (HNS_PER_SECOND / 2) as u64) {
                        // A silent endpoint can stop issuing packets. Resume
                        // on its real capture clock when sound returns.
                        pending.drain(..loopback_before);
                        mic_pending.drain(..mic_before);
                        loopback_before = 0;
                        mic_before = 0;
                        if let Some(enc) = encoder.as_ref() {
                            let _ = enc.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
                        }
                        qpc_first = Some(stamp);
                        samples_written = 0;
                    }
                }

                // Apply the mix balance to the samples captured *this* loop
                // only, so gains change live without ever scaling an
                // already-captured batch twice.
                let gg = game_gain.load(Ordering::Acquire) as f32 * 0.001;
                let mg = mic_gain.load(Ordering::Acquire) as f32 * 0.001;
                if gg != 1.0 && pending.len() > loopback_before {
                    for s in pending.iter_mut().skip(loopback_before) {
                        *s = (*s * gg).clamp(-1.0, 1.0);
                    }
                }
                if mg != 1.0 && mic_pending.len() > mic_before {
                    for s in mic_pending.iter_mut().skip(mic_before) {
                        *s = (*s * mg).clamp(-1.0, 1.0);
                    }
                }

                // If loopback is silent (>60 ms with no new packets) while the
                // mic is producing audio, pad loopback with silence so mic
                // audio never starves or gets wiped during desktop silence.
                if loopback.is_some()
                    && pending.len() < FRAME_SAMPLES
                    && mic_pending.len() >= FRAME_SAMPLES
                    && last_loopback_rx.elapsed() >= std::time::Duration::from_millis(60)
                {
                    let need = FRAME_SAMPLES - pending.len();
                    pending.extend(std::iter::repeat(0.0).take(need));
                    if qpc_first.is_none() {
                        qpc_first = mic_time;
                    }
                }

                // Bound raw queues if one side stalls or encoder isn't ready.
                if pending.len() > FRAME_SAMPLES * 16 {
                    pending.drain(..pending.len() - FRAME_SAMPLES * 16);
                }
                if mic_pending.len() > FRAME_SAMPLES * 16 {
                    mic_pending.drain(..mic_pending.len() - FRAME_SAMPLES * 16);
                }

                let Some(enc) = encoder.as_ref() else {
                    continue;
                };

                // Mix strictly one complete unmixed frame at a time into `pcm`
                // so partial frames are never double-mixed or double-padded.
                let epoch = qpc_first.unwrap_or(origin_hns);
                let mut enc_failed = false;
                while (loopback.is_some() && pending.len() >= FRAME_SAMPLES)
                    || (loopback.is_none() && mic_pending.len() >= FRAME_SAMPLES)
                {
                    pcm.clear();
                    if loopback.is_none() {
                        pcm.extend(
                            mic_pending
                                .drain(..FRAME_SAMPLES)
                                .map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16),
                        );
                    } else if mic_pending.len() >= FRAME_SAMPLES {
                        for (g, m) in pending
                            .drain(..FRAME_SAMPLES)
                            .zip(mic_pending.drain(..FRAME_SAMPLES))
                        {
                            let mixed = (g * 0.707 + m * 0.707).clamp(-1.0, 1.0);
                            pcm.push((mixed * 32767.0) as i16);
                        }
                    } else if microphone.is_some() {
                        for g in pending.drain(..FRAME_SAMPLES) {
                            let mixed = (g * 0.707).clamp(-1.0, 1.0);
                            pcm.push((mixed * 32767.0) as i16);
                        }
                    } else {
                        pcm.extend(
                            pending
                                .drain(..FRAME_SAMPLES)
                                .map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16),
                        );
                    }

                    let pts = epoch - origin_hns
                        + samples_written * HNS_PER_SECOND / SAMPLE_RATE as i64;
                    samples_written += 1024;

                    let gen = generation.load(Ordering::Acquire);
                    let ring_ref = &ring;
                    if let Err(e) = enc.encode(&pcm, pts, |payload, t, d| {
                        let mut ring = ring_ref.lock();
                        if ring.privacy_epoch() != privacy_epoch {
                            return;
                        }
                        ring.push(EncodedPacket {
                            track: TrackKind::Audio,
                            data: payload,
                            pts_hns: t,
                            duration_hns: d,
                            keyframe: true,
                            generation: gen,
                        });
                    }) {
                        *status.lock() = Some(format!("AAC encode error: {e}"));
                        log::warn!("[clipflow::audio] AAC encode error: {e}");
                        enc_failed = true;
                        break;
                    }
                }
                if enc_failed {
                    encoder = None;
                    last_attempt = std::time::Instant::now() - std::time::Duration::from_secs(1);
                }

            }

            if let Some(ep) = loopback.as_ref() {
                let _ = ep.client.Stop();
            }
            if let Some(ep) = microphone.as_ref() {
                let _ = ep.client.Stop();
            }
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

// ---------------------------------------------------------------------------
// Non-Windows stub
// ---------------------------------------------------------------------------

#[cfg(any(not(windows), feature = "headless-sim"))]
mod imp {
    use super::*;

    pub(super) fn run(
        _system: bool,
        _mic: bool,
        _qpc_origin: i64,
        _qpc_freq: i64,
        _game_gain: Arc<AtomicU32>,
        _mic_gain: Arc<AtomicU32>,
        stop: Arc<AtomicBool>,
        ring: Arc<Mutex<RollingRingBuffer>>,
        generation: Arc<AtomicU32>,
        _status: Arc<Mutex<Option<String>>>,
    ) {
        // 21.3 ms AAC frames of silence keep the muxer path exercised.
        let frame_hns = 1024 * HNS_PER_SECOND / SAMPLE_RATE as i64;
        let mut pts = 0i64;
        while !stop.load(Ordering::Acquire) {
            ring.lock().push(EncodedPacket {
                track: TrackKind::Audio,
                data: Arc::from(vec![0u8; 384].into_boxed_slice()),
                pts_hns: pts,
                duration_hns: frame_hns,
                keyframe: true,
                generation: generation.load(Ordering::Acquire),
            });
            pts += frame_hns;
            std::thread::sleep(std::time::Duration::from_millis(21));
        }
    }
}
