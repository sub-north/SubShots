//! Media subsystem: capture, encode, buffer, mux, trim.

pub mod audio;
pub mod gif;
pub mod library;
pub mod recorder;

pub use library::{ClipMetadata, TrimResult};
pub use recorder::{
    CaptureEngine, ClipWriteResult, Codec, EncoderInfo, EncoderVendor, EngineState, EngineStats,
    MonitorInfo, RecorderConfig, RecorderError,
};

/// Release the transform's output buffer immediately. Snapshots only clone the
/// Arc, so recording and replay export can share the same compressed bytes.
#[cfg(all(windows, not(feature = "headless-sim")))]
unsafe fn copy_encoded_sample(
    sample: &windows::Win32::Media::MediaFoundation::IMFSample,
) -> windows::core::Result<std::sync::Arc<[u8]>> {
    let buffer = sample.ConvertToContiguousBuffer()?;
    let mut ptr = std::ptr::null_mut();
    let mut len = 0;
    buffer.Lock(&mut ptr, None, Some(&mut len))?;
    let data = if len == 0 {
        std::sync::Arc::from([])
    } else {
        std::sync::Arc::from(std::slice::from_raw_parts(ptr, len as usize))
    };
    buffer.Unlock()?;
    Ok(data)
}
