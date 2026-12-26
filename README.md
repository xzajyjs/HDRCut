<div align="center">

<img src="src-tauri/icons/app-icon.png" width="84" alt="HDRCut logo" />

# HDRCut 2.1

**Lightweight, blazing-fast lossless SDR & HDR video cutter with local SAM 2.1 pixel-accurate dynamic object mosaic.**

A sleek, native desktop workstation for everyday **SDR** clips and 100GB+ 4K **HDR** recordings.
Powered by Rust, Tauri v2, embedded `libmpv`, `FFmpeg`, and pure-Rust `tract-metal` / `tract-onnx` local AI inference —
featuring **SAM 2.1 Tiny Click-to-Track & Pixel-Accurate Silhouette Censoring**, **Anchor-Frame Open-Vocabulary Text Search**,
**Apple Silicon Metal GPU + VideoToolbox hardware acceleration**, **real-time GPU 60 FPS preview**,
**frame-accurate lossless cutting**, **multi-track waveform audio timeline & live mixing**,
**subtitle workstation**, **advanced transcoding**, **`.hdrcut` project workspaces**, and **in-app auto-updates**.

[![Release](https://img.shields.io/github/v/release/xzajyjs/HDRCut?label=release&color=06b6d4)](https://github.com/xzajyjs/HDRCut/releases)
[![License](https://img.shields.io/github/license/xzajyjs/HDRCut?color=06b6d4)](LICENSE)
[![Build & Test](https://img.shields.io/github/actions/workflow/status/xzajyjs/HDRCut/ci.yml?branch=main&label=CI)](https://github.com/xzajyjs/HDRCut/actions/workflows/ci.yml)
[![Platform](https://img.shields.io/badge/platform-macOS%20arm64%20%7C%20Windows%20x64%20%7C%20Linux%20x64-0ea5e9)](https://github.com/xzajyjs/HDRCut/releases)
[![Tauri v2](https://img.shields.io/badge/Tauri-v2-10b981)](https://v2.tauri.app/)

**English** · [简体中文](README.zh-CN.md)

[New in 2.1: SAM 2.1 & Text Search](#whats-new-in-hdrcut-21--sam-21-pixel-accurate-mosaic--text-search) · [Quick Start](#quick-start) · [Screenshots](#screenshots) · [How It Works](#how-it-works) · [Shortcuts](#keyboard-shortcuts) · [Development](#development) · [Changelog](CHANGELOG.md)

</div>

---

## What's New in HDRCut 2.1 — SAM 2.1 Pixel-Accurate Mosaic & Text Search

Censor moving people, faces, vehicles, license plates, phone screens, signs, or logos in seconds — **100% locally offline** with pure-Rust Apple Silicon Metal GPU acceleration and zero external C++ runtime bloat:

- **Click-to-Track Any Object (`SAM 2.1 Tiny`, ~79 MB, Apache-2.0).** Minimalist one-button workflow: click **Click to Track**, left-click positive (`+`) / right-click negative (`-`) points on *any* object (not limited to COCO 80 classes) for instant **~8 ms** cached silhouette refinement on Metal GPU.
- **Official SAM 2.1 Video Memory Bank Tracking.** Runs the full 7-frame spatial memory bank + 16 object pointers with in-graph occlusion gating (`~11 FPS` on Apple Silicon Metal GPU), staying rock-solid across turning, occlusions, and crowds, with bidirectional / forward tracking, scene-cut auto-stop, and timeline left/right edge trimming.
- **Pixel-Accurate Silhouette Censoring (`Contour` / `Rect` / `Ellipse`).** Renders real video pixels with pixel-exact silhouette **Pixelate**, **Gaussian Blur**, or **Solid Fill** at **60 FPS** in live 4K HDR GPU preview (`GL_R8` GPU mask atlas + `GL_RGBA16F` float FBO) and in **8-bit SDR / 10-bit HDR (`yuv420p10le`)** VideoToolbox-accelerated exports.
- **Anchor-Frame Open-Vocabulary Text Semantic Search (`CLIP + YOLO-World v2`).** Type arbitrary English or Chinese keywords (e.g. `license plate`, `face`, `road sign`, `车牌`, `人脸`, `穿红衣服的人`) right in the Mosaic panel to locate targets in ~25 ms and hand them straight to SAM 2.1 for contour tracking.
- **Apple Silicon Metal GPU & VideoToolbox Hardware Acceleration.** Pure-Rust `tract-metal` runs SAM 2.1, CLIP, YOLO-World, and YOLO11 natively on Apple Silicon GPU, paired with VideoToolbox hardware decode/encode and VUI HDR10/HLG metadata preservation.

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

Download your platform's installer from **[GitHub Releases](https://github.com/xzajyjs/HDRCut/releases)**. The macOS and Windows builds include `libmpv`, `ffmpeg`, and `ffprobe`. AI models download on demand.

- **macOS (Apple Silicon `arm64`)**: `HDRCut-<version>-macos-arm64.dmg`
  - Drag `HDRCut.app` into `Applications`.
  - Since builds are ad-hoc signed, if macOS Gatekeeper warns on first launch, run:
    ```bash
    xattr -cr /Applications/HDRCut.app
    ```
- **Windows (`x64` Portable)**: `HDRCut-<version>-windows-x64-portable.zip`
  - Unzip to any folder and double-click `HDRCut.exe` (uses the built-in Windows 10/11 Edge WebView2 runtime).
- **Linux (Ubuntu 24.04, x86_64)**: `HDRCut-<version>-linux-amd64.deb`
  - Run `sudo apt install ./HDRCut-<version>-linux-amd64.deb` to install HDRCut and its system dependencies.
  - Use an X11 session or enable XWayland in your Wayland session. The OpenGL preview tone-maps HDR sources to SDR. If playback appears black on a virtual desktop, start the app with `HDRCUT_X11_SOFTWARE=1 hdrcut` to use X11 software rendering.
  - Download a new `.deb` from Releases to update. Install `mkvtoolnix` if you use MKVToolNix workflows.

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
- **Ubuntu 24.04**: `sudo apt install build-essential pkg-config libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libmpv2 ffmpeg libgl1 libegl1 libgl1-mesa-dri`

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

# Build the Linux x86_64 .deb on Ubuntu 24.04
pnpm dlx @tauri-apps/cli@2.13.1 build --bundles deb -- --locked
```

---

## License & Third-Party Notices

- HDRCut source code is licensed under the **[MIT License](LICENSE)**.
- Self-contained release bundles include third-party runtime binaries governed by their respective
  licenses: **[FFmpeg](https://ffmpeg.org/legal.html)** (LGPL / GPL) and
  **[libmpv](https://github.com/mpv-player/mpv/blob/master/Copyright)** (LGPL / GPL).
- Optional on-demand local AI models (YOLO11 & OpenCV Zoo VitTrack) are downloaded directly to the user's local cache and remain subject to their respective upstream model licenses.
