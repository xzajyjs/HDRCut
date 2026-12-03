<div align="center">

<img src="src-tauri/icons/app-icon.png" width="84" alt="HDRCut logo" />

# HDRCut 2.0

**Lightweight, blazing-fast lossless SDR & HDR video cutter with local AI dynamic object mosaic.**

A sleek, native desktop workstation for everyday **SDR** clips and 100GB+ 4K **HDR** recordings.
Powered by Rust, Tauri v2, embedded `libmpv`, `FFmpeg`, and a pure-Rust `tract-onnx` local AI engine —
featuring **AI moving-object detection & auto-tracking mosaic**, **real-time GPU 2D Gaussian blur / pixelation preview**,
**frame-accurate lossless cutting**, **multi-track waveform audio timeline & live mixing**,
**subtitle workstation**, **advanced transcoding**, **`.hdrcut` project workspaces**, and **in-app auto-updates**.

[![Release](https://img.shields.io/github/v/release/xzajyjs/HDRCut?label=release&color=06b6d4)](https://github.com/xzajyjs/HDRCut/releases)
[![License](https://img.shields.io/github/license/xzajyjs/HDRCut?color=06b6d4)](LICENSE)
[![Build & Test](https://img.shields.io/github/actions/workflow/status/xzajyjs/HDRCut/ci.yml?branch=main&label=CI)](https://github.com/xzajyjs/HDRCut/actions/workflows/ci.yml)
[![Platform](https://img.shields.io/badge/platform-macOS%20arm64%20%7C%20Windows%20x64-0ea5e9)](https://github.com/xzajyjs/HDRCut/releases)
[![Tauri v2](https://img.shields.io/badge/Tauri-v2-10b981)](https://v2.tauri.app/)

**English** · [简体中文](README.zh-CN.md)

[New in 2.0: AI Dynamic Mosaic](#whats-new-in-hdrcut-20--local-ai-dynamic-object-mosaic) · [Quick Start](#quick-start) · [Screenshots](#screenshots) · [How It Works](#how-it-works) · [Shortcuts](#keyboard-shortcuts) · [Development](#development) · [Changelog](CHANGELOG.md)

</div>

---

## What's New in HDRCut 2.0 — Local AI Dynamic Object Mosaic

Censor moving people, faces, vehicles, license plates, or logos in seconds — **100% locally offline** with zero cloud uploads and zero external C++ runtime bloat:

- **1-Click AI Object Detection & Arbitrary Manual Box Drawing.** Pause on any frame and click **AI Detect Objects** to highlight people, cars, trucks, phones, and 80 COCO classes right on the frame — click to lock on, or use **Draw Box** to box any custom region (face, plate, logo) with live WYSIWYG handles.
- **5 Selectable Local AI Model Tiers (Fast → Studio Precision).** Built-in **Model Manager** lets you freely download on demand, switch, locally import (`.onnx`), or delete models to reclaim disk space:
  - **Ultra Fast (`YOLO11n`, ~10 MB)** · **Balanced (`YOLO11s`, ~36 MB)** · **Accurate (`YOLO11m`, ~77 MB)** · **High Precision (`YOLO11l`, ~97 MB)** · **Ultra Studio (`YOLO11x`, ~218 MB)** — paired with the ultra-fast **VitTrack (~0.7 MB)** visual core.
  - Balanced through Ultra tiers automatically engage **Hybrid VitTrack + Periodic YOLO Appearance Re-ID Re-Anchoring** to stay locked across rapid motion and pose changes while strictly guarding against cross-object jumps.
- **Bidirectional & Forward Tracking Until Frame Exit.** Track backward to entry + forward until exit (or forward-only), with automatic termination when the object leaves the frame or a scene cut occurs. Fine-tune any single frame or **Re-track Forward** from a corrected anchor, and rename every mosaic block inline.
- **Real GPU 60 FPS Live Preview (True 2D Gaussian Blur & Pixelation).** Choose **Pixelate**, **Gaussian Blur**, or **Solid Bar** in **Rectangle** or **Ellipse** shapes with adjustable **Strength**, **Edge Feather**, and **Box Padding**. On macOS Apple Silicon, a built-in 2-pass separable OpenGL 3.2 Core shader (`GL_RGBA16F` float FBO) blurs and pixelates real video pixels live at 60 FPS without disturbing 4K HDR EDR passthrough.
- **Smart Local 10-bit HDR Re-Encode Export.** Adding a 15-second moving mosaic to a 30-minute 4K HDR movie? Only the keyframe-aligned GOPs containing active mosaics undergo 8-bit SDR / 10-bit HDR (`yuv420p10le` PQ/HLG/BT.2020) planar YUV rendering — the remaining 99% of your video streams straight through with **`-c:v copy` (100% lossless, zero re-encode)**!

---

## Core Capabilities

HDRCut is engineered for both everyday **SDR** clips and massive **4K HDR (HDR10 / HLG / Dolby Vision)** recordings across **8 formats (`MP4 / MKV / MOV / WebM / AVI / TS / FLV / M4V`)**. Built natively on Rust + Tauri v2 with zero Electron bloat, HDRCut opens 100GB+ files in seconds and scrubs at 60 FPS.

- **Lightweight & instant — zero Electron bloat.** Native Rust backend + pure-Rust ONNX inference (`tract-onnx`) + system WebView + Canvas 2D multi-track timeline: tiny ~35 MB self-contained installer, low memory usage, and instant startup.
- **Ultra-smooth SDR & HDR hardware preview.** Seamless 60 FPS scrubbing for 8-bit SDR and 10-bit HDR10 / HLG / Dolby Vision — embedded `libmpv` with 64-bit float `CAOpenGLLayer` EDR passthrough on macOS Apple Silicon and native `HWND` / D3D11 `gpu-next` on Windows x64.
- **Frame-Accurate Cutting & Unified Lossless / Advanced Export.** Cut at any frame with local boundary-GOP re-encoding (99%+ zero re-encode `-c:v copy`), toggle pure **Keyframe-Only** mode, or switch to **Advanced Export** for hardware-accelerated H.264 / HEVC / AV1 / VP9 / ProRes transcoding, resolution/FPS scaling, HDR-to-SDR tone mapping, and 2-pass target file size control.
- **Multi-Track Interactive Audio Timeline & Live Mixing.** Real FFmpeg audio waveforms on every track, direct drag-to-shift timing, independent head/tail edge trimming, per-track independent cuts & volume gain (`-24dB` to `+12dB`), live track & mixed-track auditioning during playback, and lossless **FLAC** / PCM / AAC mixing for internal + external audio tracks.
- **Full Subtitle Workstation & Format-Aware Controls.** Live preview switching, UTF-8 naming, external `.srt`/`.ass`/`.vtt`/`.sup` import, batch extraction, live & exported delay offset, and automatic capability graying for formats that do not support subtitle/multi-audio editing.
- **Studio Workspace Polish.** Final Cut Pro–style hover **Skimming** (`S`), resizable panels with persistent layout, multi-tab isolated sessions (`⌘T` / `⌘W` / `⌘1`–`⌘9`), `.hdrcut` project save/reopen with missing-media relink, global Undo/Redo, unsaved-changes close protection, EN/简体中文 bilingual UI, and automatic in-app GitHub updates.

---

## Screenshots

| HDR10 Frame-Accurate Cut & Timeline Skimming | Multi-Tab & Audio Track Manager |
| :---: | :---: |
| ![HDR10 Frame-Accurate Cut & Timeline Skimming](docs/screenshots/smart-cut-skimming.jpg) | ![Multi-Tab & Audio Track Manager](docs/screenshots/audio-tracks.jpg) |

| Multi-Track Subtitle Preview & Batch Export | PotPlayer-Style Media Details Inspector |
| :---: | :---: |
| ![Multi-Track Subtitle Preview & Batch Export](docs/screenshots/subtitle-manager.jpg) | ![PotPlayer-Style Media Details Inspector](docs/screenshots/media-details.jpg) |

---

## Quick Start

Download the latest self-contained build from **[GitHub Releases](https://github.com/xzajyjs/HDRCut/releases)** — `libmpv`, `ffmpeg`, and `ffprobe` are already bundled inside (and compact AI models download on demand inside the app):

- **macOS (Apple Silicon `arm64`)**: `HDRCut-<version>-macos-arm64.dmg`
  - Drag `HDRCut.app` into `Applications`.
  - Since builds are ad-hoc signed, if macOS Gatekeeper warns on first launch, run:
    ```bash
    xattr -cr /Applications/HDRCut.app
    ```
- **Windows (`x64` Portable)**: `HDRCut-<version>-windows-x64-portable.zip`
  - Unzip to any folder and double-click `HDRCut.exe` (uses the built-in Windows 10/11 Edge WebView2 runtime).

---

## How It Works

### Local AI Tracking + Smart Local HDR GOP Splicing Pipeline

To stay blazing fast on 100GB+ files, HDRCut parses MKV EBML `Cues` and MP4 `stss`/`stts` tables directly in pure Rust (`64-bit` offsets), tracks moving objects locally via `tract-onnx`, and re-encodes **only** non-keyframe cut boundaries and active mosaic GOPs while stream-copying the rest untouched:

```mermaid
flowchart LR
  SRC["100GB+ Source<br/>MKV / MP4 / MOV / ..."] --> IDX["Pure-Rust Keyframe Index<br/>EBML Cues / MP4 stss"]
  SRC --> AI["Local Pure-Rust AI Engine<br/>YOLO11 (5 Tiers) + VitTrack Re-ID"]
  AI --> PLAN["Smart Cut & Mosaic Planner"]
  IDX --> PLAN
  PLAN --> BOUND["Boundary Cut GOPs<br/>Local HDR-matched encode"]
  PLAN --> MOS["Active Mosaic GOPs<br/>10-bit YUV Pixelate / Blur / Solid"]
  PLAN --> BODY["Untouched Interior Video<br/>Zero re-encode (-c:v copy)"]
  BOUND --> MUX["Single-Pass FFmpeg Mux<br/>Lossless or Advanced Export"]
  MOS --> MUX
  BODY --> MUX
  AUD["Multi-Track Audio & Mix<br/>Volume / Offset / Trim / FLAC"] --> MUX
  SUB["Internal & External Subtitles<br/>-itsoffset Sync"] --> MUX
  MUX --> OUT["Final Output<br/>source-edit.mkv / .mp4"]
```

- **Timebase-locked HDR stitching.** Locally encoded cut & mosaic GOP clips match the source container timebase (`1/1000` MKV, exact `video_track_timescale` MP4/MOV), pixel format (`yuv420p` / `yuv420p10le`), color primaries, transfer characteristics (`smpte2084` / `arib-std-b67`), and mastering metadata.
- **No 100GB temp copies.** Untouched video sections stream directly via FFmpeg `ffconcat` inpoint/outpoint directives in a single pass.
- **100% local & private AI.** All detection (`YOLO11n/s/m/l/x`) and tracking (`VitTrack`) run offline inside Rust — no video frame ever leaves your machine.

---

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `Space` | Play / Pause (commits hovered frame when Skimming is active) |
| `←` / `→` | Seek backward / forward 5s |
| `Shift + ←` / `Shift + →` | Jump to previous / next keyframe |
| `,` / `.` | Step previous / next single frame |
| `I` / `O` | Mark In / Mark Out (uses live skimmed frame when skimming) |
| `S` | Toggle Final Cut Pro–style Timeline Skimming |
| `⌘E` / `Ctrl+E` | Open unified Export Modal |
| `⌘S` / `⌘⇧S` / `⌘⇧O` | Save / Save As / Open `.hdrcut` project |
| `⌘Z` / `⌘⇧Z` | Undo / Redo |
| `⌘T` / `⌘W` | New tab / Close active tab |
| `⌘1`–`⌘9` / `Ctrl+1`–`Ctrl+9` | Switch to tab 1–9 (or last tab on `9`) |
| `⌘⇧[` / `⌘⇧]` or `Ctrl+Tab` | Previous / Next tab |
| `⌘O` / `Ctrl+O` | Import video file |

---

## Development

### Prerequisites

- **Node.js** >= 20 and **pnpm** >= 9
- **Rust** stable toolchain (`rustup`)
- **macOS**: `brew install mpv ffmpeg`
- **Windows**: MSVC Build Tools + `libmpv-2.dll`, `ffmpeg.exe`, `ffprobe.exe` (auto-fetched by `scripts/fetch-windows-deps.sh`)

### Run Locally

```bash
git clone https://github.com/xzajyjs/HDRCut.git
cd HDRCut
pnpm install
npx @tauri-apps/cli@2 dev
```

### Build & Test

```bash
# Run Rust unit tests & frontend type-check/build
cargo test --manifest-path src-tauri/Cargo.toml
pnpm build

# Build self-contained macOS Apple Silicon .app
pnpm build:mac

# Cross-compile Windows x64 portable bundle from macOS (requires cargo-xwin)
pnpm build:win
```

---

## License & Third-Party Notices

- HDRCut source code is licensed under the **[MIT License](LICENSE)**.
- Self-contained release bundles include third-party runtime binaries governed by their respective
  licenses: **[FFmpeg](https://ffmpeg.org/legal.html)** (LGPL / GPL) and
  **[libmpv](https://github.com/mpv-player/mpv/blob/master/Copyright)** (LGPL / GPL).
- Optional on-demand local AI models (YOLO11 & OpenCV Zoo VitTrack) are downloaded directly to the user's local cache and remain subject to their respective upstream model licenses.
