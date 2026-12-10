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
