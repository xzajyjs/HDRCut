<div align="center">

<img src="src-tauri/icons/app-icon.png" width="84" alt="HDRCut logo" />

# HDRCut 2.1

**轻量、流畅、极速的无损 SDR / HDR 视频剪辑与本地 SAM 2.1 像素级智能动态打码工作站。**

告别笨重与漫长转码 —— 同时面向日常 **SDR** 与 100GB+ 4K **HDR** 视频的原生跨平台桌面端工具。
基于 Rust + Tauri v2、原生内嵌 `libmpv` 硬解引擎、`FFmpeg` 与纯 Rust 本地 AI 推理引擎（`tract-metal` / `tract-onnx`）构建，
集 **SAM 2.1 一点即追与像素级精准轮廓打码**、**首帧中英文文字语义查找**、**Apple Silicon Metal GPU & VideoToolbox 全链路硬件加速**、
**真 GPU 60fps 实时高斯模糊/像素马赛克预览**、**极速帧精确无损剪辑**、**多轨波形音轨时间轴与实时混音**、
**多字幕工作站**、**进阶转码导出**、**`.hdrcut` 项目管理** 与 **应用内全自动更新** 于一体。

[![Release](https://img.shields.io/github/v/release/xzajyjs/HDRCut?label=release&color=06b6d4)](https://github.com/xzajyjs/HDRCut/releases)
[![License](https://img.shields.io/github/license/xzajyjs/HDRCut?color=06b6d4)](LICENSE)
[![Build & Test](https://img.shields.io/github/actions/workflow/status/xzajyjs/HDRCut/ci.yml?branch=main&label=CI)](https://github.com/xzajyjs/HDRCut/actions/workflows/ci.yml)
[![Platform](https://img.shields.io/badge/platform-macOS%20arm64%20%7C%20Windows%20x64%20%7C%20Linux%20x64-0ea5e9)](https://github.com/xzajyjs/HDRCut/releases)
[![Tauri v2](https://img.shields.io/badge/Tauri-v2-10b981)](https://v2.tauri.app/)

[English](README.md) · **简体中文**

[2.1 重磅新特性：SAM 2.1 精准轮廓打码与语义查找](#hdrcut-21-重磅新特性--sam-21-精准轮廓打码与文字语义查找) · [快速开始](#快速开始) · [界面预览](#界面预览) · [工作原理](#工作原理) · [快捷键](#快捷键一览) · [本地开发](#本地开发与构建) · [更新日志](CHANGELOG.md)

</div>

---

## HDRCut 2.1 重磅新特性 —— SAM 2.1 精准轮廓打码与文字语义查找

全本地离线运行，纯 Rust + Apple Silicon Metal GPU 硬件加速，零外部 C++ 运行库负担，极简操作几秒钟完成任意移动目标的像素级精准动态打码：

- **SAM 2.1 Tiny 一点即追（~79 MB，Apache-2.0）**：极简打码界面，点击 **「一点即追」** 后在画面任意物体上 **左键增选（`+`）/ 右键排除（`-`）**，彻底突破 COCO 80 类限制（人脸、车牌、纹身、手机屏幕、路牌、商标皆可），首帧缓存后二次微调点击仅需 **~8 ms** 即时刷新轮廓。
- **官方完整视频时序记忆库追踪**：完整集成 SAM 2.1 **7 帧空间记忆库 + 16 组目标指针 + 图内遮挡门控**（Apple Silicon Metal GPU 实测 **~11.3 FPS**），面对人物转身、遮挡重现和人群交叉稳健不漂移，支持双向/单向追踪、切镜自动停止与时间轴打码轨两端直接拖拽裁剪。
- **像素级精准轮廓打码（精准轮廓 / 矩形 / 椭圆）**：在 **4K 60fps HDR 实时 GPU 预览**（`GL_R8` 掩码图集 + `GL_RGBA16F` 浮点 HDR 通道）与 **8-bit / 10-bit HDR（`yuv420p10le`）** VideoToolbox 硬件加速导出中，沿真实物体轮廓边缘精准渲染像素马赛克、高斯模糊或纯色遮挡。
- **首帧文字语义查找（CLIP + YOLO-World v2）**：在打码面板直接输入中/英文关键词（如 `车牌`、`人脸`、`路牌`、`手机屏幕`、`穿红衣服的人`，支持逗号分隔多目标），约 25 ms 即可在首帧定位目标，点选后直接移交 SAM 2.1 锁定轮廓并追踪。
- **Apple Silicon Metal GPU + VideoToolbox 硬件加速**：纯 Rust `tract-metal` 让 SAM 2.1 / CLIP / YOLO-World / YOLO11 直接跑在 Apple GPU，配合 VideoToolbox 硬件编解码与 VUI HDR10/HLG 色彩元数据完整保留。

---

## 核心功能亮点

HDRCut 同时面向日常 **SDR** 片段与超大容量 **4K HDR（HDR10 / HLG / Dolby Vision）** 视频，全面兼容 **8 种主流封装格式（`MP4 / MKV / MOV / WebM / AVI / TS / FLV / M4V`）**。原生 Rust + Tauri v2 架构、零 Electron 臃肿，百 GB 大文件秒级打开、60fps 丝滑硬解拖动。

- **极致轻量，启动秒开**：原生 Rust 后端 + 纯 Rust ONNX 推理（`tract-onnx`）+ 系统 WebView + Canvas 2D 多轨时间轴，自包含成品包仅约 35 MB，多标签页同时剪辑多部 4K 视频依然轻盈。
- **丝滑流畅的 SDR / HDR 原生硬解预览**：macOS Apple Silicon 采用内嵌 `libmpv` + 64-bit float `CAOpenGLLayer` EDR 直通渲染；Windows x64 采用原生子窗口 `HWND` + D3D11 `gpu-next` 硬件加速，无需生成代理。
- **帧精确无损剪辑 & 统一无损 / 进阶转码导出**：默认无损直出模式仅对非关键帧切点处极短 GOP 局部编码，99%+ 主体绝对零重编码；同时内置 **进阶导出**（H.264 / HEVC / AV1 / VP9 / ProRes 硬件加速转码、分辨率/帧率缩放、HDR 转 SDR 色调映射、目标文件大小二遍精准控码）。
- **多轨交互式音轨时间轴与实时混音**：每条音轨均实时绘制真实 FFmpeg 波形，支持时间轴直接拖拽偏移、首尾边缘独立裁剪、单轨独立剪辑区间与独立音量增益（`-24dB`～`+12dB`）、播放中实时切换试听、内封+外挂音轨自由无损 **FLAC** / PCM / AAC 混音。
- **全功能字幕工作站与格式能力自适应**：实时切换字幕预览、UTF-8 中文重命名、外挂 `.srt`/`.ass`/`.vtt`/`.sup` 导入、单个/批量提取、时间偏移同步；导入不支持字幕或音轨编辑的格式时自动灰置提示。
- **专业工作流细节打磨**：Final Cut Pro 风格悬停 **浏览预览（Skimming）**、可拖拽调整且自动记忆的分区布局、多标签页独立会话（`⌘T` / `⌘W` / `⌘1`–`⌘9`）、`.hdrcut` 项目保存与缺失素材重连、全局撤销/重做、未保存关闭提醒、中英双语切换与内置 GitHub 全自动更新。

---

## 界面预览

| HDR10 帧精确剪辑与时间轴浏览预览 | 多标签页与音轨管理工作区 |
| :---: | :---: |
| ![HDR10 帧精确剪辑与时间轴浏览预览](docs/screenshots/smart-cut-skimming.jpg) | ![多标签页与音轨管理工作区](docs/screenshots/audio-tracks.jpg) |

| 多字幕实时预览与批量导出 | PotPlayer 风格媒体详细属性面板 |
| :---: | :---: |
| ![多字幕实时预览与批量导出](docs/screenshots/subtitle-manager.jpg) | ![PotPlayer 风格媒体详细属性面板](docs/screenshots/media-details.jpg) |

---

## 快速开始

前往 **[GitHub Releases](https://github.com/xzajyjs/HDRCut/releases)** 下载对应平台的安装包。macOS 和 Windows 包内置 `libmpv`、`ffmpeg` 与 `ffprobe`。AI 模型可在应用内按需下载。

- **macOS（Apple Silicon `arm64`）**：`HDRCut-<version>-macos-arm64.dmg`
  - 打开镜像将 `HDRCut.app` 拖入「应用程序（Applications）」。
  - 由于安装包使用本地临时签名，若首次打开触发系统安全拦截，在终端执行一次：
    ```bash
    xattr -cr /Applications/HDRCut.app
    ```
- **Windows（`x64` 绿色便携版）**：`HDRCut-<version>-windows-x64-portable.zip`
  - 解压至任意目录，双击运行 `HDRCut.exe` 即可（依赖 Windows 10/11 自带的 Edge WebView2 运行时）。
- **Linux（Ubuntu 24.04，x86_64）**：`HDRCut-<version>-linux-amd64.deb`
  - 运行 `sudo apt install ./HDRCut-<version>-linux-amd64.deb`，同时安装所需的系统依赖。
  - 使用 X11 桌面，或在 Wayland 会话中启用 XWayland。OpenGL 预览会将 HDR 素材映射为 SDR。虚拟桌面播放黑屏时，可通过 `HDRCUT_X11_SOFTWARE=1 hdrcut` 启用 X11 软件渲染。
  - 升级时从 Releases 下载新的 `.deb`。使用 MKVToolNix 相关功能时，请另装 `mkvtoolnix`。

---

## 工作原理

### 本地 AI 动态追踪 + 智能局部 HDR GOP 拼接流水线

为了在 100GB+ 视频上依然保持极速体验，HDRCut 通过纯 Rust 64 位解析器秒级读取 MKV EBML `Cues` / MP4 `stss` 关键帧表，在本地使用 `tract-onnx` 完成物体检测与追踪，导出时 **仅对非关键帧切点边界与含打码的 GOP 片段做 10-bit HDR 局部重编码**，主体画面全程零拷贝直出：

```mermaid
flowchart LR
  SRC["100GB+ 源视频<br/>MKV / MP4 / MOV / ..."] --> IDX["纯 Rust 极速关键帧索引<br/>EBML Cues / MP4 stss"]
  SRC --> AI["纯 Rust 本地 AI 引擎<br/>YOLO11（5 档）+ VitTrack Re-ID"]
  AI --> PLAN["帧精确切点 & 局部打码规划"]
  IDX --> PLAN
  PLAN --> BOUND["切点边界 GOP<br/>HDR 参数匹配局部编码"]
  PLAN --> MOS["含打码 GOP 片段<br/>10-bit YUV 像素化 / 高斯模糊 / 纯色"]
  PLAN --> BODY["其余主体视频流<br/>绝对零重编码 (-c:v copy)"]
  BOUND --> MUX["FFmpeg 单遍封装<br/>无损直出 / 进阶转码"]
  MOS --> MUX
  BODY --> MUX
  AUD["多轨音轨与无损混音<br/>音量 / 偏移 / 裁剪 / FLAC"] --> MUX
  SUB["内封与外挂字幕<br/>-itsoffset 偏移同步"] --> MUX
  MUX --> OUT["成品导出<br/>源文件名-edit.mkv / .mp4"]
```

- **严格时间基与 HDR 元数据对齐**：局部编码的切点与打码片段自动匹配源容器时间基（MKV `1/1000`、MP4/MOV 精确 `video_track_timescale`）及像素格式（`yuv420p` / `yuv420p10le`）、色域、传递特性（`smpte2084` / `arib-std-b67`）与 HDR 母带元数据。
- **不产生百 GB 临时文件**：未改动主体视频通过 FFmpeg `ffconcat` 指令直接按区间单遍流拷贝。
- **100% 本地离线隐私安全**：全部检测与追踪推理均在本地 Rust 进程内完成，视频画面绝不上传云端。

---

## 快捷键一览

| 快捷键 | 功能 |
| --- | --- |
| `Space` | 播放 / 暂停（浏览预览开启时自动定位至鼠标处播放/暂停） |
| `←` / `→` | 后退 / 前进 5 秒 |
| `Shift + ←` / `Shift + →` | 跳转至上一个 / 下一个关键帧 |
| `,` / `.` | 上一帧 / 下一帧步进 |
| `I` / `O` | 设置入点 / 出点（浏览预览开启时直接标记当前浏览帧） |
| `S` | 开启 / 关闭 Final Cut Pro 风格时间轴「浏览预览（Skimming）」 |
| `⌘E` / `Ctrl+E` | 打开统一导出弹窗 |
| `⌘S` / `⌘⇧S` / `⌘⇧O` | 保存 / 另存为 / 打开 `.hdrcut` 项目 |
| `⌘Z` / `⌘⇧Z` | 撤销 / 重做 |
| `⌘T` / `⌘W` | 新建标签页 / 关闭当前标签页 |
| `⌘1` ～ `⌘9` / `Ctrl+1` ～ `Ctrl+9` | 快速切换至第 1～9 个（或最后一个）标签页 |
| `⌘⇧[` / `⌘⇧]` 或 `Ctrl+Tab` | 切换上一个 / 下一个标签页 |
| `⌘O` / `Ctrl+O` | 导入视频文件 |

---

## 本地开发与构建

### 环境要求

- **Node.js** >= 20 与 **pnpm** >= 9
- **Rust** stable 工具链
- **macOS**：`brew install mpv ffmpeg`
- **Windows**：MSVC Build Tools + `libmpv-2.dll`、`ffmpeg.exe`、`ffprobe.exe`（可通过 `scripts/fetch-windows-deps.sh` 自动获取）
- **Ubuntu 24.04**：`sudo apt install build-essential pkg-config libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libmpv2 ffmpeg libgl1 libegl1 libgl1-mesa-dri`

### 启动开发模式

```bash
git clone https://github.com/xzajyjs/HDRCut.git
cd HDRCut
pnpm install
npx @tauri-apps/cli@2 dev
```

### 测试与打包

```bash
# 运行 Rust 单元测试与前端类型检查/构建
cargo test --manifest-path src-tauri/Cargo.toml
pnpm build

# 构建自包含 macOS Apple Silicon .app
pnpm build:mac

# 从 macOS 交叉编译 Windows x64 便携包（需安装 cargo-xwin）
pnpm build:win

# 在 Ubuntu 24.04 上打包 Linux x86_64 .deb
pnpm dlx @tauri-apps/cli@2.13.1 build --bundles deb -- --locked
```

---

## 开源协议与第三方声明

- HDRCut 源代码采用 **[MIT License](LICENSE)** 许可协议。
- 发行包内置的运行时二进制依赖分别遵循其各自开源协议：**[FFmpeg](https://ffmpeg.org/legal.html)**（LGPL / GPL）与 **[libmpv](https://github.com/mpv-player/mpv/blob/master/Copyright)**（LGPL / GPL）。
- 可选按需下载的本地 AI 模型（YOLO11 与 OpenCV Zoo VitTrack）保存于用户本地缓存目录，遵循各自上游模型许可协议。
