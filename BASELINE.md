# Sub Clips Windows baseline

Recorded on 10 December 2026 at `23bf5cd`, based on ClipFlow 1.4.2. The test PC used an NVIDIA GeForce RTX 4070 Ti SUPER.

| Check | Before fixes |
| --- | --- |
| Desktop recording | H.264 and AAC at 3440×1440. The 60 FPS target produced 451 decoded video frames in 15.02 s, about 30 FPS. NVIDIA reported 30 FPS for the active encoder session. |
| Saving and playback | The 15.02 s MP4 saved and played in ClipFlow. |
| Trimming | ClipFlow exported a 7.70 s stream-copy trim with H.264 video and AAC audio. |
| Process memory | ClipFlow reported 129 MB disarmed and 159 MB armed before playback. |
| Global hotkeys | The newer desktop build ignored `Alt+Shift+C` while the earlier build was in the tray. After both quit, `Alt+Shift+C` disarmed and rearmed the single running copy. `Alt+C` saved a 14.45 s replay with 434 decoded frames, about 30 FPS. |

An offscreen test fed 180 capture ticks at 60 Hz to ClipFlow's original asynchronous NVIDIA H.264 encoder at 3440×1440 and 12 Mb/s. It returned 90 video packets and 180 `0x8000FFFF` drain errors. FFmpeg's NVENC path encoded 180 generated frames at 3440×1440 in 0.79 s as a hardware capacity check.

ClipFlow's dashboard can count a capture tick even when the encoder skips input. The asynchronous output path calls `ProcessOutput` without checking whether it has a matching output-ready event. [Media Foundation asynchronous transform contract](https://learn.microsoft.com/en-us/windows/win32/medfound/asynchronous-mfts)

## Windows verification after the fixes

Tested `src-tauri/target/desktop/debug/clipflow.exe` on 10 December 2026. Its SHA-256 was `654d89fb2b12d921bb81ee609a289fd8e6c059cb8fc970872aef56c131c02504`.

- ClipFlow now waits for the asynchronous transform's input and output events and counts the video packets it actually receives. A live NVENC session reported 60 FPS at 3440×1440. Across the logged intervals in the final recording, DXGI supplied 829 fresh desktop frames and 8 ticks reused the previous image. The encoder accepted all 837 submissions and produced 836 packets by the end of the last interval. The first interval accounted for the one packet of pipeline latency. No drain errors occurred.
- The native Windows motion source completed about 240 DWM updates per second and drew each source frame's ID into the image. The saved H.264/AAC replay contained 817 decoded video frames over 13.616483 seconds, for 60.00 FPS. The 810 distinct IDs measured 59.49 distinct source frames per second, with 7 repeated IDs. All frame timestamps increased, with adjacent gaps of 16.483–16.734 ms. Decoded pixel hashes differed on every frame, including the seven repeats identified by their source IDs.
- Before the fix, Windows rejected the second copy's `Alt+C` registration. A separate launch with a free save binding confirmed that `Alt+Shift+C` was already registered as well. With the fix, only the primary process registered the shortcuts. A second launch restored the hidden primary window and exited successfully. One `Alt+Shift+C` press armed the buffer, one `Alt+C` press wrote one MP4, and a separate `Alt+Shift+C` press disarmed the buffer. A test process that reserved `Alt+C` produced a save-shortcut warning in ClipFlow while `Alt+Shift+C` still registered successfully.

The local verification clip, capture logs, and frame metrics are in `src-tauri/target/subclips-diagnostics/live-17-50-35/`.
