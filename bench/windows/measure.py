"""Measure a completed tray-replay trial. Requires FFmpeg and FFprobe."""
import argparse
from array import array
import csv
from collections import defaultdict
import json
import math
from pathlib import Path
import statistics
import subprocess


def probe(executable, path, *args):
    return json.loads(subprocess.check_output([executable, "-v", "error", *args, "-of", "json", path]))


def bar_position(row):
    runs = []
    start = None
    for x, value in enumerate(row + b"\x00"):
        if value > 35 and start is None:
            start = x
        elif value <= 35 and start is not None:
            if 117 <= x - start <= 128:
                runs.append((x + start - 1) / 2)
            start = None
    return runs[0] if len(runs) == 1 else None


def pulse_edges(samples, minimum):
    edges = []
    start = None
    for stamp, active in samples:
        if active and start is None:
            start = stamp
        elif not active and start is not None:
            if stamp-start >= minimum:
                edges.append(start)
            start = None
    return edges


def sync_metrics(path, ffmpeg, pts):
    flash = subprocess.check_output([ffmpeg, "-v", "error", "-i", path, "-vf",
        "crop=32:32:3360:1360,scale=1:1:flags=area,format=gray", "-fps_mode", "passthrough",
        "-an", "-f", "rawvideo", "-"])
    if len(flash) != len(pts):
        raise ValueError("Sync marker and presentation counts differ")
    video_edges = pulse_edges(zip(pts, (v > 220 for v in flash)), .6)
    # Restore gaps in the MP4 audio timeline before looking for both marker tones.
    rendered = subprocess.check_output([ffmpeg, "-v", "error", "-i", path, "-map", "0:a:0",
        "-af", "aresample=8000:async=1:first_pts=0", "-ac", "1", "-f", "s16le", "-"])
    samples = array("h", rendered)
    period = 160  # Both tones have a whole number of cycles in 20 ms.
    basis = [([math.cos(2*math.pi*i*f/8000) for i in range(period)],
              [math.sin(2*math.pi*i*f/8000) for i in range(period)]) for f in (750, 1350)]
    def bands():
        for i in range(0, len(samples)-period, period):
            block = samples[i:i+period]
            amplitudes = [math.hypot(sum(v*w for v,w in zip(block,cos)),
                                     sum(v*w for v,w in zip(block,sin))) * 2 / period for cos,sin in basis]
            yield i/8000, min(amplitudes) > 30 and max(amplitudes) < min(amplitudes)*2
    audio_edges = pulse_edges(bands(), .6)
    # Permit a partial pulse at either clip boundary. Keep missing in-clip pulses visible.
    pairs = [(v, min(audio_edges, key=lambda a: abs(a-v))) for v in video_edges if audio_edges]
    return dict(video_edges_s=video_edges, audio_edges_s=audio_edges,
                offsets_ms=[round((a-v)*1000, 1) for v,a in pairs if abs(a-v) < 2],
                unmatched_video=sum(all(abs(a-v) >= 2 for a in audio_edges) for v in video_edges),
                unmatched_audio=sum(all(abs(v-a) >= 2 for v in video_edges) for a in audio_edges))


def frame_id_metrics(path, ffmpeg, frame_count):
    # motion.py draws a white sentinel and 16 black/white squares above the
    # moving bars. A notification or test window can obscure a bar elsewhere.
    strip = subprocess.check_output([ffmpeg, "-v", "error", "-i", path, "-vf",
        "crop=720:2:0:48,scale=720:1:flags=area,format=gray", "-an", "-fps_mode",
        "passthrough", "-f", "rawvideo", "-"])
    if len(strip) != frame_count * 720:
        raise ValueError("Frame ID and timestamp counts differ")
    previous = None
    readable = changes = repeats = largest_step = backwards = 0
    for start in range(0, len(strip), 720):
        row = strip[start:start + 720]
        levels = [row[32 + bit * 39] for bit in range(16)]
        if row[685] < 235 or row[715] > 24 or any(24 < v < 235 for v in levels):
            previous = None
            continue
        marker = sum(1 << bit for bit, level in enumerate(levels) if level >= 235)
        readable += 1
        if previous is not None:
            step = (marker - previous) % 65536
            changes += step != 0
            repeats += step == 0
            if step >= 32768:
                backwards += 1
            else:
                largest_step = max(largest_step, step)
        previous = marker
    return dict(readable=readable, changed_transitions=changes, repeated_transitions=repeats,
                backwards=backwards, max_forward_step=largest_step)


def clip_metrics(path, ffmpeg, ffprobe, frame_ids=False):
    streams = probe(ffprobe, path, "-show_streams")["streams"]
    video = next(s for s in streams if s["codec_type"] == "video")
    audio = next((s for s in streams if s["codec_type"] == "audio"), None)
    frames = probe(ffprobe, path, "-select_streams", "v:0", "-show_frames",
                   "-show_entries", "frame=best_effort_timestamp_time,key_frame")["frames"]
    pts = [float(f["best_effort_timestamp_time"]) for f in frames]
    gaps = [(b - a) * 1000 for a, b in zip(pts, pts[1:])]
    if (video["width"], video["height"]) != (3440, 1440):
        raise ValueError("The three sampling rows are calibrated for the 3440x1440 motion source")
    filters = ["[0:v]split=3[a][b][c]"]
    for label, y in zip("abc", (180, 520, 880)):
        filters.append(f"[{label}]crop=3440:8:0:{y},scale=860:1:flags=area,format=gray[{label}o]")
    filters.append("[ao][bo][co]hstack=inputs=3[out]")
    pixels = subprocess.check_output([ffmpeg, "-v", "error", "-i", path, "-filter_complex", ";".join(filters),
                                      "-map", "[out]", "-fps_mode", "passthrough", "-f", "rawvideo", "-"])
    if len(pixels) != len(frames) * 2580:
        raise ValueError("Pixel and timeline frame counts differ")
    moved, repeated, unknown = 1, 0, 0
    last = None
    for offset in range(0, len(pixels), 2580):
        bars = [bar_position(pixels[offset+x:offset+x+860]) for x in (0, 860, 1720)]
        if last:
            shifts = [abs(a-b) for a, b in zip(last, bars) if a is not None and b is not None]
            if len(shifts) < 2:
                unknown += 1
            elif sum(x > 1.5 for x in shifts) >= 2:
                moved += 1
            else:
                repeated += 1
        last = bars
    metrics = dict(file=path.name, seconds=float(video["duration"]), codec=video["codec_name"],
                video_mbps=int(video["bit_rate"])/1e6, frames=len(frames), moving=moved,
                repeats=repeated, unknown=unknown, starts_on_keyframe=bool(frames[0]["key_frame"]),
                gaps_over_25_ms=sum(g > 25 for g in gaps), nonincreasing_pts=sum(g <= 0 for g in gaps),
                max_gap_ms=round(max(gaps), 3), audio=audio and dict(codec=audio["codec_name"],
                channels=audio["channels"], rate=audio["sample_rate"], start=float(audio["start_time"]),
                seconds=float(audio["duration"])), video_start=float(video["start_time"]))
    if frame_ids:
        metrics["frame_ids"] = frame_id_metrics(path, ffmpeg, len(frames))
    if (path.parent.parent/"sync-tone.wav").exists() and audio:
        metrics["sync"] = sync_metrics(path, ffmpeg, pts)
    return metrics


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trial", type=Path)
    parser.add_argument("--ffmpeg-dir", type=Path, help="Directory containing both Windows executables")
    parser.add_argument("--frame-ids", action="store_true", help="Read motion.py's numbered source frames")
    args = parser.parse_args()
    run = args.trial
    lifecycle = json.loads((run/"lifecycle.json").read_text(encoding="utf-8-sig"))
    paths = sorted((run/"clipflow").glob("*.mp4"))
    if len(paths) != lifecycle["saves"]:
        raise ValueError("Trial has incomplete output")
    binaries = [str(args.ffmpeg_dir/(x+".exe")) if args.ffmpeg_dir else x for x in ("ffmpeg", "ffprobe")]
    clips = [clip_metrics(path, *binaries, frame_ids=args.frame_ids) for path in paths]
    with (run/"load.csv").open(encoding="utf-8-sig", newline="") as f:
        samples = list(csv.DictReader(f))
    rows = [r for r in samples if 10 <= float(r["elapsedS"]) <= 58]
    cores = (float(rows[-1]["cpuS"])-float(rows[0]["cpuS"]))/(float(rows[-1]["elapsedS"])-float(rows[0]["elapsedS"]))
    with (run/"source-presents.csv").open(newline="") as f:
        presents = [int(r["present_ns"]) for r in csv.DictReader(f)]
    seconds = sum(c["seconds"] for c in clips)
    results = dict(clips=clips, lifecycle=lifecycle, decoded_fps=sum(c["frames"] for c in clips)/seconds,
                   motion_fps=sum(c["moving"] for c in clips)/seconds, cores=cores,
                   median_working_mib=statistics.median(float(r["workingSetMiB"]) for r in rows),
                   source_fps=(len(presents)-1)*1e9/(presents[-1]-presents[0]))
    if args.frame_ids and all(c["frame_ids"]["readable"] == c["frames"]
                              and c["frame_ids"]["backwards"] == 0 for c in clips):
        results["frame_id_motion_fps"] = sum(1 + c["frame_ids"]["changed_transitions"]
                                             for c in clips) / seconds
    if lifecycle["seconds"] == 180:
        # Full buffer, before saving remuxes packets and temporarily raises RSS.
        full = [r for r in samples if 180 <= float(r["elapsedS"]) < 190]
        if not full:
            raise ValueError("Missing working-set observations at full replay depth")
        results["full_buffer_working_mib"] = statistics.median(float(r["workingSetMiB"]) for r in full)
        results["full_run_peak_working_mib"] = max(float(r["workingSetMiB"]) for r in samples)
        export = run / "save-memory.csv"
        if export.exists():
            with export.open(encoding="utf-8-sig", newline="") as f:
                resident = list(csv.DictReader(f))
            results["save_window_peak_working_mib"] = max(int(r["workingBytes"]) for r in resident) / 2**20
            results["save_window_peak_private_mib"] = max(int(r["privateBytes"]) for r in resident) / 2**20
            results["save_window_memory_samples"] = len(resident)
    gpu_file = run/"gpu.csv"
    if gpu_file.exists():
        with gpu_file.open(encoding="utf-8-sig", newline="") as f:
            gpu = list(csv.reader(f, skipinitialspace=True))[1:]
        # nvidia-smi samples at 1 Hz. Exclude startup and teardown.
        gpu = gpu[10:58]
        if gpu:
            results["device_median_pct"] = dict(graphics_or_compute=statistics.median(float(r[1]) for r in gpu),
                                                 encoder=statistics.median(float(r[2]) for r in gpu))
    counters = run/"gpu-engines.csv"
    if counters.exists():
        by_instance = defaultdict(list)
        with counters.open(encoding="utf-8-sig", newline="") as f:
            for r in csv.DictReader(f):
                if 10 <= float(r["elapsedS"]) <= 58:
                    by_instance[r["Name"]].append((int(r["Timestamp_Sys100NS"]), int(r["RunningTime"])))
        busy = defaultdict(float)
        for name, points in by_instance.items():
            if len(points) < 2:
                continue
            start, end = min(points), max(points)
            if end[0] > start[0] and end[1] >= start[1]:
                busy[name.split("_engtype_")[-1]] += 100*(end[1]-start[1])/(end[0]-start[0])
        results["recorder_engine_pct"] = dict(busy)
    (run/"metrics.json").write_text(json.dumps(results, indent=2)+"\n", encoding="utf-8")
    print(json.dumps({k:v for k,v in results.items() if k != "clips"}, indent=2))


if __name__ == "__main__":
    main()
