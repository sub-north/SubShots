"""Offscreen Windows encoder comparison on a D3D11 adapter with NVIDIA NVENC.

Reproduces the batch-1 Media Foundation H.264, direct NVENC H.264 and direct
NVENC AV1 trials. Requires an installed FFmpeg/FFprobe build with D3D11, MF,
libx264, NVENC and the ssim filter. No desktop, microphone or network access.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import statistics
import subprocess


WIDTH, HEIGHT, FPS, FRAMES = 3440, 1440, 60, 240
SOURCE = f'testsrc2=size={WIDTH}x{HEIGHT}:rate={FPS}'
TARGETS = {
    'h264_mf': ['-hw_encoding', '1', '-rate_control', 'cbr'],
    'h264_nvenc': ['-preset', 'p4', '-tune', 'll', '-rc', 'cbr'],
    'av1_nvenc': ['-preset', 'p4', '-tune', 'll', '-rc', 'cbr'],
}


def executable(directory, name):
    path = directory / f'{name}.exe' if directory else shutil.which(f'{name}.exe')
    if path is None or not Path(path).is_file():
        raise SystemExit(f'Cannot find {name}.exe. Supply --ffmpeg-dir pointing to its directory.')
    return str(path)


def run(args, log):
    with log.open('w', encoding='utf-8') as f:
        result = subprocess.run(args, stdout=f, stderr=subprocess.STDOUT)
    output = log.read_text(encoding='utf-8', errors='replace')
    if result.returncode:
        raise RuntimeError(f'{log.name} failed ({result.returncode})\n{output[-2200:]}')
    return output


def verify(ffprobe, path, codec):
    data = json.loads(subprocess.check_output([
        ffprobe, '-v', 'error', '-select_streams', 'v:0', '-count_frames',
        '-show_entries', 'stream=width,height,nb_read_frames,codec_name,pix_fmt,avg_frame_rate:format=duration,size',
        '-of', 'json', str(path)]))
    stream = data['streams'][0]
    num, den = map(int, stream['avg_frame_rate'].split('/'))
    expected = (WIDTH, HEIGHT, FRAMES, codec, 'yuv420p', FPS)
    observed = (stream['width'], stream['height'], int(stream['nb_read_frames']),
                stream['codec_name'], stream['pix_fmt'], num / den)
    duration = float(data['format']['duration'])
    if observed != expected or abs(duration - FRAMES / FPS) > .001:
        raise ValueError(f'{path.name} failed decoded-format or duration check: {data}')
    return data


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path, help='new directory for reference, outputs, logs and JSON')
    parser.add_argument('--ffmpeg-dir', type=Path, help='directory containing ffmpeg.exe and ffprobe.exe')
    args = parser.parse_args()
    ff = executable(args.ffmpeg_dir, 'ffmpeg')
    probe = executable(args.ffmpeg_dir, 'ffprobe')
    directory = args.output.resolve()
    if directory.exists():
        parser.error('Choose a fresh output directory')
    directory.mkdir(parents=True)

    version = run([ff, '-version'], directory / 'ffmpeg-version.log').splitlines()[0]
    ref = directory / 'reference.mkv'
    run([ff, '-hide_banner', '-nostdin', '-f', 'lavfi', '-i', SOURCE, '-frames:v', str(FRAMES),
         '-threads', '4', '-c:v', 'libx264', '-preset', 'ultrafast', '-qp', '0',
         '-pix_fmt', 'yuv420p', '-n', str(ref)], directory / 'reference.log')
    reference_format = verify(probe, ref, 'h264')
    # Validate the decoded master against the generated pixels before timing.
    digests = []
    for name, inputs in [('source', ['-f', 'lavfi', '-i', SOURCE]), ('decoded', ['-i', str(ref)])]:
        report = run([ff, '-v', 'error', '-nostdin', *inputs, '-frames:v', str(FRAMES),
                      '-pix_fmt', 'yuv420p', '-f', 'hash', '-hash', 'sha256', '-'],
                     directory / f'{name}-pixel-hash.log')
        digests.append(report.strip())
    if digests[0] != digests[1] or not digests[0].startswith('SHA256='):
        raise ValueError('Lossless source pixel validation failed')

    results = {name: {'trials': []} for name in TARGETS}
    names = list(TARGETS)
    for trial in range(3):
        for name in names[trial:] + names[:trial]:
            dest = directory / f'{name}.mkv'
            command = [ff, '-hide_banner', '-nostdin', '-nostats', '-y', '-benchmark',
                       '-init_hw_device', 'd3d11va=dx:0', '-filter_hw_device', 'dx',
                       '-threads', '4', '-i', str(ref), '-vf', 'format=nv12,hwupload',
                       '-c:v', name, *TARGETS[name], '-frames:v', str(FRAMES),
                       '-b:v', '10M', '-g', '120', '-bf', '0', str(dest)]
            log = run(command, directory / f'{name}-trial-{trial + 1}.log')
            times = re.search(r'utime=([\d.]+)s stime=([\d.]+)s rtime=([\d.]+)s', log)
            peak = re.search(r'maxrss=(\d+)KiB', log)
            if not times or not peak:
                raise ValueError(f'{name}: expected FFmpeg -benchmark CPU, wall and peak RSS counters')
            user, kernel, elapsed = map(float, times.groups())
            results[name]['trials'].append(dict(wall_s=elapsed, cpu_s=user + kernel, maxrss_KiB=int(peak[1])))

    for name, result in results.items():
        dest = directory / f'{name}.mkv'
        info = verify(probe, dest, name.split('_')[0])
        log = run([ff, '-hide_banner', '-nostdin', '-nostats', '-threads', '4', '-i', str(dest),
                   '-threads', '4', '-i', str(ref), '-lavfi', '[0:v][1:v]ssim', '-f', 'null', '-'],
                  directory / f'{name}-ssim.log')
        score = re.search(r'All:([\d.]+)', log)
        if not score:
            raise ValueError(f'{name}: FFmpeg did not report reference SSIM')
        result['median'] = {key: statistics.median(trial[key] for trial in result['trials'])
                            for key in ('wall_s', 'cpu_s', 'maxrss_KiB')}
        result['final_output_format'] = info
        result['final_output_ssim'] = float(score[1])
        result['final_container_mbps'] = 8 * dest.stat().st_size / (FRAMES / FPS) / 1e6
        print(name, result['median'], f"SSIM={score[1]}")

    with ref.open('rb') as f:
        container_digest = hashlib.file_digest(f, 'sha256').hexdigest()
    report = dict(ffmpeg_version=version, source=SOURCE, reference_format=reference_format,
                  reference_container_sha256=container_digest, reference_pixel_hash=digests[0], results=results)
    (directory / 'results.json').write_text(json.dumps(report, indent=2) + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
