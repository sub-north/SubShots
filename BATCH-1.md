# Batch 1 · Windows backend and performance

The reference build is the local tag `subclips-fixed` at `0eba181`. Tests ran on Windows with an Intel Core i9-14900KF, GeForce RTX 4070 Ti SUPER and NVIDIA driver 621.40. The display capture target was 3440×1440 at 60 FPS, H.264 hardware encoding, 10,000 kb/s, system audio on and microphone off.

## Verified builds

| Local tag | Source | Rollback point |
| --- | --- | --- |
| `subclips-fixed` | `0eba181` | Original fixed cadence and single-instance release |
| `subclips-b1-media` | `7a3a8f0` | GPU and AAC ownership, packet storage, frame pacing and replay retention |
| `subclips-b1-media-lifetime` | `1449db0` | Encoder activation, MMCSS cleanup and audio sample-rate handling |
| `subclips-b1-capture-trace` | `c1902fb` | Nonblocking diagnostic output |
| `subclips-b1-studio` | `37f61fc` | Tested application source with the disposable Studio, native HUD and shell notifications |
| `subclips-batch1-verified` | Evidence commit | Same application source with benchmark procedures and measurements |

The release executable tested from `src-tauri/target/desktop/release/clipflow.exe` has SHA-256 `E1C6DFE16FFA4BFBF0326581322D415C939C4443172F8C9C24375D0409296986`. A byte-identical copy is preserved under `src-tauri/target/subclips-diagnostics/batch1-verified-bin/clipflow.exe`. The control's SHA-256 is `F74799FECC153C83B395227447370D80CB9D65E034A1583ABFD74B3EAB18327F`. The integrated suite passed 48 Rust tests and 61 frontend tests. TypeScript and the production Vite build also passed.

### Background recording comparison

| Measure | Tagged Sub Clips control | Batch 1, physical shortcuts | Batch 1, clean repeat | Medal, saved run |
| --- | ---: | ---: | ---: | ---: |
| Decoded FPS | 60.00 | 60.00 | 60.00 | 59.71 |
| Distinct motion FPS | 59.36 | 59.44 | 59.48 | 59.71 |
| Timestamps more than 25 ms apart | 0 | 0 | 0 | 13 |
| Process-tree CPU, logical cores | 1.245 | 0.079 | 0.046 | 0.215 |
| Median process-tree working set | 748.95 MiB | 88.94 MiB | 94.87 MiB | 1,097.23 MiB |
| Process-tree 3D engine busy | 11.92% | 0.42% | 0.42% | Unmeasured |
| Process-tree video encoder busy | 19.70% | 20.07% | 20.10% | Unmeasured |

Each column represents three saved clips at the 15-second setting. The tagged control and both Batch 1 trials ran Sub Clips alone with Studio closed. The saved Medal sample was collected earlier with both recorders active. Resolution, target FPS, configured bitrate and motion design matched. The measured source rates were 225.61, 239.29, 238.41 and 225.54 presentations/s respectively. The comparison establishes an improvement over the Sub Clips control. For Medal, it provides a historical comparison under different recorder load. No new Medal trial was run.

The two Batch 1 runs decoded 5,542 frames in total. Motion changed on 5,492 frames and repeated on 50. There were zero unreadable motion transitions and zero nonincreasing timestamps. The clean repeat used the archived copy of the release without WebView debugging enabled. Windows’ per-process engine counters attribute GPU activity to the recorder tree. NVIDIA device-wide activity also includes the motion source and compositor.

### Windows functionality

- Closing Studio while recording removed six WebView2 processes and the Studio host. Module enumeration found zero WebView2 DLLs in the recorder. Recording, tray activation and both registered shortcuts remained operational with one recorder process. A second launch exited successfully and reopened the primary recorder’s Studio. Closing it and reopening it via the tray repeated the teardown.
- Under the default key bindings, three actual Windows `Alt+C` presses wrote exactly three replays. Two `Alt+Shift+C` presses disarmed and rearmed once each. The primary logged both successful registrations. The previous reproduction and conflicting-registration logs are in [the baseline report](BASELINE.md).
- The reopened Studio received live telemetry, restored its pin, and returned all three files and their session counters. Its actual video player decoded a 3440×1440 clip from a custom output folder. The local asset handler returned HTTP 206 byte ranges. Thumbnail generation, preview, and trimming a completed copy all succeeded.
- The normal Windows desktop showed a shell notification with the exact previous filename, verified from the next captured image using Windows OCR. A prior A/B using identical H.264 settings and two tiled foreground windows found no visible popup in the same samples from the tagged control. The HEVC/AAC test decoded all 2,823 pictures at 60.00 FPS, with 59.83 distinct source IDs/s and zero timestamp gaps over 25 ms. All frame IDs were readable. The independent bar classifier could not classify 387 transitions in this windowed notification scene. A fullscreen source invoked Windows’ quiet policy and still updated the existing tray tooltip.
- On 451 source IDs shared by the verified run and the saved Medal clips, the mean absolute luma error on the moving vertical edges was 0.0185% of local contrast for Sub Clips and 0.0331% for Medal. Of those paired IDs, Sub Clips measured lower on 118, equal on 285 and higher on 48. Median flat-color errors were identical. The spatial checks accepted 2,794/2,794 Sub Clips frames and 2,273/2,717 Medal frames. See the exact selection criteria and excluded-frame counts in [the results](bench/windows/results.json). These eight sampled rows characterize the synthetic test pattern.

### Three-minute replay at the target bitrate

With the native HUD visible and the high-detail source presenting at 237.46 Hz, the recording measured 180.633433 s and 9.9894 Mb/s H.264. It began on a keyframe, decoded to 10,838 pictures and showed distinct motion on 10,802. The other 36 repeated. All timestamps increased, with a maximum interval of 17.633 ms. The NVIDIA driver independently reported 60 FPS at 3440×1440 for the recorder PID. Windows reported capture exclusion (affinity `0x11`) on the native HUD.

The 48 kHz stereo AAC stream lasted 180.615458 s. Nine flashes and nine two-tone loopback pulses matched, with audio onsets 20.0–20.3 ms behind the visual onsets. The audio detector samples in 20 ms windows. At full depth the recorder's median working set was 323.69 MiB. Sampling during the 230,057,474-byte MP4 save caught a peak of 553.65 MiB, returning to about 333 MiB afterward. The hotkey-to-saved log interval was 453 ms.

### Rendering under capture

Blender 5.2.1 LTS rendered a rotating factory scene through Vulkan EEVEE at 1920×1080, with eight samples and four warm-up frames. Every condition displayed the same synthetic desktop motion. The recorder was armed with Studio closed in both Sub Clips conditions. The table pools the 72 measured frames per trial.

| Condition | Trials | Mean frame time | P50 | P95 | P99 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Recorder off | 3 | 77.37 ms | 78.01 ms | 81.80 ms | 86.09 ms |
| `subclips-fixed` | 3 | 86.12 ms | 87.23 ms | 95.66 ms | 98.66 ms |
| `subclips-b1-studio` | 2 | 77.32 ms | 78.50 ms | 82.10 ms | 83.22 ms |

The final two run means were 77.18 and 77.46 ms. The recorder-off means ranged from 76.09 to 79.08 ms. Closing the new Studio reduced mean render time by 10.2% versus the tagged control. Its 0.05 ms difference from the recorder-off mean was smaller than the run-to-run variation. This measures an offscreen rendering workload on one NVIDIA GPU. The saved Medal trial did not include this workload, game frametimes or per-engine GPU counters. AMD and Intel hardware were not available for live validation.

## Decisions and alternatives

| Area | Change and evidence |
| --- | --- |
| Studio lifetime | The reference kept seven WebView2 children after closing Studio. Destroying its windows removed all seven, but the recorder still mapped the 9,641,840-byte Microsoft client DLL. Studio now runs only while open in a disposable child of the recorder. Hotkeys, the tray, policy timers, pending saves and compressed history belong to the recorder. Parent and child exchange typed messages over inherited anonymous pipes. |
| HUD and save feedback | The optional native HUD has controls for saving and arming, and Windows capture exclusion. A background save updates the existing tray tooltip. Windows supplies the popup and decides whether to display it. The normal-desktop test produced a visible banner with the saved filename. Fullscreen desktop motion produced Windows' busy state. |
| Capture and conversion | Retained DXGI Desktop Duplication, D3D11 video processing to NV12 and Media Foundation hardware submission. A repeated desktop image reuses the converted surface. Keeping scheduled submissions preserves playback cadence and timestamps during still scenes. Released the video processor input-view reference after each blit. DXGI already exposes the desktop as a GPU surface. [Microsoft Desktop Duplication API](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/desktop-dup-api) |
| Frame timing | Selected deadline-aligned Rust sleep. In two 240-tick, 60 Hz runs, the old spin consumed 0.047–0.051 cores. Sleep consumed less than one measurable CPU accounting tick and had zero gaps above 25 ms. A separate reusable Win32 timer had one gap. The live media-only rollback decoded 2,794 frames and showed distinct motion on all 2,794. |
| Capture diagnostics | An intermediate trace-enabled recording had two gaps, the longest 600 ms. The motion source kept presenting and the surrounding windows each reported 31 submissions and 31 outputs. The synchronous trace write occurred before the next timing window started. Diagnostics now use a single bounded, nonblocking queue. A blocked-writer test confirms the capture thread can drop a report and disarm while the sink is stalled. |
| Encoded packets | Copy the compressed MF buffer directly into its shared replay allocation. This releases encoder-owned buffers promptly. In the same 80,000-packet, 21,000-byte copy benchmark, median elapsed time fell from 42.39 to 16.01 ms. Uncompressed desktop pixels stay on the GPU. |
| Audio | WASAPI endpoint events drive capture when available. The fallback polls endpoints that reject or fail to signal events. The AAC path releases caller-owned output samples on both output and `NEED_MORE_INPUT`. Capture reanchors after a timestamp discontinuity, uses the Windows mixer to match AAC's 48 kHz clock, and discards pending audio across privacy transitions. A shared-loopback probe received events at 32, 44.1 and 48 kHz on this machine. [WASAPI loopback support](https://learn.microsoft.com/en-us/windows/win32/coreaudio/loopback-recording) · [WASAPI capture timestamp units](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudiocaptureclient-getbuffer) |
| Three-minute replay | The existing compressed ring shares packet storage with the exporter. Resizing now adjusts both its retention window and byte cap. With identical 10 Mb/s packets after a live 15-to-180-second resize, the reference retained 22.50 s and 1,350 frames. The candidate retained 180.50 s and 10,830 frames. Keeping the keyframe preceding the cut can extend a whole-buffer export by one GOP. Under memory pressure only complete, decodable GOPs survive. |
| Repeated arming and saving | The encoder releases every activation object from MF enumeration. The capture thread releases its MMCSS registration on exit. In a 16-cycle probe the old registration path leaked 16 process handles and the corrected path leaked zero. Exclusive filename creation preserves two sequential saves in the same second. Failed exports clear their busy state and remove their partial output. |

## Encoder comparison

Three trials per implementation in rotated order used the same 240-frame lossless 3440×1440 reference, four decoder threads, NV12 upload, D3D11 device, 10 Mb/s CBR target, 120-frame GOP and zero B frames. Direct NVENC used P4 and low-latency tuning. The hardware MF trial reported NVIDIA H.264 Encoder MFT. Each output decoded to 240 frames.

| Encoder | Elapsed, median | CPU time, median | Peak working set, median | Actual file rate | Reference SSIM |
| --- | ---: | ---: | ---: | ---: | ---: |
| Media Foundation H.264 | 1.014 s | 1.969 s | 267.7 MiB | 10.05 Mb/s | 0.981159 |
| Direct NVENC H.264 | 1.083 s | 1.813 s | 429.6 MiB | 9.71 Mb/s | 0.983625 |
| Direct NVENC AV1 | 0.901 s | 1.828 s | 403.7 MiB | 10.57 Mb/s | 0.984719 |

These are FFmpeg process measurements including decode and upload. AV1 had the shortest elapsed time and highest SSIM on this reference, with the highest actual file rate. Direct H.264 saved CPU time but used more memory and took longer. Neither result justified replacing the application's cross-vendor hardware path. AV1 would also require capability detection and end-to-end playback, trim and export validation on supported devices. [NVIDIA encoder guide](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/nvenc-video-encoder-api-prog-guide/index.html) · [Hardware support matrix](https://developer.nvidia.com/video-encode-decode-support-matrix)

The ring allocates compressed data as frames arrive. A three-minute window at a sustained 10 Mb/s contains about 215 MiB of video payload before audio and bookkeeping. The 350 MiB cap measured in the resize test is a limit on retained packet bytes. The working-set samples measure the whole process, including the encoder, Windows allocations and resident pages.

## Reuse and licences

- The application retains its MIT licence and upstream copyright notice. It uses Tauri, Wry, windows-rs and tempfile under their MIT or Apache-2.0 terms. PNG export now uses the already-locked tempfile crate directly for atomic replacement. The implementation calls Windows system APIs supplied by the OS. [Project licence](LICENSE) · [Tauri](https://github.com/tauri-apps/tauri#licenses) · [Wry](https://github.com/tauri-apps/wry#license) · [windows-rs](https://github.com/microsoft/windows-rs#license) · [tempfile](https://github.com/Stebalien/tempfile)
- OBS provides an established reference for keyframe-aware replay retention and shared encoded packet ownership. Its implementation carries GPL terms. This implementation keeps the existing MIT replay code and imports no OBS code. The MIT-licensed windows-capture alternative was also reviewed. Its container-oriented encoder would require a different replay integration, with no measured acquisition bottleneck to justify the migration. [OBS replay implementation](https://github.com/obsproject/obs-studio/blob/master/plugins/obs-ffmpeg/obs-ffmpeg-mux.c) · [OBS licence](https://github.com/obsproject/obs-studio/blob/master/COPYING) · [windows-capture](https://github.com/NiiightmareXD/windows-capture)
- FFmpeg, FFprobe and Blender are external test tools. None are linked or distributed with the recorder. FFmpeg's applicable licence depends on the selected build options. NVIDIA's permissive notice for the NVENC header applies specifically to that header. The application ships no NVIDIA SDK code or new codec binaries. [FFmpeg legal information](https://ffmpeg.org/legal.html) · [NVENC header notice](https://github.com/FFmpeg/nv-codec-headers/blob/master/include/ffnvcodec/nvEncodeAPI.h) · [Blender licence](https://www.blender.org/about/license/)

## Reproducing the recording checks

From the repository root on a Windows desktop, build the embedded production frontend before the Rust executable. The runner starts a dedicated profile, closes its Studio, saves from the background, verifies its second launch and checks the registered shortcut dispatcher. The default test sends messages to the trial's own windows. The source draws a frame ID and moves independent bars on every desktop presentation.

```powershell
node node_modules/vite/bin/vite.js build
cargo build --release --locked --manifest-path src-tauri/Cargo.toml --target-dir src-tauri/target/desktop
$exe = 'src-tauri/target/desktop/release/clipflow.exe'
$trial = 'src-tauri/target/trials/tray-short'
./bench/windows/tray-replay.ps1 -Executable $exe -Trial $trial -ExpectIsolation
python bench/windows/measure.py $trial --ffmpeg-dir C:/Tools/ffmpeg/bin
```

Each trial needs a fresh output directory. Add `-BufferSeconds 180 -Hud` for the long A/V test, `-StudioSmoke` for native IPC and library checks, or `-RenderProbe` for the separate offscreen workload. The live motion analyzer is calibrated for 3440×1440. CPU cores are process-tree CPU seconds per elapsed second. RAM is the sum of process working sets. Device-wide NVIDIA utilization includes the source renderer and compositor. Source FPS measures Windows desktop presentations.

Use `-PhysicalHotkeys` on a desktop reserved for testing to send the configured save and arm/disarm key combinations through Windows. A default run dispatches the corresponding messages to the recorder window directly. Use `-VerifyNotification -FFmpeg <path-to-ffmpeg.exe>` to check a native notification against the exact previous clip filename with Windows OCR. A Windows shell banner can appear in a subsequent desktop recording while it is visible.

The offscreen encoder runner generates and pixel-validates a lossless reference before encoding. The visual quality runner uses the logged frame ID and all four independently moving bars to align the stored recordings to their sources. It reports paired edge errors and flat-color errors for the IDs present in both samples. Its sampling region excludes text, personal desktop content and other natural imagery.

Add `-DetailedMotion` to introduce a deterministic 768×200 noise patch, raising demand on the encoder without covering the three motion-sampling rows or the flash used for the audio test. Low-complexity moving bars can encode far below the configured bitrate. Use the observed stream bitrate to interpret replay memory measurements.

```powershell
python bench/windows/encoders.py src-tauri/target/trials/encoder-comparison --ffmpeg-dir C:/Tools/ffmpeg/bin
python bench/windows/quality.py --help
./bench/windows/run-offscreen-render.ps1 -Trial src-tauri/target/trials/render-off -Frames 72
./bench/windows/tray-replay.ps1 -Executable $exe -Trial src-tauri/target/trials/render-recorder -RenderProbe -RenderFrames 72 -ExpectIsolation
```
