"""Run inside factory-startup Blender in background mode, after its -- separator.

Measures a complete synchronous EEVEE frame without writing an image. This is
an offscreen raster throughput test, including Blender's scene preparation.
"""

import argparse
import json
import math
from pathlib import Path
import statistics
import sys
import time

import bpy
import gpu


def percentile(samples, probability):
    ordered = sorted(samples)
    i = (len(ordered) - 1) * probability
    low = math.floor(i)
    return ordered[low] + (ordered[math.ceil(i)] - ordered[low]) * (i - low)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("output", type=Path)
    parser.add_argument("--frames", type=int, default=36)
    args = parser.parse_args(sys.argv[sys.argv.index("--") + 1 :])
    if not bpy.app.background or bpy.data.filepath or not 1 <= args.frames <= 500:
        raise ValueError("Use an unsaved factory-startup background session and 1–500 frames")
    if args.output.exists():
        raise FileExistsError(args.output)
    scene = bpy.context.scene
    scene.render.engine = "BLENDER_EEVEE"
    scene.render.resolution_x, scene.render.resolution_y = 1920, 1080
    scene.render.resolution_percentage = 100
    scene.eevee.taa_render_samples = 8
    scene.render.use_compositing = False
    scene.render.use_sequencer = False
    cube = bpy.data.objects["Cube"]
    cube.rotation_mode = "XYZ"
    durations = []
    warmup = 4
    for i in range(-warmup, args.frames):
        cube.rotation_euler.z = math.radians(i * 2)
        started = time.perf_counter_ns()
        outcome = bpy.ops.render.render(write_still=False)
        elapsed = (time.perf_counter_ns() - started) / 1_000_000
        if outcome != {"FINISHED"}:
            raise RuntimeError(f"Frame {i} returned {outcome}")
        if i >= 0:
            durations.append(elapsed)

    # gpu.platform is available on some background backends only. The
    # harness records the machine's adapter and driver separately as well.
    try:
        device = {
            "model": gpu.platform.renderer_get(),
            "vendor": gpu.platform.vendor_get(),
            "driver": gpu.platform.version_get(),
            "backend": gpu.platform.backend_type_get(),
        }
    except (RuntimeError, SystemError) as error:
        device = {"query_error": str(error)}
    result = {
        "blender": bpy.app.version_string,
        "build": bpy.app.build_hash.decode(),
        "device": device,
        "engine": scene.render.engine,
        "scene": "Blender factory cube, camera and point light; 2 degrees Z rotation per frame",
        "width": 1920, "height": 1080, "samples": scene.eevee.taa_render_samples,
        "warmup": warmup, "frames": len(durations),
        "mean_ms": statistics.fmean(durations),
        "p50_ms": percentile(durations, 0.5), "p95_ms": percentile(durations, 0.95),
        "p99_ms": percentile(durations, 0.99),
        "render_fps": 1000 / statistics.fmean(durations),
        "frame_times_ms": durations,
    }
    args.output.write_text(json.dumps(result, indent=2), encoding="utf-8")


main()
