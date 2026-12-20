<div align="center">

# Sub Shots

**Ultra-lightweight native Windows instant replay & game clipping**

![Platform](https://img.shields.io/badge/platform-Windows%2010%20%2F%2011-0078D4?style=for-the-badge&logo=windows)
![Stack](https://img.shields.io/badge/built%20with-Rust%20%2B%20Tauri%20v2-8B5CF6?style=for-the-badge&logo=rust)
![License](https://img.shields.io/badge/license-Apache--2.0-22C55E?style=for-the-badge)

</div>

---

## Interface

<div align="center">
  <img src="./docs/subshots-ui-mini.png" alt="Sub Shots Mini Mode" width="380" />
</div>

## Performance

![Sub Shots vs ClipFlow vs Trophy Benchmarks](./docs/subshots-vs-trophy.png)

- **8.25 MB** single native executable (no Electron, no mandatory account, zero telemetry)
- **Live 180s ring buffer (`3440×1440p60` HEVC @ 20 Mb/s):** `0.050` cores recorder, `0.019` cores WebView2 GPU process, `0.34%` 3D GPU
- **Mini mode (`360×540`):** tucked above the taskbar with 2-column static thumbnails, live filter & favorites, 8-stop magnetic replay slider (`15s`–`10m`), and pulsing violet LED
- **Customizable corner square:** native Win32 click-through recording indicator (excluded from capture via `WDA_EXCLUDEFROMCAPTURE`) with color presets + custom picker

---

## Highlights

- **Hardware-accelerated capture:** DXGI Desktop Duplication → D3D11 NV12 → Media Foundation H.264 / H.265 (HEVC) / optional HW **AV1**
- **Reliable in-game hotkeys:** `RegisterHotKey` + low-level **`WH_KEYBOARD_LL`** fallback hook with 350 ms dedup and diagnostic `hotkeys.log`
- **Clean A/V sync:** shared QPC clock origin between video & WASAPI audio, auto-reopening invalidated endpoints, silence padding so mic never starves
- **Quick Trim & 1-click Share:** real decoded audio waveform, keyframe-safe stream-copy trim, and optional zero-account 24h link sharing (up to 1 GB/file via Litterbox)
- **Delayed Windows autostart:** `--autostart` launches hidden to tray with configurable delay (`Instant`, `30s`, `1m`, `3m`, `5m`)
- **System-tray minimize:** minimizing or closing hides Sub Shots straight to the tray while keeping the buffer live

---

## Build from source

```bash
pnpm install
pnpm build
cargo build --release --manifest-path src-tauri/Cargo.toml
```

Output: `src-tauri/target/release/sub-shots.exe`

---

## License & Attribution

Licensed under the **Apache License, Version 2.0** — see [LICENSE](LICENSE) and [NOTICE](NOTICE).

Derived from [ClipFlow](https://github.com/jaimitus/ClipFlow) (Copyright © 2026 `jaimitus`), licensed under the MIT License — full text preserved in [LICENSE-MIT](LICENSE-MIT).
