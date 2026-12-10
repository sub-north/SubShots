use std::{
    os::windows::ffi::OsStrExt,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use windows::{
    core::PCWSTR,
    Win32::{
        Media::MediaFoundation::*,
        System::{Com::*, ProcessStatus::*, Threading::GetCurrentProcess},
    },
};
type RResult<T> = Result<T, RecorderError>;
#[derive(Debug)]
enum RecorderError {
    Other(String),
}
fn hr(e: windows::core::Error) -> RecorderError {
    RecorderError::Other(e.to_string())
}
struct EncodedPacket {
    data: Arc<[u8]>,
    pts_hns: i64,
    duration_hns: i64,
    keyframe: bool,
}
include!("production.rs");

unsafe fn read(
    path: &Path,
) -> windows::core::Result<(VideoFormatHeader, Vec<EncodedPacket>, Vec<EncodedPacket>)> {
    let w: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let r = MFCreateSourceReaderFromURL(PCWSTR(w.as_ptr()), None)?;
    let mut video = None;
    let mut audio = None;
    for index in 0..2u32 {
        let mt = r.GetNativeMediaType(index, 0)?;
        let major = mt.GetGUID(&MF_MT_MAJOR_TYPE)?;
        if major == MFMediaType_Video {
            video = Some((index, mt.clone()));
            assert_eq!(mt.GetGUID(&MF_MT_SUBTYPE)?, MFVideoFormat_H264);
        }
        if major == MFMediaType_Audio {
            audio = Some(index);
            assert_eq!(mt.GetGUID(&MF_MT_SUBTYPE)?, MFAudioFormat_AAC);
        }
        r.SetStreamSelection(index, true)?;
        r.SetCurrentMediaType(index, None, &mt)?;
    }
    let (vi, vm) = video.unwrap();
    let ai = audio.unwrap();
    let dim = vm.GetUINT64(&MF_MT_FRAME_SIZE)?;
    let rate = vm.GetUINT64(&MF_MT_FRAME_RATE)?;
    let mut header = VideoFormatHeader {
        width: (dim >> 32) as u32,
        height: dim as u32,
        fps_num: (rate >> 32) as u32,
        fps_den: rate as u32,
        codec: 0,
        bitrate: 10_000_000,
        profile: vm.GetUINT32(&MF_MT_MPEG2_PROFILE).unwrap_or(100),
        sequence_header: Vec::new(),
    };
    if let Ok(size) = vm.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) {
        header.sequence_header.resize(size as usize, 0);
        vm.GetBlob(
            &MF_MT_MPEG_SEQUENCE_HEADER,
            &mut header.sequence_header,
            None,
        )?;
    }
    let mut tracks: [Vec<EncodedPacket>; 2] = Default::default();
    let mut done = [false; 2];
    while !done.iter().all(|v| *v) {
        let mut index = 0;
        let mut flags = 0;
        let mut ts = 0;
        let mut out = None;
        r.ReadSample(
            MF_SOURCE_READER_ANY_STREAM.0 as u32,
            0,
            Some(&mut index),
            Some(&mut flags),
            Some(&mut ts),
            Some(&mut out),
        )?;
        let slot = if index == vi {
            0
        } else {
            assert_eq!(index, ai);
            1
        };
        if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            done[slot] = true;
            if !done.iter().all(|v| *v) {
                r.SetStreamSelection(index, false)?;
            }
        }
        if let Some(sample) = out {
            let key = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
            let duration = sample.GetSampleDuration()?;
            let buf = sample.ConvertToContiguousBuffer()?;
            let mut ptr = std::ptr::null_mut();
            let mut len = 0;
            buf.Lock(&mut ptr, None, Some(&mut len))?;
            assert!(len > 0);
            let data = Arc::from(std::slice::from_raw_parts(ptr, len as usize));
            buf.Unlock()?;
            tracks[slot].push(EncodedPacket {
                data,
                pts_hns: ts,
                duration_hns: duration,
                keyframe: key,
            });
        }
    }
    let [v, a] = tracks;
    Ok((header, v, a))
}

fn memory() -> (usize, usize) {
    unsafe {
        let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
        let n = std::mem::size_of_val(&m) as u32;
        m.cb = n;
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut m as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            n,
        )
        .unwrap();
        (m.WorkingSetSize, m.PrivateUsage)
    }
}
fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    let input = Path::new(&args[2]);
    let output = Path::new(&args[3]);
    assert!(input.is_file() && !output.exists());
    let mode = args[1].to_str().unwrap();
    let _session = MfSession::new().unwrap();
    let (h, v, mut a) = unsafe { read(input) }.unwrap();
    if let Some(filter) = args.get(4) {
        match filter.to_str().unwrap() {
            "late" => a.retain(|p| p.pts_hns > 1_200_000_000),
            "gap" => a.retain(|p| p.pts_hns < 100_000_000 || p.pts_hns > 1_300_000_000),
            "early" => a.retain(|p| p.pts_hns < 100_000_000),
            "none" => a.clear(),
            "lead" => a.iter_mut().for_each(|p| p.pts_hns -= 1_000_000),
            "lag" => a.iter_mut().for_each(|p| p.pts_hns += 1_000_000),
            _ => panic!("filter"),
        }
    }
    let size: usize = v.iter().chain(&a).map(|p| p.data.len()).sum();
    assert!(v.first().unwrap().keyframe);
    let stop = Arc::new(AtomicBool::new(false));
    let s = Arc::clone(&stop);
    let (ready, started) = std::sync::mpsc::channel();
    let sampler = std::thread::spawn(move || {
        let mut peak = memory();
        ready.send(peak).unwrap();
        let mut count = 0;
        while !s.load(Ordering::Acquire) {
            let m = memory();
            peak.0 = peak.0.max(m.0);
            peak.1 = peak.1.max(m.1);
            count += 1;
            std::thread::sleep(Duration::from_millis(1));
        }
        (peak, count)
    });
    let before = started.recv().unwrap();
    let start = Instant::now();
    match mode {
        "separate" => baseline_mux(output, &h, &v, &a),
        "interleaved" => interleaved_mux(output, &h, &v, &a),
        "throttled" => throttled_mux(output, &h, &v, &a),
        "queue" => queue_mux(output, &h, &v, &a),
        _ => panic!("Unknown mode"),
    }
    .unwrap();
    let elapsed = start.elapsed().as_secs_f64();
    stop.store(true, Ordering::Release);
    let (peak, observations) = sampler.join().unwrap();
    let after = memory();
    println!("mode={} video={} audio={} payload_bytes={} seconds={:.6} rss_before={} rss_peak={} rss_after={} private_before={} private_peak={} private_after={} samples={}",mode,v.len(),a.len(),size,elapsed,before.0,peak.0,after.0,before.1,peak.1,after.1,observations);
    std::hint::black_box((v, a));
}
