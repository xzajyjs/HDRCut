# Changelog

This project follows Semantic Versioning:
- **Major (`+1.0.0`)**: Architectural overhaul or core logic changes / 重大架构重构或核心逻辑变更
- **Minor (`+0.1.0`)**: New feature sets / 较大新功能或成组功能迭代
- **Patch (`+0.0.1`)**: Bug fixes, single small features, or minor refinements / Bug 修复、单个小功能或微小特性变更

---

## [2.5.7] - 2026-12-04

### English
- **Fixed: Multi-Clip Export Dropped All Internal & External Subtitle Tracks**:
  - Updated `run_multi_clip_export` in `exporter.rs` to attach and map all enabled internal subtitles from the primary source clip (aligned to its timeline spans & offsets even when trimmed/cut) plus all imported external subtitle files onto the final muxed MKV/MP4, preserving exact track titles, language tags, default dispositions, delay offsets, and container-native codecs (`copy` for MKV SRT/ASS/PGS, `mov_text` for MP4).

### 中文
- **修复：多视频轨拼接导出后所有内封与外挂字幕轨道丢失的问题**：
  - 修复 `exporter.rs` 中 `run_multi_clip_export` 最终封装阶段仅映射视频轨与音轨、未映射字幕轨的遗漏。
  - 现已完整保留主视频全部勾选的内封字幕（例如 14 条 SRT/ASS/PGS 字幕，且自动对齐裁剪/切点位置）与全部导入的外挂字幕，保留原有标题、语言代码、默认标记、时间偏移，并按目标容器自动选择无损直拷（MKV）或 `mov_text`（MP4）。

---

## [2.5.6] - 2026-12-04

### English
- **Performance (50×–200× Faster Mosaic Export): True GOP-Level Zero-Reencode Splitting for Both Multi-Clip & Single-Clip Exports**:
  - Previously, adding even a short 10-second mosaic inside a 27-minute 4K 10-bit HEVC video re-encoded the **entire 27 minutes** (~45 min at `0.59x`), because untouched and VideoToolbox-encoded segments were homogenized into one full-file encode.
  - Upgraded both `run_multi_clip_export` and `run_export_inner` to split H.264/HEVC clips at keyframe-aligned mosaic GOP boundaries via Annex-B MPEG-TS (`hevc_mp4toannexb` / `h264_mp4toannexb` + `hev1` MP4 tag): **every unmosaicked second (95%+ of long 4K movies) stays 100% `-c:v copy` zero re-encoding at SSD speed**, and ONLY the short mosaicked GOP windows are hardware-encoded on Apple Silicon VideoToolbox!
  - In single-clip mosaic exports, original multi-track audio (TrueHD/FLAC/EAC3/AAC) and all embedded subtitles (SRT/ASS/PGS) are mapped directly from the untouched source stream with zero loss.
- **Performance (2×–3× Faster Mosaic Frame Pipeline)**:
  - Rewrote `apply_mosaics_yuv420p10le` to operate **zero-copy in-place** on little-endian `u16` slices (`align_to_mut`), eliminating the 25 MB `Vec<u16>` allocation & 50 MB full-frame copy on every 4K 10-bit frame.
  - Removed redundant CPU `scale=` filter in native-dim mosaic decoders and pipelined FFmpeg decode → Rust mosaic → VideoToolbox encode concurrently via a 3-buffer recycled channel.

### 中文
- **性能飙升（局部打码导出提速 50×–200×）：单片段与多片段全面启用「GOP 级零重编码精准拆分」**：
  - 修复此前在 27 分钟 4K 10-bit H.265 视频中哪怕只打 10 秒马赛克、也会整片 27 分钟全量重编码（`0.59x` 耗时 40+ 分钟）的瓶颈。
  - 升级 `run_multi_clip_export` 与 `run_export_inner`：对 H.264/HEVC 视频按关键帧精确拆分打码 GOP 区间，通过 Annex-B MPEG-TS（`hevc_mp4toannexb` / `h264_mp4toannexb` + MP4 `hev1` 标签）实现 **未打码区间（长片 95%+ 部分）100% `-c:v copy` 磁盘速度零重编码直拷**，**仅对实际有马赛克的几秒/几十秒 GOP 片段调用 Apple Silicon VideoToolbox 硬件渲染**！
  - 单片局部打码导出时，原始多音轨（TrueHD/FLAC/EAC3/AAC）与全部内封字幕直接零损直连原文件输入流，不经 TS 转封、零丢轨。
- **打码渲染管线自身提速 2×–3×**：
  - 重写 `apply_mosaics_yuv420p10le` 为小端序 **零拷贝原地（in-place）操作**，彻底消除每帧 4K 10-bit 分配 25MB `Vec<u16>` + 拷贝 50MB 的巨量开销。
  - 移除原生分辨率解码时冗余的 CPU `scale=` 滤镜，并改用 3 缓冲循环队列让「解码 → Rust 打码 → VideoToolbox 硬件编码」三阶段完全并发流水线运行。

---

## [2.5.5] - 2026-12-03

### English
- **New: Professional NLE Smart Unified Preview Proxy & Instant Splice-Bridge Engine (`0.0ms` Zero-Stutter Playback)**:
  - Eliminated playback stutters at multi-clip splice points (even between heterogeneous 4K 10-bit HEVC 5.1 MKV and rotated portrait phone videos, or with stacked AI mosaics and audio edits) by implementing an automatic DaVinci Resolve / Final Cut Pro-style Smart Proxy pipeline (`preview_proxy.rs`).
  - **Unified Hardware-Encoded Stream Spec**: Encodes proxy clips on Apple Silicon VideoToolbox (`h264_videotoolbox`, `-g 15 -bf 0` zero B-frames, 0.5s keyframes, unified `1280×720` or `960×540` 30fps `nv12` + `48kHz` stereo AAC) and stitches them via `-c copy` (~60ms!) into ONE single continuous stream — eliminating all hardware decoder, CoreAudio AO, and OpenGL texture resets across splice junctions.
  - **2-Stage Instant + Full Background Architecture**:
    - **Stage 1 (Instant Splice-Bridge, ~2–4s)**: On long timelines (e.g. 27-min 4K movie + 31s clip), prioritizes `±25s` around every splice junction + short clips FIRST so every junction plays with literal `0.0ms` stutter within seconds.
    - **Stage 2 (Background Full Cache)**: Quietly caches full clips into `~/Library/Caches/com.hdrcut.app/preview_proxy/` (auto-pruned 2.5 GB LRU) and swaps cleanly without interrupting active playback; all future trims/splits/re-opens re-stitch in ~60ms.
  - **Pixel-Accurate Live AI Mosaic Coordinate Mapping**: Automatically projects SAM 2.1 live GPU mosaic & contour overlays onto each clip's exact letterboxed/pillarboxed sub-rectangle inside the unified proxy canvas, while keeping stored tracks & final lossless export 100% untouched on original full-resolution media.
  - **Minimalist Preview Quality Pill**: Added a single compact toggle in the playback bar (`自动流畅` / `流畅 720p` / `极速 540p` / `原画预览`) with live cache progress.

### 中文
- **新增：专业非编级「智能统一规格流畅预览代理 + 极速拼接桥」引擎（交接点 `0.0ms` 零卡顿）**：
  - 彻底根治多视频轨交接处（如 4K 10-bit HEVC 横屏与旋转竖屏手机视频混拼、或叠加多个 AI 打码与音轨剪辑）因硬件解码器/CoreAudio 音频设备/OpenGL 纹理重建导致的卡顿，落地类似 Final Cut Pro / DaVinci Resolve 的自动智能代理预览引擎（`preview_proxy.rs`）。
  - **统一规格硬件代理流**：通过 Apple Silicon VideoToolbox（`h264_videotoolbox`，`-g 15 -bf 0` 零 B 帧、0.5 秒密集关键帧、统一 `720p`/`540p` 30fps + `48kHz` 立体声 AAC）生成统一规格片段，并通过 `-c copy`（~60ms）拼接为单条连续流，播放跨越多段视频交接点与切点时解码器与音频设备完全不重置。
  - **双阶段「秒级拼接桥 + 后台全量缓存」架构**：
    - **阶段 1（2–4 秒即刻生效）**：面对超长主片（如 27 分钟 4K 电影 + 31 秒追加片段），优先构建每个交接点前后各 25 秒的「无缝拼接桥」与短片段，几秒内所有交接点即可 0 卡顿预览。
    - **阶段 2（后台静默补全 + 磁盘持久化 LRU 缓存）**：后台持续补全长片段缓存（上限 2.5GB 自动清理），完成后在暂停时无感切换为全片单流无缝代理；后续任意裁剪、裁切刀分割、删除片段均只需 ~60ms 零重编码重拼。
  - **代理模式下 AI 马赛克坐标精准映射**：在统一 16:9 代理画布中自动按各片段原始横竖屏比例映射实时 GPU 打码与青色轮廓，且不修改原始工程数据；最终导出始终 100% 使用原始无损源文件。
  - **极简预览画质切换按钮**：播放控制栏新增单个精简切换按钮（`流畅预览` / `流畅 720p` / `极速 540p` / `原画预览`），默认开启自动流畅模式。

---

## [2.5.4] - 2026-12-03

### English
- **Fixed: Multi-Clip + Mosaic Export Stuck at 0% (and Eliminated Unnecessary Full-Timeline Re-Encoding)**:
  - Previously, exporting a multi-clip project containing a mosaic stitched the entire timeline first (e.g. 27 minutes of 4K H.265 + 31s mosaicked clip) and then sent all 27 minutes through `encode_mosaic_clip` with zero progress reporting and un-drained `stderr` pipes (risking 64KB OS pipe deadlock).
  - Upgraded `run_multi_clip_export` to render mosaics **per-clip** in ONE hardware-accelerated pass (`encode_multiclip_mosaic_segment`) at each clip's upright native display resolution (auto-handling rotated portrait phone videos so SAM 2.1 coordinates match pixel-for-pixel!) while keeping all unmosaicked clips **100% `-c:v copy` zero re-encoding**, spliced seamlessly via Annex-B MPEG-TS intermediates (`hevc_mp4toannexb` / `h264_mp4toannexb` + `hev1` MP4 tag) with zero SPS/RPS decoder errors.
  - Added concurrent async `stderr` draining for both decoder and encoder FFmpeg processes, zero-allocation fast-path skipping on 10-bit frames without active mosaics, and smooth real-time progress reporting (`percent`, encoding `speed`, `eta_sec`, `written_bytes`) across all mosaic exports.
- **Fixed: Live GPU Mosaic Contour Outline Misaligned on Rotated Portrait / Multi-Clip EDL Videos**:
  - Updated `build_live_mosaic_boxes` and `update_mosaic_osd_overlay` in `mpv_player.rs` to query `libmpv`'s `osd-dimensions/{w,h,ml,mr,mt,mb}` (and `video-out-params/dw,dh,rotate` fallback) so live mosaic preview & cyan selection contours align pixel-accurately on rotated vertical clips.

### 中文
- **修复：多视频轨拼接 + 局部打码导出长时间卡在 `0%`（同时彻底消除未打码长视频被整片重编码的问题）**：
  - 修复此前多片段含打码导出时会先拼接整条时间轴（例如 26 分钟 4K H.265 原片 + 31 秒打码片段），再将整条 27 分钟视频送入打码编码管线且未实时回报进度、未并发排空子进程 `stderr`（易触发 64KB 管道死锁）的问题。
  - 升级 `run_multi_clip_export` 为**按片段精准打码**：仅对存在打码轨道的片段在单次硬件加速管线（`encode_multiclip_mosaic_segment`）中按其原始竖屏/旋转显示分辨率精准渲染 SAM 2.1 马赛克并对齐目标规格，**其余未打码片段 100% 保持 `-c:v copy` 零重编码**，并通过 Annex-B MPEG-TS 中间件（`hevc_mp4toannexb` / `h264_mp4toannexb` + MP4 `hev1` 标签）实现无损无缝拼接与 0 解码错误。
  - 为打码解码/编码双进程增加并发 `stderr` 排空防止死锁；对无激活打码的 10-bit HDR 帧增加零拷贝快路径跳过；接入实时帧级进度回传（百分比、编码倍速、预计剩余时间与写入字节数），导出进度不再卡在 `0%`。
- **修复：旋转竖屏视频 / 多段 EDL 预览时实时马赛克青色轮廓偏移**：
  - `mpv_player.rs` 优先读取 `libmpv` 的 `osd-dimensions`（含实际画面边距与旋转后尺寸），确保竖屏手机视频的实时 GPU 马赛克与青色轮廓精准贴合主体。

---

## [2.5.3] - 2026-12-03

### English
- **Fixed: Preview Viewport Stuck on `"正在由原生 libmpv HDR 引擎渲染画面..."` After Importing a Video**:
  - Fixed a macOS Core Animation / `CAOpenGLLayer` startup race in `mpv_mac_gl.rs` where `main_thread_redraw_trampoline` consumed `MPV_RENDER_UPDATE_FRAME` while the native child `NSView` was still hidden (`isHidden == YES`), causing macOS to drop the initial paused video frame draw pass.
  - Added deferred redraw & z-order reinforcement when transitioning the native macOS video view from hidden to visible (`set_bounds`), plus `MacEmbeddedRenderer::request_redraw()` triggered immediately on `MPV_EVENT_FILE_LOADED` and after `load_file`.
  - Persisted early `player_set_bounds` calls in `MpvPlayer` (replayed automatically once `ensure_initialized` and `load_file` complete), serialized `ensure_initialized` to prevent duplicate native view races, switched `gapless-audio` from `yes` to `weak` (and removed unnecessary `prefetch-playlist`) to avoid audio-init stalls on certain multi-channel codecs while keeping 0ms EDL splice playback, and surfaced real `MPV_END_FILE_REASON_ERROR` diagnostics instead of silently stalling.
  - Wired `VideoViewport` to re-sync bounds on `mpv-file-loaded` and explicit load revisions, and cleared cached timeline signatures when closing/resetting tabs.

### 中文
- **修复：导入视频后预览框长时间卡在「正在由原生 libmpv HDR 引擎渲染画面…」无法出画**：
  - 修复 macOS `CAOpenGLLayer` 首帧竞态：`mpv_mac_gl.rs` 的 `main_thread_redraw_trampoline` 在原生 `NSView` 仍处于隐藏状态（`isHidden == YES`）时提前消费了 `MPV_RENDER_UPDATE_FRAME`，导致 Core Animation 忽略首帧重绘；现改为隐藏期间不消费待绘标志，并在视图从隐藏切至可见时重新置顶于 `WKWebView` 之上并强制触发一次异步重绘。
  - 在 `MpvPlayer` 中持久化并自动回放初始化前到达的视口 `last_bounds`，加锁串行化 `ensure_initialized` 防止并发创建重影视图，并在 `load_file` 完成与 `MPV_EVENT_FILE_LOADED` 到达时主动触发 `request_redraw()`。
  - 将 `gapless-audio` 调整为 `weak` 并移除多余的 `prefetch-playlist`，在保持多段 `edl://` 无缝拼接的同时避免部分多声道编码音频管线首帧阻塞；同时捕获并透传 `MPV_END_FILE_REASON_ERROR` 错误，不再静默卡死在占位文案。
  - 增强 `VideoViewport`：监听 `mpv-file-loaded` 事件及加载版本号自动复核原生视口坐标，并在关闭视频/新建标签页时重置时间轴签名缓存。

---

## [2.5.2] - 2026-12-03

### English
- **Fixed: Timeline Trackpad Horizontal Scrolling Bounced Back When Playhead Left Viewport**:
  - Removed `clampedViewStart` from the playhead auto-follow effect dependencies in `Timeline.tsx` so panning horizontally with the trackpad (or `Shift + wheel`) freely scrolls anywhere across the zoomed timeline without snapping back to the playhead.
  - Added `e.preventDefault()` on horizontal timeline wheel panning to eliminate macOS WebView rubber-banding/back-swipe interference; auto-follow still smoothly page-scrolls during playback when the playhead crosses out of view or on explicit seeks.

- **Fixed: Click-to-Track (SAM 2.1), Text Semantic Search, and Single-Frame Adjust Failed on Appended Video Clips (`截取当前视频帧失败`)**:
  - Mapped anchor timeline time to the active `TimelineVideoClip`'s real `file_path`, local `sourceTime`, and clip resolution across `ai_capture_frame`, `ai_sam2_segment_frame`, `ai_text_search_objects`, and `ai_track_object`, then projected tracked keyframes cleanly back into unified timeline coordinates clamped to the clip span.

### 中文
- **修复：放大时间轴后通过触摸板左右滚动时，播放头触碰边缘导致视口强行回弹**：
  - 将 `clampedViewStart` 从 `Timeline.tsx` 的播放头自动跟随依赖中移除，改由 `viewportRef` 与 `prevCurrentTimeRef` 精准判断：仅在播放头真实推进越过可见区边缘或发生主动跳帧时才自动翻页跟随，触摸板横向滚动（及 `Shift + 滚轮`）可自由浏览任意区间绝不回弹。
  - 同步为时间轴横向滚轮事件增加 `e.preventDefault()`，防止触发 macOS WebView 边缘回弹/返回手势。
- **修复：追加多段视频后，在非第一段视频上点击「一点即追」报「截取当前视频帧失败」**：
  - 将「一点即追（SAM 2.1）」「首帧文字语义查找」「动态追踪」与「微调当前帧」全部通过 `timelineToSource` 映射至当前播放头所在视频段的真实文件路径、局部时间戳与分辨率，并将追踪结果的关键帧自动映射回全局统一时间轴坐标，支持在任意追加/裁剪片段上流畅打码。

---

## [2.5.1] - 2026-12-03

### English
- **0 ms Gapless Multi-Clip Playback via Native `libmpv` EDL (`edl://`)**:
  - Replaced JavaScript IPC file-switching at clip boundaries with `libmpv`'s built-in C-level **`edl://` virtual timeline demuxer** (`player_load_timeline`, UTF-8 byte-length encoded, with `gapless-audio=yes` and `prefetch-playlist=yes`), eliminating playback freezes, decoder re-init stutter, and audio pops when playing across appended video clips (including mixed HEVC/H.264 codecs & resolutions) or deleted split segments.
  - Scrubbing, Final Cut Pro–style skimming (`S`), and live GPU mosaic preview now seek natively across all clips with zero file reloads.
  - Fixed internal audio audibility window duration so appended clips keep full audio playback past the first clip's duration.

### 中文
- **彻底消除多视频拼接处播放卡顿：切换至 `libmpv` 原生 `edl://` 无缝时间轴引擎**：
  - 将原先在 JS 侧监听播放位置再 IPC 切换文件的方案，全面升级为 `libmpv` C 层内置的 **`edl://` 虚拟时间轴解复用器**（新增 `player_load_timeline`，严格按 UTF-8 字节长度编码中文路径，并开启 `gapless-audio=yes` 与 `prefetch-playlist=yes`），在多视频拼接处（含异构 HEVC/H.264 编码与不同分辨率）及删段跳切处实现 **0ms 零卡顿、零黑闪、零爆音** 丝滑过渡。
  - 跨视频拖拽进度条、悬停浏览预览（Skimming）与实时 GPU 打码预览全部在 `libmpv` 原生统一时间轴内瞬间定位，不再重复开关文件。
  - 同步修复多视频追加后音频静音门限沿用首段时长的问题，确保后续追加片段声音完整播放。

---

## [2.5.0] - 2026-12-03

### English
- **Multi-Clip Video Timeline (`V1`) with Appending & Direct Head/Tail Edge Trimming**:
  - Added **Append Video (`+ Add`)** directly on `V1` to stitch multiple video files sequentially on a magnetic timeline, with unified I-frame keyframe ticks, instant multi-clip `libmpv` hardware preview, and `.hdrcut` project persistence.
  - Added smooth **60 FPS left/right edge trim handles** on every video clip on `V1` (non-destructive head/tail trimming with live `libmpv` frame preview, floating `In / Out` timecode pill, optional keyframe snapping, and single-step Undo/Redo).
- **Unified All-Track Razor Blade Tool (`C`) & Click-to-Select Segment Deletion (`V` + `Delete`/`Backspace`)**:
  - Added a clean **Select (`V`) / Razor (`C`)** tool switcher in the timeline toolbar with a custom razor cursor and full-height glowing cut guide line spanning all tracks (`V1`, `A1..An`, `FX`).
  - Clicking anywhere on the timeline with the **Razor Tool** uniformly slices **every track** (video clips, audio tracks, and mosaic tracks) into independent Left & Right segments.
  - Switch back to **Select Tool (`V`)** to click any split segment on `V1`, `A1..An`, or `FX` and press `Delete` / `Backspace` (or click **Delete**) to remove just that piece: deleting a `V1` clip ripple-closes the timeline and auto-skips the removed span during live playback; deleting an audio or mosaic segment removes only that track segment without affecting `V1`.
- **Zero-Reencode Lossless Multi-Clip Export & Zero Bloat**:
  - Same-source splits/trims/deletes collapse contiguous pieces and stream through the existing 99%+ `-c:v copy` Smart Cut / lossless pipeline with zero temp copies.
  - Appended video files with matching codec/resolution/FPS/HDR specs concatenate via FFmpeg `concat` demuxer with **`-c copy` (0% re-encoding)**; mismatched appended clips are automatically hardware-normalized (VideoToolbox on macOS) only on the mismatched clip(s).
  - Zero new npm or Rust dependencies added — preserves instant startup and ultra-compact app bundle size.

### 中文
- **全新多段视频轨（`V1`）：支持追加视频与首尾边缘直接拖动裁剪**：
  - 在 `V1` 视频轨标题栏新增 **「+ 添加」** 按钮，支持按顺序追加多个视频文件构成磁性时间轴，自动合并统一关键帧刻度、支持跨文件丝滑硬解实时预览与 `.hdrcut` 项目保存。
  - 为 `V1` 上每一个视频片段新增 **60fps 丝滑左右边缘拖动裁剪手柄**（无损微调片头/片尾，拖拽时原生 `libmpv` 实时跟随预览并显示悬浮 `In / Out` 时间码，支持关键帧吸附与单步撤销/重做）。
- **全轨统一裁切工具（剃刀 `C`）+ 鼠标选中片段删除（`V` + `Delete`/`Backspace`）**：
  - 时间轴工具栏新增极简 **「选择 (V) / 裁切 (C)」** 工具切换；切至裁切工具后鼠标变为裁切刀，并贯穿所有轨道（`V1` 视频、`A1..An` 音轨、`FX` 打码轨）显示全高高亮切线与实时时间码。
  - 在时间轴任意位置点击，**所有轨道统一从鼠标位置一刀切开分为左右两段**；切回 **选择工具 (`V`)** 后，可点击选中任意视频段、音轨段或打码段，按 `Delete` / `Backspace`（或工具栏删除按钮）精准删除：
    - 删除 `V1` 视频段：磁性自动合拢并同步对齐关联轨道，实时预览瞬间跳过已删片段；
    - 删除 `A1..An` 音轨段或 `FX` 打码段：仅删除该轨道被选中的那一段，不影响视频画面。
- **极致性能、尽量零重编码与零体积膨胀**：
  - 同源视频的切分、裁剪与删段在导出时自动合并相邻片段，直走 99%+ `-c:v copy` 无损 / 帧精确切点管道，无多余重编码与临时大文件。
  - 追加的多个视频若编码/分辨率/帧率/HDR 规格一致，直接通过 FFmpeg `concat` 封装 **`-c copy` 零重编码极速拼接**；仅当存在异构视频时，自动通过 macOS VideoToolbox 硬件对齐该异构片段后再拼接。
  - **零新增前端/Rust 第三方依赖**，保持秒开启动与超小打包体积。

---

## [2.1.0] - 2026-12-03

### English
- **SAM 2.1 Tiny Video Memory Tracker (`~79 MB`, Pure-Rust Metal GPU, Replacing VitTrack as Primary Engine)**:
  - **Click-to-Track Any Object**: Left-click positive points (`+`) and right-click negative points (`-`) on any object in the video (not limited to COCO 80 classes — faces, license plates, tattoos, logos, phone screens, signs, props) for instant **~8 ms** cached silhouette refinement on Apple Silicon Metal GPU.
  - **Full SAM 2.1 Video Memory Bank**: Implements the official 7-frame spatial memory bank + 16 object pointers (`pointer_tpos` + temporal positional encoding) with in-graph occlusion gating (`object_score_logits <= 0`) and bidirectional tracking (~11 FPS on Apple Silicon Metal GPU, ~88.7 ms/frame), maintaining lock across full occlusions, turning, and crowds without drifting.
  - **Pixel-Accurate Silhouette Censoring (`shape: "contour"`)**: Stores compact `64×64` bitpacked silhouette masks per keyframe and renders smooth, pixel-exact contour pixelation, Gaussian blur, and solid masking in both **live 4K 60fps HDR macOS Metal/OpenGL preview** (`GL_R8` GPU mask atlas) and **8-bit / 10-bit HDR export** (`yuv420p` & `yuv420p10le`), toggleable alongside `rect` and `ellipse`.
- **Anchor-Frame Open-Vocabulary Text Semantic Object Search**:
  - Added local **CLIP ViT-B/32 (FP16) + YOLOv8s-World v2** open-vocabulary semantic search (`~170 MB`, ~25 ms/query on Metal GPU) with a built-in 150+ entry Chinese-to-English phrase & compositional attribute translator (e.g. `车牌`, `人脸`, `路牌`, `穿红衣服的人`, `手机屏幕`, `logo`, `license plate`, up to 8 comma-separated targets at once).
  - Click any matched semantic result on the anchor frame to lock its SAM 2.1 silhouette and track across the video.
- **Upgraded AI Model Manager**:
  - Dedicated v2.1 Core Engines section in the Model Manager to download, track progress, cancel, or delete **SAM 2.1 Tiny (~79 MB)** and **Text Semantic Search (~170 MB)** with dual HuggingFace / HF-Mirror fallback, alongside the 5-tier YOLO11 detector presets.

### 中文
- **全新 SAM 2.1 Tiny 时序记忆追踪引擎（约 79 MB，纯 Rust + Apple Silicon Metal GPU，全面替代 VitTrack 成为主引擎）**：
  - **任意物体一点即追**：在画面任意位置左键点击选中（`+`）、右键排除背景（`-`），不再受限于 COCO 80 类，支持人脸、车牌、纹身、商标、手机屏幕、路牌或任意自定义物体；首帧编码缓存后二次微调点击仅需 **~8 ms** 即时刷新精准轮廓。
  - **完整视频时序记忆库**：内置官方 SAM 2.1 7 帧空间记忆库 + 16 组目标指针（含时序位置编码与图内遮挡分数门控 `object_score_logits`），支持前后双向追踪（Apple Silicon Metal GPU 实测约 **88.7 ms/帧，~11.3 FPS**），面对人物转身、遮挡重现和人群交叉不再轻易跟丢或漂移。
  - **像素级精准轮廓打码（`精准轮廓 / contour`）**：每关键帧存储紧凑 `64×64` 位图轮廓掩码，并在 **4K 60fps HDR 实时 GPU 预览**（`GL_R8` 掩码图集着色器）与 **8-bit / 10-bit HDR 导出**（`yuv420p` / `yuv420p10le`）中按真实物体边缘进行像素马赛克、高斯模糊或纯色遮挡，可随时与矩形、椭圆自由切换。
- **首帧文字语义查找（开放词汇目标检索）**：
  - 集成纯本地 **CLIP ViT-B/32 (FP16) + YOLOv8s-World v2** 开放词汇检测引擎（约 170 MB，Metal GPU 单次检索约 **25 ms**），内置 150+ 中英语义词典与「颜色+服饰+目标」组合短语翻译器，支持直接输入中文或英文关键词（如 `车牌`、`人脸`、`路牌`、`穿红衣服的人`、`手机屏幕`、`logo`，支持逗号分隔同时检索最多 8 类目标）。
  - 检索命中后点击目标框即可直接移交 SAM 2.1 锁定轮廓并动态追踪。
- **AI 模型管理器升级**：
  - 在模型管理器顶部新增 v2.1 核心引擎专区，支持一键下载（HuggingFace + HF-Mirror 双源自动切换）、进度条、取消与单独删除 **SAM 2.1 Tiny** 与 **首帧文字语义查找引擎**，并完整保留 5 档 YOLO11 检测模型切换。

---

## [2.0.6] - 2026-12-03

### English
- **Fixed: dynamic-mosaic export finished but the mosaicked section was unplayable (and the original `FFmpeg export failed ... invalid dropping` error)**:
  - Root cause 1: the mosaic decoder passed `-vsync cfr`, which was removed in FFmpeg 9.x. The decoder exited immediately, its exit status was ignored, and a 0-frame clip was spliced in, corrupting timestamps (`PTS 4427218577...invalid dropping`) and failing the mux. Now uses `-fps_mode cfr`, and decoder exit status / zero-frame output are checked (real error is reported, VideoToolbox falls back to software).
  - Root cause 2: re-encoded mosaic clips were spliced between untouched source packets. The two bitstreams have different parameter sets / packaging, so the mosaicked section could not be decoded (`No ref lists in the SPS`, `Invalid NAL unit size`). Now every kept range of a mosaic export is rendered by a single encoder (no mixed splicing) in both normal and Advanced Export; exports without mosaics remain lossless stream-copy. Note: with mosaics the video track of kept ranges is fully re-encoded.
  - Mosaic clip audio/subtitle input now uses `-seek2any 1` for clean alignment; full-file mosaic exports copy untouched audio continuously from the source file.
- **Clearer export errors**: repetitive FFmpeg timestamp warnings are collapsed and the fatal error is shown first; an error toast now has a one-click "copy log" button.

### 中文
- **修复：动态打码导出“成功”但打码那一段整段无法播放（以及导出时报 `FFmpeg 导出失败 ... invalid dropping` 的错误）**：
  - 根因 1：打码解码进程使用了 FFmpeg 9.x 已移除的 `-vsync cfr`，解码进程立即退出且退出状态被忽略，导致拼入 0 帧片段、时间戳损坏（`PTS 4427218577... invalid dropping`）并在封装阶段失败。现已改用 `-fps_mode cfr`，并校验解码进程退出状态与零帧输出（报出真实错误，VideoToolbox 失败时自动回退软件解码）。
  - 根因 2：重编码的打码片段被夹在原片未改动的码流之间拼接，两者参数集/封装格式不一致，导致打码段无法解码（`No ref lists in the SPS`、`Invalid NAL unit size`）。现在有打码时，每个保留区间统一由同一个编码器输出（普通导出与进阶导出均适用），不再混拼；无打码的导出仍为无损直拷。注意：有打码时保留区间的视频轨会整段重新编码。
  - 打码片段的音频/字幕输入增加 `-seek2any 1` 以保证对齐；整片打码导出时，未编辑音轨直接从完整源文件连续拷贝。
- **更清晰的导出报错**：折叠重复的 FFmpeg 时间戳告警并把致命错误放在最前，导出失败提示新增一键复制日志按钮。

---

## [2.0.5] - 2026-12-03

### English
- **Apple Silicon Metal GPU Acceleration for AI Detection & Tracking (`7.3x–9.65x` Faster)**:
  - Integrated pure-Rust `tract-metal` on macOS (`aarch64-apple-darwin`, zero external `.dylib` dependencies) so all 5 **YOLO11** detection & Re-ID tiers (`n/s/m/l/x`) run natively on the **Apple Silicon Metal GPU** (real-machine benchmarks: `YOLO11s` `148.5ms → 20.3ms` **7.31x**, `YOLO11x` `917.4ms → 95.1ms` **9.65x**), while ultra-lightweight `VitTrack` stays on ARM64 NEON CPU (`2.7ms/frame`) to avoid GPU dispatch overhead.
  - Enabled **Apple VideoToolbox hardware decoding (`-hwaccel videotoolbox`)** across AI frame capture, single-frame detection, forward streaming, and backward chunk decoding (with automatic software fallback for unsupported codecs), and surfaced a live **`Metal GPU`** status badge in the Mosaic panel.
- **Apple Silicon VideoToolbox Hardware Acceleration for Export**:
  - Upgraded both **Dynamic Mosaic local GOP re-encoding** (`mosaic_render.rs`) and **Smart Cut boundary GOP re-encoding** (`exporter.rs`) on macOS to use **VideoToolbox hardware decoding + hardware encoding** (`hevc_videotoolbox` with 10-bit HDR10 `p010le` & `Main 10`, `h264_videotoolbox`, `prores_videotoolbox`), with `-frames_before 1 -frames_after 1` for clean GOP splicing and automatic graceful fallback to software `libx265`/`libx264` if an unsupported format is encountered.
  - Added `hevc_metadata` / `h264_metadata` VUI bitstream filters (`colour_primaries`, `transfer_characteristics`, `matrix_coefficients`, `video_full_range_flag`) across local GOP and Advanced Export VideoToolbox pipelines so HDR10 (PQ/BT.2020) and HLG color metadata remain 100% intact.

### 中文
- **AI 物体识别与追踪全面接入 Apple Silicon Metal GPU 硬件加速（实测提速 7.3～9.65 倍）**：
  - 在 macOS 端集成纯 Rust 的 `tract-metal` GPU 推理后端（零外部 `.dylib` 依赖），全系 5 档 **YOLO11（n/s/m/l/x）** 检测与周期性重锁均直接运行在 **Apple Metal GPU**（实机测试：`YOLO11s` `148.5ms → 20.3ms` **提速 7.31x**，`YOLO11x` `917.4ms → 95.1ms` **提速 9.65x**）；同时将仅 700 KB 的 `VitTrack` 保留在 ARM64 NEON CPU（`2.7ms/帧`）实现最优异构协作。
  - 为 AI 截帧、单帧检测、前向流式追踪与倒序分片解码全面启用 **VideoToolbox 硬件解码（`-hwaccel videotoolbox`）**（不支持的编码自动无缝回退软解），并在打码面板展示 **`Metal GPU`** 加速状态标识。
- **动态打码导出 & 精准剪辑边界导出接入 Apple Silicon VideoToolbox 硬件编解码**：
  - 在 macOS 端为 **动态打码局部 GOP 重编码** 与 **精准剪辑边界 GOP 重编码** 默认启用 VideoToolbox 硬件解码与硬件编码（`hevc_videotoolbox` 支持 10-bit HDR10 `p010le` + `Main 10`、`h264_videotoolbox`、`prores_videotoolbox`），配合 `-frames_before 1 -frames_after 1` 保障无损拼接顺滑，遇到非常规格式自动回退 `libx265`/`libx264` 软编兜底。
  - 同步为局部重编码与高级转码中的 VideoToolbox 输出补充 `hevc_metadata` / `h264_metadata` VUI 比特流元数据过滤器，确保导出片段完整保留 HDR10（BT.2020 + PQ / HLG）色彩标识。

---

## [2.0.4] - 2026-12-03

### English
- **Direct Left & Right Edge Trimming on Timeline Mosaic (`FX`) Tracks**:
  - Added draggable left (`In`) and right (`Out`) trim handles on every mosaic clip in the multi-track timeline `FX` lane, matching audio track edge trimming while intentionally disallowing whole-clip horizontal shifting so tracked object timing never drifts out of sync.
  - Non-destructive trimming: dragging inward hides leading/trailing frames without deleting underlying AI-tracked keyframes, dragging back out restores them smoothly (with magnetic snapping to playhead, cut edges, and original tracked bounds), and dragging live-scrubs `libmpv` to the exact boundary frame.
  - Added a floating live timecode pill (`In` / `Out`) readable even on short clips at 1x zoom, adaptive edge handle hit zones for narrow clips, single-step Undo/Redo support, and a one-click reset button in the `FX` lane header to restore a trimmed mosaic track to its original tracked span.

### 中文
- **时间轴打码轨（`FX`）支持两端直接拖动裁剪**：
  - 为多轨道时间轴 `FX` 打码轨中的每个打码块新增左右两端裁剪手柄（支持像音轨一样直接拖拉开头 `In` / 结尾 `Out`，且严格不支持整体拖动平移时间轴位置，避免追踪关键帧与画面错位）。
  - **非破坏性裁剪与实时帧预览**：向内裁剪不会销毁底层 AI 追踪关键帧，随时可向外拉回恢复；拖动时自动吸附播放头、剪辑边界及原始追踪起止点，并实时联动视频预览定位至精确起止帧，支持单步撤销/重做（`Cmd/Ctrl + Z`）。
  - 针对长视频下较窄的打码块优化了边缘抓手热区与悬浮实时时间码气泡，并在 `FX` 轨头新增一键复位按钮，可将已裁剪的打码轨快速还原至原始追踪起止区间。

---

## [2.0.3] - 2026-12-02

### English
- **Real GPU 2D Gaussian Blur & Real Pixelation Live Preview in `libmpv`**:
  - Added a 2-pass separable OpenGL 3.2 Core GPU post-processor (`GL_RGBA16F` HDR-preserving FBO) inside `mpv_mac_gl.rs` so **Gaussian Blur**, **Pixelate**, **Solid Bar**, **Ellipse/Rect**, and **Edge Feather** render **real pixel-level blur and mosaic directly on live 4K HDR playback at 60 FPS** — completely eliminating the previous translucent gray preview box that showed sharp details behind it.
  - Strengthened and aligned the Gaussian Blur radius curve across live preview, frame-adjustment Canvas, and 8-bit/10-bit HDR export for 1:1 WYSIWYG parity, and made Windows OSD blur preview opaque.
- **UI Polish in Dynamic Mosaic Panel**:
  - Fixed the **AI Detect Objects** button hover animation glitch by replacing `bg-gradient-to-r` + `transition-all` with clean non-scaling `transition-colors` matching **Draw Box** (border color highlight only).
  - Added direct inline renaming (pencil button & double-click) on **every mosaic track card** as well as a clearly marked editable name field with pencil icon in the selected track inspector.

### 中文
- **升级原生播放器为真 GPU 像素级高斯模糊与实时马赛克预览**：
  - 在 `mpv_mac_gl.rs` 内置 OpenGL 3.2 Core 双通道可分离 2D 高斯模糊与像素化 GPU 后处理管线（支持 `GL_RGBA16F` 浮点 HDR 无损直通），实时播放与暂停调参时直接对真实视频像素执行 **真 625-tap 高斯模糊 / 真像素马赛克 / 椭圆羽化 / 纯色遮挡**，彻底解决此前选择「高斯模糊」时半透明灰框仍能透视看到背后清晰画面的问题。
  - 统一并增强了实时预览、微调画布与 8-bit/10-bit HDR 导出的高斯模糊强度曲线（所见即所得），同时优化 Windows 端模糊预览遮挡不透明度。
- **动态打码面板交互优化**：
  - 修复 **「AI 识别物体」** 按钮鼠标悬停时的渐变闪烁/形变抽动，改为与 **「手动框选」** 一致的稳定 `transition-colors` 边框高亮效果。
  - 为 **每一条打码块卡片** 增加直观的手动重命名入口（点击铅笔图标或双击名称即可行内编辑，支持回车确认），并在下方详情区名称输入框增加清晰铅笔标识与占位提示。

---

## [2.0.2] - 2026-12-01

### English
- **Fixed Over-Aggressive Backward Object Tracking (Zero Jumping to Unrelated Objects)**:
  - Tightened backward tracking (`bidirectional` reverse pass) with strict IoU overlap (`>= 0.35`) and original-anchor RGB appearance Re-ID (`>= 0.58`), eliminating cross-object jumping onto neighboring cars/people in crowded scenes.
  - Stopped overwriting `VitTrack`'s reference template during backward tracking so the tracker never morphs onto another object, and added **YOLO-Miss Verification** (automatically stopping and trimming back to the last verified frame after 2 consecutive misses).
  - Added per-frame original-anchor appearance drift checks, abrupt 1-frame teleport/scale-jump rejection, stricter backward exit/scene-cut thresholds, and two-stage frame-accurate seeking on reverse decode chunks.

### 中文
- **修复双向追踪中「向前追溯入画」过于激进、容易跳框遮挡其他物体的问题**：
  - 收紧向前追溯阶段的 YOLO 融合重锁条件（强制要求高 IoU 重叠 `>= 0.35` 且与原始锚点目标外观相似度 `>= 0.58`，移除跨距跳框），杜绝在密集车流/人群中跳到相邻其他物体上。
  - 向前追溯过程不再覆盖 `VitTrack` 原始模板（防止模板被其他物体污染），并新增 **YOLO 缺失验证终止机制**（连续 2 次核验未检测到同目标立即停止并自动回裁至最后一次确认帧，彻底消除尾部误遮挡）。
  - 新增逐帧原始外观漂移校验、单帧突变跳框/骤缩放拦截、更灵敏的向前出画与镜头切换判定，以及倒序分片解码的双阶段精确寻帧（消除 5 秒分片边界跳帧）。

---

## [2.0.1] - 2026-12-01

### English
- **5-Tier AI Detection & Tracking Model Manager (`YOLO11n / s / m / l / x`) + Unified Dropdown Styling**:
  - Added 5 selectable local AI model tiers ranging from blazing-fast lightweight to studio-grade precision (**Ultra Fast `YOLO11n`**, **Balanced `YOLO11s`**, **Accurate `YOLO11m`**, **High Precision `YOLO11l`**, **Ultra Studio `YOLO11x`**), with full download, switching, local `.onnx` import, and delete-to-free-space controls in **Manage Models**.
  - Added **Hybrid VitTrack + Periodic YOLO Appearance Re-ID Re-Anchoring** on Balanced through Ultra tiers for rock-solid tracking across pose changes and occlusions.
  - Restyled the active AI model selector dropdown in the Mosaic panel with `appearance-none` and a custom chevron to match the sleek dark studio subtitle switcher in the playback bar.

### 中文
- **5 档 AI 识别追踪模型管理（`YOLO11n / s / m / l / x`）与下拉选择样式统一**：
  - 提供从极速轻量到极致高精共 5 档本地模型（**极速轻量 `YOLO11n`**、**均衡推荐 `YOLO11s`**、**精准进阶 `YOLO11m`**、**高精专业 `YOLO11l`**、**极致旗舰 `YOLO11x`**），支持在 **「管理模型」** 中自由下载、切换、离线导入 `.onnx` 或删除释放空间。
  - 中高档位追踪自动启用 **VitTrack + 周期性 YOLO 外观 Re-ID 融合重锁**，提升大动作与遮挡下的持续跟拍精度。
  - 将打码面板中的模型选择下拉框改造为与播放控制栏字幕选择器完全一致的深色无原生边框自定义下拉样式（`appearance-none` + 自定义图标与下拉箭头）。

---

## [2.0.0] - 2026-12-01

### English
- **HDRCut 2.0 — Dynamic Moving Object Mosaic & Auto-Tracking**:
  - **5-Tier Local AI Models (Fast → Studio Precision) with Full Model Manager**: Freely download, switch between, locally import (`.onnx`), or delete 5 pure-Rust offline tiers — **Ultra Fast (`YOLO11n`, ~10 MB)**, **Balanced (`YOLO11s`, ~36 MB)**, **Accurate (`YOLO11m`, ~77 MB)**, **High Precision (`YOLO11l`, ~97 MB)**, and **Ultra Studio (`YOLO11x`, ~218 MB)** — paired with the shared **VitTrack (~0.7 MB)** visual core. Higher tiers automatically unlock **Hybrid VitTrack + Periodic YOLO Appearance Re-ID Re-Anchoring** (with higher sampling FPS and working resolution) to stay rock-solid locked onto moving people across pose changes and occlusions.
  - **On-Demand Model Caching + Offline Import**: Automatically downloads chosen models into the local cache with multi-mirror fallback (`huggingface.co` + `hf-mirror.com`), live progress bar, cancel support, and disk usage management.
  - **AI Object Picking & Arbitrary Manual Box Drawing**: Click **AI Detect Objects** on any paused frame to overlay clickable bounding boxes for every detected object, or click **Draw Box** to draw/resize any custom region (face, license plate, logo, etc.) with real WYSIWYG mosaic preview.
  - **Bidirectional & Forward Tracking Until Exit + Scene-Cut Stop**: Supports both **Bidirectional** (backward to entry + forward until exit) and **Forward-Only** tracking, automatically terminating when the target leaves the frame or a scene cut occurs. Supports per-frame manual box touch-up and **Re-track Forward** from any anchor frame.
  - **Multi-Style Dynamic Mosaic & Live HDR Preview**: Supports **Pixelate**, **Gaussian Blur**, and **Solid Bar** styles in **Rectangle** or **Ellipse** shapes with adjustable **Strength**, **Edge Feather**, **Box Padding**, and color picker — rendered live at ~30Hz via native `libmpv` GPU OSD overlay without interrupting 4K HDR hardware decoding.
  - **Smart Local 10-bit HDR Re-Encode Export**: In Lossless Export mode, ONLY the keyframe-aligned GOP segments containing active mosaic tracks undergo 8-bit SDR / 10-bit HDR (`yuv420p10le` PQ/HLG/BT.2020) planar YUV mosaic rendering; all remaining video segments stay strictly 100% zero re-encode `-c:v copy`. Also fully supported in Advanced Export, Multi-Track Timeline (`FX` Mosaic lane), Undo/Redo, and `.hdrcut` projects.

### 中文
- **HDRCut 2.0 首个大版本特性 — 移动物体 AI 识别与动态跟随打码**：
  - **5 档本地 AI 识别追踪模型（极速 → 极致高精）自由下载、切换与删除**：内置完整模型管理器，支持自由选择/下载/切换/离线导入（`.onnx`）或删除释放空间，覆盖 **极速轻量 (`YOLO11n`, ~10 MB)**、**均衡推荐 (`YOLO11s`, ~36 MB)**、**精准进阶 (`YOLO11m`, ~77 MB)**、**高精专业 (`YOLO11l`, ~97 MB)**、**极致旗舰 (`YOLO11x`, ~218 MB)** 共 5 档（共享 `VitTrack ~0.7 MB` 视觉追踪核心）。高档位模型自动启用 **VitTrack + 周期性 YOLO 外观 Re-ID 融合重锁**、更高追踪帧率与更高分辨率，大幅提升复杂姿态/遮挡下的跟拍准确度。
  - **纯 Rust 离线引擎 + 多镜像按需缓存**：基于纯 Rust `tract-onnx`（零外部 C++ 运行库依赖，安装包保持轻量），内置 `huggingface.co` + `hf-mirror.com` 多镜像自动回退、实时进度条与本地存储占用统计。
  - **AI 点选物体 + 任意区域手动框选**：在任意帧点击 **「AI 识别物体」** 即可在画面中标出人物、车辆等所有候选物体直接点选；也可点击 **「手动框选」** 任意拉框遮挡人脸、车牌、Logo 等局部区域，支持 8 方向手柄微调与所见即所得实时预览。
  - **双向 / 向后动态追踪直至离画 + 镜头切换自动停止**：支持 **「双向追踪（向前追溯入画 + 向后追至离画）」** 与 **「仅向后追踪」**，当物体完全移出画面或发生镜头切换时自动终止追踪；支持在任意帧点击 **「微调当前帧」** 修正单帧位置或 **「从此帧向后重追」**。
  - **多样式动态打码 + 原生 HDR 实时跟随预览**：支持 **像素马赛克 / 高斯模糊 / 纯色遮挡**，提供 **矩形 / 椭圆** 遮罩与 **强度、边缘羽化、边距扩展、自定义颜色** 调节；播放时通过 `libmpv` 原生 GPU OSD 层实时动态跟随预览，不破坏 4K 10-bit HDR 硬解流畅度。
  - **智能局部 10-bit HDR 保真重编码导出**：无损导出模式下，仅对包含打码的关键帧 GOP 时间段执行 8-bit SDR / 10-bit HDR（`yuv420p10le` 完整保留 PQ/HLG/BT.2020 元数据）局部打码重编码，其余未打码部分保持 100% 零重编码极速拼接；同时完整适配进阶导出、底部多轨时间轴 **打码轨 (`FX`)**、撤销/重做与 `.hdrcut` 项目保存。

---

## [1.8.3] - 2026-12-01

### English
- **Unsaved Changes Confirmation Prompt on Close**:
  - Tracks real edits per tab (cuts, audio volume/offset/trims/mixes, subtitle edits) via a deterministic signature while ignoring volatile playback/zoom state.
  - Closing a modified video, closing a modified tab (`Cmd/Ctrl+W`), or closing the app window with unsaved changes now prompts with **Save & Close / Don't Save / Cancel**; unmodified or already-saved videos close immediately with zero interruption.
- **Fixed Initial Subtitle Mismatch on Video Open**:
  - Opening a video now detects and selects the media's actual default subtitle track (instead of always assuming track #1) and explicitly syncs `libmpv`'s `sid` right after loading, eliminating the mismatch where the dropdown showed `#1 English` while the player rendered the file's default subtitle track.

### 中文
- **关闭未保存修改的视频时提示保存（未修改则直接关闭不打扰）**：
  - 为每个标签页精确追踪真实剪辑/音轨/字幕修改状态（忽略播放进度、音量、缩放等浏览操作）；仅在存在未保存修改时，点击关闭视频、关闭标签页（`Cmd/Ctrl+W`）或关闭应用窗口才会弹出 **「保存项目并关闭 / 不保存直接关闭 / 取消」** 提示框，未修改或已保存的视频直接关闭不弹窗。
- **修复打开视频后默认显示字幕与实际渲染字幕不一致的 Bug**：
  - 打开视频时自动识别视频内封的真实默认字幕轨（不再固定硬编码为第 1 条），并在 `libmpv` 加载完成后立即显式同步字幕轨 `sid`，彻底消除下拉框显示 `#1 English` 却实际渲染默认中文字幕的错位问题。

---

## [1.8.2] - 2026-12-01

### English
- **Per-Track Independent Volume / Gain Control (`-24dB` to `+12dB`)**:
  - Added an individual volume/gain slider with dB readout and 1-click `0dB` reset directly on every internal and external audio track card, applied in real time during live auditioning (`mpv` `af=volume`), mixed-track playback, `.hdrcut` project saves, and both Lossless and Advanced Export (untouched `0dB` tracks still preserve strict zero re-encode `-c:a copy`).
- **Instant Live Audio Track Switching During Playback**:
  - Fixed a 33ms `mpv-state` race condition where switching between audio tracks or mixed tracks while the video was actively playing could get overwritten back to the previous track. Track switching during playback is now immediate and seamless.
- **Fixed Silent Mixed-Track Preview After Shifting Source Tracks**:
  - Upgraded live mixed-track playback from single-demuxer `lavfi-complex` to a dedicated multi-`AuxAudioCore` (`vid=no, vo=null`) engine — one independent audio-only handle per mix source — so moving, trimming, or independently cutting any internal or external source track inside a mixed track plays smoothly in exact sync without ever dropping sound or stalling video.

### 中文
- **每条音轨支持独立调节音量（`-24dB` ~ `+12dB`）**：
  - 在音轨面板中为每条内封/外挂音轨新增独立音量增益滑块与一键归零按钮，实时试听（`af=volume`）、混合音轨试听、`.hdrcut` 项目保存以及无损/进阶导出全部生效（未调音量的 `0dB` 音轨仍 100% 保持 `-c:a copy` 零重编码）。
- **支持播放过程中实时无缝切换音轨试听**：
  - 修复视频正在播放时 33ms 周期状态回传覆盖用户刚切换的 `aid`/`sid` 导致无法实时切换试听的竞态 Bug，现在播放过程中点击任意音轨或混合音轨即可瞬间切换出声。
- **修复移动混合音轨源轨后无法预览声音的 Bug**：
  - 将混合音轨实时预览升级为多路独立纯音频引擎（每条源音轨独立 `vid=no` 音频解码实例），彻底解决源音轨拖动偏移、首尾裁剪或与外挂音轨混音时无声或卡顿的问题，任意移动后均可精准同步试听。

---

## [1.8.1] - 2026-12-01

### English
- **Real Audio Waveforms on Multi-Track Timeline**:
  - Added fast background FFmpeg waveform peak extraction (`-vn -sn -dn`) and Retina Canvas 2D waveform rendering inside every internal, external, and mixed audio track lane — waveforms move, trim, and zoom in lockstep with your timeline edits.
- **Skimming Spacebar Commit-at-Cursor**:
  - Pressing `Space` while hovering the timeline in **Skimming** mode now immediately jumps the playhead to the cursor position and toggles Play/Pause right there instead of snapping back to the old playhead anchor.
- **Fixed Audio Preview Bugs (Uncheck Mute, Shifted Audio Playback & Trimmed Silence)**:
  - **Unchecking Audio Tracks Immediately Mutes Playback**: Disabling/unchecking the active audio track (or all audio tracks) now immediately switches to the next enabled track or silences `libmpv` playback; re-checking restores audio automatically.
  - **Deadlock-Free Shifted Audio Playback (`offset_sec`)**: Introduced a dedicated lightweight audio-only `libmpv` handle (`vid=no, vo=null`) for offset audio tracks so dragging an audio track by any amount (even minutes on 100GB 4K HDR videos) plays smoothly in sync without ever stalling video demuxing.
  - **Exact Silence Outside Trimmed & Independently Cut Regions**: Added real-time 30Hz playback audio gating inside `MpvPlayer` so areas outside `[offset + trim_start, offset + trim_end]` or inside per-track independent cut ranges are completely silent during preview playback.

### 中文
- **时间轴每条音轨展示真实音频波形**：
  - 新增后台极速 FFmpeg 音轨波形提取（跳过视频解码 `-vn -sn -dn`）与高分屏 Canvas 2D 实时波形绘制，每条内封音轨、外挂音轨及混合音轨均展示对应的真实波形，并随时间轴缩放、偏移拖动与首尾裁剪同步变化。
- **优化浏览预览（Skimming）模式下的空格交互**：
  - 开启「浏览预览」并将鼠标悬停在时间轴某位置时，按下空格键会直接将播放头移动至当前鼠标位置并在此处暂停/继续播放，不再跳回原播放头位置。
- **彻底修复 3 项音轨预览播放 Bug**：
  - **修复关闭音轨后播放仍有声音**：取消勾选当前播放的音轨（或关闭全部音轨）后立即自动切换至其他已启用音轨或静音关闭音频输出；重新勾选时自动恢复出声。
  - **修复音轨偏移后无法正常播放**：引入独立纯音频 `libmpv` 播放引擎（`vid=no`）承载偏移音轨播放，彻底消除大码率 4K 视频单解复用器缓冲死锁，无论偏移几秒还是几十分钟，画面与音频均流畅同步播放。
  - **修复音轨首尾裁剪后无音轨区域仍有声音**：在原生播放器事件循环内加入实时音频门控（静音门），预览播放经过音轨开头/结尾已裁剪区域或单轨独立剪掉区间时严格保持静音。

---

## [1.8.0] - 2026-12-01

### English
- **Multi-Track Interactive Audio Timeline (Drag to Shift, Individual Trim & Cut, Default Sync-All)**:
  - Upgraded the bottom timeline into a full multi-track NLE workspace displaying **Video (`V1`)**, every **Internal & External Audio Track (`A1`..`An`)**, and **Mixed Tracks (`M1`..`Mn`)** under a unified playhead and skimmer.
  - **Drag Audio Clips to Shift Timing**: Drag any audio track horizontally on the timeline (with magnetic snapping to `0s`, playhead, and video cut edges) to adjust its timeline offset (`offset_sec`) with live `libmpv` audio-delay preview.
  - **Independent Edge Trimming & Per-Track Cuts**: Drag left/right handles on any audio clip to trim its head/tail independently without losing sync, or apply `[I]`/`[O]` ranges to cut out a section on a single audio track only.
  - **Default Sync-With-Video Cutting**: Default `[I]`/`[O]` cut ranges cut video and all synced audio tracks together; each audio track lane also provides a 1-click **Sync / Solo** toggle and a **Reset** button. Untouched audio tracks continue using strictly zero re-encode `-c:a copy`, while shifted/trimmed/independently cut tracks render sample-accurately in both Lossless and Advanced Export.
- **Real-Time Mixed Audio Audition, Full Mix Editing & Immediate Mixing After Importing External Audio**:
  - Added live `libmpv` `lavfi-complex` auditioning for mixed audio tracks (accessible from Audio Panel cards, Timeline `M1..Mn` lanes, and the Playback Bar dropdown), with real-time audio updates while adjusting dB gain sliders or normalization.
  - Added an **Edit** button on every mixed track to reopen and modify source tracks, per-track dB gains, codec, normalization, and title at any time.
  - Fixed a bug where importing an external audio track did not immediately unlock the **Mix Tracks** workflow — internal and imported external audio tracks can now be mixed together immediately across live preview, Lossless Export, Advanced Export, and `.hdrcut` projects.
- **Resizable Workspace Panels with Persistent Layout**:
  - Added smooth draggable vertical (Video ↔ Right Inspector) and horizontal (Workspace ↔ Bottom Multi-Track Timeline) splitters with double-click reset and automatic `localStorage` persistence so your preferred panel proportions are remembered across launches.

### 中文
- **多轨道交互式时间轴（音轨展示、拖动移位、独立裁剪与默认同步裁剪）**：
  - 底部时间轴全新升级为多轨剪辑视图，在同一时间标尺与播放头下清晰展示 **视频轨（`V1`）**、全部 **内封与外挂音轨（`A1`..`An`）** 及 **混合音轨（`M1`..`Mn`）**。
  - **直接拖动音轨移动时间位置**：在时间轴上左右拖动任意音轨条即可调整时间偏移（自动吸附 `0s`、播放头与视频切点），并在播放器中实时同步试听偏移效果。
  - **单条音轨独立裁剪**：拖动音轨条左右边缘手柄即可单独裁剪该音轨的开头/结尾（保持声画同步不跑偏），也支持对单条音轨单独应用 `[I]/[O]` 区间裁剪或一键重置。
  - **默认全轨道同步裁剪 + 自由切换独立模式**：默认的设入点/设出点（`[I]/[O]`）会同步裁剪视频轨及全部同步状态的音轨，同时每条音轨均可一键切换 **「同步 / 独立」**；未改动的音轨在无损导出时依然保持 100% 零重编码 `-c:a copy`，经过移位或独立裁剪的音轨在无损导出与进阶导出中均精确生效。
- **修复混合音轨实时试听、参数编辑及导入音轨后无法立即混音的问题**：
  - 新增混合音轨 **实时试听**（基于 `libmpv` 原生 `lavfi-complex` 实时混音，支持在音轨面板、时间轴混合轨与底栏下拉框一键试听，编辑时拖动 dB 增益滑块即可边调边听）。
  - 为每条已创建的混合音轨新增 **「编辑」** 按钮，随时修改参与混音的源轨道、各轨 dB 增益、防爆音衰减、编码格式与名称。
  - 修复导入外挂音轨后无法立即混合音轨的缺陷：现在导入外挂音轨后即可立刻与原视频音轨或其他外挂音轨进行混音，实时试听、无损导出、进阶导出与 `.hdrcut` 项目保存均完整支持。
- **可自由拖动调整各分区尺寸比例并自动记忆保存**：
  - 在视频区与右侧检查器之间、主工作区与底部多轨时间轴之间新增平滑拖拽分隔条（支持双击恢复默认比例），原生 HDR 视频渲染区自动随动缩放，并自动通过 `localStorage` 持久化保存用户习惯的布局尺寸。

---

## [1.7.3] - 2026-11-26

### English
- **Clearer Frame-Accurate Cut Label (No More AI "Smart Cut" Confusion)**:
  - Renamed the timeline toggle and export strategy labels from **Smart Cut** (with AI-like sparkles icon) to **Frame-Accurate** (with precision crosshair icon) / **Keyframe Cut · 0-Encode** (with magnet icon) so users immediately understand it controls cut-point precision rather than AI auto-editing.
- **Expanded Video Import Formats Aligned with Export + Format-Aware Track Controls**:
  - Aligned video import support and TopBar format hints across all 8 mainstream export formats (`MP4`, `MKV`, `MOV`, `WebM`, `AVI`, `TS`, `FLV`, `M4V`, plus `M2TS`/`MTS`).
  - Added automatic container-capability detection: when importing formats that do not support subtitle editing (`AVI`, `TS`, `FLV`) or multi-track audio editing (`FLV`), the corresponding **Audio** / **Subtitles** inspector tabs and controls are gracefully grayed out with clear explanatory tooltips and automatic fallback to the **Cut** tab.

### 中文
- **消除「智能剪辑」歧义，改为「帧精确剪辑」**：
  - 将时间轴工具栏按钮、导出明细与进度提示中的「智能剪辑」（及易被误认为 AI 功能的 ✨ 图标）统一更名为 **「帧精确剪辑」**（准星图标）/ **「关键帧剪辑 · 0重编码」**（磁铁图标），清晰表达切点精度与零重编码策略，避免被误解为 AI 自动剪辑。
- **导入视频格式与全部导出格式对齐，不支持音轨/字幕编辑的格式自动置灰**：
  - 导入视频文件选择器与顶部栏提示全面对齐全部 8 种主流封装格式（`MP4 / MKV / MOV / WebM / AVI / TS / FLV / M4V`，同时兼容 `M2TS / MTS`）。
  - 新增容器格式能力识别：导入不支持字幕编辑的格式（如 `AVI`、`TS`、`FLV`）或不支持多音轨编辑的格式（如 `FLV`）时，右侧 **音轨 / 字幕** 标签及对应切换控件自动变为灰色不可用状态，并附带悬停原因提示且自动回退至 **剪辑** 面板。

---

## [1.7.2] - 2026-11-26

### English
- **Unified Single-Entry Export Center (Cleaner TopBar & 2-Step Direct Export)**:
  - Replaced the 4 fragmented export controls in the top toolbar (`Output Folder`, `MKV | MP4`, `Lossless Export`, `Advanced`) with a single clear primary **Export** (`Cmd/Ctrl+E`) button.
  - Clicking **Export** opens a unified 2-tab **Export Video** dialog:
    - **Shared Output Destination Block**: Edit the output filename stem with a live `.ext` suffix badge and switch the output directory directly inside the dialog, complete with real-time file-exists overwrite detection, a one-click **Auto Rename** (`-2`, `-3`, ...) button, and source-file overwrite protection.
    - **Tab 1 — Lossless Direct (Default · Ultra Fast)**: Clean MKV / MP4 format cards and a live lossless export summary (kept segments & duration, Smart Cut vs. Keyframe strategy, video stream copy status, audio/subtitle counts, and estimated file size).
    - **Tab 2 — Advanced Transcode**: All v1.7.0 transcoding features (8 formats, codecs, VideoToolbox HW accel, aspect-locked resolution, down-only FPS, rotation/flip, CRF / target bitrate / 2-pass `≤ MB` target file size compression, HDR→SDR tone mapping, audio & subtitle controls) seamlessly integrated in one window.
  - Clicking **Start Export** begins exporting immediately without popping up a redundant OS save dialog, keeping the entire workflow to 2 clicks.

### 中文
- **全新统一单入口「导出中心」（精简顶部栏 + 两步直出）**：
  - 将顶部工具栏原本分散的 4 个导出相关控件（`选择导出目录`、`MKV | MP4`、`无损导出`、`进阶导出`）精简合并为唯一清晰的翠绿色 **「导出」** 主按钮（支持 `Cmd/Ctrl+E` 快捷键），彻底消除入口混乱。
  - 点击 **「导出」** 打开统一的 **双标签导出弹窗**：
    - **顶部共享输出位置区**：内置可编辑文件名（后缀自动联动当前格式）与导出目录选择器，并实时检测同名文件冲突，提供一键 **「自动加序号」**（`-2`、`-3`…）以及禁止覆盖源视频的安全拦截。
    - **标签一：无损直出（默认 · 极速）**：MKV / MP4 大卡片切换 + 无损直出明细预览（保留片段数与时长、智能剪辑/关键帧策略、视频零重编码直出、音轨/字幕数及预估体积）。
    - **标签二：进阶转码导出**：完整集成 8 种封装格式、编码器与硬件加速、锁定源比例分辨率、降帧控制、旋转翻转、CRF/码率/双遍按目标体积压缩（≤ MB）、HDR 转 SDR 色调映射与音字幕编码配置。
  - 点击底部确认按钮后**直接开始导出**，不再弹出多余的系统文件保存框，保持与原来一致的「2 次点击即导出」高效体验。

---

## [1.7.1] - 2026-11-25

### English
- **Welcome Screen Project Open Button**:
  - Updated the empty viewport prompt to cover both videos and projects ("Drop or Import Video / Project") and added a dedicated **Open Project** button right next to **Select Video File**.
- **Glowing Blue Drag-and-Drop Halo Around Video Viewport**:
  - Dragging a video or `.hdrcut` project file over the window now highlights the entire video preview frame with a vivid glowing cyan-blue perimeter aura (cleanly visible both on the empty screen and around live hardware-accelerated `libmpv` video playback).
- **Prevent Playback Bar Wrapping on Wide Timecodes**:
  - Locked every playback transport button (`KF`, `Mark In`, `Mark Out`, `Add Range`, timecode, HDR toggle, speed, volume) to strict single-line `whitespace-nowrap shrink-0` layout while allowing long track names to truncate smoothly, eliminating vertical wrapping when In/Out timestamps are displayed.

### 中文
- **欢迎页支持视频与项目并新增「打开项目」按钮**：
  - 将空白预览区提示文案更新为「拖入或导入视频 / 项目文件」，并在「选择视频文件」旁新增快捷 **「打开项目」** 按钮。
- **拖拽视频/项目悬停高亮蓝色光晕**：
  - 将视频或 `.hdrcut` 项目文件拖入窗口时，视频预览框四周立即亮起醒目的青蓝色呼吸光晕边框（空页面与已加载原生 `libmpv` 视频播放时均清晰可见）。
- **修复时间码较宽时播放控制栏按钮异常换行**：
  - 为 `I帧`、`设入点 [I]`、`设出点 [O]`、时间码等全部播放控制按键加上 `whitespace-nowrap shrink-0` 单行锁定，同时允许过长字幕/音轨名在下拉框内平滑截断，彻底消除多行错位。

---

## [1.7.0] - 2026-11-25

### English
- **Advanced Video Export Mode (Default Lossless Export Preserved 100% Unchanged)**:
  - Kept the default **Lossless Export (MKV / MP4)** button completely untouched while adding a dedicated **Advanced** export modal right alongside it for full custom video transcoding.
  - **8 Mainstream Output Formats & Smart Codec Selection**: Supports `MP4`, `MKV`, `MOV`, `WebM`, `AVI`, `TS`, `FLV`, and `M4V`, with automatic container-compatible video codecs (`H.264`, `H.265/HEVC`, `AV1/SVT-AV1`, `VP9`, `Apple ProRes 422 HQ`, `MPEG-4`), encoding speed presets, and optional macOS Apple Silicon VideoToolbox GPU acceleration.
  - **Aspect-Ratio-Locked Resolution Scaling**: One-click standard presets (`2160p` down to `360p`) and linked custom Width/Height inputs that strictly lock the source video's aspect ratio (automatically rounding to even dimensions and using Lanczos scaling).
  - **Down-Only Frame Rate Control**: Choose from presets or custom FPS strictly capped at or below the source frame rate.
  - **HDR to SDR Tone Mapping (BT.2020 PQ/HLG → BT.709 SDR)**: Built-in tone mapping supporting `Hable` (Filmic), `Mobius`, `Reinhard`, and `BT.2390` curves — powered by `zscale` when present and an automatic pure-Rust 33×33×33 tetrahedral `.cube` 3D LUT generator on macOS so HDR-to-SDR conversion works out of the box everywhere without washed-out colors.
  - **3 Rate Control Modes Including Exact Target File Size Compression (`≤ MB`)**: Supports Constant Quality (`CRF`), Custom Target Bitrate (`Mbps`), and **Compress to Target File Size (`≤ X MB`)** using automatic audio budget allocation, a 4.5% container safety margin, and true 2-Pass ABR encoding so the exported file strictly stays under your chosen MB limit.
  - **Essential Pro Export Controls**: Color depth (`Auto` / `8-bit` / `10-bit`), Rotation & Flip (`90° CW/CCW`, `180°`, Horizontal/Vertical flip), Audio encoding (`Lossless Copy`, `AAC 320/192/128k`, `Opus 160k`, `MP3 192k`, `FLAC`, or `Mute`), Subtitle handling (preserving all edits, names, languages, and time offsets), and MP4/MOV web `faststart`.

### 中文
- **新增「进阶导出」视频转码与编辑功能（默认无损导出逻辑 100% 保持不变）**：
  - 顶部栏原有「无损导出 MKV / MP4」主按钮与直出逻辑完全不变，并在其旁新增「进阶导出」设置面板，满足自定义转码与压缩需求。
  - **8 种主流封装格式与智能编码匹配**：支持 `MP4`、`MKV`、`MOV`、`WebM`、`AVI`、`TS`、`FLV`、`M4V`，覆盖 `H.264`、`H.265 (HEVC)`、`AV1 (SVT-AV1)`、`VP9`、`Apple ProRes 422 HQ`、`MPEG-4` 编码器、多档编码速度预设，以及 macOS Apple Silicon VideoToolbox 硬件加速开关。
  - **锁定源长宽比的分辨率调整**：提供常见清晰度快捷档位（`2160p` ~ `360p`）及宽/高联动输入，强制锁定源视频原始长宽比（自动取偶数像素 + Lanczos 高质量缩放），绝不变形拉伸。
  - **帧率控制（仅支持降低或保持不变）**：自动过滤高于源视频帧率的档位，自定义输入框严格限制上限为源帧率。
  - **HDR 转 SDR 色调映射（BT.2020 PQ/HLG → BT.709 SDR）**：支持 `Hable`（电影感）、`Mobius`、`Reinhard`、`BT.2390` 四种曲线；内置纯 Rust 33×33×33 四面体插值 3D LUT 生成器并在支持环境下自动优先调用 `zscale`，macOS / Windows 开箱即用，色彩自然不泛灰。
  - **码率控制与「按目标文件大小压缩（≤ MB）」**：支持恒定画质（CRF）、指定视频码率（Mbps）和**按目标体积压缩（≤ 设定 MB）**；体积压缩模式自动分配音视频码率、预留 4.5% 封装冗余并执行双遍编码（2-Pass），精准保证输出文件不超过设定大小。
  - **必备专业导出配置**：支持色深选择（自动 / 8-bit / 10-bit）、画面旋转与镜像翻转（顺/逆时针 90°、180°、水平/垂直翻转）、音频编码（无损直出 / AAC / Opus / MP3 / FLAC / 静音移除）、字幕保留/关闭（完整兼容自定义名称、语言与时间偏移）以及 MP4/MOV 网页快速起播（`faststart`）。

---

## [1.6.7] - 2026-11-25

### English
- **Subtitle Batch Offset UI Polish**:
  - The numeric input in the **Batch Offset** bar now stays live-synced with the checked subtitles' shared offset whenever using `-0.5` / `-0.1` / `+0.1` / `+0.5`, Reset All, or Undo/Redo.
  - Fixed a 5px vertical height jump in the Batch Offset box when the **Reset All** button appears or disappears by locking the header row height.
- **Prevent Spacebar Hold Auto-Repeat Loop**:
  - Holding down the `Space` key now toggles Play/Pause once on initial key press and ignores repeat events until released (same for `I` / `O` / `S`).
- **High-Contrast Blue Volume Slider**:
  - Upgraded the playback volume slider with a clear blue progress fill to the left of the thumb, higher-contrast track background on the right, and a crisp glowing thumb indicator.

### 中文
- **字幕批量偏移细节优化**：
  - 使用 `-0.5` / `-0.1` / `+0.1` / `+0.5`、全部归零或撤销/重做修改批量偏移量时，右侧数值输入框现已实时同步展示当前统一偏移值。
  - 固定「批量偏移」标题行高度，修复「全部归零」按钮出现/隐藏时外框高度轻微跳动的问题。
- **修复长按空格键无限循环切换播放/暂停**：
  - 空格键（以及 `I` / `O` / `S` 单次触发键）按下后仅触发一次，松开前忽略系统连发事件，不再循环抖动。
- **音量滑块高对比度蓝色进度条**：
  - 优化音量条视觉样式，滑块左侧显示醒目蓝色填充条、右侧提高轨道对比度，不再与暗色背景融为一体。

---

## [1.6.6] - 2026-11-25

### English
- **Fix MP4 Subtitle & Audio Track Names Disappearing on Re-Import**:
  - Updated `ffprobe` metadata parsing (`extract_track_title`) to read MP4/MOV `name` (`udta/name`) and custom `handler_name` tags in addition to MKV `title` tags (while filtering out generic muxer placeholders such as `SoundHandler` / `SubtitleHandler`), so exported MP4 files retain all subtitle and audio track names identically when reopened.

### 中文
- **修复导出 MP4 后重新打开时字幕与音轨名称丢失的问题**：
  - 完善 `ffprobe` 元数据解析逻辑（`extract_track_title`）：在兼容 MKV 的 `title` 标签基础上，补充读取 MP4/MOV 容器写入的 `name`（`udta/name`）及自定义 `handler_name` 标签（自动过滤 `SoundHandler`、`SubtitleHandler` 等系统占位名），重新打开已导出的 MP4 时将完整还原全部字幕与音轨名称。

---

## [1.6.5] - 2026-11-25

### English
- **Real-Time Export ETA & Write Speed Display**:
  - Added live estimated remaining time (`ETA`), real-time disk write throughput (`MB/s` / `GB/s`), FFmpeg speed multiplier, and written size during video export, plus total elapsed time and average throughput upon completion.
- **Full Multi-Line Layout for Export Completion Toast**:
  - Redesigned the top-left floating toast card into a spacious multi-line horizontal split layout (`status` + `duration · file size · elapsed · write speed` + `output filename` on the left, action buttons on the right), eliminating truncated `13.15 GB…` text while staying cleanly above the native `libmpv` video viewport.

### 中文
- **导出实时显示预估剩余时间（ETA）与写入速度**：
  - 导出进行中实时计算并展示预估剩余时间（`剩余 XXs`）、实时磁盘写入速度（`MB/s` / `GB/s`）、封装倍速与已写入大小，导出完成时同步显示总耗时与平均吞吐速度。
- **导出完成提醒卡片升级为完整多行展示**：
  - 优化左上角圆角矩形提醒卡片排版，左侧支持多行完整展示标题、时长/文件大小/耗时/写入速度以及输出文件名，右侧放置「打开所在文件夹 / 关闭」按钮，彻底解决 `13.15 GB…` 信息被截断的问题，同时保持严格位于原生视频层上方不被遮挡。

---

## [1.6.4] - 2026-11-25

### English
- **Unified Dark Styling for Speed, Subtitle, Audio & Mix Dropdowns**:
  - Removed default macOS grey native `<select>` styling across the playback bar (speed, subtitle, audio track selectors) and audio mixer codec selector using `appearance-none` + custom Lucide chevron icons so every dropdown matches the dark studio UI seamlessly.
- **Fix Project Menu Dropdown Occluded by Video Viewport**:
  - Switched the top-bar **Project** button dropdown to a native OS popup menu (`window.popup_menu_at`) anchored directly beneath the button, ensuring it always renders cleanly above the native hardware-accelerated `libmpv` video view with zero clipping or flicker on both macOS and Windows.

### 中文
- **统一倍速、字幕、音轨与混音编码选择框风格**：
  - 为播放栏的倍速、字幕切换、音轨切换及混音编码 `<select>` 全面启用 `appearance-none` 自定义暗色扁平样式与统一下拉箭头图标，彻底消除 macOS 系统默认的灰底双箭头违和外观，与整体暗色工作台按钮风格保持一致。
- **修复导入视频后「项目」下拉菜单被视频画面遮挡的 Bug**：
  - 将顶部栏「项目」按钮的下拉菜单改为原生系统弹出菜单（`window.popup_menu_at`），精准锚定在按钮正下方，彻底解决被原生 `libmpv` 视频渲染层遮挡的问题，且无任何画面闪烁。

---

## [1.6.3] - 2026-11-25

### English
- **Distinct Paused vs Playing Button Color**:
  - The Play/Pause transport button now displays in red when playback is paused and switches to cyan-blue while actively playing, making current playback state immediately distinguishable at a glance.

### 中文
- **播放/暂停按键状态色区分**：
  - 播放控制栏的播放/暂停按键在暂停状态下改为醒目红色，播放中保持原有蓝色，一眼即可区分当前播放状态。

---

## [1.6.2] - 2026-11-25

### English
- **Top-Left Floating Toast Notifications**:
  - Moved the floating rounded-rectangle notification cards (export, extraction, project save/load, errors, and background auto-update) to the **top-left corner** with a crisp, compact emerald-green design kept cleanly inside the top chrome bar so it is immediately noticeable and never occluded by the native `libmpv` video surface.
- **One-Click Batch Subtitle Time Offset (Embedded & External)**:
  - Added a **Batch Offset** control bar to the Subtitle panel header allowing one-click relative nudges (`-0.5s` / `-0.1s` / `+0.1s` / `+0.5s`), setting all checked subtitles to a specific offset value in one click, and **Reset All** to `0s` — with instant live preview sync and full Global Undo/Redo support.
  - Added a quick **Apply to All Checked** icon button on individual subtitle rows so you can fine-tune one subtitle against the video and copy that exact offset to all checked subtitles in one click.
  - Extended lossless `-itsoffset` subtitle offset export support to embedded (internal) subtitles in addition to external subtitle files.

### 中文
- **浮窗提醒移至左上角更醒目**：
  - 将导出、提取、项目保存/加载、错误提示与后台自动更新的圆角矩形弹窗提醒移至窗口**左上角**，保持翠绿视觉配色与紧凑双行高度（严格位于顶部栏区域内，既一眼可见又永不被原生 `libmpv` 视频画面遮挡）。
- **字幕时间偏移支持一键批量操作（内封与外挂均支持）**：
  - 字幕管理顶部新增「批量偏移」工具栏，支持对全部已勾选字幕一键相对微调（`-0.5` / `-0.1` / `+0.1` / `+0.5` 秒）、一键统一设为指定偏移秒数、以及「全部归零」，并实时联动当前预览画面且支持全局撤销/重做。
  - 单条字幕偏移栏新增「应用到全部已选字幕」快捷图标，调好一条字幕后再点一下即可同步给所有已选字幕；同时为内封字幕也补齐了无损 `-itsoffset` 偏移导出支持。

---

## [1.6.1] - 2026-11-25

### English
- **Top-Right Floating Toast Notifications**:
  - Replaced all bottom full-width status/progress bars (video export, audio/subtitle extraction, project save/load, errors, and background auto-update progress) with sleek floating rounded-rectangle notification cards anchored in the top-right corner, preserving the emerald-green theme for completion states without shifting the timeline layout or overlapping the video viewport.
  - Automatically hides empty `00:00:00 / 00:00:00 · 0 B` metrics on non-media notifications such as project save/load.

### 中文
- **所有底部行提示全面升级为右上角圆角矩形浮窗提醒**：
  - 将原先底部通栏提示条（视频导出、音轨/字幕提取、项目保存/加载、错误提示以及后台自动更新进度条）统一改为右上角悬浮圆角矩形弹窗卡片，保留原有翠绿完成配色，且弹出时不再挤压底部时间轴或遮挡视频画面。
  - 项目保存/加载等非媒体转码类提示自动隐藏无效的 `00:00:00 / 00:00:00 · 0 B` 占位信息，界面更清爽。

---

## [1.6.0] - 2026-11-25

### English
- **Global Undo / Redo Across the Entire Workspace**:
  - Added multi-step (up to 80 steps) global undo & redo covering cut ranges, In/Out markers, cut mode, Smart Cut toggle, audio track edits/reordering/deletion/import/mixing, subtitle edits/delay offsets/deletion/import, tab creation/closing, video loading/closing, output directory, and project loads.
  - Rapid consecutive edits on the same control (such as typing a track title, dragging a timeline cut handle, or nudging subtitle delay) intelligently coalesce into a single clean undo step, while keeping your current playback frame anchored on the same video.
  - Supports native keyboard shortcuts (`⌘Z` / `⌘⇧Z` on macOS, `Ctrl+Z` / `Ctrl+Shift+Z` / `Ctrl+Y` on Windows) as well as Undo/Redo toolbar buttons in the top bar.
- **Project Save, Export & Import (`.hdrcut`) with Missing Source File Relinking**:
  - Save, Export (Save As), and Open/Import `.hdrcut` project files via the new **Project** menu in the top bar, native File menu shortcuts (`⌘S` / `⌘⇧S` / `⌘⇧O`), or by dragging & dropping a `.hdrcut` file directly onto the window.
  - Preserves all open tabs and every source asset reference (source videos, external audio tracks, external subtitle files), along with cut ranges, track edits/ordering/default flags, subtitle delay offsets, audio mixes, playback positions, and export settings.
  - **Missing Media Detection & Smart Relinking**: When reopening a project whose source videos, external audio tracks, or external subtitle files have been moved, renamed, or deleted, HDRCut pops up a dedicated **Missing Media Relink** modal prompting you to locate new paths for each missing file (locating any one file automatically scans the same folder to auto-relink other missing files) or skip individual items to continue loading.

### 中文
- **全局撤销 / 重做（Global Undo / Redo）**：
  - 支持全局多步（最多 80 步）撤销与重做，完整覆盖剪辑区间增删改、入点/出点标记、剪掉/保留模式与智能剪辑切换、音轨编辑/排序/删除/导入/混音、字幕编辑/时间偏移/删除/导入、标签页新建与关闭、视频加载与关闭、输出目录及项目加载等全部编辑操作。
  - 同一控件的连续高频修改（如输入轨道名称、拖动时间轴裁切手柄、连续微调字幕偏移）会自动智能合并为单步撤销记录，且同视频下撤销/重做不会打断当前预览帧位置。
  - 支持全局原生快捷键（macOS：`⌘Z` 撤销 / `⌘⇧Z` 重做；Windows：`Ctrl+Z` 撤销 / `Ctrl+Shift+Z` 或 `Ctrl+Y` 重做）及顶部栏撤销/重做快捷按钮。
- **项目管理（`.hdrcut` 保存 / 导出 / 导入）与缺失源文件重定位**：
  - 顶部栏新增「项目」下拉菜单，支持保存项目（`⌘S`）、导出/另存为项目（`⌘⇧S`）、打开/导入项目（`⌘⇧O`），亦支持直接将 `.hdrcut` 项目文件拖入窗口打开。
  - 完整保存当前所有打开的标签页及全部源文件引用（源视频、外挂音轨、外挂字幕）与剪辑区间、轨道属性/排序/默认标记、字幕偏移、混音配置、播放进度及导出格式设置。
  - **缺失源文件自动检测与弹窗重定位**：重新打开项目时若检测到任何源视频、外挂音轨或外挂字幕已移动、重命名或删除，将自动弹出「源文件重新定位」提醒弹窗，引导逐一选择新路径（定位同一文件夹内的任一文件会自动扫描该目录并批量匹配其余缺失源文件），也支持跳过个别缺失项继续加载项目。

---

## [1.5.2] - 2026-11-25

### English
- **Fix External Subtitle & Audio Preview Track Mismatch**:
  - Disabled `libmpv` automatic folder scanning (`sub-auto=no`, `audio-file-auto=no`) so stray subtitle/audio files in the video directory never shift track IDs behind the scenes.
  - Switched external `sub-add` / `audio-add` to synchronous `libmpv` commands that return the exact assigned track ID (`sid` / `aid`), sync track removal via `sub-remove` / `audio-remove` when deleting tracks, and re-bind exact IDs after `file-loaded` on tab switch.

### 中文
- **修复导入外部字幕/音轨后预览语言错位问题**：
  - 禁用 `libmpv` 默认自动扫描同目录字幕/音频文件（`sub-auto=no`、`audio-file-auto=no`），彻底避免同目录残留字幕文件偷偷占位导致轨道序号偏移。
  - 将外挂字幕/音轨挂载改为同步顺序执行并直接读取 `libmpv` 实际分配的轨道 ID（`sid` / `aid`），删除外挂轨时同步调用 `sub-remove` / `audio-remove` 清理，切换标签页时等待文件加载完成后重新精确绑定轨道 ID。

---

## [1.5.1] - 2026-11-25

### English
- **Single & Batch Delete for Audio and Subtitle Tracks**:
  - Added a dedicated delete icon button directly alongside the export and default-star buttons on every audio track and subtitle track (both embedded and external).
  - Added a header select-all / deselect-all checkbox and a **Delete (N)** batch-delete button to both Audio and Subtitle panels for instant bulk removal.

### 中文
- **音轨与字幕支持单个/批量删除**：
  - 所有内封与外挂音轨/字幕卡片的导出与设默认图标旁均新增单个删除图标，一键移除不需要的轨道。
  - 音轨管理与字幕管理顶部栏新增全选/取消全选复选框与「批量删除 (N)」按钮，支持按勾选快速批量删除。

---

## [1.5.0] - 2026-11-25

### English
- **In-App Automatic Updates (macOS & Windows)**:
  - Automatically checks GitHub Releases (`xzajyjs/HDRCut`) in the background on startup (configurable toggle in the Software Update modal, persisted locally) and supports manual **Check Now** anytime from the top bar.
  - Detects the latest GitHub release version via SemVer comparison, displays full release notes, and performs hands-free self-updating with live download progress, automatic macOS system proxy detection (`scutil --proxy`), atomic bundle/portable replacement, quarantine cleanup, and automatic app relaunch.
  - Safely skips automatic installation while an export task is in progress and allows cancelling downloads anytime.

### 中文
- **应用内全自动更新（macOS & Windows）**：
  - 支持在「软件更新」面板中开关**启动时后台自动检查并全自动更新**（本地持久化），并可随时从顶部栏一键手动触发检查更新。
  - 自动连接 GitHub Releases 识别最新版本号并展示完整更新日志；下载带实时进度条（macOS 自动读取系统代理 `scutil --proxy`），支持 macOS `.dmg` 原子替换 `.app` 自动清隔离属性重启、以及 Windows 便携版 `.zip` 自动覆盖并重启。
  - 导出任务运行期间自动避让不中断作业，下载过程中随时可取消。

---

## [1.4.2] - 2026-11-25

### English
- **Preserve Subtitle Title & Language on Export and Re-Import**:
  - Single and batch subtitle exports now encode track order, title, and ISO language code cleanly in the filename (e.g. `<video> - 11_Portuguese (Brazil) [por].srt`, `<video> - 13_Chinese (Simplified) [chi].srt`).
  - Re-importing exported subtitles (single or batch) automatically restores the exact original track title, language code, and natural track ordering, and also detects standard `[lang]` / `.lang` tags on third-party subtitle files.

### 中文
- **字幕导出与导入保留完整名称与语言代码**：
  - 单条导出与批量导出字幕时，文件名统一保留序号、字幕名称与 ISO 语言代码（例如 `<视频名> - 11_Portuguese (Brazil) [por].srt`、`<视频名> - 13_Chinese (Simplified) [chi].srt`）。
  - 重新导入（单选或多选批量导入）时自动精确还原原字幕名称、语言代码与原始轨道顺序，同时兼容常见第三方外挂字幕的 `[lang]` / `.lang` 语言后缀识别。

---

## [1.4.1] - 2026-11-25

### English
- **Disable Auto-Play on Video Import**: Imported videos now open paused on the first frame by default instead of starting playback automatically.

### 中文
- **导入视频默认不自动播放**：导入视频后默认停留在首帧暂停状态，不再自动开始播放。

---

## [1.4.0] - 2026-11-25

### English
- **Bilingual UI (English & 简体中文) with First-Launch Language Picker**:
  - Added a first-launch onboarding modal prompting users to choose between **English** and **简体中文**, persisted locally across sessions.
  - Added a 1-click `EN / 中文` language switcher button in the top bar that updates all panels, dialogs, tooltips, and the native window title instantly.
- **CI & Release Workflow Improvements**:
  - Separated branch CI (`.github/workflows/ci.yml`) with `paths-ignore` so documentation, README, and changelog edits skip redundant builds.
  - Configured tag-driven release builds (`.github/workflows/build-release.yml`) to automatically publish bilingual English + Chinese release notes from `CHANGELOG.md`.

### 中文
- **应用多语言支持（English / 简体中文）与首次启动语言选择**：
  - 首次打开 HDRCut 时自动弹出语言选择界面，支持选择 **English** 或 **简体中文** 并本地持久化保存。
  - 顶部栏新增一键语言切换按钮（`EN / 中文`），实时切换全部界面面板、弹窗提示与原生窗口标题。
- **CI 与自动发版流程优化**：
  - 拆分分支校验工作流（`.github/workflows/ci.yml`）并配置 `paths-ignore`，仅修改 README / 文档 / Changelog 时自动跳过构建。
  - 优化标签发版工作流（`.github/workflows/build-release.yml`），自动提取 `CHANGELOG.md` 中英文双语日志写入 GitHub Release。

---

## [1.3.1] - 2026-11-25

### English
- **Final Cut Pro–Style Timeline Hover Skimming**:
  - Added a **Skimming** toggle button in the timeline toolbar (shortcut `S`).
  - When enabled, hovering across the timeline displays an orange skimmer line and previews frames live (fast keyframe seek during rapid sweeps, automatically refining to the exact frame after a brief pause) while keeping the cyan playhead anchored; leaving the timeline restores the original playhead frame and playback state, and clicking commits the skimmer position.
  - Pressing `I` / `O` while actively skimming marks In/Out at the currently visible skimmed frame.

### 中文
- **时间轴悬停实时预览（Final Cut Pro 风格浏览预览 / Skimming）**：
  - 时间轴工具栏新增「浏览预览」开关（支持快捷键 `S` 切换）。
  - 开启后，鼠标在时间轴上移动时以橙色浏览线实时预览对应画面（快速移动时极速关键帧跳转，悬停短暂停顿时自动细化至精确帧），同时保持青色主播放头位置不动；鼠标移出时间轴自动恢复原播放头画面与播放状态，点击即可定位到当前浏览位置。
  - 浏览预览期间按 `I` / `O` 可直接以当前屏幕预览的帧设置入点/出点。

---

## [1.3.0] - 2026-11-25

### English
- **Tab Switching Keyboard Shortcuts**:
  - Added `⌘1`–`⌘9` (Windows: `Ctrl+1`–`Ctrl+9`) to jump directly to tabs 1–9 (or the last tab on `9`).
  - Added `⌘⇧[` / `⌘⇧]` and `Ctrl+Tab` / `Ctrl+Shift+Tab` to cycle between adjacent tabs.
  - Added a native **Tabs** menu and guarded tab switching/closing while export or extraction tasks are running.

### 中文
- **标签页快捷键切换**：
  - 支持 `⌘1` ～ `⌘9`（Windows：`Ctrl+1` ～ `Ctrl+9`）快速切换到对应序号的标签页（`⌘9` 可直达第 9 个或最后一个标签页）。
  - 支持 `⌘⇧[` / `⌘⇧]` 与 `Ctrl+Tab` / `Ctrl+Shift+Tab` 在相邻标签页之间循环切换。
  - 在原生菜单栏新增「标签页」子菜单，导出/提取任务运行期间自动屏蔽切换与关闭操作，防止中断导出。

---

## [1.2.0] - 2026-11-25

### English
- **Multi-Tab Workspace**: Open multiple independent video tabs simultaneously, each isolating its own video, cut ranges, audio/mix tracks, subtitles & offsets, output directory/format, playback position, speed, and volume (`⌘T` new tab, `⌘W` or `×` close tab).
- **External Subtitle Time Offset**: Adjust advance/delay offset in seconds (`-0.5s` / `-0.1s` / manual input / `+0.1s` / `+0.5s` / reset) for imported external subtitles, synced live in `libmpv` preview and applied on FFmpeg export via `-itsoffset`.
- **Timeline Edge Margins**: Added clean horizontal padding and inner canvas margins so start/end ticks, keyframes, and playhead never clip against window edges.

### 中文
- **多标签页工作区**：支持同时打开多个独立视频标签页，各自隔离保存视频、剪辑区间、音轨/混音、字幕及偏移、导出目录/格式、播放进度与倍速/音量；支持 `⌘T` 新建标签页、`⌘W` 或点击 `×` 关闭标签页。
- **外挂字幕时间偏移**：导入的外部字幕支持按秒调整提前/延迟偏移（`-0.5s` / `-0.1s` / 手动输入 / `+0.1s` / `+0.5s` / 归零），`libmpv` 预览与 FFmpeg 导出（`-itsoffset`）实时同步。
- **时间轴边距优化**：为时间轴左右两端增加外层留白与画布内边距，避免首尾刻度、关键帧与播放头贴合窗口边缘。

---

## [1.1.0] - 2026-11-25

### English
- **Media Details Inspector**: PotPlayer-style detailed properties modal displaying container, overall/video bitrate, FPS, bit depth, HDR/color space metadata, and all video/audio/subtitle streams, plus bitrate & HDR/SDR status badges in the top bar.
- **Subtitle Workstation**: Read and live-preview all embedded subtitles, single/batch subtitle export, and external subtitle import.
- **Audio Track Import & Export**: Single/batch lossless audio track extraction and external audio track import.

### 中文
- **媒体详细信息面板**：参考 PotPlayer 文件属性风格，展示封装、码率、帧率、位深、色域/HDR 元数据、全部视频/音频/字幕轨详情；顶栏新增码率与 HDR/SDR 状态徽章。
- **字幕读取、预览与导入导出**：支持读取视频内封全部字幕并手动切换预览，支持单条/批量导出字幕以及导入外挂字幕。
- **音轨导入导出**：支持单条/批量无损导出音轨与导入单条外挂音轨。

---

## [1.0.0] - 2026-11-25

### English
- **Embedded True HDR Hardware Preview**: Built on Tauri v2 + native embedded `libmpv` (macOS 64-bit float `CAOpenGLLayer` EDR + Windows `HWND` / D3D11) for ultra-smooth playback of 100GB+ MKV/MP4/MOV HDR videos.
- **Smart Cut & Keyframe-Only Lossless Export**: Frame-accurate cuts re-encoding only tiny boundary GOPs while 99%+ remains `-c:v copy` in a single pass; supports Remove/Keep modes, batch range parsing, MKV/MP4 output, and default `<source>-edit.<ext>` naming.
- **Segmented Timecode Jump**: Click the current timecode to enter `HH:MM:SS:FF` segment by segment and press Enter to seek.
- **Audio Analysis & Lossless Mixing**: UTF-8 track naming, live auditioning, and multi-track lossless FLAC/PCM/ALAC/AAC mixing.
- **Self-Contained Cross-Platform Packaging**: Automated macOS Apple Silicon (`.app`/`.dmg`) and Windows x64 (`.exe`/`.zip`) build pipelines.

### 中文
- **嵌入式真 HDR 硬解预览**：基于 Tauri v2 + 原生内嵌 `libmpv`（macOS `CAOpenGLLayer` 64-bit float EDR + Windows `HWND`/D3D11），流畅预览 100GB+ MKV/MP4/MOV HDR 视频。
- **智能帧精确剪辑（Smart Cut）与关键帧零重编码**：仅对非关键帧切点边界极短 GOP 重编码，其余 99%+ 画面保持 `-c:v copy` 单遍直出；支持删除/保留模式与批量时间段解析，支持导出为 MKV 或 MP4，保存对话框默认填充 `<源文件名>-edit.<格式>`。
- **精确时间码跳转**：点击当前播放时间可按 `时:分:秒:帧` 分段输入跳转。
- **音轨分析与无损混音**：支持 UTF-8 中文命名、实时试听、多轨无损 FLAC/PCM/ALAC/AAC 混合。
- **跨平台独立打包**：提供 macOS Apple Silicon (`.app`/`.dmg`) 与 Windows x64 (`.exe`/`.zip`) 独立构建脚本与流水线。
