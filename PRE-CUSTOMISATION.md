# Batch 3 starting point

Use the annotated tag `subclips-pre-customisation` for the starting state before personalisation and UI design. Its application code is identical to `91dbccb`. Batch 3 design decisions await user direction.

**Sharing acceptance is pending.** Live Cloudflare linking, upload, shared-link playback and deletion are deferred, as is domain registration. The checkpoint covers local recording performance. [Sharing implementation and acceptance notes](BATCH-2.md)

## Windows recording measurements

The control was the final Batch 1 release documented at `055844f` (SHA-256 `160B8B7C7DE04A0DD6A3C10DA11D620DA5701B1D4300EE085BB630A3E9DE7A3E`). The tested sharing executable was `src-tauri/target/publisher-candidate/release/clipflow.exe` (SHA-256 `FCEB72A62C87E12F39F521B3B15EEA9BDB13F4700B3DA5C641ACFBB2FF861B0B`).

The builds ran individually on the same machine in the order shown. Each run saved three 15-second H.264 replays at 3440×1440, 60 FPS, 10,000 kbps with system audio and Studio closed. The detailed-motion fixture drew a unique source ID and changing texture. All 13,964 decoded frame IDs were readable and none went backwards. Every clip started on a keyframe. Every run released all WebView2 children on both Studio closures.

| Trial | Decoded frames | Decoded FPS | Distinct ID FPS | Repeats | CPU cores | Median RAM (MiB) | Recorder 3D / encode (%) | Longest source interval (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Batch 1 control 1 | 2,802 | 60.00 | 59.27 | 34 | 0.070 | 109.1 | 0.43 / 20.11 | 16.1 |
| Sharing candidate 1 | 2,775 | 60.00 | 59.83 | 8 | 0.076 | 108.5 | 0.42 / 20.21 | 16.6 |
| Sharing candidate 2 | 2,814 | 60.00 | 35.16 | 1,165 | 0.052 | 104.0 | 0.32 / 20.43 | 14,287.8 |
| Batch 1 control 2 | 2,823 | 60.00 | 59.15 | 40 | 0.063 | 108.4 | 0.43 / 20.17 | 16.0 |
| Sharing candidate repeat | 2,750 | 60.00 | 59.43 | 26 | 0.052 | 108.9 | 0.44 / 20.29 | 16.9 |

All 15 clips had strictly increasing video timestamps and zero gaps over 25 ms. The largest video timestamp interval was 17.766 ms. The second candidate trial contained a 14.29-second gap in the motion generator's own presentation log. Its lower distinct-frame rate cannot establish recorder performance under continuous motion. The repeat restored continuous input. Across the continuous-input trials, the candidate's timing, distinct frames and resource usage showed no material recording regression. No recorder fix was warranted. These runs cover the 15-second background replay path.

Raw recordings, source presentation times, logs and process counters are under `src-tauri/target/subclips-diagnostics/pre-custom-*`. Run `bench/windows/tray-replay.ps1` with `-ExpectIsolation -StudioSmoke -DetailedMotion` and analyze with `bench/windows/measure.py --frame-ids`. The incumbent recorder was relaunched after testing.
