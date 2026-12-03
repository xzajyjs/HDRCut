use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager};
use tokio::process::Command;

use crate::updater::detect_proxy_arg;

pub const TRACKER_FILENAME: &str = "vittrack.onnx";
pub const SAM2_DIRNAME: &str = "sam21_tiny";
pub const TEXT_SEARCH_DIRNAME: &str = "text_search";

pub const SAM2_APPROX_TOTAL_BYTES: u64 = 83_180_000; // ~79.3 MB
pub const TEXT_SEARCH_APPROX_TOTAL_BYTES: u64 = 179_800_000; // ~171.5 MB

pub struct BundleFileSpec {
    pub filename: &'static str,
    pub approx_bytes: u64,
    pub min_valid_bytes: u64,
    pub urls: &'static [&'static str],
}

pub const SAM2_BUNDLE_FILES: &[BundleFileSpec] = &[
    BundleFileSpec {
        filename: "constants.json",
        approx_bytes: 9_800,
        min_valid_bytes: 1_000,
        urls: &[
            "https://huggingface.co/diffusionstudio/sam2.1-tiny-video-onnx-fp16/resolve/main/constants.json",
            "https://hf-mirror.com/diffusionstudio/sam2.1-tiny-video-onnx-fp16/resolve/main/constants.json",
        ],
    },
    BundleFileSpec {
        filename: "pointer_tpos.onnx",
        approx_bytes: 34_300,
        min_valid_bytes: 10_000,
        urls: &[
            "https://huggingface.co/diffusionstudio/sam2.1-tiny-video-onnx-fp16/resolve/main/onnx/pointer_tpos.onnx",
            "https://hf-mirror.com/diffusionstudio/sam2.1-tiny-video-onnx-fp16/resolve/main/onnx/pointer_tpos.onnx",
        ],
    },
    BundleFileSpec {
        filename: "memory_encoder.onnx",
        approx_bytes: 2_810_000,
        min_valid_bytes: 1_500_000,
        urls: &[
            "https://huggingface.co/diffusionstudio/sam2.1-tiny-video-onnx-fp16/resolve/main/onnx/memory_encoder.onnx",
            "https://hf-mirror.com/diffusionstudio/sam2.1-tiny-video-onnx-fp16/resolve/main/onnx/memory_encoder.onnx",
        ],
    },
    BundleFileSpec {
        filename: "mask_decoder.onnx",
        approx_bytes: 8_900_000,
        min_valid_bytes: 5_000_000,
        urls: &[
            "https://huggingface.co/diffusionstudio/sam2.1-tiny-video-onnx-fp16/resolve/main/onnx/mask_decoder.onnx",
            "https://hf-mirror.com/diffusionstudio/sam2.1-tiny-video-onnx-fp16/resolve/main/onnx/mask_decoder.onnx",
        ],
    },
    BundleFileSpec {
        filename: "memory_attention.onnx",
        approx_bytes: 13_040_000,
        min_valid_bytes: 8_000_000,
        urls: &[
            "https://huggingface.co/diffusionstudio/sam2.1-tiny-video-onnx-fp16/resolve/main/onnx/memory_attention.onnx",
            "https://hf-mirror.com/diffusionstudio/sam2.1-tiny-video-onnx-fp16/resolve/main/onnx/memory_attention.onnx",
        ],
    },
    BundleFileSpec {
        filename: "vision_encoder.onnx",
        approx_bytes: 58_390_000,
        min_valid_bytes: 40_000_000,
        urls: &[
            "https://huggingface.co/diffusionstudio/sam2.1-tiny-video-onnx-fp16/resolve/main/onnx/vision_encoder.onnx",
            "https://hf-mirror.com/diffusionstudio/sam2.1-tiny-video-onnx-fp16/resolve/main/onnx/vision_encoder.onnx",
        ],
    },
];

pub const TEXT_SEARCH_BUNDLE_FILES: &[BundleFileSpec] = &[
    BundleFileSpec {
        filename: "vocab.json",
        approx_bytes: 863_000,
        min_valid_bytes: 400_000,
        urls: &[
            "https://huggingface.co/Xenova/clip-vit-base-patch32/resolve/main/vocab.json",
            "https://hf-mirror.com/Xenova/clip-vit-base-patch32/resolve/main/vocab.json",
        ],
    },
    BundleFileSpec {
        filename: "merges.txt",
        approx_bytes: 525_000,
        min_valid_bytes: 200_000,
        urls: &[
            "https://huggingface.co/Xenova/clip-vit-base-patch32/resolve/main/merges.txt",
            "https://hf-mirror.com/Xenova/clip-vit-base-patch32/resolve/main/merges.txt",
        ],
    },
    BundleFileSpec {
        filename: "yolov8s-worldv2.onnx",
        approx_bytes: 51_140_000,
        min_valid_bytes: 35_000_000,
        urls: &[
            "https://huggingface.co/Instemic/yolo-world-onnx/resolve/main/yolov8s-worldv2.onnx",
            "https://hf-mirror.com/Instemic/yolo-world-onnx/resolve/main/yolov8s-worldv2.onnx",
        ],
    },
    BundleFileSpec {
        filename: "clip_text_fp16.onnx",
        approx_bytes: 127_340_000,
        min_valid_bytes: 90_000_000,
        urls: &[
            "https://huggingface.co/Xenova/clip-vit-base-patch32/resolve/main/onnx/text_model_fp16.onnx",
            "https://hf-mirror.com/Xenova/clip-vit-base-patch32/resolve/main/onnx/text_model_fp16.onnx",
        ],
    },
];

#[derive(Debug, Clone, Copy)]
pub struct AiModelSpec {
    pub id: &'static str,
    pub filename: &'static str,
    pub tier_rank: u8,
    pub approx_bytes: u64,
    pub min_valid_bytes: u64,
    /// 5 = fastest, 1 = slowest
    pub speed_rating: u8,
    /// 2 = basic, 5 = studio-grade highest precision
    pub accuracy_rating: u8,
    /// Tracking sampling FPS used when this model tier is active
    pub sample_fps: f64,
    /// Periodic YOLO + appearance Re-ID re-anchoring interval in frames (0 = pure VitTrack)
    pub reanchor_interval: usize,
    /// Working tracking frame width (higher = sharper small-object tracking)
    pub work_width: u32,
    pub urls: &'static [&'static str],
}

pub const MODEL_CATALOG: &[AiModelSpec] = &[
    AiModelSpec {
        id: "yolo11n",
        filename: "yolo11n.onnx",
        tier_rank: 1,
        approx_bytes: 10_720_346,
        min_valid_bytes: 5_000_000,
        speed_rating: 5,
        accuracy_rating: 2,
        sample_fps: 12.0,
        reanchor_interval: 0,
        work_width: 640,
        urls: &[
            "https://huggingface.co/giangndm/yolo11-onnx/resolve/main/yolo11n_640.onnx",
            "https://hf-mirror.com/giangndm/yolo11-onnx/resolve/main/yolo11n_640.onnx",
            "https://huggingface.co/booknerd/yolov11/resolve/main/yolo11n.onnx",
            "https://hf-mirror.com/booknerd/yolov11/resolve/main/yolo11n.onnx",
        ],
    },
    AiModelSpec {
        id: "yolo11s",
        filename: "yolo11s.onnx",
        tier_rank: 2,
        approx_bytes: 38_031_000,
        min_valid_bytes: 20_000_000,
        speed_rating: 4,
        accuracy_rating: 3,
        sample_fps: 15.0,
        reanchor_interval: 15,
        work_width: 640,
        urls: &[
            "https://huggingface.co/giangndm/yolo11-onnx/resolve/main/yolo11s_640.onnx",
            "https://hf-mirror.com/giangndm/yolo11-onnx/resolve/main/yolo11s_640.onnx",
            "https://huggingface.co/unileon-robotics/YOLO11-ONNX/resolve/main/dynamic/yolo11s.onnx",
            "https://hf-mirror.com/unileon-robotics/YOLO11-ONNX/resolve/main/dynamic/yolo11s.onnx",
        ],
    },
    AiModelSpec {
        id: "yolo11m",
        filename: "yolo11m.onnx",
        tier_rank: 3,
        approx_bytes: 80_645_000,
        min_valid_bytes: 50_000_000,
        speed_rating: 3,
        accuracy_rating: 4,
        sample_fps: 18.0,
        reanchor_interval: 10,
        work_width: 768,
        urls: &[
            "https://huggingface.co/giangndm/yolo11-onnx/resolve/main/yolo11m_640.onnx",
            "https://hf-mirror.com/giangndm/yolo11-onnx/resolve/main/yolo11m_640.onnx",
            "https://huggingface.co/unileon-robotics/YOLO11-ONNX/resolve/main/dynamic/yolo11m.onnx",
            "https://hf-mirror.com/unileon-robotics/YOLO11-ONNX/resolve/main/dynamic/yolo11m.onnx",
        ],
    },
    AiModelSpec {
        id: "yolo11l",
        filename: "yolo11l.onnx",
        tier_rank: 4,
        approx_bytes: 101_700_000,
        min_valid_bytes: 70_000_000,
        speed_rating: 2,
        accuracy_rating: 5,
        sample_fps: 20.0,
        reanchor_interval: 6,
        work_width: 832,
        urls: &[
            "https://huggingface.co/giangndm/yolo11-onnx/resolve/main/yolo11l_640.onnx",
            "https://hf-mirror.com/giangndm/yolo11-onnx/resolve/main/yolo11l_640.onnx",
            "https://huggingface.co/unileon-robotics/YOLO11-ONNX/resolve/main/dynamic/yolo11l.onnx",
            "https://hf-mirror.com/unileon-robotics/YOLO11-ONNX/resolve/main/dynamic/yolo11l.onnx",
        ],
    },
    AiModelSpec {
        id: "yolo11x",
        filename: "yolo11x.onnx",
        tier_rank: 5,
        approx_bytes: 228_010_000,
        min_valid_bytes: 150_000_000,
        speed_rating: 1,
        accuracy_rating: 5,
        sample_fps: 24.0,
        reanchor_interval: 4,
        work_width: 960,
        urls: &[
            "https://huggingface.co/giangndm/yolo11-onnx/resolve/main/yolo11x_640.onnx",
            "https://hf-mirror.com/giangndm/yolo11-onnx/resolve/main/yolo11x_640.onnx",
            "https://huggingface.co/unileon-robotics/YOLO11-ONNX/resolve/main/dynamic/yolo11x.onnx",
            "https://hf-mirror.com/unileon-robotics/YOLO11-ONNX/resolve/main/dynamic/yolo11x.onnx",
        ],
    },
];

pub fn get_model_spec(model_id: &str) -> Option<&'static AiModelSpec> {
    let norm = model_id.trim().to_lowercase();
    MODEL_CATALOG.iter().find(|m| m.id == norm)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiModelItemStatus {
    pub id: String,
    pub filename: String,
    pub tier_rank: u8,
    pub installed: bool,
    pub size_bytes: u64,
    pub approx_bytes: u64,
    pub speed_rating: u8,
    pub accuracy_rating: u8,
    pub sample_fps: f64,
    pub reanchor_interval: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiModelStatus {
    /// True if at least one YOLO11 detector tier is installed
    pub detector_ready: bool,
    /// True if SAM 2.1 Tiny (primary v2.1 tracker) or legacy VitTrack is installed
    pub tracker_ready: bool,
    /// True if SAM 2.1 Hiera-Tiny full memory-bank video tracker is installed
    pub sam2_ready: bool,
    pub sam2_size_bytes: u64,
    pub sam2_approx_bytes: u64,
    /// True if CLIP ViT-B/32 + YOLOv8s-World v2 open-vocabulary text search bundle is installed
    pub text_search_ready: bool,
    pub text_search_size_bytes: u64,
    pub text_search_approx_bytes: u64,
    pub detector_size_bytes: u64,
    pub tracker_size_bytes: u64,
    pub total_size_bytes: u64,
    pub models_dir: String,
    pub ai_backend: String,
    pub models: Vec<AiModelItemStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiModelProgressEvent {
    pub status: String, // "downloading" | "verifying" | "done" | "error" | "cancelled"
    pub model: String,  // "yolo11n" | "yolo11s" | ... | "tracker" | "all"
    pub percent: f64,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub message: String,
}

/// Validate downloaded file header/content according to target file extension.
/// `.json` files (e.g. `constants.json`, `vocab.json`) legitimately start with `{` and are parsed as JSON;
/// `.txt` and binary `.onnx` files reject HTML (`<`) and JSON API error bodies (`{`).
fn validate_downloaded_payload(dest: &Path, part_path: &Path) -> Result<(), String> {
    let ext = dest
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "json" {
        let bytes =
            std::fs::read(part_path).map_err(|e| format!("无法读取已下载 JSON 文件: {e}"))?;
        let trimmed = bytes
            .iter()
            .copied()
            .find(|b| !b.is_ascii_whitespace())
            .unwrap_or(b'<');
        if trimmed == b'<' {
            return Err("返回了无效网页内容".to_string());
        }
        let parsed: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| "返回了无效 JSON 内容".to_string())?;
        if let Some(obj) = parsed.as_object() {
            if obj.len() <= 2 && obj.contains_key("error") {
                return Err("镜像返回了错误响应".to_string());
            }
        }
        return Ok(());
    }

    use std::io::Read;
    let mut file =
        std::fs::File::open(part_path).map_err(|e| format!("无法读取已下载文件: {e}"))?;
    let mut head = [0u8; 512];
    let n = file.read(&mut head).unwrap_or(0);
    let first_non_ws = head[..n]
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace())
        .unwrap_or(b'<');
    if first_non_ws == b'<' || first_non_ws == b'{' {
        return Err("返回了无效网页内容".to_string());
    }
    Ok(())
}

pub struct AiModelDownloader {
    cancel_flag: Arc<AtomicBool>,
    in_progress: Arc<AtomicBool>,
}

impl AiModelDownloader {
    pub fn new() -> Self {
        Self {
            cancel_flag: Arc::new(AtomicBool::new(false)),
            in_progress: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    pub fn models_dir(app: &AppHandle) -> Result<PathBuf, String> {
        let base = app
            .path()
            .app_data_dir()
            .map_err(|e| format!("无法获取应用数据目录: {e}"))?;
        Ok(base.join("ai_models"))
    }

    pub fn tracker_path(app: &AppHandle) -> Result<PathBuf, String> {
        Ok(Self::models_dir(app)?.join(TRACKER_FILENAME))
    }

    pub fn sam2_dir(app: &AppHandle) -> Result<PathBuf, String> {
        Ok(Self::models_dir(app)?.join(SAM2_DIRNAME))
    }

    pub fn text_search_dir(app: &AppHandle) -> Result<PathBuf, String> {
        Ok(Self::models_dir(app)?.join(TEXT_SEARCH_DIRNAME))
    }

    fn inspect_bundle(dir: &Path, specs: &[BundleFileSpec]) -> (bool, u64) {
        let mut all_ok = true;
        let mut total = 0u64;
        for f in specs {
            let p = dir.join(f.filename);
            let sz = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            total += sz;
            if sz < f.min_valid_bytes {
                all_ok = false;
            }
        }
        (all_ok, total)
    }

    /// Resolve a detector model path & spec: uses `preferred_id` if installed, otherwise falls back
    /// to the first installed model in the catalog.
    pub fn resolve_detector(
        app: &AppHandle,
        preferred_id: Option<&str>,
    ) -> Result<(PathBuf, &'static AiModelSpec), String> {
        let dir = Self::models_dir(app)?;
        if let Some(pid) = preferred_id {
            if let Some(spec) = get_model_spec(pid) {
                let p = dir.join(spec.filename);
                if p.is_file()
                    && std::fs::metadata(&p)
                        .map(|m| m.len() >= 1_000_000)
                        .unwrap_or(false)
                {
                    return Ok((p, spec));
                }
            }
        }
        // Fallback: pick any installed model
        for spec in MODEL_CATALOG {
            let p = dir.join(spec.filename);
            if p.is_file()
                && std::fs::metadata(&p)
                    .map(|m| m.len() >= 1_000_000)
                    .unwrap_or(false)
            {
                return Ok((p, spec));
            }
        }
        Err("尚未下载任何 AI 物体识别模型，请在「模型管理」中选择并下载模型".to_string())
    }

    pub fn get_status(app: &AppHandle) -> Result<AiModelStatus, String> {
        let dir = Self::models_dir(app)?;
        let trk = dir.join(TRACKER_FILENAME);
        let trk_size = std::fs::metadata(&trk).map(|m| m.len()).unwrap_or(0);
        let legacy_tracker_ready = trk_size > 200_000;

        let (sam2_ready, sam2_size_bytes) =
            Self::inspect_bundle(&dir.join(SAM2_DIRNAME), SAM2_BUNDLE_FILES);
        let (text_search_ready, text_search_size_bytes) =
            Self::inspect_bundle(&dir.join(TEXT_SEARCH_DIRNAME), TEXT_SEARCH_BUNDLE_FILES);

        let mut models = Vec::with_capacity(MODEL_CATALOG.len());
        let mut detector_total = 0u64;
        let mut any_detector = false;

        for spec in MODEL_CATALOG {
            let p = dir.join(spec.filename);
            let sz = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            let installed = sz >= 1_000_000;
            if installed {
                any_detector = true;
                detector_total += sz;
            }
            models.push(AiModelItemStatus {
                id: spec.id.to_string(),
                filename: spec.filename.to_string(),
                tier_rank: spec.tier_rank,
                installed,
                size_bytes: sz,
                approx_bytes: spec.approx_bytes,
                speed_rating: spec.speed_rating,
                accuracy_rating: spec.accuracy_rating,
                sample_fps: spec.sample_fps,
                reanchor_interval: spec.reanchor_interval,
            });
        }

        let tracker_ready = sam2_ready || legacy_tracker_ready;
        let total_size_bytes =
            detector_total + trk_size + sam2_size_bytes + text_search_size_bytes;

        Ok(AiModelStatus {
            detector_ready: any_detector,
            tracker_ready,
            sam2_ready,
            sam2_size_bytes,
            sam2_approx_bytes: SAM2_APPROX_TOTAL_BYTES,
            text_search_ready,
            text_search_size_bytes,
            text_search_approx_bytes: TEXT_SEARCH_APPROX_TOTAL_BYTES,
            detector_size_bytes: detector_total,
            tracker_size_bytes: trk_size,
            total_size_bytes,
            models_dir: dir.to_string_lossy().to_string(),
            ai_backend: crate::ai_tracker::active_ai_backend(),
            models,
        })
    }

    /// Download a specific model tier (default `"yolo11n"`) plus shared `vittrack.onnx` if missing.
    pub async fn download_model(
        &self,
        app: &AppHandle,
        model_id: &str,
    ) -> Result<AiModelStatus, String> {
        if self.in_progress.swap(true, Ordering::SeqCst) {
            return Err("已有 AI 模型正在下载中，请稍候".to_string());
        }
        self.cancel_flag.store(false, Ordering::SeqCst);

        let result = self.download_model_inner(app, model_id).await;
        self.in_progress.store(false, Ordering::SeqCst);
        result
    }

    async fn download_bundle(
        &self,
        app: &AppHandle,
        bundle_id: &str,
        bundle_label: &str,
        target_dir: &Path,
        specs: &[BundleFileSpec],
        pct_start: f64,
        pct_end: f64,
        proxy: Option<&str>,
    ) -> Result<(), String> {
        std::fs::create_dir_all(target_dir)
            .map_err(|e| format!("无法创建 {} 模型目录: {e}", bundle_label))?;
        let total_bytes: u64 = specs.iter().map(|s| s.approx_bytes).sum::<u64>().max(1);
        let mut acc_bytes = 0u64;

        for (i, f) in specs.iter().enumerate() {
            let dest = target_dir.join(f.filename);
            let cur_sz = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
            let f_start = pct_start + (pct_end - pct_start) * (acc_bytes as f64 / total_bytes as f64);
            acc_bytes += f.approx_bytes;
            let f_end = pct_start + (pct_end - pct_start) * (acc_bytes as f64 / total_bytes as f64);
            if cur_sz >= f.min_valid_bytes {
                continue;
            }
            let display = format!("{bundle_label} [{}/{}] {}", i + 1, specs.len(), f.filename);
            self.download_with_mirrors(
                app,
                bundle_id,
                &display,
                f.urls,
                &dest,
                f.approx_bytes,
                f.min_valid_bytes,
                f_start,
                f_end,
                proxy,
                false,
            )
            .await?;
        }
        Ok(())
    }

    async fn download_model_inner(
        &self,
        app: &AppHandle,
        model_id: &str,
    ) -> Result<AiModelStatus, String> {
        let dir = Self::models_dir(app)?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建模型缓存目录: {e}"))?;

        let status = Self::get_status(app)?;
        let proxy = detect_proxy_arg().await;

        // Dedicated v2.1 bundles: SAM 2.1 Tiny & Text Semantic Search
        if model_id == "sam21_tiny" || model_id == "tracker" {
            if !status.sam2_ready {
                self.download_bundle(
                    app,
                    "sam21_tiny",
                    "SAM 2.1 Tiny",
                    &dir.join(SAM2_DIRNAME),
                    SAM2_BUNDLE_FILES,
                    0.0,
                    98.0,
                    proxy.as_deref(),
                )
                .await?;
            }
            let final_status = Self::get_status(app)?;
            let _ = app.emit(
                "ai-model-progress",
                AiModelProgressEvent {
                    status: "done".into(),
                    model: "sam21_tiny".into(),
                    percent: 100.0,
                    downloaded_bytes: final_status.sam2_size_bytes,
                    total_bytes: final_status.sam2_size_bytes,
                    message: "SAM 2.1 Tiny 记忆追踪模型已就绪".into(),
                },
            );
            return Ok(final_status);
        }

        if model_id == "text_search" {
            if !status.text_search_ready {
                self.download_bundle(
                    app,
                    "text_search",
                    "语义查找 (CLIP + YOLO-World)",
                    &dir.join(TEXT_SEARCH_DIRNAME),
                    TEXT_SEARCH_BUNDLE_FILES,
                    0.0,
                    98.0,
                    proxy.as_deref(),
                )
                .await?;
            }
            let final_status = Self::get_status(app)?;
            let _ = app.emit(
                "ai-model-progress",
                AiModelProgressEvent {
                    status: "done".into(),
                    model: "text_search".into(),
                    percent: 100.0,
                    downloaded_bytes: final_status.text_search_size_bytes,
                    total_bytes: final_status.text_search_size_bytes,
                    message: "首帧文字语义查找模型已就绪".into(),
                },
            );
            return Ok(final_status);
        }

        let spec = get_model_spec(model_id)
            .ok_or_else(|| format!("未知 AI 模型 ID: {model_id}"))?;

        let need_sam2 = !status.sam2_ready;
        let need_detector = !status
            .models
            .iter()
            .any(|m| m.id == spec.id && m.installed);

        if !need_sam2 && !need_detector {
            let _ = app.emit(
                "ai-model-progress",
                AiModelProgressEvent {
                    status: "done".into(),
                    model: model_id.into(),
                    percent: 100.0,
                    downloaded_bytes: status.total_size_bytes,
                    total_bytes: status.total_size_bytes,
                    message: format!("模型 {} 已就绪", model_id.to_uppercase()),
                },
            );
            return Ok(status);
        }

        if need_sam2 {
            self.download_bundle(
                app,
                "sam21_tiny",
                "SAM 2.1 Tiny",
                &dir.join(SAM2_DIRNAME),
                SAM2_BUNDLE_FILES,
                0.0,
                if need_detector { 62.0 } else { 98.0 },
                proxy.as_deref(),
            )
            .await?;
        }

        if need_detector {
            let dest = dir.join(spec.filename);
            let label = format!(
                "{} (~{:.1} MB)",
                spec.id.to_uppercase(),
                spec.approx_bytes as f64 / (1024.0 * 1024.0)
            );
            self.download_with_mirrors(
                app,
                spec.id,
                &label,
                spec.urls,
                &dest,
                spec.approx_bytes,
                spec.min_valid_bytes,
                if need_sam2 { 62.0 } else { 0.0 },
                98.0,
                proxy.as_deref(),
                true,
            )
            .await?;
        }

        let final_status = Self::get_status(app)?;
        let _ = app.emit(
            "ai-model-progress",
            AiModelProgressEvent {
                status: "done".into(),
                model: model_id.into(),
                percent: 100.0,
                downloaded_bytes: final_status.total_size_bytes,
                total_bytes: final_status.total_size_bytes,
                message: format!("{} 下载完成并已就绪", model_id.to_uppercase()),
            },
        );
        Ok(final_status)
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_with_mirrors(
        &self,
        app: &AppHandle,
        model_key: &str,
        display_name: &str,
        urls: &[&str],
        dest: &Path,
        approx_bytes: u64,
        min_valid_bytes: u64,
        pct_start: f64,
        pct_end: f64,
        proxy: Option<&str>,
        validate_yolo_onnx: bool,
    ) -> Result<(), String> {
        let mut last_err = String::new();
        let part_path = dest.with_extension("part");

        for (idx, url) in urls.iter().enumerate() {
            if self.cancel_flag.load(Ordering::SeqCst) {
                let _ = std::fs::remove_file(&part_path);
                let _ = app.emit(
                    "ai-model-progress",
                    AiModelProgressEvent {
                        status: "cancelled".into(),
                        model: model_key.into(),
                        percent: pct_start,
                        downloaded_bytes: 0,
                        total_bytes: approx_bytes,
                        message: "已取消模型下载".into(),
                    },
                );
                return Err("已取消模型下载".to_string());
            }

            let _ = std::fs::remove_file(&part_path);
            let _ = app.emit(
                "ai-model-progress",
                AiModelProgressEvent {
                    status: "downloading".into(),
                    model: model_key.into(),
                    percent: pct_start,
                    downloaded_bytes: 0,
                    total_bytes: approx_bytes,
                    message: format!(
                        "正在下载 {}（线路 {}/{}）...",
                        display_name,
                        idx + 1,
                        urls.len()
                    ),
                },
            );

            let mut cmd = Command::new("curl");
            cmd.args([
                "-fSL",
                "--connect-timeout",
                "15",
                "--max-time",
                "900",
                "--retry",
                "1",
                "-o",
                &part_path.to_string_lossy(),
                url,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

            if let Some(p) = proxy {
                cmd.args(["--proxy", p]);
            }

            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x08000000);
            }

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    last_err = format!("无法启动 curl: {e}");
                    continue;
                }
            };

            loop {
                if self.cancel_flag.load(Ordering::SeqCst) {
                    let _ = child.kill().await;
                    let _ = std::fs::remove_file(&part_path);
                    let _ = app.emit(
                        "ai-model-progress",
                        AiModelProgressEvent {
                            status: "cancelled".into(),
                            model: model_key.into(),
                            percent: pct_start,
                            downloaded_bytes: 0,
                            total_bytes: approx_bytes,
                            message: "已取消模型下载".into(),
                        },
                    );
                    return Err("已取消模型下载".to_string());
                }

                match child.try_wait() {
                    Ok(Some(status)) => {
                        if status.success() {
                            let sz = std::fs::metadata(&part_path)
                                .map(|m| m.len())
                                .unwrap_or(0);
                            if sz >= min_valid_bytes {
                                if let Err(reason) = validate_downloaded_payload(dest, &part_path) {
                                    last_err = format!("线路 {} {}", idx + 1, reason);
                                    let _ = std::fs::remove_file(&part_path);
                                    break;
                                }
                                let _ = app.emit(
                                    "ai-model-progress",
                                    AiModelProgressEvent {
                                        status: "verifying".into(),
                                        model: model_key.into(),
                                        percent: pct_end,
                                        downloaded_bytes: sz,
                                        total_bytes: sz,
                                        message: format!("正在校验 {}...", display_name),
                                    },
                                );
                                if validate_yolo_onnx {
                                    // Validate YOLO/VitTrack ONNX graph compatibility with tract-onnx before finalizing
                                    let check_kind = if model_key == "tracker" {
                                        "tracker"
                                    } else {
                                        "detector"
                                    };
                                    let part_clone = part_path.clone();
                                    let check_res = tokio::task::spawn_blocking(move || {
                                        crate::ai_tracker::validate_onnx_model(
                                            check_kind,
                                            &part_clone,
                                        )
                                    })
                                    .await
                                    .map_err(|e| format!("校验线程异常: {e}"))?;

                                    if let Err(ve) = check_res {
                                        last_err = format!("线路 {} 模型校验不兼容: {ve}", idx + 1);
                                        let _ = std::fs::remove_file(&part_path);
                                        break;
                                    }
                                }

                                std::fs::rename(&part_path, dest)
                                    .map_err(|e| format!("保存模型文件失败: {e}"))?;
                                return Ok(());
                            } else {
                                last_err = format!(
                                    "线路 {} 下载文件不完整 ({} bytes)",
                                    idx + 1,
                                    sz
                                );
                                let _ = std::fs::remove_file(&part_path);
                            }
                        } else {
                            last_err =
                                format!("线路 {} 下载失败 (exit {:?})", idx + 1, status.code());
                            let _ = std::fs::remove_file(&part_path);
                        }
                        break;
                    }
                    Ok(None) => {
                        let cur = std::fs::metadata(&part_path)
                            .map(|m| m.len())
                            .unwrap_or(0);
                        let frac = (cur as f64 / approx_bytes.max(1) as f64).clamp(0.0, 0.98);
                        let pct = pct_start + (pct_end - pct_start) * frac;
                        let _ = app.emit(
                            "ai-model-progress",
                            AiModelProgressEvent {
                                status: "downloading".into(),
                                model: model_key.into(),
                                percent: pct,
                                downloaded_bytes: cur,
                                total_bytes: approx_bytes,
                                message: format!(
                                    "正在下载 {} ({:.1} / {:.1} MB)...",
                                    display_name,
                                    cur as f64 / (1024.0 * 1024.0),
                                    approx_bytes as f64 / (1024.0 * 1024.0)
                                ),
                            },
                        );
                        tokio::time::sleep(std::time::Duration::from_millis(220)).await;
                    }
                    Err(e) => {
                        last_err = format!("监控下载进程失败: {e}");
                        let _ = std::fs::remove_file(&part_path);
                        break;
                    }
                }
            }
        }

        let hint = if validate_yolo_onnx {
            "可检查网络/代理或使用「本地导入 .onnx」"
        } else {
            "可检查网络/代理后重试"
        };
        let err_msg = format!(
            "下载 {} 失败（已尝试全部镜像）：{}。{}",
            display_name, last_err, hint
        );
        let _ = app.emit(
            "ai-model-progress",
            AiModelProgressEvent {
                status: "error".into(),
                model: model_key.into(),
                percent: 0.0,
                downloaded_bytes: 0,
                total_bytes: approx_bytes,
                message: err_msg.clone(),
            },
        );
        Err(err_msg)
    }

    pub fn delete_model(app: &AppHandle, model_id: &str) -> Result<AiModelStatus, String> {
        let dir = Self::models_dir(app)?;
        if model_id == "sam21_tiny" {
            let sam_dir = dir.join(SAM2_DIRNAME);
            if sam_dir.is_dir() {
                std::fs::remove_dir_all(&sam_dir)
                    .map_err(|e| format!("删除 SAM 2.1 模型目录失败: {e}"))?;
            }
            crate::sam2_tracker::clear_cached_sam2();
            return Self::get_status(app);
        }
        if model_id == "text_search" {
            let txt_dir = dir.join(TEXT_SEARCH_DIRNAME);
            if txt_dir.is_dir() {
                std::fs::remove_dir_all(&txt_dir)
                    .map_err(|e| format!("删除语义查找模型目录失败: {e}"))?;
            }
            crate::text_search::clear_cached_text_search();
            return Self::get_status(app);
        }

        let target = if model_id == "tracker" {
            dir.join(TRACKER_FILENAME)
        } else {
            let spec = get_model_spec(model_id)
                .ok_or_else(|| format!("未知 AI 模型 ID: {model_id}"))?;
            dir.join(spec.filename)
        };

        if target.is_file() {
            std::fs::remove_file(&target).map_err(|e| format!("删除模型文件失败: {e}"))?;
        }
        // Also remove any leftover .part file
        let _ = std::fs::remove_file(target.with_extension("onnx.part"));
        let _ = std::fs::remove_file(target.with_extension("part"));
        crate::ai_tracker::clear_cached_models();
        Self::get_status(app)
    }

    pub fn import_local_model(
        app: &AppHandle,
        model_kind: &str,
        source_path: &str,
    ) -> Result<AiModelStatus, String> {
        let src = Path::new(source_path);
        if !src.is_file() {
            return Err(format!("文件不存在: {source_path}"));
        }
        let meta = std::fs::metadata(src).map_err(|e| format!("无法读取文件: {e}"))?;
        if meta.len() < 100_000 {
            return Err("所选文件过小，不是有效的 ONNX 模型".to_string());
        }

        let dir = Self::models_dir(app)?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建模型缓存目录: {e}"))?;

        let (dest, validate_kind) = if model_kind == "tracker" {
            (dir.join(TRACKER_FILENAME), "tracker")
        } else if model_kind == "detector" {
            (dir.join("yolo11n.onnx"), "detector")
        } else if let Some(spec) = get_model_spec(model_kind) {
            (dir.join(spec.filename), "detector")
        } else {
            return Err(format!("未知模型类型: {model_kind}"));
        };

        crate::ai_tracker::validate_onnx_model(validate_kind, src)?;

        std::fs::copy(src, &dest).map_err(|e| format!("复制模型文件失败: {e}"))?;
        crate::ai_tracker::clear_cached_models();
        Self::get_status(app)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_model_catalog_has_5_ordered_tiers() {
        assert_eq!(MODEL_CATALOG.len(), 5);
        for (idx, m) in MODEL_CATALOG.iter().enumerate() {
            assert_eq!(m.tier_rank as usize, idx + 1);
            assert!(!m.urls.is_empty());
            if idx > 0 {
                assert!(m.approx_bytes > MODEL_CATALOG[idx - 1].approx_bytes);
                assert!(m.speed_rating < MODEL_CATALOG[idx - 1].speed_rating);
                assert!(m.accuracy_rating >= MODEL_CATALOG[idx - 1].accuracy_rating);
            }
        }
        assert_eq!(get_model_spec("yolo11m").unwrap().reanchor_interval, 10);
        assert_eq!(get_model_spec("yolo11x").unwrap().sample_fps, 24.0);
    }

    #[test]
    fn test_validate_downloaded_payload_accepts_json_and_rejects_html() {
        let tmp = std::env::temp_dir().join("hdrcut_test_dl_validate");
        let _ = std::fs::create_dir_all(&tmp);

        // Valid constants.json starting with '{' must pass
        let json_part = tmp.join("constants.part");
        let json_dest = tmp.join("constants.json");
        std::fs::write(&json_part, r#"{"maskmem_tpos_enc": [0.1, 0.2]}"#).unwrap();
        assert!(validate_downloaded_payload(&json_dest, &json_part).is_ok());

        // HTML error page disguised as .json must fail
        std::fs::write(&json_part, "<!DOCTYPE html><html>404</html>").unwrap();
        assert!(validate_downloaded_payload(&json_dest, &json_part).is_err());

        // API error JSON disguised as .json must fail
        std::fs::write(&json_part, r#"{"error": "Repository not found"}"#).unwrap();
        assert!(validate_downloaded_payload(&json_dest, &json_part).is_err());

        // Valid merges.txt must pass, HTML must fail
        let txt_part = tmp.join("merges.part");
        let txt_dest = tmp.join("merges.txt");
        std::fs::write(&txt_part, "#version: 0.2\ni n\n").unwrap();
        assert!(validate_downloaded_payload(&txt_dest, &txt_part).is_ok());
        std::fs::write(&txt_part, "<html>blocked</html>").unwrap();
        assert!(validate_downloaded_payload(&txt_dest, &txt_part).is_err());

        // Binary ONNX must pass, HTML/JSON must fail
        let onnx_part = tmp.join("model.part");
        let onnx_dest = tmp.join("model.onnx");
        std::fs::write(&onnx_part, [0x08u8, 0x09, 0x12, 0x07, b'p', b'y', b't', b'o']).unwrap();
        assert!(validate_downloaded_payload(&onnx_dest, &onnx_part).is_ok());
        std::fs::write(&onnx_part, r#"{"error":"unauthorized"}"#).unwrap();
        assert!(validate_downloaded_payload(&onnx_dest, &onnx_part).is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
