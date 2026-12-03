use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager};
use tokio::process::Command;

use crate::updater::detect_proxy_arg;

pub const TRACKER_FILENAME: &str = "vittrack.onnx";
const TRACKER_APPROX_BYTES: u64 = 714_726;

const TRACKER_URLS: &[&str] = &[
    "https://huggingface.co/opencv/object_tracking_vittrack/resolve/main/object_tracking_vittrack_2023sep.onnx",
    "https://hf-mirror.com/opencv/object_tracking_vittrack/resolve/main/object_tracking_vittrack_2023sep.onnx",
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
    /// True if at least one detector tier is installed
    pub detector_ready: bool,
    pub tracker_ready: bool,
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
        let tracker_ready = trk_size > 200_000;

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

        Ok(AiModelStatus {
            detector_ready: any_detector,
            tracker_ready,
            detector_size_bytes: detector_total,
            tracker_size_bytes: trk_size,
            total_size_bytes: detector_total + trk_size,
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

    async fn download_model_inner(
        &self,
        app: &AppHandle,
        model_id: &str,
    ) -> Result<AiModelStatus, String> {
        let dir = Self::models_dir(app)?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建模型缓存目录: {e}"))?;

        let status = Self::get_status(app)?;
        let proxy = detect_proxy_arg().await;

        let only_tracker = model_id == "tracker";
        let spec_opt = if only_tracker {
            None
        } else {
            Some(
                get_model_spec(model_id)
                    .ok_or_else(|| format!("未知 AI 模型 ID: {model_id}"))?,
            )
        };

        let need_tracker = !status.tracker_ready;
        let need_detector = spec_opt
            .map(|sp| {
                !status
                    .models
                    .iter()
                    .any(|m| m.id == sp.id && m.installed)
            })
            .unwrap_or(false);

        if !need_tracker && !need_detector {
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

        if need_tracker {
            let dest = dir.join(TRACKER_FILENAME);
            self.download_with_mirrors(
                app,
                "tracker",
                "VitTrack 追踪核心 (~0.7 MB)",
                TRACKER_URLS,
                &dest,
                TRACKER_APPROX_BYTES,
                200_000,
                0.0,
                if need_detector { 8.0 } else { 95.0 },
                proxy.as_deref(),
            )
            .await?;
        }

        if let Some(spec) = spec_opt {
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
                    if need_tracker { 8.0 } else { 0.0 },
                    96.0,
                    proxy.as_deref(),
                )
                .await?;
            }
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
    ) -> Result<(), String> {
        let mut last_err = String::new();
        let part_path = dest.with_extension("onnx.part");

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
                                let first_byte = std::fs::read(&part_path)
                                    .ok()
                                    .and_then(|b| b.first().copied())
                                    .unwrap_or(b'<');
                                if first_byte == b'<' || first_byte == b'{' {
                                    last_err = format!("线路 {} 返回了无效网页内容", idx + 1);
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
                                // Validate ONNX graph compatibility with tract-onnx before finalizing
                                let check_kind = if model_key == "tracker" {
                                    "tracker"
                                } else {
                                    "detector"
                                };
                                let part_clone = part_path.clone();
                                let check_res = tokio::task::spawn_blocking(move || {
                                    crate::ai_tracker::validate_onnx_model(check_kind, &part_clone)
                                })
                                .await
                                .map_err(|e| format!("校验线程异常: {e}"))?;

                                if let Err(ve) = check_res {
                                    last_err = format!("线路 {} 模型校验不兼容: {ve}", idx + 1);
                                    let _ = std::fs::remove_file(&part_path);
                                    break;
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

        let err_msg = format!(
            "下载 {} 失败（已尝试全部镜像）：{}。可检查网络/代理或使用「本地导入 .onnx」",
            display_name, last_err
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
}
