"""Compare finalized 3440x1440 motion.py clips against their deterministic source.

Pass the source-presents.csv and the corresponding finalized clips for each
recorder. Reads native 8-bit YUV; requires FFmpeg, FFprobe and NumPy. Analyses
the same source IDs in both groups. Metrics cover the synthetic color bars.
"""
import argparse
import collections
import csv
import hashlib
import json
from pathlib import Path
import subprocess
import time

import numpy as np

WIDTH, HEIGHT = 3440, 1440
BAR = WIDTH // 7
# Even-aligned two-row strips: the barcode, then one interior strip per bar.
ROWS = [52, 180, 520, 880, 1200]
# Win32 COLORREF stores red in its least significant byte.
RGB = np.array([[0, 0, 0], [48, 61, 228], [133, 205, 48], [228, 78, 39],
                [231, 202, 24]], dtype=float) / 255


def frame_id(row):
    bits = row[32:32 + 16 * 39:39]
    if row[680] < 210 or row[725] > 38 or np.any((bits > 38) & (bits < 210)):
        return None
    return int((bits >= 210) @ (1 << np.arange(16)))


def segment(row):
    # A single run of the designed width, independently of the decoded ID.
    changes = np.flatnonzero(np.diff((row > 38).astype(np.int8), prepend=0, append=0))
    spans = changes.reshape(-1, 2)
    valid = spans[np.abs(spans[:, 1] - spans[:, 0] - BAR) <= 3]
    return valid[0] if len(valid) == 1 else None


def bar_metrics(yuv, source_id):
    n = WIDTH * 10
    ys = yuv[:n].reshape(5, 2, WIDTH)
    us, vs = yuv[n:].reshape(2, 5, WIDTH // 2)
    black, colors, edge = [], [], []
    for i in range(4):
        x = (source_id * (9 + 2 * i) + 170 * i) % (WIDTH - BAR)
        end = x + BAR
        span = segment(ys[i + 1, 0])
        if span is None or max(abs(span[0] - x), abs(span[1] - end)) > 2:
            return None
        bg, fg = [], []
        for plane, divisor in [(ys[i + 1, 0], 1), (us[i + 1], 2), (vs[i + 1], 2)]:
            left, right = x // divisor, end // divisor
            outside = np.r_[plane[:max(left - 8, 0):8], plane[right + 8::8]]
            bg.append(float(np.median(outside)))
            fg.append(float(np.median(plane[left + 8:right - 8:4])))
        black.append(bg)
        colors.append(fg)
        # Error in a 16-pixel strip around each designed vertical edge, expressed
        # as a fraction of that bar's observed luma contrast. Include ringing.
        contrast = fg[0] - bg[0]
        if contrast <= 0:
            return None
        for pos, rising in ((x, True), (end, False)):
            if 8 <= pos <= WIDTH - 8:
                observed = (ys[i + 1, :, pos - 8:pos + 8].astype(float) - bg[0]) / contrast
                target = (np.arange(-8, 8) >= 0) == rising
                edge.extend(np.abs(observed - target).ravel())
    plateaus = np.vstack([np.median(black, axis=0), colors])
    return np.r_[100 * np.mean(edge), plateaus.flatten()]


def read_clip(path, allowed, args):
    initial = path.stat()
    if time.time() - initial.st_mtime < 3:
        raise ValueError(f'Expected a finalized clip: {path}')
    fields = 'width,height,pix_fmt,color_range,color_space,color_primaries,color_transfer'
    stream = json.loads(subprocess.check_output([
        args.ffprobe, '-v', 'error', '-select_streams', 'v:0', '-show_entries',
        'stream=' + fields, '-of', 'json', str(path)]))['streams'][0]
    if (stream['width'], stream['height'], stream['pix_fmt']) != (WIDTH, HEIGHT, 'yuv420p'):
        raise ValueError(f'Unexpected format for {path}: {stream}')
    vf = 'split=5' + ''.join(f'[s{i}]' for i in range(5))
    for i, top in enumerate(ROWS):
        vf += f';[s{i}]crop={WIDTH}:2:0:{top}[r{i}]'
    vf += ';' + ''.join(f'[r{i}]' for i in range(5)) + 'vstack=inputs=5[out]'
    command = [args.ffmpeg, '-nostdin', '-v', 'error', '-threads', '2', '-i', str(path),
               '-filter_complex_threads', '1', '-filter_complex', vf, '-map', '[out]',
               '-fps_mode', 'passthrough', '-threads', '1', '-f', 'rawvideo', '-']
    counts = collections.Counter()
    values = collections.defaultdict(list)
    with subprocess.Popen(command, stdout=subprocess.PIPE) as proc:
        while raw := proc.stdout.read(WIDTH * 15):
            counts['decoded'] += 1
            if len(raw) != WIDTH * 15:
                raise ValueError(f'Truncated scanline frame: {path}')
            yuv = np.frombuffer(raw, dtype=np.uint8)
            src = frame_id(yuv[:WIDTH])
            if src not in allowed:
                counts['invalid_or_unlogged_barcode'] += 1
                continue
            value = bar_metrics(yuv, src)
            if value is None:
                counts['barcode_bar_geometry_mismatch'] += 1
                continue
            counts['strict_matches'] += 1
            values[src].append(value)
        if proc.wait() != 0:
            raise ValueError(f'Decoding failed: {path}')
    with path.open('rb') as handle:
        digest = hashlib.file_digest(handle, 'sha256').hexdigest()
    final = path.stat()
    if (initial.st_size, initial.st_mtime_ns) != (final.st_size, final.st_mtime_ns):
        raise ValueError(f'Clip changed during analysis: {path}')
    return values, dict(path=str(path), size_bytes=initial.st_size, sha256=digest, stream=stream,
                        **counts, unique_strict_ids=len(values))


def expected(kr, kb, limited):
    luma = RGB @ [kr, 1 - kb - kr, kb]
    cb = (RGB[:, 2] - luma) / (2 * (1 - kb))
    cr = (RGB[:, 0] - luma) / (2 * (1 - kr))
    return np.column_stack([16 + 219 * luma if limited else 255 * luma,
                            128 + (224 if limited else 255) * cb,
                            128 + (224 if limited else 255) * cr])


def summarize(values):
    obs = np.asarray(values)
    plateaus = obs[:, 1:].reshape(-1, 5, 3)
    color = {}
    for label, kr, kb in [('bt709', .2126, .0722), ('bt601', .299, .114)]:
        for limited in [True, False]:
            delta = plateaus - expected(kr, kb, limited)
            color[f'{label}_{"limited" if limited else "full"}'] = round(float(np.sqrt(np.mean(delta ** 2))), 4)
    return dict(edge_luma_mae_pct=round(float(np.mean(obs[:, 0])), 4),
                median_native_y_cb_cr=np.median(plateaus, axis=0).tolist(),
                flat_patch_rmse_8bit_codes=color)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for label in ['medal', 'subclips']:
        parser.add_argument(f'--{label}-source', type=Path, required=True)
        parser.add_argument(f'--{label}-clips', type=Path, nargs='+', required=True)
    parser.add_argument('--ffmpeg', default='ffmpeg')
    parser.add_argument('--ffprobe', default='ffprobe')
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    groups, sources = {}, {}
    for label in ['medal', 'subclips']:
        source = getattr(args, label + '_source')
        with source.open(newline='') as f:
            allowed = {int(row['frame']) for row in csv.DictReader(f)}
        with source.open('rb') as f:
            sources[label] = dict(path=str(source), sha256=hashlib.file_digest(f, 'sha256').hexdigest())
        groups[label] = [read_clip(p, allowed, args) for p in getattr(args, label + '_clips')]
    ids = [set().union(*(clip.keys() for clip, _ in clips)) for clips in groups.values()]
    common = sorted(set.intersection(*ids))
    if not common:
        raise ValueError('No strictly matched source IDs in common; quality ranking unavailable')
    output = {'sources': sources, 'common_unique_source_ids': len(common), 'common_source_id_range': [common[0], common[-1]],
              'strip_top_rows': ROWS, 'clip_groups': {}}
    matched_edges = {}
    for label, clips in groups.items():
        union = collections.defaultdict(list)
        details = []
        for clip, report in clips:
            rows = [np.mean(clip[k], axis=0) for k in common if k in clip]
            for k, samples in clip.items():
                union[k].extend(samples)
            report.update(common_unique_ids=len(rows), common_quality=summarize(rows) if rows else None)
            details.append(report)
        # Each common source ID has equal weight regardless of duplicate captures.
        matched = np.array([np.mean(union[k], axis=0) for k in common])
        matched_edges[label] = matched[:, 0]
        output['clip_groups'][label] = dict(clips=details, unique_strict_ids=len(union),
                                           common_quality=summarize(matched))
    diff = matched_edges['subclips'] - matched_edges['medal']
    # Descriptive variation across common IDs, not independent trials or a CI.
    output['subclips_minus_medal_edge_mae_percentage_points'] = {
        'p05': round(float(np.percentile(diff, 5)), 4),
        'median': round(float(np.median(diff)), 4),
        'p95': round(float(np.percentile(diff, 95)), 4),
        'lower': int(np.sum(diff < -1e-8)),
        'tied': int(np.sum(np.abs(diff) <= 1e-8)),
        'higher': int(np.sum(diff > 1e-8)),
    }
    encoded = json.dumps(output, indent=2) + '\n'
    if args.output:
        args.output.write_text(encoded, encoding='utf-8')
    print(encoded)


if __name__ == '__main__':
    main()
