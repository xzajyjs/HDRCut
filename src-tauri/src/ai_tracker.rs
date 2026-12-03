use base64::Engine;
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use tauri::{AppHandle, Emitter};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tract_onnx::prelude::*;
use tract_onnx::tract_core::runtime::Runnable as TractDynRunnable;

use crate::bins::find_binary;
use crate::mosaic::{
    coco_label, CapturedFrame, DetectedObject, MosaicKeyframe, NormalizedBox, TrackProgressEvent,
    TrackRequest, TrackResult,
};

pub(crate) type TractRunnable = Arc<dyn TractDynRunnable>;

static CACHED_DETECTOR: OnceLock<Mutex<Option<(PathBuf, TractRunnable)>>> = OnceLock::new();
static CACHED_TRACKER: OnceLock<Mutex<Option<(PathBuf, TractRunnable)>>> = OnceLock::new();
static ACTIVE_AI_BACKEND: OnceLock<Mutex<String>> = OnceLock::new();

pub fn active_ai_backend() -> String {
    ACTIVE_AI_BACKEND
        .get_or_init(|| {
            Mutex::new(if cfg!(target_os = "macos") {
                "Apple Metal GPU".to_string()
            } else {
                "CPU SIMD".to_string()
            })
        })
        .lock()
        .clone()
}

fn set_active_ai_backend(name: &str) {
    *ACTIVE_AI_BACKEND
        .get_or_init(|| Mutex::new(name.to_string()))
        .lock() = name.to_string();
}

/// Prepare an optimized `TypedModel` on Apple Metal GPU when available on macOS,
/// falling back gracefully to CPU NEON/AVX SIMD if Metal preparation fails.
pub(crate) fn prepare_runnable(model: TypedModel, prefer_metal: bool) -> Result<(TractRunnable, &'static str), String> {
    #[cfg(target_os = "macos")]
    if prefer_metal {
        // Touch `tract_metal` directly so the linker keeps its `register_runtime!` inventory entry.
        let _keep_metal = tract_metal::MetalTransform::default();
        if let Ok(Some(rt)) = tract_onnx::tract_core::runtime::runtime_for_name("metal") {
            match rt.prepare(model.clone()) {
                Ok(boxed) => {
                    let runnable: TractRunnable = Arc::from(boxed);
                    set_active_ai_backend("Apple Metal GPU");
                    return Ok((runnable, "metal"));
                }
                Err(err) => {
                    eprintln!("[HDRCut AI] Metal prepare failed, falling back to CPU: {err}");
                }
            }
        }
    }
    let _ = prefer_metal;

    let plan = model
        .into_optimized()
        .map_err(|e| format!("优化 AI 模型失败: {e}"))?
        .into_runnable()
        .map_err(|e| format!("编译 AI 推理计划失败: {e}"))?;
    let runnable: TractRunnable = Arc::new(plan);
    Ok((runnable, "cpu"))
}

fn detector_cache() -> &'static Mutex<Option<(PathBuf, TractRunnable)>> {
    CACHED_DETECTOR.get_or_init(|| Mutex::new(None))
}

fn tracker_cache() -> &'static Mutex<Option<(PathBuf, TractRunnable)>> {
    CACHED_TRACKER.get_or_init(|| Mutex::new(None))
}

pub fn clear_cached_models() {
    *detector_cache().lock() = None;
    *tracker_cache().lock() = None;
}

pub fn load_detector(path: &Path) -> Result<TractRunnable, String> {
    {
        let guard = detector_cache().lock();
        if let Some((ref cached_path, ref plan)) = *guard {
            if cached_path == path {
                return Ok(plan.clone());
            }
        }
    }

    let typed = tract_onnx::onnx()
        .model_for_path(path)
        .map_err(|e| format!("无法解析 YOLO 模型 {}: {e}", path.display()))?
        .with_input_fact(
            0,
            InferenceFact::dt_shape(f32::datum_type(), tvec!(1, 3, 640, 640)),
        )
        .map_err(|e| format!("YOLO 模型输入维度不匹配: {e}"))?
        .into_typed()
        .map_err(|e| format!("推导 YOLO 模型维度失败: {e}"))?
        .into_decluttered()
        .map_err(|e| format!("精简 YOLO 模型计算图失败: {e}"))?;

    let (model, _backend) = prepare_runnable(typed, true)?;

    *detector_cache().lock() = Some((path.to_path_buf(), model.clone()));
    Ok(model)
}

/// Append Apple Silicon VideoToolbox hardware decoding flags before `-i` on macOS.
/// Because we do not force a hardware-only output format, FFmpeg automatically falls back
/// to software decoding for codecs unsupported by VideoToolbox (e.g. VP9, AV1 on M1/M2).
#[inline]
pub(crate) fn push_hwaccel_decode_args(args: &mut Vec<String>) {
    #[cfg(target_os = "macos")]
    {
        args.push("-hwaccel".into());
        args.push("videotoolbox".into());
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = args;
    }
}

pub fn load_tracker(path: &Path) -> Result<TractRunnable, String> {
    {
        let guard = tracker_cache().lock();
        if let Some((ref cached_path, ref plan)) = *guard {
            if cached_path == path {
                return Ok(plan.clone());
            }
        }
    }

    let typed = tract_onnx::onnx()
        .model_for_path(path)
        .map_err(|e| format!("无法解析 VitTrack 模型 {}: {e}", path.display()))?
        .with_input_fact(
            0,
            InferenceFact::dt_shape(f32::datum_type(), tvec!(1, 3, 128, 128)),
        )
        .map_err(|e| format!("VitTrack template 输入维度不匹配: {e}"))?
        .with_input_fact(
            1,
            InferenceFact::dt_shape(f32::datum_type(), tvec!(1, 3, 256, 256)),
        )
        .map_err(|e| format!("VitTrack search 输入维度不匹配: {e}"))?
        .into_typed()
        .map_err(|e| format!("推导 VitTrack 模型维度失败: {e}"))?
        .into_decluttered()
        .map_err(|e| format!("精简 VitTrack 模型计算图失败: {e}"))?;

    // Benchmarks on Apple Silicon show tiny 700 KB VitTrack runs faster on ARM64 NEON CPU
    // (~2.7ms/frame) than Metal GPU (~3.7ms/frame due to GPU command-buffer dispatch overhead),
    // leaving the Metal GPU dedicated to heavy YOLO11 detection & Re-ID (7.3x–9.6x speedup).
    let (model, _backend) = prepare_runnable(typed, false)?;

    *tracker_cache().lock() = Some((path.to_path_buf(), model.clone()));
    Ok(model)
}

pub fn validate_onnx_model(model_kind: &str, path: &Path) -> Result<(), String> {
    match model_kind {
        "detector" => {
            let _ = tract_onnx::onnx()
                .model_for_path(path)
                .map_err(|e| format!("无效的 YOLO 检测模型文件: {e}"))?
                .with_input_fact(
                    0,
                    InferenceFact::dt_shape(f32::datum_type(), tvec!(1, 3, 640, 640)),
                )
                .map_err(|e| format!("检测模型输入需要为 [1,3,640,640]: {e}"))?
                .into_optimized()
                .map_err(|e| format!("检测模型结构不兼容: {e}"))?;
            Ok(())
        }
        "tracker" => {
            let _ = tract_onnx::onnx()
                .model_for_path(path)
                .map_err(|e| format!("无效的 VitTrack 追踪模型文件: {e}"))?
                .with_input_fact(
                    0,
                    InferenceFact::dt_shape(f32::datum_type(), tvec!(1, 3, 128, 128)),
                )
                .map_err(|e| format!("追踪模型 template 输入需要为 [1,3,128,128]: {e}"))?
                .with_input_fact(
                    1,
                    InferenceFact::dt_shape(f32::datum_type(), tvec!(1, 3, 256, 256)),
                )
                .map_err(|e| format!("追踪模型 search 输入需要为 [1,3,256,256]: {e}"))?
                .into_optimized()
                .map_err(|e| format!("追踪模型结构不兼容: {e}"))?;
            Ok(())
        }
        _ => Err(format!("未知模型类型: {model_kind}")),
    }
}

pub struct AiTrackerState {
    pub(crate) cancel_flag: Arc<AtomicBool>,
    pub(crate) active_pid: Arc<Mutex<Option<u32>>>,
}

impl AiTrackerState {
    pub fn new() -> Self {
        Self {
            cancel_flag: Arc::new(AtomicBool::new(false)),
            active_pid: Arc::new(Mutex::new(None)),
        }
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
        if let Some(pid) = self.active_pid.lock().take() {
            kill_pid(pid);
        }
    }
}

pub(crate) fn kill_pid(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Extract JPEG dimensions from SOF0/SOF1/SOF2 marker.
fn parse_jpeg_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 9 < data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = data[i + 1];
        i += 2;
        if marker == 0xD8 || marker == 0xD9 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if i + 2 > data.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > data.len() {
            break;
        }
        if matches!(marker, 0xC0 | 0xC1 | 0xC2 | 0xC3) && seg_len >= 7 {
            let h = u16::from_be_bytes([data[i + 3], data[i + 4]]) as u32;
            let w = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
            return Some((w, h));
        }
        i += seg_len;
    }
    None
}

/// Capture a single preview JPEG frame at `time_sec` for interactive selection / manual box drawing.
pub async fn capture_frame(
    input_path: &str,
    time_sec: f64,
    fallback_w: u32,
    fallback_h: u32,
) -> Result<CapturedFrame, String> {
    let ffmpeg =
        find_binary("ffmpeg").ok_or_else(|| "未找到 ffmpeg，无法截取当前视频帧".to_string())?;
    let t = time_sec.max(0.0);

    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
    ];
    push_hwaccel_decode_args(&mut args);
    args.extend([
        "-ss".into(),
        format!("{t:.6}"),
        "-i".into(),
        input_path.to_string(),
        "-an".into(),
        "-sn".into(),
        "-dn".into(),
        "-vframes".into(),
        "1".into(),
        "-vf".into(),
        "scale='min(1280,iw)':-2:flags=bilinear,format=yuvj420p".into(),
        "-f".into(),
        "image2pipe".into(),
        "-vcodec".into(),
        "mjpeg".into(),
        "-q:v".into(),
        "3".into(),
        "pipe:1".into(),
    ]);

    let mut cmd = Command::new(&ffmpeg);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let out = cmd
        .output()
        .await
        .map_err(|e| format!("启动 ffmpeg 截帧失败: {e}"))?;

    if !out.status.success() || out.stdout.is_empty() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("截取当前视频帧失败: {}", err.trim()));
    }

    let (w, h) = parse_jpeg_dimensions(&out.stdout).unwrap_or((fallback_w.max(1), fallback_h.max(1)));
    let b64 = base64::engine::general_purpose::STANDARD.encode(&out.stdout);
    Ok(CapturedFrame {
        image_data_url: format!("data:image/jpeg;base64,{b64}"),
        width: w,
        height: h,
    })
}

/// Run YOLO11n object detection on a single video frame at `time_sec`.
pub async fn detect_objects_at_time(
    detector_path: &Path,
    input_path: &str,
    time_sec: f64,
    video_w: u32,
    video_h: u32,
    conf_threshold: f64,
) -> Result<Vec<DetectedObject>, String> {
    let ffmpeg =
        find_binary("ffmpeg").ok_or_else(|| "未找到 ffmpeg，无法解码视频帧".to_string())?;
    let t = time_sec.max(0.0);

    // Decode exact 640x640 letterboxed RGB24 frame via ffmpeg (with VideoToolbox hwaccel on macOS)
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
    ];
    push_hwaccel_decode_args(&mut args);
    args.extend([
        "-ss".into(),
        format!("{t:.6}"),
        "-i".into(),
        input_path.to_string(),
        "-an".into(),
        "-sn".into(),
        "-dn".into(),
        "-vframes".into(),
        "1".into(),
        "-vf".into(),
        "scale=640:640:force_original_aspect_ratio=decrease:flags=bilinear,pad=640:640:(ow-iw)/2:(oh-ih)/2:color=0x727272".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        "rgb24".into(),
        "pipe:1".into(),
    ]);

    let mut cmd = Command::new(&ffmpeg);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let out = cmd
        .output()
        .await
        .map_err(|e| format!("启动 ffmpeg 解码检测帧失败: {e}"))?;

    let expected_bytes = 640 * 640 * 3;
    if !out.status.success() || out.stdout.len() < expected_bytes {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("解码检测帧失败: {}", err.trim()));
    }

    let rgb = out.stdout;
    let model_path = detector_path.to_path_buf();
    let vw = video_w.max(1) as f64;
    let vh = video_h.max(1) as f64;
    let thresh = conf_threshold.clamp(0.05, 0.95) as f32;

    tokio::task::spawn_blocking(move || {
        run_yolo11_on_letterboxed_rgb(&model_path, &rgb[..expected_bytes], vw, vh, thresh)
    })
    .await
    .map_err(|e| format!("AI 检测线程异常: {e}"))?
}

pub fn run_yolo11_on_letterboxed_rgb(
    model_path: &Path,
    rgb640: &[u8],
    video_w: f64,
    video_h: f64,
    conf_thresh: f32,
) -> Result<Vec<DetectedObject>, String> {
    let plan = load_detector(model_path)?;
    run_yolo11_with_plan(&plan, rgb640, video_w, video_h, conf_thresh)
}

fn run_yolo11_with_plan(
    plan: &TractRunnable,
    rgb640: &[u8],
    video_w: f64,
    video_h: f64,
    conf_thresh: f32,
) -> Result<Vec<DetectedObject>, String> {
    // Convert HWC u8 RGB [0..255] -> NCHW f32 [0..1]
    let plane_len = 640 * 640;
    let mut tensor_data = vec![0.0_f32; 3 * plane_len];
    let inv255 = 1.0_f32 / 255.0;
    let (r_plane, gb_planes) = tensor_data.split_at_mut(plane_len);
    let (g_plane, b_plane) = gb_planes.split_at_mut(plane_len);
    for i in 0..plane_len {
        let base = i * 3;
        r_plane[i] = rgb640[base] as f32 * inv255;
        g_plane[i] = rgb640[base + 1] as f32 * inv255;
        b_plane[i] = rgb640[base + 2] as f32 * inv255;
    }

    let input = Tensor::from_shape(&[1, 3, 640, 640], &tensor_data)
        .map_err(|e| format!("构造 YOLO 输入张量失败: {e}"))?;
    let outputs = plan
        .run(tvec!(input.into()))
        .map_err(|e| format!("YOLO11 推理失败: {e}"))?;

    let out_view = outputs[0]
        .to_plain_array_view::<f32>()
        .map_err(|e| format!("读取 YOLO 输出张量失败: {e}"))?;
    let shape = out_view.shape();
    if shape.len() != 3 || shape[1] < 5 {
        return Err(format!("意外的 YOLO 输出维度: {:?}", shape));
    }

    let num_channels = shape[1];
    let num_anchors = shape[2];
    let num_classes = num_channels - 4;

    // Exact inverse of ffmpeg `scale=640:640:force_original_aspect_ratio=decrease,pad=640:640:(ow-iw)/2:(oh-ih)/2`
    let scale = (640.0 / video_w).min(640.0 / video_h);
    let new_w = (video_w * scale).round().max(1.0);
    let new_h = (video_h * scale).round().max(1.0);
    let pad_x = ((640.0 - new_w) * 0.5).floor();
    let pad_y = ((640.0 - new_h) * 0.5).floor();

    let slice = out_view
        .as_slice()
        .ok_or_else(|| "YOLO 输出非连续内存".to_string())?;

    let mut candidates: Vec<(usize, f32, NormalizedBox)> = Vec::new();
    for a in 0..num_anchors {
        let mut best_cls = 0usize;
        let mut best_score = 0.0_f32;
        for c in 0..num_classes {
            let s = slice[(4 + c) * num_anchors + a];
            if s > best_score {
                best_score = s;
                best_cls = c;
            }
        }
        if best_score < conf_thresh {
            continue;
        }

        let cx = slice[a] as f64;
        let cy = slice[num_anchors + a] as f64;
        let bw = slice[2 * num_anchors + a] as f64;
        let bh = slice[3 * num_anchors + a] as f64;

        let x1 = cx - bw * 0.5;
        let y1 = cy - bh * 0.5;
        let nx = ((x1 - pad_x) / new_w).clamp(0.0, 1.0);
        let ny = ((y1 - pad_y) / new_h).clamp(0.0, 1.0);
        let nx2 = ((x1 + bw - pad_x) / new_w).clamp(0.0, 1.0);
        let ny2 = ((y1 + bh - pad_y) / new_h).clamp(0.0, 1.0);
        let nw = nx2 - nx;
        let nh = ny2 - ny;
        if nw < 0.01 || nh < 0.01 {
            continue;
        }

        candidates.push((
            best_cls,
            best_score,
            NormalizedBox {
                x: nx,
                y: ny,
                w: nw,
                h: nh,
            },
        ));
    }

    // Sort by confidence descending and perform class-aware NMS
    candidates.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut kept: Vec<(usize, f32, NormalizedBox)> = Vec::new();
    for cand in candidates {
        let suppressed = kept.iter().any(|k| {
            if k.0 == cand.0 {
                k.2.iou(cand.2) > 0.45
            } else {
                // Suppress duplicate overlapping boxes of different classes only if nearly identical
                k.2.iou(cand.2) > 0.85
            }
        });
        if !suppressed {
            kept.push(cand);
            if kept.len() >= 30 {
                break;
            }
        }
    }

    let results = kept
        .into_iter()
        .enumerate()
        .map(|(idx, (cls_id, score, b))| {
            let (en, zh) = coco_label(cls_id);
            DetectedObject {
                id: idx + 1,
                class_id: cls_id,
                label: en.to_string(),
                label_zh: zh.to_string(),
                confidence: score as f64,
                x: b.x,
                y: b.y,
                w: b.w,
                h: b.h,
            }
        })
        .collect();

    Ok(results)
}

// ---------------------------------------------------------------------------
// VitTrack Single-Object Tracker (faithful pure-Rust port of OpenCV TrackerVit)
// ---------------------------------------------------------------------------

struct VitTracker {
    plan: TractRunnable,
    template_tensor: Tensor,
    hann: [f32; 256],
    /// Current box in working-frame pixel coordinates `(x, y, w, h)`
    rect: [f64; 4],
    img_w: usize,
    img_h: usize,
}

impl VitTracker {
    fn new(
        plan: TractRunnable,
        frame_rgb: &[u8],
        img_w: usize,
        img_h: usize,
        init_box: NormalizedBox,
    ) -> Result<Self, String> {
        let bx = init_box.x * img_w as f64;
        let by = init_box.y * img_h as f64;
        let bw = (init_box.w * img_w as f64).max(8.0);
        let bh = (init_box.h * img_h as f64).max(8.0);
        let rect = [bx, by, bw, bh];

        let (template_tensor, _) = crop_resize_imagenet(frame_rgb, img_w, img_h, rect, 2.0, 128)?;

        // Centered 16x16 Hanning window (matches OpenCV tracker_vit.cpp hann2d(Size(16,16), true))
        let mut h1d = [0.0_f32; 16];
        for i in 0..16 {
            let angle = (2.0 * std::f64::consts::PI / 17.0) * (i + 1) as f64;
            h1d[i] = (0.5 * (1.0 - angle.cos())) as f32;
        }
        let mut hann = [0.0_f32; 256];
        for r in 0..16 {
            for c in 0..16 {
                hann[r * 16 + c] = h1d[r] * h1d[c];
            }
        }

        Ok(Self {
            plan,
            template_tensor,
            hann,
            rect,
            img_w,
            img_h,
        })
    }

    /// Update tracker on the next RGB frame; returns `(normalized_box, confidence_score, raw_in_bounds_ratio)`.
    fn update(&mut self, frame_rgb: &[u8]) -> Result<(NormalizedBox, f64, f64), String> {
        let (search_tensor, crop_sz) =
            crop_resize_imagenet(frame_rgb, self.img_w, self.img_h, self.rect, 4.0, 256)?;

        let outputs = self
            .plan
            .run(tvec!(
                self.template_tensor.clone().into(),
                search_tensor.into()
            ))
            .map_err(|e| format!("VitTrack 推理失败: {e}"))?;

        if outputs.len() < 3 {
            return Err(format!("VitTrack 输出数量异常: {}", outputs.len()));
        }

        let conf_v = outputs[0]
            .to_plain_array_view::<f32>()
            .map_err(|e| format!("读取 conf_map 失败: {e}"))?;
        let size_v = outputs[1]
            .to_plain_array_view::<f32>()
            .map_err(|e| format!("读取 size_map 失败: {e}"))?;
        let offset_v = outputs[2]
            .to_plain_array_view::<f32>()
            .map_err(|e| format!("读取 offset_map 失败: {e}"))?;

        let conf_s = conf_v
            .as_slice()
            .ok_or_else(|| "conf_map 非连续内存".to_string())?;
        let size_s = size_v
            .as_slice()
            .ok_or_else(|| "size_map 非连续内存".to_string())?;
        let offset_s = offset_v
            .as_slice()
            .ok_or_else(|| "offset_map 非连续内存".to_string())?;

        let mut max_val = -1.0_f32;
        let mut max_idx = 0usize;
        for i in 0..256 {
            let v = conf_s[i] * self.hann[i];
            if v > max_val {
                max_val = v;
                max_idx = i;
            }
        }

        let max_y = max_idx / 16;
        let max_x = max_idx % 16;
        let score = max_val as f64;

        let cx = (max_x as f64 + offset_s[max_idx] as f64) / 16.0;
        let cy = (max_y as f64 + offset_s[256 + max_idx] as f64) / 16.0;
        let pred_w = (size_s[max_idx] as f64).clamp(0.02, 1.5);
        let pred_h = (size_s[256 + max_idx] as f64).clamp(0.02, 1.5);

        let x0 = self.rect[0] + (self.rect[2] - crop_sz) * 0.5;
        let y0 = self.rect[1] + (self.rect[3] - crop_sz) * 0.5;

        let raw_w = pred_w * crop_sz;
        let raw_h = pred_h * crop_sz;
        let raw_x = (cx - pred_w * 0.5) * crop_sz + x0;
        let raw_y = (cy - pred_h * 0.5) * crop_sz + y0;

        // Compute fraction of predicted box still inside frame boundaries
        let fw = self.img_w as f64;
        let fh = self.img_h as f64;
        let cl_x1 = raw_x.clamp(0.0, fw);
        let cl_y1 = raw_y.clamp(0.0, fh);
        let cl_x2 = (raw_x + raw_w).clamp(0.0, fw);
        let cl_y2 = (raw_y + raw_h).clamp(0.0, fh);
        let vis_w = (cl_x2 - cl_x1).max(0.0);
        let vis_h = (cl_y2 - cl_y1).max(0.0);
        let raw_area = (raw_w * raw_h).max(1.0);
        let in_bounds_ratio = (vis_w * vis_h) / raw_area;

        // Only update internal rect state if tracking score is plausible
        if score >= 0.18 && vis_w >= 6.0 && vis_h >= 6.0 {
            // Smooth size jitter gently (EMA) while keeping center fast-tracking
            let smooth_w = self.rect[2] * 0.25 + vis_w * 0.75;
            let smooth_h = self.rect[3] * 0.25 + vis_h * 0.75;
            let center_x = cl_x1 + vis_w * 0.5;
            let center_y = cl_y1 + vis_h * 0.5;
            let nx = (center_x - smooth_w * 0.5).clamp(0.0, (fw - smooth_w).max(0.0));
            let ny = (center_y - smooth_h * 0.5).clamp(0.0, (fh - smooth_h).max(0.0));
            self.rect = [nx, ny, smooth_w.min(fw), smooth_h.min(fh)];
        }

        let norm = NormalizedBox {
            x: self.rect[0] / fw,
            y: self.rect[1] / fh,
            w: self.rect[2] / fw,
            h: self.rect[3] / fh,
        }
        .clamped();

        Ok((norm, score, in_bounds_ratio))
    }

    /// Snap tracker state onto a high-confidence YOLO re-anchored box and optionally refresh template
    /// so pose/scale changes never accumulate drift across long sequences.
    fn reanchor(&mut self, frame_rgb: &[u8], new_box: NormalizedBox, refresh_template: bool) {
        let fw = self.img_w as f64;
        let fh = self.img_h as f64;
        let clamped = new_box.clamped();
        self.rect = [
            clamped.x * fw,
            clamped.y * fh,
            (clamped.w * fw).max(8.0),
            (clamped.h * fh).max(8.0),
        ];
        if refresh_template {
            if let Ok((tmpl, _)) =
                crop_resize_imagenet(frame_rgb, self.img_w, self.img_h, self.rect, 2.0, 128)
            {
                self.template_tensor = tmpl;
            }
        }
    }
}

/// Fast pure-Rust RGB24 letterbox into `640x640` (matching ffmpeg pad color `0x727272`) for
/// periodic Hybrid YOLO Re-ID verification during tracking.
fn letterbox_rgb_640(rgb: &[u8], src_w: usize, src_h: usize) -> Vec<u8> {
    let mut out = vec![0x72u8; 640 * 640 * 3];
    let scale = (640.0 / src_w.max(1) as f64).min(640.0 / src_h.max(1) as f64);
    let new_w = ((src_w as f64 * scale).round() as usize).clamp(1, 640);
    let new_h = ((src_h as f64 * scale).round() as usize).clamp(1, 640);
    let pad_x = (640 - new_w) / 2;
    let pad_y = (640 - new_h) / 2;

    let sx_step = src_w as f64 / new_w as f64;
    let sy_step = src_h as f64 / new_h as f64;

    for dy in 0..new_h {
        let sy = ((dy as f64 + 0.5) * sy_step).floor().clamp(0.0, (src_h - 1) as f64) as usize;
        let dst_row = (pad_y + dy) * 640;
        let src_row = sy * src_w;
        for dx in 0..new_w {
            let sx = ((dx as f64 + 0.5) * sx_step).floor().clamp(0.0, (src_w - 1) as f64) as usize;
            let si = (src_row + sx) * 3;
            let di = (dst_row + pad_x + dx) * 3;
            out[di] = rgb[si];
            out[di + 1] = rgb[si + 1];
            out[di + 2] = rgb[si + 2];
        }
    }
    out
}

/// Compute a 64-bin normalized RGB appearance histogram inside a normalized box for Re-ID matching.
fn compute_box_appearance_hist(
    rgb: &[u8],
    w: usize,
    h: usize,
    box_norm: NormalizedBox,
) -> [f32; 64] {
    let mut hist = [0.0_f32; 64];
    let x1 = ((box_norm.x * w as f64).floor() as usize).min(w.saturating_sub(1));
    let y1 = ((box_norm.y * h as f64).floor() as usize).min(h.saturating_sub(1));
    let x2 = (((box_norm.x + box_norm.w) * w as f64).ceil() as usize).clamp(x1 + 1, w);
    let y2 = (((box_norm.y + box_norm.h) * h as f64).ceil() as usize).clamp(y1 + 1, h);

    let step_x = ((x2 - x1) / 24).max(1);
    let step_y = ((y2 - y1) / 24).max(1);
    let mut cnt = 0.0_f32;
    let mut y = y1;
    while y < y2 {
        let mut x = x1;
        while x < x2 {
            let idx = (y * w + x) * 3;
            let rb = (rgb[idx] >> 6) as usize;
            let gb = (rgb[idx + 1] >> 6) as usize;
            let bb = (rgb[idx + 2] >> 6) as usize;
            hist[(rb << 4) | (gb << 2) | bb] += 1.0;
            cnt += 1.0;
            x += step_x;
        }
        y += step_y;
    }
    if cnt > 0.0 {
        for v in &mut hist {
            *v /= cnt;
        }
    }
    hist
}

/// Bhattacharyya histogram similarity in `[0.0 .. 1.0]`.
fn hist_similarity(a: &[f32; 64], b: &[f32; 64]) -> f64 {
    let mut s = 0.0_f64;
    for i in 0..64 {
        s += ((a[i] as f64) * (b[i] as f64)).sqrt();
    }
    s.clamp(0.0, 1.0)
}

/// Check whether a frame-to-frame box transition represents an implausible teleport or sudden jump
/// onto a different object.
fn is_abrupt_box_jump(prev: NormalizedBox, cur: NormalizedBox, strict: bool) -> bool {
    let pcx = prev.x + prev.w * 0.5;
    let pcy = prev.y + prev.h * 0.5;
    let ccx = cur.x + cur.w * 0.5;
    let ccy = cur.y + cur.h * 0.5;
    let shift = (pcx - ccx).hypot(pcy - ccy);
    let max_shift = if strict { 0.18 } else { 0.28 };
    if shift > max_shift && prev.iou(cur) < 0.12 {
        return true;
    }
    let pa = (prev.w * prev.h).max(1e-5);
    let ca = (cur.w * cur.h).max(1e-5);
    let ratio = ca / pa;
    if strict {
        ratio > 2.2 || ratio < 0.40
    } else {
        ratio > 3.0 || ratio < 0.25
    }
}

/// Attempt Hybrid YOLO + Appearance Re-ID re-anchoring on the current frame.
/// In `strict_mode` (used for backward tracking), enforces tight IoU + strong appearance similarity
/// against the original anchor and NEVER overwrites the template so it cannot jump onto neighboring objects.
#[allow(clippy::too_many_arguments)]
fn try_yolo_reanchor(
    det_plan: &TractRunnable,
    frame_rgb: &[u8],
    work_w: usize,
    work_h: usize,
    target_class_id: usize,
    target_hist: &[f32; 64],
    vit_box: NormalizedBox,
    vit_score: f64,
    strict_mode: bool,
) -> Option<(NormalizedBox, f64, bool)> {
    // Do not resurrect an already-dead track onto a nearby unrelated object
    let min_vit = if strict_mode { 0.24 } else { 0.18 };
    if vit_score < min_vit {
        return None;
    }

    let lb = letterbox_rgb_640(frame_rgb, work_w, work_h);
    let min_det_conf = if strict_mode { 0.30 } else { 0.24 };
    let dets = run_yolo11_with_plan(det_plan, &lb, work_w as f64, work_h as f64, min_det_conf).ok()?;

    let min_iou = if strict_mode { 0.35 } else { 0.25 };
    let min_sim = if strict_mode { 0.58 } else { 0.48 };

    let mut best: Option<(NormalizedBox, f64, f64, f64, f64)> = None;
    for d in dets {
        if d.class_id != target_class_id {
            continue;
        }
        let db = NormalizedBox {
            x: d.x,
            y: d.y,
            w: d.w,
            h: d.h,
        };
        let iou = vit_box.iou(db);
        if iou < min_iou {
            continue;
        }

        let cand_hist = compute_box_appearance_hist(frame_rgb, work_w, work_h, db);
        let sim = hist_similarity(target_hist, &cand_hist);
        if sim < min_sim {
            continue;
        }

        let combined = 0.50 * iou + 0.35 * sim + 0.15 * d.confidence;
        if best.map(|b| combined > b.1).unwrap_or(true) {
            best = Some((db, combined, iou, d.confidence, sim));
        }
    }

    best.map(|(det_box, _comb, iou, conf, sim)| {
        let blend_w = if strict_mode { 0.55 } else { 0.68 };
        let blended = NormalizedBox {
            x: vit_box.x * (1.0 - blend_w) + det_box.x * blend_w,
            y: vit_box.y * (1.0 - blend_w) + det_box.y * blend_w,
            w: vit_box.w * (1.0 - blend_w) + det_box.w * blend_w,
            h: vit_box.h * (1.0 - blend_w) + det_box.h * blend_w,
        }
        .clamped();
        // Never overwrite template in strict (backward) mode; only refresh forward under ultra-high confidence
        let refresh_template =
            !strict_mode && vit_score >= 0.50 && conf >= 0.62 && iou >= 0.52 && sim >= 0.68;
        let fused_score = if strict_mode {
            (vit_score * 0.55 + conf * 0.45).min(conf)
        } else {
            (vit_score * 0.4 + conf * 0.6).max(vit_score)
        };
        (blended, fused_score, refresh_template)
    })
}

/// Crop square region (`sqrt(w*h) * factor`) around `rect` with zero padding outside bounds,
/// bilinearly resize to `out_sz x out_sz`, and normalize with ImageNet mean/std in NCHW layout.
fn crop_resize_imagenet(
    rgb: &[u8],
    img_w: usize,
    img_h: usize,
    rect: [f64; 4],
    factor: f64,
    out_sz: usize,
) -> Result<(Tensor, f64), String> {
    let crop_sz = ((rect[2] * rect[3]).max(16.0).sqrt() * factor)
        .ceil()
        .max(8.0);
    let x1 = rect[0] + (rect[2] - crop_sz) * 0.5;
    let y1 = rect[1] + (rect[3] - crop_sz) * 0.5;

    let mean = [0.485_f32 * 255.0, 0.456_f32 * 255.0, 0.406_f32 * 255.0];
    let inv_std = [
        1.0_f32 / (0.229 * 255.0),
        1.0_f32 / (0.224 * 255.0),
        1.0_f32 / (0.225 * 255.0),
    ];

    let plane = out_sz * out_sz;
    let mut data = vec![0.0_f32; 3 * plane];
    let step = crop_sz / out_sz as f64;
    let iw_i = img_w as isize;
    let ih_i = img_h as isize;

    for oy in 0..out_sz {
        let sy = y1 + (oy as f64 + 0.5) * step - 0.5;
        let y0 = sy.floor() as isize;
        let fy = (sy - y0 as f64) as f32;
        let y1i = y0 + 1;

        for ox in 0..out_sz {
            let sx = x1 + (ox as f64 + 0.5) * step - 0.5;
            let x0 = sx.floor() as isize;
            let fx = (sx - x0 as f64) as f32;
            let x1i = x0 + 1;

            let sample = |px: isize, py: isize| -> [f32; 3] {
                if px < 0 || py < 0 || px >= iw_i || py >= ih_i {
                    [0.0, 0.0, 0.0]
                } else {
                    let idx = ((py as usize) * img_w + (px as usize)) * 3;
                    [rgb[idx] as f32, rgb[idx + 1] as f32, rgb[idx + 2] as f32]
                }
            };

            let p00 = sample(x0, y0);
            let p10 = sample(x1i, y0);
            let p01 = sample(x0, y1i);
            let p11 = sample(x1i, y1i);

            let w00 = (1.0 - fx) * (1.0 - fy);
            let w10 = fx * (1.0 - fy);
            let w01 = (1.0 - fx) * fy;
            let w11 = fx * fy;

            let idx = oy * out_sz + ox;
            for c in 0..3 {
                let val = p00[c] * w00 + p10[c] * w10 + p01[c] * w01 + p11[c] * w11;
                data[c * plane + idx] = (val - mean[c]) * inv_std[c];
            }
        }
    }

    let tensor = Tensor::from_shape(&[1, 3, out_sz, out_sz], &data)
        .map_err(|e| format!("构造 VitTrack 输入张量失败: {e}"))?;
    Ok((tensor, crop_sz))
}

// ---------------------------------------------------------------------------
// Fast Scene-Cut Signature (64-bin RGB histogram + 16x9 luma grid)
// ---------------------------------------------------------------------------

pub(crate) struct FrameSignature {
    hist: [f32; 64],
    luma: [f32; 144],
}

pub(crate) fn compute_frame_signature(rgb: &[u8], w: usize, h: usize) -> FrameSignature {
    let mut hist = [0.0_f32; 64];
    let step_x = (w / 64).max(1);
    let step_y = (h / 36).max(1);
    let mut count = 0.0_f32;

    let mut y = 0;
    while y < h {
        let mut x = 0;
        while x < w {
            let idx = (y * w + x) * 3;
            let rb = (rgb[idx] >> 6) as usize;
            let gb = (rgb[idx + 1] >> 6) as usize;
            let bb = (rgb[idx + 2] >> 6) as usize;
            hist[(rb << 4) | (gb << 2) | bb] += 1.0;
            count += 1.0;
            x += step_x;
        }
        y += step_y;
    }
    if count > 0.0 {
        for v in &mut hist {
            *v /= count;
        }
    }

    let mut luma = [0.0_f32; 144];
    for gy in 0..9 {
        let py = ((gy * 2 + 1) * h) / 18;
        for gx in 0..16 {
            let px = ((gx * 2 + 1) * w) / 32;
            let idx = (py.min(h - 1) * w + px.min(w - 1)) * 3;
            luma[gy * 16 + gx] =
                0.299 * rgb[idx] as f32 + 0.587 * rgb[idx + 1] as f32 + 0.114 * rgb[idx + 2] as f32;
        }
    }

    FrameSignature { hist, luma }
}

pub(crate) fn is_scene_cut(prev: &FrameSignature, cur: &FrameSignature, strict: bool) -> bool {
    let mut hist_l1 = 0.0_f32;
    for i in 0..64 {
        hist_l1 += (prev.hist[i] - cur.hist[i]).abs();
    }
    let mut luma_sad = 0.0_f32;
    for i in 0..144 {
        luma_sad += (prev.luma[i] - cur.luma[i]).abs();
    }
    luma_sad /= 144.0;
    if strict {
        (hist_l1 > 0.50 && luma_sad > 20.0) || luma_sad > 50.0
    } else {
        (hist_l1 > 0.65 && luma_sad > 26.0) || luma_sad > 62.0
    }
}

fn compute_working_dims(video_w: u32, video_h: u32, max_work_w: u32) -> (usize, usize) {
    let vw = video_w.max(16) as f64;
    let vh = video_h.max(16) as f64;
    let work_w = (max_work_w.clamp(480, 1280) as f64).min(vw);
    let scale = work_w / vw;
    let w = ((work_w / 2.0).round() as usize * 2).max(64);
    let h = (((vh * scale) / 2.0).round() as usize * 2).max(64);
    (w, h)
}

/// Decode a finite segment `[start_sec, start_sec + dur_sec]` into raw RGB24 frames of `(work_w, work_h)` at `fps`
/// using two-stage accurate seeking so chunk boundaries align cleanly with zero keyframe jump.
pub(crate) async fn decode_rgb_chunk(
    ffmpeg: &Path,
    input_path: &str,
    start_sec: f64,
    dur_sec: f64,
    fps: f64,
    work_w: usize,
    work_h: usize,
    active_pid: &Arc<Mutex<Option<u32>>>,
    cancel_flag: &Arc<AtomicBool>,
) -> Result<Vec<(f64, Vec<u8>)>, String> {
    let safe_start = start_sec.max(0.0);
    let fast_seek = (safe_start - 1.5).max(0.0);
    let fine_seek = (safe_start - fast_seek).max(0.0);

    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
    ];
    push_hwaccel_decode_args(&mut args);
    if fast_seek > 0.01 {
        args.extend(["-ss".into(), format!("{fast_seek:.6}")]);
    }
    args.extend(["-i".into(), input_path.to_string()]);
    if fine_seek > 0.001 {
        args.extend(["-ss".into(), format!("{fine_seek:.6}")]);
    }
    args.extend([
        "-t".into(),
        format!("{:.6}", dur_sec.max(0.05)),
        "-an".into(),
        "-sn".into(),
        "-dn".into(),
        "-vf".into(),
        format!("fps={fps:.4},scale={work_w}:{work_h}:flags=bilinear"),
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        "rgb24".into(),
        "pipe:1".into(),
    ]);

    let mut cmd = Command::new(ffmpeg);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 ffmpeg 解码追踪帧失败: {e}"))?;
    *active_pid.lock() = child.id();

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "无法读取 ffmpeg 输出流".to_string())?;

    let frame_bytes = work_w * work_h * 3;
    let mut frames = Vec::new();
    let mut idx = 0usize;

    loop {
        if cancel_flag.load(Ordering::SeqCst) {
            let _ = child.kill().await;
            *active_pid.lock() = None;
            return Err("已取消追踪".to_string());
        }
        let mut buf = vec![0u8; frame_bytes];
        let mut read_total = 0usize;
        while read_total < frame_bytes {
            match stdout.read(&mut buf[read_total..]).await {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(e) => {
                    let _ = child.kill().await;
                    *active_pid.lock() = None;
                    return Err(format!("读取解码帧失败: {e}"));
                }
            }
        }
        if read_total < frame_bytes {
            break;
        }
        let t = start_sec + idx as f64 / fps;
        frames.push((t, buf));
        idx += 1;
    }

    let _ = child.wait().await;
    *active_pid.lock() = None;
    Ok(frames)
}

/// Run dynamic VitTrack (+ optional periodic Hybrid YOLO Re-ID re-anchoring on higher model tiers)
/// forward (and optionally backward) until the object completely exits the frame, hits a scene cut,
/// or reaches the duration limit.
pub async fn track_object(
    app: &AppHandle,
    tracker_state: &AiTrackerState,
    tracker_model_path: &Path,
    detector_for_reanchor: Option<(PathBuf, &'static crate::ai_models::AiModelSpec)>,
    req: TrackRequest,
    video_w: u32,
    video_h: u32,
) -> Result<TrackResult, String> {
    let started = std::time::Instant::now();
    let ffmpeg =
        find_binary("ffmpeg").ok_or_else(|| "未找到 ffmpeg，无法执行目标追踪".to_string())?;

    tracker_state.cancel_flag.store(false, Ordering::SeqCst);
    let plan = {
        let p = tracker_model_path.to_path_buf();
        tokio::task::spawn_blocking(move || load_tracker(&p))
            .await
            .map_err(|e| format!("加载追踪模型线程异常: {e}"))??
    };

    // Apply tier-specific precision settings (FPS, working resolution, periodic YOLO Re-ID interval)
    let tier_spec = detector_for_reanchor.as_ref().map(|(_, s)| *s);
    let reanchor_interval = tier_spec.map(|s| s.reanchor_interval).unwrap_or(0);
    let max_work_w = tier_spec.map(|s| s.work_width).unwrap_or(640);
    let tier_fps = tier_spec.map(|s| s.sample_fps).unwrap_or(req.sample_fps);
    let detector_plan: Option<TractRunnable> =
        if reanchor_interval > 0 && req.target_class_id.is_some() {
            if let Some((ref det_p, _)) = detector_for_reanchor {
                let dp = det_p.clone();
                tokio::task::spawn_blocking(move || load_detector(&dp))
                    .await
                    .ok()
                    .and_then(|r| r.ok())
            } else {
                None
            }
        } else {
            None
        };

    let sample_fps = tier_fps.clamp(5.0, 30.0);
    let max_dur = req.max_duration_sec.clamp(2.0, 600.0);
    let score_thresh = req.score_threshold.clamp(0.12, 0.75);
    let (work_w, work_h) = compute_working_dims(video_w, video_h, max_work_w);
    let anchor_time = req.anchor_time.max(0.0);
    let init_box = req.initial_box.clamped();
    let frame_bytes = work_w * work_h * 3;
    let init_area = (init_box.w * init_box.h).max(1e-4);
    let target_class_id = req.target_class_id;
    let tier_label = tier_spec.map(|s| s.id.to_uppercase()).unwrap_or_else(|| "VITTRACK".into());

    // -----------------------------------------------------------------------
    // 1. FORWARD PASS (single streaming ffmpeg pipe from anchor_time)
    // -----------------------------------------------------------------------
    let fwd_limit = if req.total_duration > 0.1 {
        (req.total_duration - anchor_time).clamp(0.1, max_dur)
    } else {
        max_dur
    };

    let _ = app.emit(
        "ai-track-progress",
        TrackProgressEvent {
            status: "running".into(),
            phase: "forward".into(),
            current_time: anchor_time,
            frames_processed: 0,
            confidence: 1.0,
            message: "正在向后追踪物体直至离开画面...".into(),
        },
    );

    let mut fwd_args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
    ];
    push_hwaccel_decode_args(&mut fwd_args);
    fwd_args.extend([
        "-ss".into(),
        format!("{anchor_time:.6}"),
        "-t".into(),
        format!("{fwd_limit:.6}"),
        "-i".into(),
        req.input_path.clone(),
        "-an".into(),
        "-sn".into(),
        "-dn".into(),
        "-vf".into(),
        format!("fps={sample_fps:.4},scale={work_w}:{work_h}:flags=bilinear"),
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        "rgb24".into(),
        "pipe:1".into(),
    ]);

    let mut cmd = Command::new(&ffmpeg);
    cmd.args(&fwd_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 ffmpeg 向后追踪流失败: {e}"))?;
    *tracker_state.active_pid.lock() = child.id();

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "无法读取 ffmpeg 追踪视频流".to_string())?;

    let mut anchor_rgb: Option<Vec<u8>> = None;
    let mut target_hist: Option<[f32; 64]> = None;
    let mut tracker: Option<VitTracker> = None;
    let mut prev_sig: Option<FrameSignature> = None;
    let mut forward_kfs: Vec<MosaicKeyframe> = Vec::new();
    let mut lost_streak = 0usize;
    let mut stop_reason_fwd = "end_of_video".to_string();
    let mut total_frames = 0usize;
    let mut fwd_idx = 0usize;
    let max_lost_streak = 5usize;

    loop {
        if tracker_state.cancel_flag.load(Ordering::SeqCst) {
            let _ = child.kill().await;
            *tracker_state.active_pid.lock() = None;
            let _ = app.emit(
                "ai-track-progress",
                TrackProgressEvent {
                    status: "cancelled".into(),
                    phase: "forward".into(),
                    current_time: anchor_time + fwd_idx as f64 / sample_fps,
                    frames_processed: total_frames,
                    confidence: 0.0,
                    message: "已取消物体追踪".into(),
                },
            );
            return Err("已取消追踪".to_string());
        }

        let mut buf = vec![0u8; frame_bytes];
        let mut read_total = 0usize;
        while read_total < frame_bytes {
            match stdout.read(&mut buf[read_total..]).await {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(e) => {
                    let _ = child.kill().await;
                    *tracker_state.active_pid.lock() = None;
                    return Err(format!("读取追踪帧流失败: {e}"));
                }
            }
        }
        if read_total < frame_bytes {
            break;
        }

        let t = anchor_time + fwd_idx as f64 / sample_fps;
        total_frames += 1;

        if fwd_idx == 0 {
            let trk = VitTracker::new(plan.clone(), &buf, work_w, work_h, init_box)?;
            prev_sig = Some(compute_frame_signature(&buf, work_w, work_h));
            target_hist = Some(compute_box_appearance_hist(&buf, work_w, work_h, init_box));
            anchor_rgb = Some(buf);
            tracker = Some(trk);
            forward_kfs.push(MosaicKeyframe {
                time: anchor_time,
                x: init_box.x,
                y: init_box.y,
                w: init_box.w,
                h: init_box.h,
                confidence: 1.0,
                is_manual: true,
                mask_w: None,
                mask_h: None,
                mask_bits: None,
            });
            fwd_idx += 1;
            continue;
        }

        let cur_sig = compute_frame_signature(&buf, work_w, work_h);
        if req.stop_on_scene_cut {
            if let Some(ref ps) = prev_sig {
                if is_scene_cut(ps, &cur_sig, false) {
                    stop_reason_fwd = "scene_cut".to_string();
                    let _ = child.kill().await;
                    break;
                }
            }
        }
        prev_sig = Some(cur_sig);

        let trk = tracker.as_mut().unwrap();
        let (mut box_norm, mut score, in_bounds_ratio) = trk.update(&buf)?;

        // Periodic Hybrid YOLO + Appearance Re-ID re-anchoring on Balanced/Accurate/High/Ultra tiers
        if reanchor_interval > 0 && fwd_idx % reanchor_interval == 0 {
            if let (Some(ref dp), Some(cls_id), Some(ref th)) =
                (&detector_plan, target_class_id, &target_hist)
            {
                if let Some((re_box, re_conf, refresh)) =
                    try_yolo_reanchor(dp, &buf, work_w, work_h, cls_id, th, box_norm, score, false)
                {
                    box_norm = re_box;
                    score = re_conf;
                    trk.reanchor(&buf, re_box, refresh);
                }
            }
        }

        let cur_area = box_norm.w * box_norm.h;
        let exited = in_bounds_ratio < 0.22
            || (cur_area < init_area * 0.10
                && (box_norm.x <= 0.015
                    || box_norm.y <= 0.015
                    || box_norm.x + box_norm.w >= 0.985
                    || box_norm.y + box_norm.h >= 0.985));

        if score < score_thresh || exited {
            lost_streak += 1;
            if lost_streak >= max_lost_streak {
                // Trim any low-confidence tentative frames from tail
                while forward_kfs.len() > 1
                    && forward_kfs.last().map(|k| k.confidence < score_thresh).unwrap_or(false)
                {
                    forward_kfs.pop();
                }
                stop_reason_fwd = if exited {
                    "left_frame".to_string()
                } else {
                    "lost_target".to_string()
                };
                let _ = child.kill().await;
                break;
            }
            // Tentatively hold last good box during short occlusion grace frames
            if let Some(last) = forward_kfs.last().cloned() {
                forward_kfs.push(MosaicKeyframe {
                    time: t,
                    x: last.x,
                    y: last.y,
                    w: last.w,
                    h: last.h,
                    confidence: score,
                    is_manual: false,
                    mask_w: None,
                    mask_h: None,
                    mask_bits: None,
                });
            }
        } else {
            lost_streak = 0;
            forward_kfs.push(MosaicKeyframe {
                time: t,
                x: box_norm.x,
                y: box_norm.y,
                w: box_norm.w,
                h: box_norm.h,
                confidence: score,
                is_manual: false,
                mask_w: None,
                mask_h: None,
                mask_bits: None,
            });
        }

        if fwd_idx % 5 == 0 {
            let _ = app.emit(
                "ai-track-progress",
                TrackProgressEvent {
                    status: "running".into(),
                    phase: "forward".into(),
                    current_time: t,
                    frames_processed: total_frames,
                    confidence: score,
                    message: format!(
                        "[{tier_label}] 向后追踪中... 已处理 {total_frames} 帧 (置信度 {:.0}%)",
                        score * 100.0
                    ),
                },
            );
        }

        fwd_idx += 1;
    }

    let _ = child.wait().await;
    *tracker_state.active_pid.lock() = None;

    if forward_kfs.is_empty() {
        return Err("未能在当前时间点读取到有效视频帧".to_string());
    }

    // Also trim trailing tentative grace frames if stream ended during a brief lost streak
    while forward_kfs.len() > 1
        && forward_kfs.last().map(|k| k.confidence < score_thresh).unwrap_or(false)
    {
        forward_kfs.pop();
    }

    // -----------------------------------------------------------------------
    // 2. BACKWARD PASS (conservative reverse windows from anchor_time -> 0)
    //    Uses stricter score, appearance Re-ID, YOLO-miss termination, and
    //    anti-teleport guards so backward tracking NEVER jumps onto unrelated objects!
    // -----------------------------------------------------------------------
    let mut backward_kfs: Vec<MosaicKeyframe> = Vec::new();
    let mut stop_reason_bwd: Option<String> = None;

    if req.direction == "bidirectional" && anchor_time > 1.0 / sample_fps {
        if let Some(ref anchor_buf) = anchor_rgb {
            let mut bwd_tracker = VitTracker::new(plan.clone(), anchor_buf, work_w, work_h, init_box)?;
            let mut bwd_prev_sig = compute_frame_signature(anchor_buf, work_w, work_h);
            let mut bwd_prev_box = init_box;
            let mut bwd_lost_streak = 0usize;
            let mut bwd_yolo_miss_streak = 0usize;
            let mut last_verified_bwd_len = 0usize;
            let mut bwd_idx = 0usize;
            let bwd_score_thresh = (score_thresh + 0.10).max(0.38);
            let bwd_max_lost_streak = 3usize;
            // Verify YOLO slightly more frequently backward when a detector is active
            let bwd_reanchor_interval = if reanchor_interval > 0 {
                reanchor_interval.min(6)
            } else {
                0
            };
            let mut cursor_end = anchor_time;
            let min_time = (anchor_time - max_dur).max(0.0);
            let chunk_len = 5.0_f64;
            let mut stop_bwd = "start_of_video".to_string();
            let mut done_bwd = false;

            while cursor_end > min_time + 0.04 && !done_bwd {
                let chunk_start = (cursor_end - chunk_len).max(min_time);
                let dur = (cursor_end - chunk_start).max(0.05);

                let frames = decode_rgb_chunk(
                    &ffmpeg,
                    &req.input_path,
                    chunk_start,
                    dur,
                    sample_fps,
                    work_w,
                    work_h,
                    &tracker_state.active_pid,
                    &tracker_state.cancel_flag,
                )
                .await?;

                if frames.is_empty() {
                    break;
                }

                for (t, frame_buf) in frames.into_iter().rev() {
                    if t >= anchor_time - 0.5 / sample_fps {
                        continue;
                    }
                    total_frames += 1;

                    let cur_sig = compute_frame_signature(&frame_buf, work_w, work_h);
                    if req.stop_on_scene_cut && is_scene_cut(&bwd_prev_sig, &cur_sig, true) {
                        stop_bwd = "scene_cut".to_string();
                        done_bwd = true;
                        break;
                    }
                    bwd_prev_sig = cur_sig;

                    let (mut box_norm, mut score, in_bounds_ratio) = bwd_tracker.update(&frame_buf)?;
                    bwd_idx += 1;

                    // Reject implausible 1-frame teleport / jump onto another object
                    let jumped = is_abrupt_box_jump(bwd_prev_box, box_norm, true);

                    // Verify visual appearance continuity against the ORIGINAL anchor object
                    let app_sim = target_hist
                        .as_ref()
                        .map(|th| {
                            let ch = compute_box_appearance_hist(&frame_buf, work_w, work_h, box_norm);
                            hist_similarity(th, &ch)
                        })
                        .unwrap_or(1.0);

                    // Periodic strict YOLO verification: confirms the SAME object still exists here
                    // and terminates cleanly after 2 misses instead of clinging to background/other objects!
                    let mut yolo_confirmed_miss = false;
                    if bwd_reanchor_interval > 0 && bwd_idx % bwd_reanchor_interval == 0 {
                        if let (Some(ref dp), Some(cls_id), Some(ref th)) =
                            (&detector_plan, target_class_id, &target_hist)
                        {
                            if let Some((re_box, re_conf, _refresh)) = try_yolo_reanchor(
                                dp,
                                &frame_buf,
                                work_w,
                                work_h,
                                cls_id,
                                th,
                                box_norm,
                                score,
                                true,
                            ) {
                                box_norm = re_box;
                                score = re_conf;
                                bwd_tracker.reanchor(&frame_buf, re_box, false);
                                bwd_yolo_miss_streak = 0;
                                last_verified_bwd_len = backward_kfs.len() + 1;
                            } else {
                                bwd_yolo_miss_streak += 1;
                                if bwd_yolo_miss_streak >= 2 {
                                    yolo_confirmed_miss = true;
                                }
                            }
                        }
                    }

                    if yolo_confirmed_miss {
                        // Trim back to the last YOLO-verified position so zero drift frames remain!
                        backward_kfs.truncate(last_verified_bwd_len);
                        stop_bwd = "lost_target".to_string();
                        done_bwd = true;
                        break;
                    }

                    let cur_area = box_norm.w * box_norm.h;
                    let touches_edge = box_norm.x <= 0.02
                        || box_norm.y <= 0.02
                        || box_norm.x + box_norm.w >= 0.98
                        || box_norm.y + box_norm.h >= 0.98;
                    let exited = in_bounds_ratio < 0.32
                        || (cur_area < init_area * 0.14 && touches_edge)
                        || (touches_edge && score < bwd_score_thresh + 0.08);
                    let appearance_drifted = app_sim < 0.46;

                    if score < bwd_score_thresh || exited || jumped || appearance_drifted {
                        bwd_lost_streak += 1;
                        if bwd_lost_streak >= bwd_max_lost_streak || jumped {
                            while backward_kfs
                                .last()
                                .map(|k| k.confidence < bwd_score_thresh)
                                .unwrap_or(false)
                            {
                                backward_kfs.pop();
                            }
                            stop_bwd = if exited {
                                "left_frame".to_string()
                            } else {
                                "lost_target".to_string()
                            };
                            done_bwd = true;
                            break;
                        }
                        if let Some(last) = backward_kfs.last().cloned() {
                            backward_kfs.push(MosaicKeyframe {
                                time: t,
                                x: last.x,
                                y: last.y,
                                w: last.w,
                                h: last.h,
                                confidence: score.min(bwd_score_thresh - 0.01),
                                is_manual: false,
                                mask_w: None,
                                mask_h: None,
                                mask_bits: None,
                            });
                        }
                    } else {
                        bwd_lost_streak = 0;
                        bwd_prev_box = box_norm;
                        backward_kfs.push(MosaicKeyframe {
                            time: t,
                            x: box_norm.x,
                            y: box_norm.y,
                            w: box_norm.w,
                            h: box_norm.h,
                            confidence: score,
                            is_manual: false,
                            mask_w: None,
                            mask_h: None,
                            mask_bits: None,
                        });
                        if detector_plan.is_none() || target_class_id.is_none() {
                            last_verified_bwd_len = backward_kfs.len();
                        }
                    }

                    if total_frames % 5 == 0 {
                        let _ = app.emit(
                            "ai-track-progress",
                            TrackProgressEvent {
                                status: "running".into(),
                                phase: "backward".into(),
                                current_time: t,
                                frames_processed: total_frames,
                                confidence: score,
                                message: format!(
                                    "[{tier_label}] 向前追溯入画中... 已处理 {total_frames} 帧 (置信度 {:.0}%)",
                                    score * 100.0
                                ),
                            },
                        );
                    }
                }

                cursor_end = chunk_start;
            }

            while backward_kfs
                .last()
                .map(|k| k.confidence < bwd_score_thresh)
                .unwrap_or(false)
            {
                backward_kfs.pop();
            }
            backward_kfs.reverse();
            stop_reason_bwd = Some(stop_bwd);
        }
    }

    // Merge backward + forward keyframes chronologically
    let mut keyframes = Vec::with_capacity(backward_kfs.len() + forward_kfs.len());
    keyframes.extend(backward_kfs);
    keyframes.extend(forward_kfs);
    keyframes.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
    keyframes.dedup_by(|a, b| (a.time - b.time).abs() < 0.005);

    let start_time = keyframes.first().map(|k| k.time).unwrap_or(anchor_time);
    let end_time = keyframes
        .last()
        .map(|k| (k.time + 1.0 / sample_fps).min(if req.total_duration > 0.1 { req.total_duration } else { k.time + 0.1 }))
        .unwrap_or(anchor_time + 0.5);

    let elapsed_ms = started.elapsed().as_millis() as u64;
    let _ = app.emit(
        "ai-track-progress",
        TrackProgressEvent {
            status: "done".into(),
            phase: "forward".into(),
            current_time: end_time,
            frames_processed: total_frames,
            confidence: 1.0,
            message: format!(
                "追踪完成：共 {} 个关键帧，耗时 {:.1}s",
                keyframes.len(),
                elapsed_ms as f64 / 1000.0
            ),
        },
    );

    Ok(TrackResult {
        keyframes,
        start_time,
        end_time,
        stop_reason_forward: stop_reason_fwd,
        stop_reason_backward: stop_reason_bwd,
        frames_processed: total_frames,
        elapsed_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scene_cut_signature_distinguishes_same_vs_cut() {
        let w = 64;
        let h = 36;
        let dark = vec![20u8; w * h * 3];
        let dark_slightly_moved = vec![24u8; w * h * 3];
        let bright = vec![235u8; w * h * 3];

        let s1 = compute_frame_signature(&dark, w, h);
        let s2 = compute_frame_signature(&dark_slightly_moved, w, h);
        let s3 = compute_frame_signature(&bright, w, h);

        assert!(!is_scene_cut(&s1, &s2, false), "small motion should not trigger scene cut");
        assert!(is_scene_cut(&s1, &s3, false), "abrupt shot change must trigger scene cut");
        assert!(is_scene_cut(&s1, &s3, true), "strict backward scene cut must trigger");
    }

    #[test]
    fn test_abrupt_box_jump_guard() {
        let a = NormalizedBox { x: 0.2, y: 0.3, w: 0.15, h: 0.2 };
        let smooth_step = NormalizedBox { x: 0.22, y: 0.31, w: 0.15, h: 0.2 };
        let teleport_other_car = NormalizedBox { x: 0.65, y: 0.32, w: 0.15, h: 0.2 };
        let sudden_scale_blowup = NormalizedBox { x: 0.15, y: 0.2, w: 0.35, h: 0.45 };

        assert!(!is_abrupt_box_jump(a, smooth_step, true));
        assert!(is_abrupt_box_jump(a, teleport_other_car, true));
        assert!(is_abrupt_box_jump(a, sudden_scale_blowup, true));
    }

    #[test]
    fn test_working_dims_even_and_bounded() {
        let (w, h) = compute_working_dims(3840, 2160, 640);
        assert_eq!(w, 640);
        assert_eq!(h, 360);
        assert_eq!(w % 2, 0);
        assert_eq!(h % 2, 0);
        let (w2, h2) = compute_working_dims(3840, 2160, 960);
        assert_eq!(w2, 960);
        assert_eq!(h2, 540);
    }

    #[test]
    fn test_optional_real_yolo_and_vittrack_smoke() {
        let Ok(models_dir) = std::env::var("HDRCUT_TEST_MODELS_DIR") else {
            return;
        };
        let Ok(img_path) = std::env::var("HDRCUT_TEST_IMAGE") else {
            return;
        };
        let det_path = Path::new(&models_dir).join("yolo11n_a.onnx");
        let trk_path = Path::new(&models_dir).join("vittrack.onnx");
        if !det_path.is_file() || !trk_path.is_file() || !Path::new(&img_path).is_file() {
            return;
        }
        let ffmpeg = find_binary("ffmpeg").expect("ffmpeg needed for smoke test");
        let out = std::process::Command::new(&ffmpeg)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                &img_path,
                "-vframes",
                "1",
                "-vf",
                "scale=640:640:force_original_aspect_ratio=decrease:flags=bilinear,pad=640:640:(ow-iw)/2:(oh-ih)/2:color=0x727272",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "pipe:1",
            ])
            .output()
            .expect("ffmpeg failed");
        assert_eq!(out.stdout.len(), 640 * 640 * 3);
        let dets = run_yolo11_on_letterboxed_rgb(&det_path, &out.stdout, 1920.0, 1080.0, 0.25)
            .expect("yolo failed");
        assert!(!dets.is_empty(), "YOLO11n should detect objects on test frame");
        let person = dets.iter().find(|d| d.label == "person").expect("should detect person");
        assert!(person.confidence > 0.5, "person confidence too low: {}", person.confidence);

        // Verify VitTrack locks onto the detected person with high self-consistency score
        let plan = load_tracker(&trk_path).expect("vittrack load failed");
        let mut trk = VitTracker::new(
            plan,
            &out.stdout,
            640,
            640,
            NormalizedBox {
                x: person.x,
                y: person.y * (360.0 / 640.0) + (140.0 / 640.0),
                w: person.w,
                h: person.h * (360.0 / 640.0),
            },
        )
        .expect("vittrack init failed");
        let (b2, score, in_bounds) = trk.update(&out.stdout).expect("vittrack update failed");
        assert!(score > 0.70, "vittrack self-match score too low: {score}");
        assert!(in_bounds > 0.85, "vittrack in_bounds too low: {in_bounds}");
        assert!(b2.w > 0.05 && b2.h > 0.05);
    }

    #[test]
    fn test_benchmark_apple_metal() {
        if std::env::var("HDRCUT_BENCH_METAL").is_err() {
            return;
        }
        let home = std::env::var("HOME").unwrap_or_default();
        let dir = PathBuf::from(&home).join("Library/Application Support/com.hdrcut.app/ai_models");

        // 1. Benchmark YOLO11s & YOLO11x
        for name in ["yolo11s.onnx", "yolo11x.onnx"] {
            let p = dir.join(name);
            if !p.is_file() {
                continue;
            }
            let typed = tract_onnx::onnx()
                .model_for_path(&p)
                .unwrap()
                .with_input_fact(0, InferenceFact::dt_shape(f32::datum_type(), tvec!(1, 3, 640, 640)))
                .unwrap()
                .into_typed()
                .unwrap()
                .into_decluttered()
                .unwrap();

            let input = tract_ndarray::Array4::<f32>::from_elem((1, 3, 640, 640), 0.37f32).into_tensor();

            let t0 = std::time::Instant::now();
            let (cpu_plan, _) = prepare_runnable(typed.clone(), false).unwrap();
            let cpu_load_ms = t0.elapsed().as_millis();
            let cpu_out = cpu_plan.run(tvec!(input.clone().into())).unwrap();
            let t1 = std::time::Instant::now();
            let _ = cpu_plan.run(tvec!(input.clone().into())).unwrap();
            let _ = cpu_plan.run(tvec!(input.clone().into())).unwrap();
            let cpu_ms = t1.elapsed().as_secs_f64() * 1000.0 / 2.0;

            let t2 = std::time::Instant::now();
            let (metal_plan, backend) = prepare_runnable(typed.clone(), true).unwrap();
            let metal_load_ms = t2.elapsed().as_millis();
            let metal_out = metal_plan.run(tvec!(input.clone().into())).unwrap();
            let t3 = std::time::Instant::now();
            let _ = metal_plan.run(tvec!(input.clone().into())).unwrap();
            let _ = metal_plan.run(tvec!(input.clone().into())).unwrap();
            let metal_ms = t3.elapsed().as_secs_f64() * 1000.0 / 2.0;

            let cpu_v = cpu_out[0].to_plain_array_view::<f32>().unwrap();
            let met_v = metal_out[0].to_plain_array_view::<f32>().unwrap();
            let max_diff = cpu_v
                .iter()
                .zip(met_v.iter())
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);

            println!(
                "[BENCH {name}] CPU: load={cpu_load_ms}ms infer={cpu_ms:.1}ms | {backend}: load={metal_load_ms}ms infer={metal_ms:.1}ms | speedup={:.2}x | max_diff={max_diff:.5}",
                cpu_ms / metal_ms.max(0.01)
            );
        }

        // 2. Benchmark VitTrack
        let trk_p = dir.join("vittrack.onnx");
        if trk_p.is_file() {
            let typed = tract_onnx::onnx()
                .model_for_path(&trk_p)
                .unwrap()
                .with_input_fact(0, InferenceFact::dt_shape(f32::datum_type(), tvec!(1, 3, 128, 128)))
                .unwrap()
                .with_input_fact(1, InferenceFact::dt_shape(f32::datum_type(), tvec!(1, 3, 256, 256)))
                .unwrap()
                .into_typed()
                .unwrap()
                .into_decluttered()
                .unwrap();

            let tpl = tract_ndarray::Array4::<f32>::from_elem((1, 3, 128, 128), 0.25f32).into_tensor();
            let sch = tract_ndarray::Array4::<f32>::from_elem((1, 3, 256, 256), 0.25f32).into_tensor();

            let (cpu_plan, _) = prepare_runnable(typed.clone(), false).unwrap();
            let _ = cpu_plan.run(tvec!(tpl.clone().into(), sch.clone().into())).unwrap();
            let t1 = std::time::Instant::now();
            for _ in 0..10 {
                let _ = cpu_plan.run(tvec!(tpl.clone().into(), sch.clone().into())).unwrap();
            }
            let cpu_ms = t1.elapsed().as_secs_f64() * 1000.0 / 10.0;

            let (metal_plan, backend) = prepare_runnable(typed.clone(), true).unwrap();
            let _ = metal_plan.run(tvec!(tpl.clone().into(), sch.clone().into())).unwrap();
            let t2 = std::time::Instant::now();
            for _ in 0..10 {
                let _ = metal_plan.run(tvec!(tpl.clone().into(), sch.clone().into())).unwrap();
            }
            let metal_ms = t2.elapsed().as_secs_f64() * 1000.0 / 10.0;

            println!(
                "[BENCH vittrack.onnx] CPU: infer={cpu_ms:.2}ms | {backend}: infer={metal_ms:.2}ms | speedup={:.2}x",
                cpu_ms / metal_ms.max(0.01)
            );
        }
    }
}
