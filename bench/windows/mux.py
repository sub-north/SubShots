"""Compare native Media Foundation MP4 replay saves on a completed H.264/AAC clip.

Build the project's Windows Rust tests first. Run in a fresh workspace directory:
  python bench/windows/mux.py finished.mp4 target/mux-ab --ffprobe path/to/ffprobe.exe
  python bench/windows/mux.py finished.mp4 target/mux-queue --variants interleaved throttled queue
  python bench/windows/mux.py finished.mp4 target/mux-gap --shape gap

Requires 64-bit Windows/MSVC, Rust, cached windows-rs dependencies, FFprobe, Git,
and Python 3.11+. Expect about one input file's size per trial during validation.
The edge fixtures assume a three-minute input. Each output starts in a fresh
process with both compressed tracks already loaded. All timing precedes validation.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
from fractions import Fraction


HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
RECORDER = 'src-tauri/src/media/recorder.rs'
BASELINE = '37f61fce4d738071cb89081419cf3a59ca6e3443'
VARIANTS = ('separate', 'interleaved', 'throttled', 'queue')

# Check both writer streams every 32 video packets. Give up on the extra queue
# management if statistics are unavailable or the queue stops making progress.
QUEUE_GATE = """
            let mut checking = true;
            let mut peak_queue = 0u64;
            let mut waits = 0u32;
            for (i, pkt) in video.iter().enumerate() {
                if checking && i % 32 == 0 {
                    let begin = Instant::now();
                    loop {
                        let mut queued = 0u64;
                        for stream in Some(vstream).into_iter().chain(astream) {
                            let mut info = MF_SINK_WRITER_STATISTICS::default();
                            info.cb = std::mem::size_of_val(&info) as u32;
                            if writer.GetStatistics(stream, &mut info).is_err() {
                                checking = false;
                                break;
                            }
                            queued += u64::from(info.dwByteCountQueued);
                        }
                        peak_queue = peak_queue.max(queued);
                        if !checking || queued < 4 * 1024 * 1024 { break; }
                        if begin.elapsed() >= Duration::from_millis(25) {
                            checking = false;
                            break;
                        }
                        waits += 1;
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
"""


def section(source, start, end):
    first = source.index(start)
    return source[first:source.index(end, first)]


def build(directory, deps):
    original = subprocess.check_output(['git', 'show', f'{BASELINE}:{RECORDER}'], cwd=REPO,
                                       encoding='utf-8')
    current = (REPO / RECORDER).read_text(encoding='utf-8')
    parts = [section(original, start, end) for start, end in [
        ('#[derive(Clone, Default)]\npub struct VideoFormatHeader', 'impl CaptureEngine {'),
        ('    pub(super) struct MfSession;', '    // ----------------------------------------------------- D3D'),
        ('    pub(super) fn set_attr_size(', '    unsafe fn set_codec_u32('),
        ('    unsafe fn make_sample(', '    // -------------------------------------------------------------- misc')]]
    def writer(source):
        return section(source, '    pub(super) fn mux(', '    unsafe fn make_sample(')

    separate, merge = writer(original), writer(current)
    if 'audio.next_if' not in merge or merge.count('MF_SINK_WRITER_DISABLE_THROTTLING, 1') != 1:
        raise ValueError('Expected the Batch 1 interleaved, unthrottled writer in this checkout')
    stock = merge.replace('MF_SINK_WRITER_DISABLE_THROTTLING, 1', 'MF_SINK_WRITER_DISABLE_THROTTLING, 0')
    queue = merge.replace('            for pkt in video {', QUEUE_GATE)
    queue = queue.replace('            writer.Finalize()',
                          '            println!("queue_max={peak_queue} queue_waits={waits} queue_active={checking}");\n'
                          '            writer.Finalize()')
    for prefix, body in [('baseline', separate), ('interleaved', merge), ('throttled', stock), ('queue', queue)]:
        parts.append(body.replace('fn mux(', f'fn {prefix}_mux('))
    generated = ''.join(parts).replace('pub(super)', '')
    (directory / 'production.rs').write_text(generated, encoding='utf-8')
    probe = directory / 'mux-probe.rs'
    shutil.copyfile(HERE / probe.name, probe)
    depends = sorted(deps.glob('libwindows-*.rlib'))
    windows = next((lib for lib in depends if 'windows-0.58.0' in
                    (deps / (lib.stem[3:] + '.d')).read_text(encoding='utf-8')), None)
    registry = Path(os.environ.get('CARGO_HOME', Path.home() / '.cargo')) / 'registry/src'
    native = next(registry.glob('*/windows_x86_64_msvc-0.52.*/lib/windows.0.52.0.lib'), None)
    if not windows or not native:
        raise ValueError('Build the Windows project tests first and provide their debug/deps via --deps-dir')
    exe = directory / 'mux.exe'
    subprocess.run(['rustc', '--edition=2021', '-Awarnings', '-O', '-L', f'dependency={deps}',
                    '-L', f'native={native.parent}', '--extern', f'windows={windows}', probe, '-o', exe], check=True)
    return exe


def packet_fingerprints(ffprobe, path):
    fields = 'stream=index,codec_type,codec_name,time_base,extradata_hash:packet=stream_index,pts,dts,duration,flags,data_hash'
    data = json.loads(subprocess.check_output([ffprobe, '-v', 'error', '-show_packets', '-show_data_hash', 'sha256',
                                               '-show_entries', fields, '-of', 'json', path]))
    tracks = {}
    for stream in data['streams']:
        packets = [p for p in data['packets'] if p['stream_index'] == stream['index']]
        track = tracks[stream['codec_type']] = {'count': len(packets), 'codec': stream['codec_name'],
                                               'extradata': stream.get('extradata_hash')}
        scale = Fraction(stream['time_base']) * 10_000_000
        for key in ('pts', 'dts', 'duration', 'flags', 'data_hash'):
            values = [p.get(key) for p in packets]
            if key in ('pts', 'dts', 'duration'):
                values = [round(v * scale) if v is not None else None for v in values]
            track[key] = hashlib.sha256('\n'.join(map(str, values)).encode()).hexdigest()
    return tracks


def decoded(ffprobe, path):
    return json.loads(subprocess.check_output([
        ffprobe, '-v', 'error', '-threads', '4', '-count_frames', '-show_entries',
        'stream=codec_name,nb_read_frames,start_time,duration,width,height,sample_rate,channels',
        '-of', 'json', path]))['streams']


def measure(exe, directory, source, modes, shape, timeout):
    order = modes + modes[::-1] + modes if len(modes) == 2 else [
        mode for i in range(3) for mode in modes[i:] + modes[:i]]
    rows = []
    for index, mode in enumerate(order, start=1):
        target = directory / f'{index}-{mode}.mp4'
        row = {'mode': mode, 'output': target.name}
        cmd = [exe, mode, source, target] + ([] if shape == 'full' else [shape])
        try:
            raw = subprocess.check_output(cmd, text=True, timeout=timeout)
            print(raw.strip(), flush=True)
            for key, value in re.findall(r'(\w+)=([\d.]+)', raw):
                row[key] = float(value) if key == 'seconds' else int(value)
            if 'queue_active=' in raw:
                row['queue_active'] = 'queue_active=true' in raw
        except subprocess.TimeoutExpired:
            row['timeout_s'] = timeout
            print(f'{target.name} timed out after {timeout:g}s', flush=True)
        rows.append(row)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('source', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--deps-dir', type=Path, default=REPO / 'src-tauri/target/desktop/debug/deps')
    parser.add_argument('--ffprobe', default='ffprobe')
    parser.add_argument('--variants', nargs='+', choices=VARIANTS, default=['separate', 'interleaved'])
    parser.add_argument('--shape', choices=('full', 'none', 'early', 'late', 'gap', 'lead', 'lag'), default='full')
    parser.add_argument('--timeout', type=float, default=8, help='seconds per native process including input load')
    args = parser.parse_args()
    if not args.source.is_file() or not shutil.which(args.ffprobe):
        parser.error('Supply a finalized H.264/AAC input and an installed ffprobe')
    if args.shape != 'full' and args.variants[0] != 'separate':
        parser.error('List separate first to provide the incumbent reference for a modified timeline')
    directory = args.output.resolve()
    directory.mkdir(parents=True, exist_ok=False)
    exe = build(directory, args.deps_dir.resolve())
    source = args.source.resolve()
    rows = measure(exe, directory, source, args.variants, args.shape, args.timeout)
    with source.open('rb') as file:
        source_hash = hashlib.file_digest(file, 'sha256').hexdigest()
    result = dict(baseline=BASELINE, native_writer_sha256=hashlib.sha256((directory / 'production.rs').read_bytes()).hexdigest(),
                  source_sha256=source_hash, source_bytes=source.stat().st_size,
                  shape=args.shape, trials=rows, median={})
    report = directory / 'results.json'
    report.write_text(json.dumps(result, indent=2), encoding='utf-8')
    reference = source if args.shape == 'full' else directory / rows[0]['output']
    packets = packet_fingerprints(args.ffprobe, reference)
    frames = decoded(args.ffprobe, reference)
    result.update(reference_packets=packets, reference_decoded=frames)
    for mode in dict.fromkeys(args.variants):
        good = [r for r in rows if r['mode'] == mode and 'seconds' in r]
        if not good:
            continue
        median = result['median'][mode] = {}
        median['save_ms'] = statistics.median(r['seconds'] for r in good) * 1000
        for key in ('rss', 'private'):
            median[f'{key}_increase_mib'] = statistics.median(
                r[f'{key}_peak'] - r[f'{key}_before'] for r in good) / 2**20
        for index, row in enumerate(good):
            path = directory / row['output']
            if packet_fingerprints(args.ffprobe, path) != packets:
                raise ValueError(f'{path.name} changed packet data, codec, flags or timing')
            row['packet_match'] = True
            if index == 0:
                if decoded(args.ffprobe, path) != frames:
                    raise ValueError(f'{path.name} changed decoded stream counts or duration')
                row['decoded_match'] = True
            else:
                path.unlink()  # A verified redundant output within this fresh run.
        print(mode, median)
    report.write_text(json.dumps(result, indent=2) + '\n', encoding='utf-8')
    failures = [r['output'] for r in rows if 'timeout_s' in r]
    if failures:
        raise SystemExit('Timed out: ' + ', '.join(failures))


if __name__ == '__main__':
    main()
