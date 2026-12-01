use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager};
use tokio::process::Command;

use crate::updater::detect_proxy_arg;

pub const DETECTOR_FILENAME: &str = "yolo11n.onnx";
pub const TRACKER_FILENAME: &str = "vittrack.onnx";

/// Approximate expected sizes for progress UI fallback when server omits Content-Length
const DETECTOR_APPROX_BYTES: u64 = 10_720_346;
const TRACKER_APPROX_BYTES: u64 = 714_726;

const DETECTOR_URLS: &[&str] = &[
    "https://huggingface.co/booknerd/yolov11/resolve/main/yolo11n.onnx",
    "https://hf-mirror.com/booknerd/yolov11/resolve/main/yolo11n.onnx",
    "https://huggingface.co/aaurelions/yolo11n.onnx/resolve/main/yolo11n.onnx",
    "https://hf-mirror.com/aaurelions/yolo11n.onnx/resolve/main/yolo11n.onnx",
];

const TRACKER_URLS: &[&str] = &[
    "https://huggingface.co/opencv/object_tracking_vittrack/resolve/main/object_tracking_vittrack_2023sep.onnx",
    "https://hf-mirror.com/opencv/object_tracking_vittrack/resolve/main/object_tracking_vittrack_2023sep.onnx",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiModelStatus {
    pub detector_ready: bool,
    pub tracker_ready: bool,
    pub detector_size_bytes: u64,
    pub tracker_size_bytes: u64,
    pub models_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiModelProgressEvent {
    pub status: String, // "downloading" | "verifying" | "done" | "error" | "cancelled"
    pub model: String,  // "detector" | "tracker" | "all"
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

    pub fn detector_path(app: &AppHandle) -> Result<PathBuf, String> {
        Ok(Self::models_dir(app)?.join(DETECTOR_FILENAME))
    }

    pub fn tracker_path(app: &AppHandle) -> Result<PathBuf, String> {
        Ok(Self::models_dir(app)?.join(TRACKER_FILENAME))
    }

    pub fn get_status(app: &AppHandle) -> Result<AiModelStatus, String> {
        let dir = Self::models_dir(app)?;
        let det = dir.join(DETECTOR_FILENAME);
        let trk = dir.join(TRACKER_FILENAME);

        let det_size = std::fs::metadata(&det).map(|m| m.len()).unwrap_or(0);
        let trk_size = std::fs::metadata(&trk).map(|m| m.len()).unwrap_or(0);

        Ok(AiModelStatus {
            detector_ready: det_size > 1_000_000,
            tracker_ready: trk_size > 200_000,
            detector_size_bytes: det_size,
            tracker_size_bytes: trk_size,
            models_dir: dir.to_string_lossy().to_string(),
        })
    }

    pub async fn download_missing(&self, app: &AppHandle) -> Result<AiModelStatus, String> {
        if self.in_progress.swap(true, Ordering::SeqCst) {
            return Err("AI 模型正在下载中，请稍候".to_string());
        }
        self.cancel_flag.store(false, Ordering::SeqCst);

        let result = self.download_missing_inner(app).await;
        self.in_progress.store(false, Ordering::SeqCst);
        result
    }

    async fn download_missing_inner(&self, app: &AppHandle) -> Result<AiModelStatus, String> {
        let dir = Self::models_dir(app)?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建模型缓存目录: {e}"))?;

        let status = Self::get_status(app)?;
        let need_tracker = !status.tracker_ready;
        let need_detector = !status.detector_ready;

        if !need_tracker && !need_detector {
            let _ = app.emit(
                "ai-model-progress",
                AiModelProgressEvent {
                    status: "done".into(),
                    model: "all".into(),
                    percent: 100.0,
                    downloaded_bytes: status.detector_size_bytes + status.tracker_size_bytes,
                    total_bytes: status.detector_size_bytes + status.tracker_size_bytes,
                    message: "AI 模型已就绪".into(),
                },
            );
            return Ok(status);
        }

        let proxy = detect_proxy_arg().await;

        if need_tracker {
            let dest = dir.join(TRACKER_FILENAME);
            self.download_with_mirrors(
                app,
                "tracker",
                TRACKER_URLS,
                &dest,
                TRACKER_APPROX_BYTES,
                200_000,
                0.0,
                if need_detector { 15.0 } else { 95.0 },
                proxy.as_deref(),
            )
            .await?;
        }

        if need_detector {
            let dest = dir.join(DETECTOR_FILENAME);
            self.download_with_mirrors(
                app,
                "detector",
                DETECTOR_URLS,
                &dest,
                DETECTOR_APPROX_BYTES,
                2_000_000,
                if need_tracker { 15.0 } else { 0.0 },
                95.0,
                proxy.as_deref(),
            )
            .await?;
        }

        let final_status = Self::get_status(app)?;
        let _ = app.emit(
            "ai-model-progress",
            AiModelProgressEvent {
                status: "done".into(),
                model: "all".into(),
                percent: 100.0,
                downloaded_bytes: final_status.detector_size_bytes
                    + final_status.tracker_size_bytes,
                total_bytes: final_status.detector_size_bytes + final_status.tracker_size_bytes,
                message: "AI 识别与追踪模型下载完成".into(),
            },
        );

        Ok(final_status)
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_with_mirrors(
        &self,
        app: &AppHandle,
        model_kind: &str,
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
        let display_name = if model_kind == "tracker" {
            "VitTrack 追踪模型 (~0.7 MB)"
        } else {
            "YOLO11n 识别模型 (~10.2 MB)"
        };

        for (idx, url) in urls.iter().enumerate() {
            if self.cancel_flag.load(Ordering::SeqCst) {
                let _ = std::fs::remove_file(&part_path);
                let _ = app.emit(
                    "ai-model-progress",
                    AiModelProgressEvent {
                        status: "cancelled".into(),
                        model: model_kind.into(),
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
                    model: model_kind.into(),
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
                "300",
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

            // Poll file size while curl downloads so UI shows smooth live progress
            loop {
                if self.cancel_flag.load(Ordering::SeqCst) {
                    let _ = child.kill().await;
                    let _ = std::fs::remove_file(&part_path);
                    let _ = app.emit(
                        "ai-model-progress",
                        AiModelProgressEvent {
                            status: "cancelled".into(),
                            model: model_kind.into(),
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
                                // Quick ONNX header sanity check (protobuf file should not start with '<' HTML)
                                let first_byte = std::fs::read(&part_path)
                                    .ok()
                                    .and_then(|b| b.first().copied())
                                    .unwrap_or(b'<');
                                if first_byte == b'<' || first_byte == b'{' {
                                    last_err = format!("下载线路 {} 返回了无效网页内容", idx + 1);
                                    let _ = std::fs::remove_file(&part_path);
                                    break;
                                }
                                let _ = app.emit(
                                    "ai-model-progress",
                                    AiModelProgressEvent {
                                        status: "verifying".into(),
                                        model: model_kind.into(),
                                        percent: pct_end,
                                        downloaded_bytes: sz,
                                        total_bytes: sz,
                                        message: format!("正在校验 {}...", display_name),
                                    },
                                );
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
                            last_err = format!("线路 {} 下载失败 (exit {:?})", idx + 1, status.code());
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
                                model: model_kind.into(),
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
                model: model_kind.into(),
                percent: 0.0,
                downloaded_bytes: 0,
                total_bytes: approx_bytes,
                message: err_msg.clone(),
            },
        );
        Err(err_msg)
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

        let dest = match model_kind {
            "detector" => dir.join(DETECTOR_FILENAME),
            "tracker" => dir.join(TRACKER_FILENAME),
            _ => return Err(format!("未知模型类型: {model_kind}")),
        };

        // Validate that tract-onnx can parse the ONNX file before installing
        crate::ai_tracker::validate_onnx_model(model_kind, src)?;

        std::fs::copy(src, &dest).map_err(|e| format!("复制模型文件失败: {e}"))?;
        // Invalidate any previously cached model so newly imported weights take effect
        crate::ai_tracker::clear_cached_models();
        Self::get_status(app)
    }
}
