use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::bins::find_binary;
use crate::media_probe::probe_keyframes_near;

fn default_true() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ExportSegment {
    pub start: f64,
    pub end: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ExportVideoClip {
    pub file_path: String,
    pub source_start: f64,
    pub source_end: f64,
    #[serde(default)]
    pub codec_name: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub fps: Option<f64>,
    #[serde(default)]
    pub pix_fmt: Option<String>,
    #[serde(default)]
    pub color_transfer: Option<String>,
    #[serde(default)]
    pub keyframes: Vec<f64>,
    #[serde(default)]
    pub has_audio: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ExportAudioTrack {
    /// 0-based audio stream index in the source file (`0:a:{audio_index}`)
    pub audio_index: usize,
    pub title: String,
    pub language: Option<String>,
    pub is_default: bool,
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default)]
    pub offset_sec: f64,
    #[serde(default)]
    pub trim_start: f64,
    #[serde(default)]
    pub trim_end: Option<f64>,
    #[serde(default = "default_true")]
    pub sync_with_video: bool,
    #[serde(default)]
    pub cut_ranges: Vec<ExportSegment>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ExportMixSource {
    /// "internal" | "external"
    pub source_kind: String,
    #[serde(default)]
    pub audio_index: Option<usize>,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default)]
    pub offset_sec: f64,
    #[serde(default)]
    pub trim_start: f64,
    #[serde(default)]
    pub trim_end: Option<f64>,
    #[serde(default = "default_true")]
    pub sync_with_video: bool,
    #[serde(default)]
    pub cut_ranges: Vec<ExportSegment>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ExportMixedAudioTrack {
    #[serde(default)]
    pub source_audio_indices: Vec<usize>,
    /// Optional per-track gain in dB (0.0 = unchanged)
    #[serde(default)]
    pub gains_db: Vec<f64>,
    /// Unified internal + external mix sources (with per-source gain, offset, trim & cuts)
    #[serde(default)]
    pub sources: Vec<ExportMixSource>,
    pub title: String,
    /// "flac" (default lossless), "pcm_s24le", or "aac"
    pub codec: String,
    pub normalize: bool,
    pub is_default: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SmartCutVideoMeta {
    pub codec_name: String,
    pub fps: f64,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    pub pix_fmt: Option<String>,
    pub color_space: Option<String>,
    pub color_transfer: Option<String>,
    pub color_primaries: Option<String>,
    pub color_range: Option<String>,
    pub time_base_den: u32,
    pub master_display: Option<String>,
    pub max_cll: Option<String>,
    pub format_name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ExportExternalAudioTrack {
    pub file_path: String,
    pub title: String,
    pub language: Option<String>,
    pub is_default: bool,
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default)]
    pub offset_sec: f64,
    #[serde(default)]
    pub trim_start: f64,
    #[serde(default)]
    pub trim_end: Option<f64>,
    #[serde(default = "default_true")]
    pub sync_with_video: bool,
    #[serde(default)]
    pub cut_ranges: Vec<ExportSegment>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ExportSubtitleTrack {
    /// "internal" | "external"
    pub source_kind: String,
    /// For internal tracks: 0-based subtitle index (`0:s:{idx}`)
    pub subtitle_index: Option<usize>,
    /// For external tracks: path to `.srt`/`.ass`/`.vtt`/`.sup`
    pub file_path: Option<String>,
    pub codec_name: String,
    pub title: String,
    pub language: Option<String>,
    pub is_default: bool,
    /// Time offset in seconds (+ = delay/later, - = advance/earlier), matching mpv `sub-delay`
    #[serde(default)]
    pub delay_sec: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ExtractAudioItem {
    pub audio_index: usize,
    pub output_path: String,
    pub codec_name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ExtractSubtitleItem {
    pub subtitle_index: usize,
    pub output_path: String,
    pub codec_name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ExportRequest {
    pub input_path: String,
    pub output_path: String,
    /// Output container format: "mkv" (default) or "mp4"
    #[serde(default)]
    pub output_format: String,
    pub total_source_duration: f64,
    /// True when the entire video is kept without cutting any segments
    pub is_full_file: bool,
    /// Ordered, non-overlapping kept time intervals
    pub kept_segments: Vec<ExportSegment>,
    pub keep_audio_tracks: Vec<ExportAudioTrack>,
    #[serde(default)]
    pub external_audio_tracks: Vec<ExportExternalAudioTrack>,
    pub mixed_audio_tracks: Vec<ExportMixedAudioTrack>,
    pub keep_subtitles: bool,
    /// Legacy codec list fallback
    #[serde(default)]
    pub subtitle_codecs: Vec<String>,
    /// Explicit internal + external subtitle track selection & UTF-8 Chinese naming
    #[serde(default)]
    pub subtitle_tracks: Vec<ExportSubtitleTrack>,
    /// Enable frame-accurate Smart Cut: only re-encode tiny boundary GOPs at non-keyframe cut points,
    /// while 99%+ of the video stays strictly `-c:v copy` with zero 100GB temp copies!
    #[serde(default)]
    pub smart_cut: bool,
    /// Sorted keyframe timestamps of the source video (used for Smart Cut boundary planning)
    #[serde(default)]
    pub keyframes: Vec<f64>,
    #[serde(default)]
    pub video_meta: Option<SmartCutVideoMeta>,
    /// Optional Advanced Export transcoding config; when `None`, uses strictly lossless stream-copy / Smart Cut.
    #[serde(default)]
    pub advanced: Option<crate::advanced_export::AdvancedExportConfig>,
    /// Dynamic moving-object mosaic tracks (HDRCut 2.0)
    #[serde(default)]
    pub mosaic_tracks: Vec<crate::mosaic::MosaicTrack>,
    /// Multi-clip video timeline sequence (HDRCut 2.5 — supports appended external video files + edge trims + razor splits)
    #[serde(default)]
    pub video_clips: Vec<ExportVideoClip>,
}

#[derive(Serialize, Clone, Debug)]
pub struct ExportProgressEvent {
    pub status: String, // "running" | "done" | "cancelled" | "error"
    pub percent: f64,
    pub out_time_sec: f64,
    pub expected_duration_sec: f64,
    pub speed: String,
    pub written_bytes: u64,
    pub message: String,
    pub output_path: String,
    pub eta_sec: Option<f64>,
    pub write_bytes_per_sec: Option<f64>,
    pub elapsed_sec: Option<f64>,
}

#[derive(Debug, Clone)]
enum SmartPiece {
    /// Direct `-c:v copy` reference into the original 100GB source file (ZERO temp copy!)
    CopySource { start: f64, end: f64 },
    /// Boundary GOP slice or local mosaic GOP slice to re-encode with matching codec/HDR/timescale
    ReencodeClip {
        seek_base: f64,
        start: f64,
        duration: f64,
        has_mosaic: bool,
    },
}

pub struct ExportManager {
    active_pid: Arc<Mutex<Option<u32>>>,
    cancelled: Arc<Mutex<bool>>,
}

impl Default for ExportManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ExportManager {
    pub fn new() -> Self {
        Self {
            active_pid: Arc::new(Mutex::new(None)),
            cancelled: Arc::new(Mutex::new(false)),
        }
    }

    pub fn cancel(&self) -> Result<(), String> {
        *self.cancelled.lock() = true;
        if let Some(pid) = *self.active_pid.lock() {
            kill_process(pid);
        }
        Ok(())
    }

    pub async fn run_export(
        &self,
        app: AppHandle,
        req: ExportRequest,
    ) -> Result<String, String> {
        if self.active_pid.lock().is_some() {
            return Err("已有导出任务正在进行中，请先等待完成或取消".to_string());
        }

        let ffmpeg = find_binary("ffmpeg")
            .ok_or_else(|| "未找到 ffmpeg，无法执行导出".to_string())?;

        if !Path::new(&req.input_path).is_file() {
            return Err(format!("源文件不存在: {}", req.input_path));
        }

        let is_multi_source = !req.video_clips.is_empty()
            && req
                .video_clips
                .iter()
                .any(|c| c.file_path != req.input_path);

        if is_multi_source {
            for clip in &req.video_clips {
                if !Path::new(&clip.file_path).is_file() {
                    return Err(format!("追加的视频文件不存在: {}", clip.file_path));
                }
            }
        } else if !req.is_full_file && req.kept_segments.is_empty() {
            return Err("没有可保留的视频片段，请检查剪辑时间段设置".to_string());
        }

        if let Some(parent) = Path::new(&req.output_path).parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建输出目录: {e}"))?;
        }

        let expected_duration: f64 = if is_multi_source {
            req.video_clips
                .iter()
                .map(|c| (c.source_end - c.source_start).max(0.0))
                .sum::<f64>()
                .max(0.1)
        } else if req.is_full_file {
            req.total_source_duration.max(0.1)
        } else {
            req.kept_segments
                .iter()
                .map(|s| (s.end - s.start).max(0.0))
                .sum::<f64>()
                .max(0.1)
        };

        *self.cancelled.lock() = false;

        let mut temp_files: Vec<PathBuf> = Vec::new();
        let result = if is_multi_source {
            self.run_multi_clip_export(&app, &ffmpeg, &req, expected_duration, &mut temp_files)
                .await
        } else if let Some(ref adv_cfg) = req.advanced {
            crate::advanced_export::run_advanced_export(
                &app,
                &ffmpeg,
                &req,
                adv_cfg,
                expected_duration,
                &self.active_pid,
                &self.cancelled,
                &mut temp_files,
            )
            .await
        } else {
            self.run_export_inner(&app, &ffmpeg, &req, expected_duration, &mut temp_files)
                .await
        };

        // Always clean up all temporary concat manifests and Smart Cut boundary clips
        for p in &temp_files {
            let _ = std::fs::remove_file(p);
        }

        result
    }

    async fn run_export_inner(
        &self,
        app: &AppHandle,
        ffmpeg: &Path,
        req: &ExportRequest,
        expected_duration: f64,
        temp_files: &mut Vec<PathBuf>,
    ) -> Result<String, String> {
        let total_started = std::time::Instant::now();
        // Determine whether Smart Cut or Smart Local Mosaic Re-encode should be used
        let can_smart_encode = req
            .video_meta
            .as_ref()
            .and_then(|m| resolve_smart_encoder(&m.codec_name))
            .is_some();

        let has_mosaics = has_active_mosaics(req);
        let use_smart_cut =
            (req.smart_cut && !req.is_full_file && can_smart_encode) || has_mosaics;

        let mut args: Vec<String> = vec![
            "-y".into(),
            "-hide_banner".into(),
            "-loglevel".into(),
            "warning".into(),
            "-progress".into(),
            "pipe:1".into(),
            "-nostats".into(),
        ];

        let mut progress_base_pct = 0.0_f64;
        // Reusable input flags for duplicating audio/subtitle source with `-itsoffset`
        let mut primary_input_args: Vec<String> = Vec::new();
        // When true, Input 0 is a video-only Annex-B MPEG-TS concat where unmosaicked GOPs stay 100% `-c:v copy`
        // and Input 1 carries the untouched original audio tracks & all subtitles!
        let mut use_annexb_ts_splice = false;
        let mut media_source_input_idx: usize = 0;

        if req.is_full_file && !has_mosaics {
            primary_input_args.push("-i".into());
            primary_input_args.push(req.input_path.clone());
            args.extend(primary_input_args.clone());
        } else if use_smart_cut {
            let effective_segments: Vec<ExportSegment> = if req.is_full_file {
                vec![ExportSegment {
                    start: 0.0,
                    end: req.total_source_duration,
                }]
            } else {
                req.kept_segments.clone()
            };

            // Collect keyframes (use fast index if provided, or probe locally near cut & mosaic boundaries)
            let mut keyframes = req.keyframes.clone();
            if keyframes.is_empty() {
                for seg in &effective_segments {
                    if let Ok(k1) = probe_keyframes_near(&req.input_path, seg.start, 20.0).await {
                        keyframes.extend(k1);
                    }
                    if let Ok(k2) = probe_keyframes_near(&req.input_path, seg.end, 20.0).await {
                        keyframes.extend(k2);
                    }
                }
                for mt in req
                    .mosaic_tracks
                    .iter()
                    .filter(|t| t.enabled && !t.keyframes.is_empty())
                {
                    if let Ok(k1) = probe_keyframes_near(&req.input_path, mt.start_time, 20.0).await
                    {
                        keyframes.extend(k1);
                    }
                    if let Ok(k2) = probe_keyframes_near(&req.input_path, mt.end_time, 20.0).await {
                        keyframes.extend(k2);
                    }
                }
                keyframes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                keyframes.dedup_by(|a, b| (*a - *b).abs() < 0.001);
            }

            let fallback_meta = SmartCutVideoMeta {
                codec_name: "hevc".into(),
                fps: 30.0,
                width: 0,
                height: 0,
                pix_fmt: None,
                color_space: None,
                color_transfer: None,
                color_primaries: None,
                color_range: None,
                time_base_den: 0,
                master_display: None,
                max_cll: None,
                format_name: "matroska".into(),
            };
            let video_meta = req.video_meta.as_ref().unwrap_or(&fallback_meta);
            let base_pieces = build_smart_cut_plan(
                &effective_segments,
                &keyframes,
                req.total_source_duration,
                video_meta.fps,
            );
            let codec_low = video_meta.codec_name.to_ascii_lowercase();
            let is_annexb_codec = codec_low.contains("hevc")
                || codec_low.contains("265")
                || codec_low.contains("h264")
                || codec_low.contains("avc");

            let pieces = if has_mosaics {
                let split = split_smart_plan_for_mosaics(
                    base_pieces,
                    &req.mosaic_tracks,
                    &keyframes,
                    req.total_source_duration,
                    video_meta.fps,
                );
                let has_copy_span = split
                    .iter()
                    .any(|p| matches!(p, SmartPiece::CopySource { .. }));
                let reencode_dur: f64 = split
                    .iter()
                    .map(|p| match p {
                        SmartPiece::ReencodeClip { duration, .. } => *duration,
                        SmartPiece::CopySource { .. } => 0.0,
                    })
                    .sum();
                if is_annexb_codec && has_copy_span && reencode_dur < expected_duration * 0.72 {
                    // TRUE GOP-LEVEL ZERO-REENCODE MOSAIC SPLICE!
                    // Unmosaicked sections (often 95%+ of a long 4K video!) stay 100% `-c:v copy` via Annex-B `.ts`,
                    // while ONLY the short mosaicked GOP windows are hardware-encoded!
                    use_annexb_ts_splice = true;
                    split
                } else {
                    homogenize_plan_for_mosaics(split, &keyframes)
                }
            } else {
                base_pieces
            };

            let reencode_total = pieces
                .iter()
                .filter(|p| matches!(p, SmartPiece::ReencodeClip { .. }))
                .count();

            let is_mkv_source = video_meta.format_name.contains("matroska")
                || video_meta.format_name.contains("webm");
            let (temp_ext, temp_fmt) = if use_annexb_ts_splice {
                ("ts", "mpegts")
            } else if is_mkv_source {
                ("mkv", "matroska")
            } else {
                ("mov", "mov")
            };

            let mut concat_content = String::from("ffconcat version 1.0\n");
            let escaped_src = escape_ffconcat_path(&req.input_path);
            let mut reencode_done = 0usize;
            let mut copy_slice_idx = 0usize;

            for piece in pieces {
                if *self.cancelled.lock() {
                    return self.emit_cancelled(app, req, expected_duration);
                }

                match piece {
                    SmartPiece::CopySource { start, end } => {
                        if use_annexb_ts_splice {
                            copy_slice_idx += 1;
                            let _ = app.emit(
                                "export-progress",
                                ExportProgressEvent {
                                    status: "running".into(),
                                    percent: 4.0,
                                    out_time_sec: 0.0,
                                    expected_duration_sec: expected_duration,
                                    speed: "无损直拷".into(),
                                    written_bytes: 0,
                                    message: format!(
                                        "无损直拷未打码区间 #{copy_slice_idx}（视频 100% 零重编码）..."
                                    ),
                                    output_path: req.output_path.clone(),
                                    eta_sec: None,
                                    write_bytes_per_sec: None,
                                    elapsed_sec: Some(total_started.elapsed().as_secs_f64()),
                                },
                            );
                            let ts_path = std::env::temp_dir().join(format!(
                                "hdrcut_copyts_{}_{}.ts",
                                copy_slice_idx,
                                uuid::Uuid::new_v4()
                            ));
                            temp_files.push(ts_path.clone());
                            self.prepare_lossless_copy_ts_slice(
                                ffmpeg,
                                &req.input_path,
                                &codec_low,
                                start,
                                end,
                                req.total_source_duration,
                                false,
                                false,
                                &ts_path,
                                temp_files,
                            )
                            .await?;
                            let esc = escape_ffconcat_path(&ts_path.to_string_lossy());
                            concat_content.push_str(&format!("file '{esc}'\n"));
                        } else {
                            concat_content.push_str(&format!("file '{escaped_src}'\n"));
                            if start > 0.002 {
                                concat_content.push_str(&format!("inpoint {start:.6}\n"));
                            }
                            if end < req.total_source_duration - 0.08 {
                                concat_content.push_str(&format!("outpoint {end:.6}\n"));
                            }
                        }
                    }
                    SmartPiece::ReencodeClip {
                        seek_base,
                        start,
                        duration,
                        has_mosaic,
                    } => {
                        reencode_done += 1;
                        let pct = if reencode_total > 0 {
                            ((reencode_done - 1) as f64 / reencode_total as f64) * 26.0
                        } else {
                            5.0
                        };
                        let _ = app.emit(
                            "export-progress",
                            ExportProgressEvent {
                                status: "running".into(),
                                percent: pct,
                                out_time_sec: 0.0,
                                expected_duration_sec: expected_duration,
                                speed: if has_mosaic {
                                    format!("打码段 {reencode_done}/{reencode_total}")
                                } else {
                                    format!("切点 {reencode_done}/{reencode_total}")
                                },
                                written_bytes: 0,
                                message: if has_mosaic {
                                    format!(
                                        "智能局部打码重编码 ({reencode_done}/{reencode_total})，未打码部分保持 100% 零重编码..."
                                    )
                                } else {
                                    format!(
                                        "帧精确剪辑：精确编码切点 GOP ({reencode_done}/{reencode_total})，其余片段保持零重编码..."
                                    )
                                },
                                output_path: req.output_path.clone(),
                                eta_sec: None,
                                write_bytes_per_sec: None,
                                elapsed_sec: Some(total_started.elapsed().as_secs_f64()),
                            },
                        );

                        let clip_path = std::env::temp_dir().join(format!(
                            "hdrcut_smart_{}_{}.{temp_ext}",
                            uuid::Uuid::new_v4(),
                            reencode_done
                        ));
                        temp_files.push(clip_path.clone());

                        if has_mosaic {
                            let clip_pct_base = if reencode_total > 0 {
                                ((reencode_done - 1) as f64 / reencode_total as f64) * 76.0
                            } else {
                                0.0
                            };
                            let clip_pct_span = if reencode_total > 0 {
                                76.0 / reencode_total as f64
                            } else {
                                76.0
                            };
                            let reporter = crate::mosaic_render::MosaicProgressReporter {
                                app: app.clone(),
                                output_path: req.output_path.clone(),
                                expected_duration,
                                pct_base: clip_pct_base,
                                pct_span: clip_pct_span,
                                message: format!(
                                    "智能打码硬件加速编码 ({reencode_done}/{reencode_total})..."
                                ),
                                started: total_started,
                            };
                            crate::mosaic_render::encode_mosaic_clip(
                                ffmpeg,
                                req,
                                video_meta,
                                seek_base,
                                start,
                                duration,
                                temp_fmt,
                                &clip_path,
                                &self.active_pid,
                                &self.cancelled,
                                Some(&reporter),
                            )
                            .await?;
                        } else {
                            self.encode_smart_boundary_clip(
                                ffmpeg,
                                req,
                                video_meta,
                                seek_base,
                                start,
                                duration,
                                temp_fmt,
                                &clip_path,
                            )
                            .await?;
                        }

                        if *self.cancelled.lock() {
                            return self.emit_cancelled(app, req, expected_duration);
                        }

                        let escaped_clip =
                            escape_ffconcat_path(&clip_path.to_string_lossy());
                        concat_content.push_str(&format!("file '{escaped_clip}'\n"));
                    }
                }
            }

            if reencode_total > 0 {
                progress_base_pct = if has_mosaics { 78.0 } else { 24.0 };
            }

            let concat_path = std::env::temp_dir()
                .join(format!("hdrcut_concat_{}.ffconcat", uuid::Uuid::new_v4()));
            std::fs::write(&concat_path, &concat_content)
                .map_err(|e| format!("写入帧精确分段清单失败: {e}"))?;
            temp_files.push(concat_path.clone());

            let mut vid_input_args = vec![
                "-f".into(),
                "concat".into(),
                "-safe".into(),
                "0".into(),
                "-auto_convert".into(),
                "1".into(),
                "-i".into(),
                concat_path.to_string_lossy().to_string(),
            ];
            args.extend(vid_input_args.drain(..));

            if use_annexb_ts_splice {
                // Input 0 is video-only Annex-B `.ts`; attach Input 1 for untouched original audio & all subtitles!
                if req.is_full_file {
                    primary_input_args = vec!["-i".into(), req.input_path.clone()];
                } else {
                    let media_concat = std::env::temp_dir()
                        .join(format!("hdrcut_mediasrc_{}.ffconcat", uuid::Uuid::new_v4()));
                    let mut mbody = String::from("ffconcat version 1.0\n");
                    for seg in &req.kept_segments {
                        mbody.push_str(&format!("file '{escaped_src}'\n"));
                        if seg.start > 0.002 {
                            mbody.push_str(&format!("inpoint {:.6}\n", seg.start));
                        }
                        if seg.end < req.total_source_duration - 0.08 {
                            mbody.push_str(&format!("outpoint {:.6}\n", seg.end));
                        }
                    }
                    std::fs::write(&media_concat, &mbody)
                        .map_err(|e| format!("写入音字幕分段清单失败: {e}"))?;
                    temp_files.push(media_concat.clone());
                    primary_input_args = vec![
                        "-f".into(),
                        "concat".into(),
                        "-safe".into(),
                        "0".into(),
                        "-i".into(),
                        media_concat.to_string_lossy().to_string(),
                    ];
                }
                args.extend(primary_input_args.clone());
                media_source_input_idx = 1;
            } else {
                primary_input_args = vec![
                    "-f".into(),
                    "concat".into(),
                    "-safe".into(),
                    "0".into(),
                    "-auto_convert".into(),
                    "1".into(),
                    "-i".into(),
                    concat_path.to_string_lossy().to_string(),
                ];
            }
        } else if req.kept_segments.len() == 1 {
            // Single kept range (keyframe-only mode): direct fast input seeking with zero temp file!
            let seg = &req.kept_segments[0];
            if seg.start > 0.005 {
                primary_input_args.push("-ss".into());
                primary_input_args.push(format!("{:.6}", seg.start));
            }
            primary_input_args.push("-i".into());
            primary_input_args.push(req.input_path.clone());
            args.extend(primary_input_args.clone());
            let seg_dur = (seg.end - seg.start).max(0.05);
            if seg.end < req.total_source_duration - 0.1 {
                args.push("-t".into());
                args.push(format!("{:.6}", seg_dur));
            }
        } else {
            // Multi-segment keyframe-only single-pass via ffconcat
            let concat_path = std::env::temp_dir()
                .join(format!("hdrcut_concat_{}.ffconcat", uuid::Uuid::new_v4()));
            let escaped_input = escape_ffconcat_path(&req.input_path);
            let mut content = String::from("ffconcat version 1.0\n");
            for seg in &req.kept_segments {
                content.push_str(&format!("file '{escaped_input}'\n"));
                if seg.start > 0.001 {
                    content.push_str(&format!("inpoint {:.6}\n", seg.start));
                }
                if seg.end < req.total_source_duration - 0.05 {
                    content.push_str(&format!("outpoint {:.6}\n", seg.end));
                }
            }
            std::fs::write(&concat_path, &content)
                .map_err(|e| format!("写入剪辑分段清单失败: {e}"))?;
            temp_files.push(concat_path.clone());

            primary_input_args.push("-f".into());
            primary_input_args.push("concat".into());
            primary_input_args.push("-safe".into());
            primary_input_args.push("0".into());
            primary_input_args.push("-auto_convert".into());
            primary_input_args.push("1".into());
            primary_input_args.push("-i".into());
            primary_input_args.push(concat_path.to_string_lossy().to_string());
            args.extend(primary_input_args.clone());
        }

        // Register extra inputs:
        // Input 0 = main video (or video-only Annex-B `.ts` concat when `use_annexb_ts_splice`);
        // Input `media_source_input_idx` (0 or 1) = internal audio/subtitles source.
        let mut next_input_idx: usize = if use_annexb_ts_splice { 2 } else { 1 };
        // Attach external audio inputs (untouched ones use fast copy-ready inputs; edited ones use raw uncut inputs)
        let mut ext_audio_input_indices: Vec<Option<usize>> = Vec::new();
        let mut raw_source_input_idx: Option<usize> = if use_annexb_ts_splice && req.is_full_file {
            Some(1)
        } else {
            None
        };
        let mut raw_ext_audio_map: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();

        let ensure_raw_source = |args: &mut Vec<String>,
                                 next_idx: &mut usize,
                                 slot: &mut Option<usize>,
                                 input_path: &str|
         -> usize {
            if let Some(i) = *slot {
                return i;
            }
            args.push("-i".into());
            args.push(input_path.to_string());
            let idx = *next_idx;
            *next_idx += 1;
            *slot = Some(idx);
            idx
        };

        let ensure_raw_ext = |args: &mut Vec<String>,
                              next_idx: &mut usize,
                              map: &mut std::collections::HashMap<String, usize>,
                              file_path: &str|
         -> Option<usize> {
            if let Some(&i) = map.get(file_path) {
                return Some(i);
            }
            if !Path::new(file_path).is_file() {
                return None;
            }
            args.push("-i".into());
            args.push(file_path.to_string());
            let idx = *next_idx;
            *next_idx += 1;
            map.insert(file_path.to_string(), idx);
            Some(idx)
        };

        for ext_a in &req.external_audio_tracks {
            if !Path::new(&ext_a.file_path).is_file() {
                ext_audio_input_indices.push(None);
                continue;
            }
            let needs_filter = audio_needs_timeline_filter(
                ext_a.gain_db,
                ext_a.offset_sec,
                ext_a.trim_start,
                ext_a.trim_end,
                ext_a.sync_with_video,
                &ext_a.cut_ranges,
                req.is_full_file,
                req.total_source_duration,
                true,
            );
            if needs_filter {
                let idx = ensure_raw_ext(
                    &mut args,
                    &mut next_input_idx,
                    &mut raw_ext_audio_map,
                    &ext_a.file_path,
                );
                ext_audio_input_indices.push(idx);
            } else {
                if req.is_full_file {
                    args.push("-i".into());
                    args.push(ext_a.file_path.clone());
                } else if req.kept_segments.len() == 1 {
                    let seg = &req.kept_segments[0];
                    if seg.start > 0.005 {
                        args.push("-ss".into());
                        args.push(format!("{:.6}", seg.start));
                    }
                    let seg_dur = (seg.end - seg.start).max(0.05);
                    if seg.end < req.total_source_duration - 0.1 {
                        args.push("-t".into());
                        args.push(format!("{:.6}", seg_dur));
                    }
                    args.push("-i".into());
                    args.push(ext_a.file_path.clone());
                } else {
                    let ext_concat = std::env::temp_dir()
                        .join(format!("hdrcut_exta_{}.ffconcat", uuid::Uuid::new_v4()));
                    let escaped = escape_ffconcat_path(&ext_a.file_path);
                    let mut content = String::from("ffconcat version 1.0\n");
                    for seg in &req.kept_segments {
                        content.push_str(&format!("file '{escaped}'\n"));
                        if seg.start > 0.001 {
                            content.push_str(&format!("inpoint {:.6}\n", seg.start));
                        }
                        if seg.end < req.total_source_duration - 0.05 {
                            content.push_str(&format!("outpoint {:.6}\n", seg.end));
                        }
                    }
                    std::fs::write(&ext_concat, &content)
                        .map_err(|e| format!("写入外部音轨分段清单失败: {e}"))?;
                    temp_files.push(ext_concat.clone());
                    args.push("-f".into());
                    args.push("concat".into());
                    args.push("-safe".into());
                    args.push("0".into());
                    args.push("-i".into());
                    args.push(ext_concat.to_string_lossy().to_string());
                }
                ext_audio_input_indices.push(Some(next_input_idx));
                next_input_idx += 1;
            }
        }

        let mut ext_sub_input_indices: Vec<Option<usize>> = Vec::new();
        let mut int_sub_input_indices: Vec<Option<usize>> = Vec::new();
        let mut int_sub_offset_cache: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for sub in &req.subtitle_tracks {
            if sub.source_kind == "external" {
                int_sub_input_indices.push(None);
                if let Some(ref fp) = sub.file_path {
                    if Path::new(fp).is_file() {
                        if sub.delay_sec.abs() > 0.001 {
                            args.push("-itsoffset".into());
                            args.push(format!("{:.3}", sub.delay_sec));
                        }
                        args.push("-i".into());
                        args.push(fp.clone());
                        ext_sub_input_indices.push(Some(next_input_idx));
                        next_input_idx += 1;
                        continue;
                    }
                }
                ext_sub_input_indices.push(None);
            } else {
                ext_sub_input_indices.push(None);
                if sub.delay_sec.abs() > 0.001 && !primary_input_args.is_empty() {
                    let key = format!("{:.3}", sub.delay_sec);
                    let in_idx = if let Some(&existing) = int_sub_offset_cache.get(&key) {
                        existing
                    } else {
                        args.push("-itsoffset".into());
                        args.push(key.clone());
                        args.extend(primary_input_args.clone());
                        let idx = next_input_idx;
                        next_input_idx += 1;
                        int_sub_offset_cache.insert(key, idx);
                        idx
                    };
                    int_sub_input_indices.push(Some(in_idx));
                } else {
                    int_sub_input_indices.push(None);
                }
            }
        }

        // Build filter_complex for edited audio tracks (shifted/trimmed/cut/unlinked) AND mixed audio tracks (internal + external)
        let mut filter_parts: Vec<String> = Vec::new();
        let mut internal_filtered_pads: Vec<Option<String>> = Vec::new();
        for (i, track) in req.keep_audio_tracks.iter().enumerate() {
            let needs_filter = audio_needs_timeline_filter(
                track.gain_db,
                track.offset_sec,
                track.trim_start,
                track.trim_end,
                track.sync_with_video,
                &track.cut_ranges,
                req.is_full_file,
                req.total_source_duration,
                false,
            );
            if needs_filter {
                let raw_idx = ensure_raw_source(
                    &mut args,
                    &mut next_input_idx,
                    &mut raw_source_input_idx,
                    &req.input_path,
                );
                let pieces = compute_audio_timeline_pieces(
                    &req.kept_segments,
                    req.is_full_file,
                    req.total_source_duration,
                    expected_duration,
                    track.offset_sec,
                    track.trim_start,
                    track.trim_end,
                    track.sync_with_video,
                    &track.cut_ranges,
                );
                let out_lbl = push_audio_timeline_filter(
                    &format!("{raw_idx}:a:{}", track.audio_index),
                    &pieces,
                    track.gain_db,
                    expected_duration,
                    &format!("ia{i}"),
                    &mut filter_parts,
                );
                internal_filtered_pads.push(Some(out_lbl));
            } else {
                internal_filtered_pads.push(None);
            }
        }

        // For full-file mosaic exports, register the raw source before any -filter_complex / -map
        // so untouched audio tracks copy continuously from the uncut file instead of ffconcat chunks.
        if req.is_full_file
            && has_mosaics
            && internal_filtered_pads.iter().any(|p| p.is_none())
        {
            ensure_raw_source(
                &mut args,
                &mut next_input_idx,
                &mut raw_source_input_idx,
                &req.input_path,
            );
        }

        let mut external_filtered_pads: Vec<Option<String>> = Vec::new();
        for (i, ext_a) in req.external_audio_tracks.iter().enumerate() {
            let Some(in_idx) = ext_audio_input_indices.get(i).copied().flatten() else {
                external_filtered_pads.push(None);
                continue;
            };
            let needs_filter = audio_needs_timeline_filter(
                ext_a.gain_db,
                ext_a.offset_sec,
                ext_a.trim_start,
                ext_a.trim_end,
                ext_a.sync_with_video,
                &ext_a.cut_ranges,
                req.is_full_file,
                req.total_source_duration,
                true,
            );
            if needs_filter {
                let pieces = compute_audio_timeline_pieces(
                    &req.kept_segments,
                    req.is_full_file,
                    req.total_source_duration,
                    expected_duration,
                    ext_a.offset_sec,
                    ext_a.trim_start,
                    ext_a.trim_end,
                    ext_a.sync_with_video,
                    &ext_a.cut_ranges,
                );
                let out_lbl = push_audio_timeline_filter(
                    &format!("{in_idx}:a:0"),
                    &pieces,
                    ext_a.gain_db,
                    expected_duration,
                    &format!("ea{i}"),
                    &mut filter_parts,
                );
                external_filtered_pads.push(Some(out_lbl));
            } else {
                external_filtered_pads.push(None);
            }
        }

        let mut mixed_out_pads: Vec<Option<String>> = Vec::new();
        for (m_idx, mix) in req.mixed_audio_tracks.iter().enumerate() {
            let resolved_sources = resolve_mix_sources(mix);
            if resolved_sources.is_empty() {
                mixed_out_pads.push(None);
                continue;
            }
            let mut mix_inputs = String::new();
            let mut valid_count = 0usize;
            for (s_pos, src) in resolved_sources.iter().enumerate() {
                let label = format!("m{m_idx}_s{s_pos}");
                if src.source_kind == "external" {
                    let Some(ref fp) = src.file_path else {
                        continue;
                    };
                    let Some(raw_ext_idx) = ensure_raw_ext(
                        &mut args,
                        &mut next_input_idx,
                        &mut raw_ext_audio_map,
                        fp,
                    ) else {
                        continue;
                    };
                    let pieces = compute_audio_timeline_pieces(
                        &req.kept_segments,
                        req.is_full_file,
                        req.total_source_duration,
                        expected_duration,
                        src.offset_sec,
                        src.trim_start,
                        src.trim_end,
                        src.sync_with_video,
                        &src.cut_ranges,
                    );
                    let pad = push_audio_timeline_filter(
                        &format!("{raw_ext_idx}:a:0"),
                        &pieces,
                        src.gain_db,
                        expected_duration,
                        &label,
                        &mut filter_parts,
                    );
                    mix_inputs.push_str(&format!("[{pad}]"));
                    valid_count += 1;
                } else {
                    let Some(src_aidx) = src.audio_index else {
                        continue;
                    };
                    let needs_filter = audio_needs_timeline_filter(
                        0.0,
                        src.offset_sec,
                        src.trim_start,
                        src.trim_end,
                        src.sync_with_video,
                        &src.cut_ranges,
                        req.is_full_file,
                        req.total_source_duration,
                        false,
                    );
                    // When Input 0 is an ffconcat stream (Smart Cut / Mosaic / multi-segment),
                    // avoid decoding [0:a] through concatdec (which can emit invalid/huge DTS on AAC);
                    // instead slice cleanly from the raw source file via atrim + asetpts.
                    if needs_filter || use_smart_cut || req.kept_segments.len() > 1 {
                        let raw_idx = ensure_raw_source(
                            &mut args,
                            &mut next_input_idx,
                            &mut raw_source_input_idx,
                            &req.input_path,
                        );
                        let pieces = compute_audio_timeline_pieces(
                            &req.kept_segments,
                            req.is_full_file,
                            req.total_source_duration,
                            expected_duration,
                            src.offset_sec,
                            src.trim_start,
                            src.trim_end,
                            src.sync_with_video,
                            &src.cut_ranges,
                        );
                        let pad = push_audio_timeline_filter(
                            &format!("{raw_idx}:a:{src_aidx}"),
                            &pieces,
                            src.gain_db,
                            expected_duration,
                            &label,
                            &mut filter_parts,
                        );
                        mix_inputs.push_str(&format!("[{pad}]"));
                    } else if src.gain_db.abs() > 0.05 {
                        filter_parts.push(format!(
                            "[{media_source_input_idx}:a:{src_aidx}]volume={:.2}dB[{label}]",
                            src.gain_db
                        ));
                        mix_inputs.push_str(&format!("[{label}]"));
                    } else {
                        filter_parts.push(format!(
                            "[{media_source_input_idx}:a:{src_aidx}]anull[{label}]"
                        ));
                        mix_inputs.push_str(&format!("[{label}]"));
                    }
                    valid_count += 1;
                }
            }
            if valid_count == 0 {
                mixed_out_pads.push(None);
                continue;
            }
            let out_pad = format!("mixout{m_idx}");
            if valid_count == 1 {
                filter_parts.push(format!("{mix_inputs}asetpts=N/SR/TB[{out_pad}]"));
            } else {
                let norm_flag = if mix.normalize { 1 } else { 0 };
                filter_parts.push(format!(
                    "{mix_inputs}amix=inputs={valid_count}:duration=longest:dropout_transition=0:normalize={norm_flag},asetpts=N/SR/TB[{out_pad}]"
                ));
            }
            mixed_out_pads.push(Some(out_pad));
        }

        if !filter_parts.is_empty() {
            args.push("-filter_complex".into());
            args.push(filter_parts.join(";"));
        }

        let is_mp4 = req.output_format.eq_ignore_ascii_case("mp4")
            || (req.output_format.is_empty()
                && req.output_path.to_lowercase().ends_with(".mp4"));
        let fmt_label = if is_mp4 { "MP4" } else { "MKV" };

        // Map video stream — STRICTLY `-c:v copy` (for Smart Cut, the tiny boundary GOPs are already matched!)
        args.push("-map".into());
        args.push("0:v:0".into());
        args.push("-c:v".into());
        args.push("copy".into());

        // For HEVC inside MP4, tag as `hvc1` so macOS QuickTime / Finder / Windows Media Player play it natively!
        if is_mp4 {
            let is_hevc = req
                .video_meta
                .as_ref()
                .map(|m| {
                    let c = m.codec_name.to_lowercase();
                    c == "hevc" || c == "h265"
                })
                .unwrap_or(false);
            if is_hevc {
                args.push("-tag:v".into());
                args.push(if use_annexb_ts_splice { "hev1" } else { "hvc1" }.into());
            }
        }

        // Map independent (unmixed) audio tracks — ZERO RE-ENCODE when untouched; lossless FLAC/AAC when timeline-edited
        let mut out_audio_idx: usize = 0;
        for (i, track) in req.keep_audio_tracks.iter().enumerate() {
            if let Some(ref pad) = internal_filtered_pads.get(i).and_then(|x| x.as_ref()) {
                args.push("-map".into());
                args.push(format!("[{pad}]"));
                args.push(format!("-c:a:{out_audio_idx}"));
                if is_mp4 {
                    args.push("aac".into());
                    args.push(format!("-b:a:{out_audio_idx}"));
                    args.push("320k".into());
                } else {
                    args.push("flac".into());
                    args.push(format!("-compression_level:a:{out_audio_idx}"));
                    args.push("5".into());
                }
            } else {
                let audio_in_idx = if req.is_full_file && has_mosaics {
                    raw_source_input_idx.unwrap_or(media_source_input_idx)
                } else {
                    media_source_input_idx
                };
                args.push("-map".into());
                args.push(format!("{audio_in_idx}:a:{}", track.audio_index));
                args.push(format!("-c:a:{out_audio_idx}"));
                args.push("copy".into());
            }
            args.push(format!("-metadata:s:a:{out_audio_idx}"));
            args.push(format!("title={}", track.title));
            if is_mp4 {
                args.push(format!("-metadata:s:a:{out_audio_idx}"));
                args.push(format!("handler_name={}", track.title));
            }
            if let Some(ref lang) = track.language {
                if !lang.trim().is_empty() {
                    args.push(format!("-metadata:s:a:{out_audio_idx}"));
                    args.push(format!("language={}", lang.trim()));
                }
            }
            args.push(format!("-disposition:a:{out_audio_idx}"));
            args.push(if track.is_default {
                "default".into()
            } else {
                "0".into()
            });
            out_audio_idx += 1;
        }

        // Map imported external audio tracks — ZERO RE-ENCODE when untouched; lossless FLAC/AAC when timeline-edited
        for (i, ext_a) in req.external_audio_tracks.iter().enumerate() {
            let Some(in_idx) = ext_audio_input_indices.get(i).copied().flatten() else {
                continue;
            };
            if let Some(ref pad) = external_filtered_pads.get(i).and_then(|x| x.as_ref()) {
                args.push("-map".into());
                args.push(format!("[{pad}]"));
                args.push(format!("-c:a:{out_audio_idx}"));
                if is_mp4 {
                    args.push("aac".into());
                    args.push(format!("-b:a:{out_audio_idx}"));
                    args.push("320k".into());
                } else {
                    args.push("flac".into());
                    args.push(format!("-compression_level:a:{out_audio_idx}"));
                    args.push("5".into());
                }
            } else {
                args.push("-map".into());
                args.push(format!("{in_idx}:a:0"));
                args.push(format!("-c:a:{out_audio_idx}"));
                args.push("copy".into());
            }
            args.push(format!("-metadata:s:a:{out_audio_idx}"));
            args.push(format!("title={}", ext_a.title));
            if is_mp4 {
                args.push(format!("-metadata:s:a:{out_audio_idx}"));
                args.push(format!("handler_name={}", ext_a.title));
            }
            if let Some(ref lang) = ext_a.language {
                if !lang.trim().is_empty() {
                    args.push(format!("-metadata:s:a:{out_audio_idx}"));
                    args.push(format!("language={}", lang.trim()));
                }
            }
            args.push(format!("-disposition:a:{out_audio_idx}"));
            args.push(if ext_a.is_default {
                "default".into()
            } else {
                "0".into()
            });
            out_audio_idx += 1;
        }

        // Map mixed audio tracks — lossless FLAC (or PCM / ALAC in MP4 / AAC)
        for (m_idx, mix) in req.mixed_audio_tracks.iter().enumerate() {
            let Some(ref out_pad) = mixed_out_pads.get(m_idx).and_then(|x| x.as_ref()) else {
                continue;
            };
            args.push("-map".into());
            args.push(format!("[{out_pad}]"));
            args.push(format!("-c:a:{out_audio_idx}"));
            match mix.codec.as_str() {
                "pcm_s24le" => {
                    // Strict MP4 does not accept raw PCM; use bit-exact lossless ALAC in MP4!
                    if is_mp4 {
                        args.push("alac".into());
                    } else {
                        args.push("pcm_s24le".into());
                    }
                }
                "aac" => {
                    args.push("aac".into());
                    args.push(format!("-b:a:{out_audio_idx}"));
                    args.push("320k".into());
                }
                _ => {
                    args.push("flac".into());
                    args.push(format!("-compression_level:a:{out_audio_idx}"));
                    args.push("5".into());
                }
            }
            args.push(format!("-metadata:s:a:{out_audio_idx}"));
            args.push(format!("title={}", mix.title));
            if is_mp4 {
                args.push(format!("-metadata:s:a:{out_audio_idx}"));
                args.push(format!("handler_name={}", mix.title));
            }
            args.push(format!("-disposition:a:{out_audio_idx}"));
            args.push(if mix.is_default {
                "default".into()
            } else {
                "0".into()
            });
            out_audio_idx += 1;
        }

        // Preserve selected internal + imported external subtitle tracks according to target container (MKV vs MP4)
        if !req.subtitle_tracks.is_empty() {
            let mut out_sub_idx: usize = 0;
            for (pos, sub) in req.subtitle_tracks.iter().enumerate() {
                let map_spec = if sub.source_kind == "external" {
                    let Some(in_idx) = ext_sub_input_indices.get(pos).copied().flatten() else {
                        continue;
                    };
                    format!("{in_idx}:s:0")
                } else {
                    let Some(s_idx) = sub.subtitle_index else {
                        continue;
                    };
                    let in_idx = int_sub_input_indices
                        .get(pos)
                        .copied()
                        .flatten()
                        .unwrap_or(media_source_input_idx);
                    format!("{in_idx}:s:{s_idx}")
                };

                let c = sub.codec_name.to_lowercase();
                let target_codec: Option<&str> = if is_mp4 {
                    if matches!(c.as_str(), "mov_text" | "tx3g") {
                        Some("copy")
                    } else if matches!(
                        c.as_str(),
                        "subrip" | "srt" | "ass" | "ssa" | "webvtt" | "text" | "ttml"
                    ) {
                        Some("mov_text")
                    } else {
                        None
                    }
                } else {
                    if matches!(
                        c.as_str(),
                        "subrip"
                            | "srt"
                            | "ass"
                            | "ssa"
                            | "hdmv_pgs_subtitle"
                            | "dvd_subtitle"
                            | "webvtt"
                            | "dvb_subtitle"
                            | "hdmv_text_subtitle"
                            | "arib_caption"
                    ) {
                        Some("copy")
                    } else if matches!(
                        c.as_str(),
                        "mov_text" | "tx3g" | "text" | "ttml" | "eia_608" | "eia_708" | "scc" | "stl"
                    ) {
                        Some("srt")
                    } else {
                        None
                    }
                };

                if let Some(tc) = target_codec {
                    args.push("-map".into());
                    args.push(map_spec);
                    args.push(format!("-c:s:{out_sub_idx}"));
                    args.push(tc.into());
                    if !sub.title.trim().is_empty() {
                        args.push(format!("-metadata:s:s:{out_sub_idx}"));
                        args.push(format!("title={}", sub.title.trim()));
                        if is_mp4 {
                            args.push(format!("-metadata:s:s:{out_sub_idx}"));
                            args.push(format!("handler_name={}", sub.title.trim()));
                        }
                    }
                    if let Some(ref lang) = sub.language {
                        if !lang.trim().is_empty() {
                            args.push(format!("-metadata:s:s:{out_sub_idx}"));
                            args.push(format!("language={}", lang.trim()));
                        }
                    }
                    args.push(format!("-disposition:s:{out_sub_idx}"));
                    args.push(if sub.is_default {
                        "default".into()
                    } else {
                        "0".into()
                    });
                    out_sub_idx += 1;
                }
            }
        } else if req.keep_subtitles && !req.subtitle_codecs.is_empty() {
            let mut out_sub_idx: usize = 0;
            for (src_s_idx, codec) in req.subtitle_codecs.iter().enumerate() {
                let c = codec.to_lowercase();
                if is_mp4 {
                    if matches!(c.as_str(), "mov_text" | "tx3g") {
                        args.push("-map".into());
                        args.push(format!("{media_source_input_idx}:s:{src_s_idx}"));
                        args.push(format!("-c:s:{out_sub_idx}"));
                        args.push("copy".into());
                        out_sub_idx += 1;
                    } else if matches!(
                        c.as_str(),
                        "subrip" | "srt" | "ass" | "ssa" | "webvtt" | "text" | "ttml"
                    ) {
                        args.push("-map".into());
                        args.push(format!("{media_source_input_idx}:s:{src_s_idx}"));
                        args.push(format!("-c:s:{out_sub_idx}"));
                        args.push("mov_text".into());
                        out_sub_idx += 1;
                    }
                } else {
                    let is_mkv_native = matches!(
                        c.as_str(),
                        "subrip"
                            | "srt"
                            | "ass"
                            | "ssa"
                            | "hdmv_pgs_subtitle"
                            | "dvd_subtitle"
                            | "webvtt"
                            | "dvb_subtitle"
                            | "hdmv_text_subtitle"
                            | "arib_caption"
                    );
                    let is_convertible_text = matches!(
                        c.as_str(),
                        "mov_text" | "tx3g" | "text" | "ttml" | "eia_608" | "eia_708" | "scc" | "stl"
                    );

                    if is_mkv_native {
                        args.push("-map".into());
                        args.push(format!("{media_source_input_idx}:s:{src_s_idx}"));
                        args.push(format!("-c:s:{out_sub_idx}"));
                        args.push("copy".into());
                        out_sub_idx += 1;
                    } else if is_convertible_text {
                        args.push("-map".into());
                        args.push(format!("{media_source_input_idx}:s:{src_s_idx}"));
                        args.push(format!("-c:s:{out_sub_idx}"));
                        args.push("srt".into());
                        out_sub_idx += 1;
                    }
                }
            }
        }

        if req.is_full_file {
            args.push("-map_chapters".into());
            args.push(media_source_input_idx.to_string());
        } else {
            args.push("-map_chapters".into());
            args.push("-1".into());
        }
        args.push("-avoid_negative_ts".into());
        args.push("make_zero".into());
        args.push("-max_interleave_delta".into());
        args.push("0".into());
        if is_mp4 {
            // Allow FLAC/Opus/TrueHD in MP4 & preserve UTF-8 metadata tags without 2x faststart rewrite on 100GB files
            args.push("-strict".into());
            args.push("unofficial".into());
            args.push("-movflags".into());
            args.push("+use_metadata_tags".into());
            args.push("-f".into());
            args.push("mp4".into());
        } else {
            args.push("-f".into());
            args.push("matroska".into());
        }
        args.push(req.output_path.clone());

        let _ = app.emit(
            "export-progress",
            ExportProgressEvent {
                status: "running".into(),
                percent: progress_base_pct,
                out_time_sec: 0.0,
                expected_duration_sec: expected_duration,
                speed: "准备中...".into(),
                written_bytes: 0,
                message: if use_smart_cut {
                    "帧精确剪辑：单遍无损拼接封装中...".into()
                } else {
                    "正在启动单遍无损封装...".into()
                },
                output_path: req.output_path.clone(),
                eta_sec: None,
                write_bytes_per_sec: None,
                elapsed_sec: Some(total_started.elapsed().as_secs_f64()),
            },
        );

        let mut cmd = Command::new(ffmpeg);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }

        let mux_started = std::time::Instant::now();
        let mut child = cmd.spawn().map_err(|e| format!("启动 ffmpeg 失败: {e}"))?;
        *self.active_pid.lock() = child.id();

        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();

        let stderr_handle = tokio::spawn(async move {
            let mut reader = BufReader::new(stderr).lines();
            let mut tail = std::collections::VecDeque::with_capacity(128);
            let mut total_lines: usize = 0;
            while let Ok(Some(line)) = reader.next_line().await {
                total_lines += 1;
                if tail.len() >= 120 {
                    tail.pop_front();
                }
                tail.push_back(line);
            }
            summarize_ffmpeg_stderr(tail.into_iter().collect(), total_lines)
        });

        let mut reader = BufReader::new(stdout).lines();
        let mut out_time_sec: f64 = 0.0;
        let mut speed = String::from("0x");
        let mut written_bytes: u64 = 0;

        while let Ok(Some(line)) = reader.next_line().await {
            if let Some((k, v)) = line.split_once('=') {
                let v = v.trim();
                match k.trim() {
                    "out_time_us" | "out_time_ms" => {
                        if let Ok(us) = v.parse::<i64>() {
                            if us >= 0 {
                                out_time_sec = (us as f64) / 1_000_000.0;
                            }
                        }
                    }
                    "total_size" => {
                        if let Ok(b) = v.parse::<u64>() {
                            written_bytes = b;
                        }
                    }
                    "speed" => {
                        speed = v.to_string();
                    }
                    "progress" => {
                        let raw_ratio = (out_time_sec / expected_duration).clamp(0.0, 1.0);
                        let pct = (progress_base_pct + raw_ratio * (99.5 - progress_base_pct))
                            .clamp(0.0, 99.5);
                        let mux_elapsed = mux_started.elapsed().as_secs_f64();
                        let write_bps = if mux_elapsed > 0.15 && written_bytes > 0 {
                            Some(written_bytes as f64 / mux_elapsed)
                        } else {
                            None
                        };
                        let remaining_media = (expected_duration - out_time_sec).max(0.0);
                        let speed_mult = speed
                            .trim()
                            .trim_end_matches(['x', 'X'])
                            .parse::<f64>()
                            .ok()
                            .filter(|v| v.is_finite() && *v > 0.05);
                        let eta_sec = if let Some(mult) = speed_mult {
                            Some(remaining_media / mult)
                        } else if out_time_sec > 0.3 && mux_elapsed > 0.2 {
                            Some(remaining_media * (mux_elapsed / out_time_sec))
                        } else {
                            None
                        };

                        let _ = app.emit(
                            "export-progress",
                            ExportProgressEvent {
                                status: "running".into(),
                                percent: pct,
                                out_time_sec,
                                expected_duration_sec: expected_duration,
                                speed: speed.clone(),
                                written_bytes,
                                message: if use_smart_cut {
                                    "帧精确无损拼接中".into()
                                } else {
                                    "无损直出封装中".into()
                                },
                                output_path: req.output_path.clone(),
                                eta_sec,
                                write_bytes_per_sec: write_bps,
                                elapsed_sec: Some(total_started.elapsed().as_secs_f64()),
                            },
                        );
                    }
                    _ => {}
                }
            }
        }

        let status = child
            .wait()
            .await
            .map_err(|e| format!("等待导出进程失败: {e}"))?;
        *self.active_pid.lock() = None;

        let stderr_text = stderr_handle.await.unwrap_or_default();
        if *self.cancelled.lock() {
            return self.emit_cancelled(app, req, expected_duration);
        }

        if !status.success() {
            let msg = if stderr_text.trim().is_empty() {
                format!("FFmpeg 导出失败 (退出码 {:?})", status.code())
            } else {
                format!("FFmpeg 导出失败:\n{stderr_text}")
            };
            let _ = app.emit(
                "export-progress",
                ExportProgressEvent {
                    status: "error".into(),
                    percent: 0.0,
                    out_time_sec,
                    expected_duration_sec: expected_duration,
                    speed,
                    written_bytes,
                    message: msg.clone(),
                    output_path: req.output_path.clone(),
                    eta_sec: None,
                    write_bytes_per_sec: None,
                    elapsed_sec: Some(total_started.elapsed().as_secs_f64()),
                },
            );
            return Err(msg);
        }

        let final_size = std::fs::metadata(&req.output_path)
            .map(|m| m.len())
            .unwrap_or(written_bytes);
        let total_elapsed = total_started.elapsed().as_secs_f64();
        let avg_bps = if total_elapsed > 0.05 && final_size > 0 {
            Some(final_size as f64 / total_elapsed)
        } else {
            None
        };

        let _ = app.emit(
            "export-progress",
            ExportProgressEvent {
                status: "done".into(),
                percent: 100.0,
                out_time_sec: expected_duration,
                expected_duration_sec: expected_duration,
                speed,
                written_bytes: final_size,
                message: if use_smart_cut {
                    format!("帧精确 {fmt_label} 导出完成！")
                } else {
                    format!("无损 {fmt_label} 导出完成！")
                },
                output_path: req.output_path.clone(),
                eta_sec: Some(0.0),
                write_bytes_per_sec: avg_bps,
                elapsed_sec: Some(total_elapsed),
            },
        );

        Ok(req.output_path.clone())
    }

    /// Multi-clip timeline export (HDRCut 2.5):
    /// - Merges contiguous same-file splits so un-deleted razor cuts cause ZERO extra work or re-encoding.
    /// - Stream-compatible clips use direct FFmpeg `concat` demuxer with `-c copy` (ZERO re-encoding, SSD-speed!).
    /// - Only clips with incompatible codec / resolution / FPS / HDR transfer are hardware-normalized (VideoToolbox
    ///   on macOS, software fallback elsewhere) to match the primary clip before lossless concat.
    async fn run_multi_clip_export(
        &self,
        app: &AppHandle,
        ffmpeg: &Path,
        req: &ExportRequest,
        expected_duration: f64,
        temp_files: &mut Vec<PathBuf>,
    ) -> Result<String, String> {
        let total_started = std::time::Instant::now();
        let merged = merge_contiguous_video_clips(&req.video_clips);
        if merged.is_empty() {
            return Err("没有可导出的视频片段".to_string());
        }

        let primary = &merged[0];
        let primary_codec = primary
            .codec_name
            .as_deref()
            .or_else(|| req.video_meta.as_ref().map(|m| m.codec_name.as_str()))
            .unwrap_or("hevc")
            .to_ascii_lowercase();
        let any_has_audio = merged.iter().any(|c| c.has_audio);
        let all_same_audio_presence = merged.iter().all(|c| c.has_audio == any_has_audio);
        let all_compatible = all_same_audio_presence
            && merged.iter().all(|c| clips_stream_compatible(primary, c));

        // Map each merged clip's unified timeline range [tl_start, tl_end] and slice any overlapping
        // mosaic tracks directly into clip-local source timestamps so unmosaicked clips stay 100% `-c:v copy`!
        let mut clip_mosaic_slices: Vec<Vec<crate::mosaic::MosaicTrack>> =
            Vec::with_capacity(merged.len());
        let mut tl_cursor = 0.0_f64;
        for clip in &merged {
            let clip_dur = (clip.source_end - clip.source_start).max(0.05);
            let tl_start = tl_cursor;
            let tl_end = tl_cursor + clip_dur;
            tl_cursor = tl_end;
            clip_mosaic_slices.push(slice_mosaics_for_clip(
                &req.mosaic_tracks,
                tl_start,
                tl_end,
                clip.source_start,
            ));
        }
        let any_clip_has_mosaic = clip_mosaic_slices.iter().any(|v| !v.is_empty());
        let any_reencoded_clip = !all_compatible || any_clip_has_mosaic;

        // When splicing `-c:v copy` clips with hardware-encoded (normalized/mosaicked) clips for H.264/HEVC,
        // use Annex-B MPEG-TS intermediates so every IDR carries in-band VPS/SPS/PPS with ZERO decode errors!
        let use_annexb_ts = any_reencoded_clip
            && (primary_codec.contains("hevc")
                || primary_codec.contains("265")
                || primary_codec.contains("h264")
                || primary_codec.contains("avc"));
        let (temp_ext, temp_fmt) = if use_annexb_ts {
            ("ts", "mpegts")
        } else {
            ("mkv", "matroska")
        };

        let out_fmt = req.output_format.trim().to_ascii_lowercase();
        let is_mp4 = out_fmt == "mp4"
            || req
                .output_path
                .to_ascii_lowercase()
                .ends_with(".mp4");
        // Mosaics are already rendered per-clip right here; only Advanced Export needs a follow-up pass.
        let needs_intermediate_target = req.advanced.is_some();

        // Prepare ffconcat manifest: compatible unmosaicked clips stay 100% `-c:v copy`,
        // only mosaicked or heterogeneous clips are hardware-encoded in ONE pass!
        let concat_path = std::env::temp_dir()
            .join(format!("hdrcut_multiclip_{}.ffconcat", uuid::Uuid::new_v4()));
        temp_files.push(concat_path.clone());

        let mut manifest = String::from("ffconcat version 1.0\n");
        let total_clips = merged.len();
        let mut normalized_count = 0usize;
        let mut mosaicked_count = 0usize;

        for (idx, clip) in merged.iter().enumerate() {
            if *self.cancelled.lock() {
                return self.emit_cancelled(app, req, expected_duration);
            }

            let clip_dur = (clip.source_end - clip.source_start).max(0.05);
            let clip_tracks = &clip_mosaic_slices[idx];
            let clip_has_mosaic = !clip_tracks.is_empty();
            let is_compat = clips_stream_compatible(primary, clip)
                && (clip.has_audio == any_has_audio);
            let step_base = (idx as f64 / total_clips.max(1) as f64) * 74.0;
            let step_span = 74.0 / total_clips.max(1) as f64;

            if !clip_has_mosaic && is_compat && !any_reencoded_clip {
                let esc = escape_ffconcat_path(&clip.file_path);
                manifest.push_str(&format!("file '{esc}'\n"));
                if clip.source_start > 0.005 {
                    manifest.push_str(&format!("inpoint {:.6}\n", clip.source_start));
                }
                manifest.push_str(&format!("outpoint {:.6}\n", clip.source_end));
            } else if clip_has_mosaic {
                mosaicked_count += 1;
                if !is_compat {
                    normalized_count += 1;
                }

                // TRUE GOP-LEVEL ZERO-REENCODE SPLITTING FOR LONG COMPATIBLE CLIPS!
                // If Clip 1 is e.g. 26m50s 4K HEVC with only a 10s mosaic, keep the other 26m40s 100% `-c:v copy`
                // via Annex-B MPEG-TS and hardware-encode ONLY the short mosaicked GOP window(s)!
                let mut gop_split_handled = false;
                if is_compat && use_annexb_ts && clip_dur > 15.0 {
                    let mut clip_kfs = clip.keyframes.clone();
                    if clip_kfs.is_empty() {
                        for mt in clip_tracks {
                            if let Ok(k1) =
                                probe_keyframes_near(&clip.file_path, mt.start_time, 20.0).await
                            {
                                clip_kfs.extend(k1);
                            }
                            if let Ok(k2) =
                                probe_keyframes_near(&clip.file_path, mt.end_time, 20.0).await
                            {
                                clip_kfs.extend(k2);
                            }
                        }
                        clip_kfs.sort_by(|a, b| {
                            a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
                        });
                        clip_kfs.dedup_by(|a, b| (*a - *b).abs() < 0.001);
                    }
                    let clip_fps = clip
                        .fps
                        .or_else(|| primary.fps)
                        .filter(|f| *f >= 1.0 && *f <= 240.0)
                        .unwrap_or(30.0);
                    let sub_pieces = split_smart_plan_for_mosaics(
                        vec![SmartPiece::CopySource {
                            start: clip.source_start,
                            end: clip.source_end,
                        }],
                        clip_tracks,
                        &clip_kfs,
                        clip.source_end,
                        clip_fps,
                    );
                    let has_copy_sub = sub_pieces
                        .iter()
                        .any(|p| matches!(p, SmartPiece::CopySource { .. }));
                    let reenc_sub_dur: f64 = sub_pieces
                        .iter()
                        .map(|p| match p {
                            SmartPiece::ReencodeClip { duration, .. } => *duration,
                            SmartPiece::CopySource { .. } => 0.0,
                        })
                        .sum();

                    if has_copy_sub && reenc_sub_dur < clip_dur * 0.72 {
                        gop_split_handled = true;
                        let sub_total = sub_pieces.len().max(1);
                        for (sidx, sp) in sub_pieces.into_iter().enumerate() {
                            if *self.cancelled.lock() {
                                return self.emit_cancelled(app, req, expected_duration);
                            }
                            let sub_base = step_base + (sidx as f64 / sub_total as f64) * step_span;
                            let sub_span = step_span / sub_total as f64;
                            match sp {
                                SmartPiece::CopySource { start, end } => {
                                    let _ = app.emit(
                                        "export-progress",
                                        ExportProgressEvent {
                                            status: "running".into(),
                                            percent: sub_base,
                                            out_time_sec: 0.0,
                                            expected_duration_sec: expected_duration,
                                            speed: "无损直拷".into(),
                                            written_bytes: 0,
                                            message: format!(
                                                "片段 [{}/{}] 无损直拷未打码区间 ({}/{})（100% 零重编码）...",
                                                idx + 1,
                                                total_clips,
                                                sidx + 1,
                                                sub_total
                                            ),
                                            output_path: req.output_path.clone(),
                                            eta_sec: None,
                                            write_bytes_per_sec: None,
                                            elapsed_sec: Some(total_started.elapsed().as_secs_f64()),
                                        },
                                    );
                                    let ts_part = std::env::temp_dir().join(format!(
                                        "hdrcut_mcopy_{}_{}_{}.ts",
                                        idx,
                                        sidx,
                                        uuid::Uuid::new_v4()
                                    ));
                                    temp_files.push(ts_part.clone());
                                    self.prepare_lossless_copy_ts_slice(
                                        ffmpeg,
                                        &clip.file_path,
                                        &primary_codec,
                                        start,
                                        end,
                                        clip.source_end,
                                        any_has_audio,
                                        clip.has_audio,
                                        &ts_part,
                                        temp_files,
                                    )
                                    .await?;
                                    let esc = escape_ffconcat_path(&ts_part.to_string_lossy());
                                    manifest.push_str(&format!("file '{esc}'\n"));
                                }
                                SmartPiece::ReencodeClip {
                                    start, duration, ..
                                } => {
                                    let msg = format!(
                                        "片段 [{}/{}] 局部打码硬件加速编码 ({}/{})（未打码区间零重编码）...",
                                        idx + 1,
                                        total_clips,
                                        sidx + 1,
                                        sub_total
                                    );
                                    let _ = app.emit(
                                        "export-progress",
                                        ExportProgressEvent {
                                            status: "running".into(),
                                            percent: sub_base,
                                            out_time_sec: 0.0,
                                            expected_duration_sec: expected_duration,
                                            speed: "准备打码...".into(),
                                            written_bytes: 0,
                                            message: msg.clone(),
                                            output_path: req.output_path.clone(),
                                            eta_sec: None,
                                            write_bytes_per_sec: None,
                                            elapsed_sec: Some(total_started.elapsed().as_secs_f64()),
                                        },
                                    );
                                    let mut sub_clip = clip.clone();
                                    sub_clip.source_start = start;
                                    sub_clip.source_end = start + duration;
                                    let ts_part = std::env::temp_dir().join(format!(
                                        "hdrcut_mgop_{}_{}_{}.ts",
                                        idx,
                                        sidx,
                                        uuid::Uuid::new_v4()
                                    ));
                                    temp_files.push(ts_part.clone());
                                    let reporter = crate::mosaic_render::MosaicProgressReporter {
                                        app: app.clone(),
                                        output_path: req.output_path.clone(),
                                        expected_duration,
                                        pct_base: sub_base,
                                        pct_span: sub_span,
                                        message: msg,
                                        started: total_started,
                                    };
                                    crate::mosaic_render::encode_multiclip_mosaic_segment(
                                        ffmpeg,
                                        primary,
                                        req.video_meta.as_ref(),
                                        &sub_clip,
                                        clip_tracks,
                                        duration,
                                        any_has_audio,
                                        "mpegts",
                                        &ts_part,
                                        &self.active_pid,
                                        &self.cancelled,
                                        Some(&reporter),
                                    )
                                    .await?;
                                    let esc = escape_ffconcat_path(&ts_part.to_string_lossy());
                                    manifest.push_str(&format!("file '{esc}'\n"));
                                }
                            }
                        }
                    }
                }

                if !gop_split_handled {
                    let msg = format!(
                        "硬件加速渲染打码片段 [{}/{}]（未打码片段保持 100% 零重编码）...",
                        idx + 1,
                        total_clips
                    );
                    let _ = app.emit(
                        "export-progress",
                        ExportProgressEvent {
                            status: "running".into(),
                            percent: step_base,
                            out_time_sec: 0.0,
                            expected_duration_sec: expected_duration,
                            speed: "准备打码...".into(),
                            written_bytes: 0,
                            message: msg.clone(),
                            output_path: req.output_path.clone(),
                            eta_sec: None,
                            write_bytes_per_sec: None,
                            elapsed_sec: Some(total_started.elapsed().as_secs_f64()),
                        },
                    );
                    let tmp_clip = std::env::temp_dir().join(format!(
                        "hdrcut_mmosaic_{}_{}.{temp_ext}",
                        idx,
                        uuid::Uuid::new_v4()
                    ));
                    temp_files.push(tmp_clip.clone());
                    let reporter = crate::mosaic_render::MosaicProgressReporter {
                        app: app.clone(),
                        output_path: req.output_path.clone(),
                        expected_duration,
                        pct_base: step_base,
                        pct_span: step_span,
                        message: msg,
                        started: total_started,
                    };
                    crate::mosaic_render::encode_multiclip_mosaic_segment(
                        ffmpeg,
                        primary,
                        req.video_meta.as_ref(),
                        clip,
                        clip_tracks,
                        clip_dur,
                        any_has_audio,
                        temp_fmt,
                        &tmp_clip,
                        &self.active_pid,
                        &self.cancelled,
                        Some(&reporter),
                    )
                    .await?;
                    let esc = escape_ffconcat_path(&tmp_clip.to_string_lossy());
                    manifest.push_str(&format!("file '{esc}'\n"));
                }
            } else if is_compat {
                // Keep video 100% lossless (-c:v copy) while aligning container/Annex-B headers with siblings
                let _ = app.emit(
                    "export-progress",
                    ExportProgressEvent {
                        status: "running".into(),
                        percent: step_base,
                        out_time_sec: 0.0,
                        expected_duration_sec: expected_duration,
                        speed: "无损直拷".into(),
                        written_bytes: 0,
                        message: format!(
                            "无损直拷片段 [{}/{}]（视频 100% 零重编码）...",
                            idx + 1,
                            total_clips
                        ),
                        output_path: req.output_path.clone(),
                        eta_sec: None,
                        write_bytes_per_sec: None,
                        elapsed_sec: Some(total_started.elapsed().as_secs_f64()),
                    },
                );
                let tmp_clip = std::env::temp_dir().join(format!(
                    "hdrcut_mclip_{}_{}.{temp_ext}",
                    idx,
                    uuid::Uuid::new_v4()
                ));
                temp_files.push(tmp_clip.clone());
                self.prepare_lossless_sibling_clip(
                    ffmpeg,
                    clip,
                    &primary_codec,
                    clip_dur,
                    any_has_audio,
                    temp_fmt,
                    &tmp_clip,
                )
                .await?;
                let esc = escape_ffconcat_path(&tmp_clip.to_string_lossy());
                manifest.push_str(&format!("file '{esc}'\n"));
            } else {
                normalized_count += 1;
                let _ = app.emit(
                    "export-progress",
                    ExportProgressEvent {
                        status: "running".into(),
                        percent: step_base,
                        out_time_sec: 0.0,
                        expected_duration_sec: expected_duration,
                        speed: "硬件对齐".into(),
                        written_bytes: 0,
                        message: format!(
                            "硬件对齐异构视频片段 [{}/{}]...",
                            idx + 1,
                            total_clips
                        ),
                        output_path: req.output_path.clone(),
                        eta_sec: None,
                        write_bytes_per_sec: None,
                        elapsed_sec: Some(total_started.elapsed().as_secs_f64()),
                    },
                );
                let tmp_clip = std::env::temp_dir().join(format!(
                    "hdrcut_mnorm_{}_{}.{temp_ext}",
                    idx,
                    uuid::Uuid::new_v4()
                ));
                temp_files.push(tmp_clip.clone());
                self.normalize_clip_to_primary(
                    ffmpeg,
                    primary,
                    req.video_meta.as_ref(),
                    clip,
                    clip_dur,
                    any_has_audio,
                    temp_fmt,
                    &tmp_clip,
                )
                .await?;
                let esc = escape_ffconcat_path(&tmp_clip.to_string_lossy());
                manifest.push_str(&format!("file '{esc}'\n"));
            }
        }

        std::fs::write(&concat_path, &manifest)
            .map_err(|e| format!("写入多片段拼接清单失败: {e}"))?;

        // Choose final destination (or intermediate stitched MKV if Advanced Export follows)
        let stitch_out = if needs_intermediate_target {
            let p = std::env::temp_dir()
                .join(format!("hdrcut_mstitched_{}.mkv", uuid::Uuid::new_v4()));
            temp_files.push(p.clone());
            p
        } else {
            PathBuf::from(&req.output_path)
        };

        let mut args: Vec<String> = vec![
            "-y".into(),
            "-hide_banner".into(),
            "-loglevel".into(),
            "warning".into(),
            "-progress".into(),
            "pipe:1".into(),
            "-nostats".into(),
            "-f".into(),
            "concat".into(),
            "-safe".into(),
            "0".into(),
            "-i".into(),
            concat_path.to_string_lossy().to_string(),
        ];

        // Attach subtitle inputs (primary clip internal subtitles + imported external subtitle files)
        // so multi-clip exports preserve ALL enabled subtitles (titles, languages, defaults, delays)!
        let mut next_in_idx: usize = 1;
        let out_is_mp4_final = is_mp4 && !needs_intermediate_target;

        // Collect primary source clip timeline spans so internal subtitles stay aligned even if trimmed/cut
        let mut primary_spans: Vec<(f64, f64, f64)> = Vec::new();
        {
            let mut cur_tl = 0.0_f64;
            for c in &merged {
                let d = (c.source_end - c.source_start).max(0.05);
                if c.file_path == req.input_path {
                    primary_spans.push((cur_tl, c.source_start, c.source_end));
                }
                cur_tl += d;
            }
        }
        let build_primary_sub_input =
            |delay_sec: f64, temp_files: &mut Vec<PathBuf>| -> Result<Vec<String>, String> {
                if primary_spans.len() <= 1 {
                    let (tl_s, src_s, src_e) = primary_spans
                        .first()
                        .copied()
                        .unwrap_or((0.0, 0.0, req.total_source_duration));
                    let total_shift = tl_s + delay_sec;
                    let mut in_args: Vec<String> = Vec::new();
                    if total_shift.abs() > 0.001 {
                        in_args.extend(["-itsoffset".into(), format!("{total_shift:.3}")]);
                    }
                    if src_s > 0.005 {
                        in_args.extend(["-ss".into(), format!("{src_s:.6}")]);
                    }
                    let span_dur = (src_e - src_s).max(0.05);
                    if req.total_source_duration > 0.05 && src_e < req.total_source_duration - 0.1 {
                        in_args.extend(["-t".into(), format!("{span_dur:.6}")]);
                    }
                    in_args.extend(["-i".into(), req.input_path.clone()]);
                    Ok(in_args)
                } else {
                    let sub_ff = std::env::temp_dir()
                        .join(format!("hdrcut_msub_{}.ffconcat", uuid::Uuid::new_v4()));
                    let esc = escape_ffconcat_path(&req.input_path);
                    let mut body = String::from("ffconcat version 1.0\n");
                    for &(_, src_s, src_e) in &primary_spans {
                        body.push_str(&format!("file '{esc}'\n"));
                        if src_s > 0.002 {
                            body.push_str(&format!("inpoint {src_s:.6}\n"));
                        }
                        if req.total_source_duration > 0.05 && src_e < req.total_source_duration - 0.08
                        {
                            body.push_str(&format!("outpoint {src_e:.6}\n"));
                        }
                    }
                    std::fs::write(&sub_ff, &body)
                        .map_err(|e| format!("写入多片段字幕清单失败: {e}"))?;
                    temp_files.push(sub_ff.clone());
                    let mut in_args: Vec<String> = Vec::new();
                    let total_shift = primary_spans[0].0 + delay_sec;
                    if total_shift.abs() > 0.001 {
                        in_args.extend(["-itsoffset".into(), format!("{total_shift:.3}")]);
                    }
                    in_args.extend([
                        "-f".into(),
                        "concat".into(),
                        "-safe".into(),
                        "0".into(),
                        "-i".into(),
                        sub_ff.to_string_lossy().to_string(),
                    ]);
                    Ok(in_args)
                }
            };

        let mut int_sub_in_cache: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let mut sub_map_entries: Vec<(String, String, String, Option<String>, bool)> = Vec::new();

        if !req.subtitle_tracks.is_empty() {
            for sub in &req.subtitle_tracks {
                let c = sub.codec_name.to_lowercase();
                let target_codec: Option<&str> = if out_is_mp4_final {
                    if matches!(c.as_str(), "mov_text" | "tx3g") {
                        Some("copy")
                    } else if matches!(
                        c.as_str(),
                        "subrip" | "srt" | "ass" | "ssa" | "webvtt" | "text" | "ttml"
                    ) {
                        Some("mov_text")
                    } else {
                        None
                    }
                } else if matches!(
                    c.as_str(),
                    "subrip"
                        | "srt"
                        | "ass"
                        | "ssa"
                        | "hdmv_pgs_subtitle"
                        | "dvd_subtitle"
                        | "webvtt"
                        | "dvb_subtitle"
                        | "hdmv_text_subtitle"
                        | "arib_caption"
                ) {
                    Some("copy")
                } else if matches!(
                    c.as_str(),
                    "mov_text" | "tx3g" | "text" | "ttml" | "eia_608" | "eia_708" | "scc" | "stl"
                ) {
                    Some("srt")
                } else {
                    None
                };
                let Some(tc) = target_codec else {
                    continue;
                };

                if sub.source_kind == "external" {
                    let Some(ref fp) = sub.file_path else {
                        continue;
                    };
                    if !Path::new(fp).is_file() {
                        continue;
                    }
                    if sub.delay_sec.abs() > 0.001 {
                        args.extend(["-itsoffset".into(), format!("{:.3}", sub.delay_sec)]);
                    }
                    args.extend(["-i".into(), fp.clone()]);
                    let in_idx = next_in_idx;
                    next_in_idx += 1;
                    sub_map_entries.push((
                        format!("{in_idx}:s:0"),
                        tc.to_string(),
                        sub.title.clone(),
                        sub.language.clone(),
                        sub.is_default,
                    ));
                } else if let Some(s_idx) = sub.subtitle_index {
                    let key = format!("{:.3}", sub.delay_sec);
                    let in_idx = if let Some(&existing) = int_sub_in_cache.get(&key) {
                        existing
                    } else {
                        let in_args = build_primary_sub_input(sub.delay_sec, temp_files)?;
                        args.extend(in_args);
                        let idx = next_in_idx;
                        next_in_idx += 1;
                        int_sub_in_cache.insert(key, idx);
                        idx
                    };
                    sub_map_entries.push((
                        format!("{in_idx}:s:{s_idx}"),
                        tc.to_string(),
                        sub.title.clone(),
                        sub.language.clone(),
                        sub.is_default,
                    ));
                }
            }
        } else if req.keep_subtitles && !req.subtitle_codecs.is_empty() {
            let in_args = build_primary_sub_input(0.0, temp_files)?;
            args.extend(in_args);
            let in_idx = next_in_idx;
            for (s_idx, codec) in req.subtitle_codecs.iter().enumerate() {
                let c = codec.to_lowercase();
                let target_codec: Option<&str> = if out_is_mp4_final {
                    if matches!(c.as_str(), "mov_text" | "tx3g") {
                        Some("copy")
                    } else if matches!(
                        c.as_str(),
                        "subrip" | "srt" | "ass" | "ssa" | "webvtt" | "text" | "ttml"
                    ) {
                        Some("mov_text")
                    } else {
                        None
                    }
                } else if matches!(
                    c.as_str(),
                    "subrip"
                        | "srt"
                        | "ass"
                        | "ssa"
                        | "hdmv_pgs_subtitle"
                        | "dvd_subtitle"
                        | "webvtt"
                        | "dvb_subtitle"
                        | "hdmv_text_subtitle"
                        | "arib_caption"
                ) {
                    Some("copy")
                } else if matches!(
                    c.as_str(),
                    "mov_text" | "tx3g" | "text" | "ttml" | "eia_608" | "eia_708" | "scc" | "stl"
                ) {
                    Some("srt")
                } else {
                    None
                };
                if let Some(tc) = target_codec {
                    sub_map_entries.push((
                        format!("{in_idx}:s:{s_idx}"),
                        tc.to_string(),
                        String::new(),
                        None,
                        s_idx == 0,
                    ));
                }
            }
        }

        args.extend(["-map".into(), "0:v:0".into(), "-c:v".into(), "copy".into()]);
        if any_has_audio {
            args.extend(["-map".into(), "0:a:0?".into(), "-c:a".into(), "copy".into()]);
        }

        let mut embedded_sub_meta: Vec<(String, String, Option<String>, bool)> = Vec::new();
        for (out_sub_idx, (map_spec, tc, title, lang, is_def)) in
            sub_map_entries.into_iter().enumerate()
        {
            embedded_sub_meta.push((tc.clone(), title.clone(), lang.clone(), is_def));
            args.extend([
                "-map".into(),
                map_spec,
                format!("-c:s:{out_sub_idx}"),
                tc,
            ]);
            if !title.trim().is_empty() {
                args.push(format!("-metadata:s:s:{out_sub_idx}"));
                args.push(format!("title={}", title.trim()));
                if out_is_mp4_final {
                    args.push(format!("-metadata:s:s:{out_sub_idx}"));
                    args.push(format!("handler_name={}", title.trim()));
                }
            }
            if let Some(ref l) = lang {
                if !l.trim().is_empty() {
                    args.push(format!("-metadata:s:s:{out_sub_idx}"));
                    args.push(format!("language={}", l.trim()));
                }
            }
            args.push(format!("-disposition:s:{out_sub_idx}"));
            args.push(if is_def { "default".into() } else { "0".into() });
        }

        if out_is_mp4_final {
            if use_annexb_ts && (primary_codec.contains("hevc") || primary_codec.contains("265")) {
                // `hev1` permits in-band VPS/SPS/PPS at splice points in MP4 containers
                args.extend(["-tag:v".into(), "hev1".into()]);
            }
            args.extend(["-movflags".into(), "+faststart".into()]);
        }
        args.push(stitch_out.to_string_lossy().to_string());

        let mut cmd = Command::new(ffmpeg);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动多片段拼接进程失败: {e}"))?;
        *self.active_pid.lock() = child.id();

        let stderr = child.stderr.take();
        let stderr_handle = tokio::spawn(async move {
            let mut lines = Vec::new();
            if let Some(err) = stderr {
                let mut reader = BufReader::new(err).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    lines.push(line);
                }
            }
            summarize_ffmpeg_stderr(lines, 100)
        });

        let pct_base = if !any_reencoded_clip { 0.0 } else { 75.0 };
        let pct_span = if needs_intermediate_target {
            (20.0_f64).min(95.0 - pct_base)
        } else {
            99.0 - pct_base
        };
        let mut speed = String::new();
        let mut out_time_sec = 0.0_f64;

        if let Some(stdout) = child.stdout.take() {
            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if let Some((k, v)) = line.split_once('=') {
                    match k.trim() {
                        "out_time_us" | "out_time_ms" => {
                            if let Ok(us) = v.trim().parse::<i64>() {
                                if us >= 0 {
                                    out_time_sec = us as f64 / 1_000_000.0;
                                }
                            }
                        }
                        "speed" => speed = v.trim().to_string(),
                        "progress" => {
                            let frac = (out_time_sec / expected_duration.max(0.1)).clamp(0.0, 1.0);
                            let written = std::fs::metadata(&stitch_out).map(|m| m.len()).unwrap_or(0);
                            let _ = app.emit(
                                "export-progress",
                                ExportProgressEvent {
                                    status: "running".into(),
                                    percent: (pct_base + frac * pct_span).clamp(0.0, 99.0),
                                    out_time_sec,
                                    expected_duration_sec: expected_duration,
                                    speed: speed.clone(),
                                    written_bytes: written,
                                    message: if normalized_count == 0 {
                                        "多片段无损直拷拼接中".into()
                                    } else {
                                        "多片段高速封装拼接中".into()
                                    },
                                    output_path: req.output_path.clone(),
                                    eta_sec: None,
                                    write_bytes_per_sec: None,
                                    elapsed_sec: Some(total_started.elapsed().as_secs_f64()),
                                },
                            );
                        }
                        _ => {}
                    }
                }
            }
        }

        let status = child
            .wait()
            .await
            .map_err(|e| format!("等待多片段拼接进程失败: {e}"))?;
        *self.active_pid.lock() = None;

        let stderr_text = stderr_handle.await.unwrap_or_default();
        if *self.cancelled.lock() {
            return self.emit_cancelled(app, req, expected_duration);
        }
        if !status.success() {
            let msg = format!("多片段无损拼接失败:\n{stderr_text}");
            let _ = app.emit(
                "export-progress",
                ExportProgressEvent {
                    status: "error".into(),
                    percent: 0.0,
                    out_time_sec,
                    expected_duration_sec: expected_duration,
                    speed,
                    written_bytes: 0,
                    message: msg.clone(),
                    output_path: req.output_path.clone(),
                    eta_sec: None,
                    write_bytes_per_sec: None,
                    elapsed_sec: Some(total_started.elapsed().as_secs_f64()),
                },
            );
            return Err(msg);
        }

        // If Advanced Export is requested on top of multi-clip, delegate cleanly on stitched file
        // (mosaics are already burned into their exact clips, so clear mosaic_tracks to avoid double-rendering!)
        if needs_intermediate_target {
            let mut sub_req = req.clone();
            sub_req.input_path = stitch_out.to_string_lossy().to_string();
            sub_req.video_clips.clear();
            sub_req.mosaic_tracks.clear();
            sub_req.is_full_file = true;
            sub_req.total_source_duration = expected_duration;
            sub_req.kept_segments = vec![ExportSegment {
                start: 0.0,
                end: expected_duration,
            }];
            sub_req.keyframes.clear();
            // All selected internal & external subtitles are already embedded into `stitch_out` at 0..N
            if !embedded_sub_meta.is_empty() {
                sub_req.subtitle_tracks = embedded_sub_meta
                    .iter()
                    .enumerate()
                    .map(|(si, (tc, title, lang, is_def))| ExportSubtitleTrack {
                        source_kind: "internal".into(),
                        subtitle_index: Some(si),
                        file_path: None,
                        codec_name: if tc == "copy" {
                            req.subtitle_tracks
                                .get(si)
                                .map(|s| s.codec_name.clone())
                                .unwrap_or_else(|| "subrip".into())
                        } else {
                            tc.clone()
                        },
                        title: title.clone(),
                        language: lang.clone(),
                        is_default: *is_def,
                        delay_sec: 0.0,
                    })
                    .collect();
                sub_req.subtitle_codecs = sub_req
                    .subtitle_tracks
                    .iter()
                    .map(|s| s.codec_name.clone())
                    .collect();
            }
            if let Some(ref adv_cfg) = sub_req.advanced {
                return crate::advanced_export::run_advanced_export(
                    app,
                    ffmpeg,
                    &sub_req,
                    adv_cfg,
                    expected_duration,
                    &self.active_pid,
                    &self.cancelled,
                    temp_files,
                )
                .await;
            }
            return self
                .run_export_inner(app, ffmpeg, &sub_req, expected_duration, temp_files)
                .await;
        }

        let final_size = std::fs::metadata(&req.output_path)
            .map(|m| m.len())
            .unwrap_or(0);
        let total_elapsed = total_started.elapsed().as_secs_f64();
        let avg_bps = if total_elapsed > 0.05 && final_size > 0 {
            Some(final_size as f64 / total_elapsed)
        } else {
            None
        };
        let fmt_label = if is_mp4 { "MP4" } else { "MKV" };
        let done_msg = if mosaicked_count > 0 {
            format!(
                "多片段 {fmt_label} 导出完成（仅局部打码 {mosaicked_count} 段，未打码段 100% 零重编码）！"
            )
        } else if normalized_count == 0 {
            format!("多片段无损 {fmt_label} 导出完成（零重编码）！")
        } else {
            format!("多片段 {fmt_label} 导出完成（已硬件对齐 {normalized_count} 个异构片段）！")
        };
        let _ = app.emit(
            "export-progress",
            ExportProgressEvent {
                status: "done".into(),
                percent: 100.0,
                out_time_sec: expected_duration,
                expected_duration_sec: expected_duration,
                speed,
                written_bytes: final_size,
                message: done_msg,
                output_path: req.output_path.clone(),
                eta_sec: Some(0.0),
                write_bytes_per_sec: avg_bps,
                elapsed_sec: Some(total_elapsed),
            },
        );
        Ok(req.output_path.clone())
    }

    /// Extracts an exact keyframe-aligned slice `[start, end]` with 100% `-c:v copy` (ZERO video re-encoding!)
    /// into an Annex-B MPEG-TS segment (`hevc_mp4toannexb` / `h264_mp4toannexb`) using an `ffconcat` inpoint/outpoint
    /// descriptor so seeking never snaps back to an earlier GOP and packet 0 always carries in-band VPS/SPS/PPS!
    #[allow(clippy::too_many_arguments)]
    async fn prepare_lossless_copy_ts_slice(
        &self,
        ffmpeg: &Path,
        file_path: &str,
        codec_low: &str,
        start: f64,
        end: f64,
        source_duration: f64,
        want_audio: bool,
        has_audio: bool,
        out_path: &Path,
        temp_files: &mut Vec<PathBuf>,
    ) -> Result<(), String> {
        let esc = escape_ffconcat_path(file_path);
        let mut slice_manifest = format!("ffconcat version 1.0\nfile '{esc}'\n");
        if start > 0.005 {
            slice_manifest.push_str(&format!("inpoint {start:.6}\n"));
        }
        if source_duration <= 0.05 || end < source_duration - 0.08 {
            // Pull outpoint back by ~12ms so the exact boundary keyframe belongs to the following mosaic GOP
            let safe_out = (end - 0.012).max(start + 0.02);
            slice_manifest.push_str(&format!("outpoint {safe_out:.6}\n"));
        }
        let slice_ff = std::env::temp_dir()
            .join(format!("hdrcut_ts_slice_{}.ffconcat", uuid::Uuid::new_v4()));
        std::fs::write(&slice_ff, &slice_manifest)
            .map_err(|e| format!("写入无损切片清单失败: {e}"))?;
        temp_files.push(slice_ff.clone());

        let dur = (end - start).max(0.05);
        let mut args: Vec<String> = vec![
            "-y".into(),
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-f".into(),
            "concat".into(),
            "-safe".into(),
            "0".into(),
            "-i".into(),
            slice_ff.to_string_lossy().to_string(),
            "-map".into(),
            "0:v:0".into(),
            "-c:v".into(),
            "copy".into(),
        ];
        if codec_low.contains("hevc") || codec_low.contains("265") {
            args.extend(["-bsf:v".into(), "hevc_mp4toannexb".into()]);
        } else if codec_low.contains("h264") || codec_low.contains("avc") {
            args.extend(["-bsf:v".into(), "h264_mp4toannexb".into()]);
        }
        if want_audio {
            if has_audio {
                args.extend([
                    "-map".into(),
                    "0:a:0?".into(),
                    "-c:a".into(),
                    "aac".into(),
                    "-b:a".into(),
                    "192k".into(),
                    "-ar".into(),
                    "48000".into(),
                    "-ac".into(),
                    "2".into(),
                ]);
            } else {
                args.extend([
                    "-f".into(),
                    "lavfi".into(),
                    "-t".into(),
                    format!("{dur:.6}"),
                    "-i".into(),
                    "anullsrc=r=48000:cl=stereo".into(),
                    "-map".into(),
                    "1:a:0".into(),
                    "-c:a".into(),
                    "aac".into(),
                    "-b:a".into(),
                    "192k".into(),
                    "-shortest".into(),
                ]);
            }
        } else {
            args.push("-an".into());
        }
        args.extend([
            "-sn".into(),
            "-dn".into(),
            "-f".into(),
            "mpegts".into(),
            out_path.to_string_lossy().to_string(),
        ]);
        self.run_temp_ffmpeg(ffmpeg, &args, "无损直拷未打码区间").await
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_lossless_sibling_clip(
        &self,
        ffmpeg: &Path,
        clip: &ExportVideoClip,
        primary_codec: &str,
        duration: f64,
        want_audio: bool,
        temp_fmt: &str,
        out_path: &Path,
    ) -> Result<(), String> {
        let mut args: Vec<String> = vec!["-y".into(), "-hide_banner".into(), "-loglevel".into(), "error".into()];
        if clip.source_start > 0.005 {
            args.extend(["-ss".into(), format!("{:.6}", clip.source_start)]);
        }
        args.extend(["-t".into(), format!("{:.6}", duration), "-i".into(), clip.file_path.clone()]);
        args.extend(["-map".into(), "0:v:0".into(), "-c:v".into(), "copy".into()]);
        if temp_fmt == "mpegts" {
            if primary_codec.contains("hevc") || primary_codec.contains("265") {
                args.extend(["-bsf:v".into(), "hevc_mp4toannexb".into()]);
            } else if primary_codec.contains("h264") || primary_codec.contains("avc") {
                args.extend(["-bsf:v".into(), "h264_mp4toannexb".into()]);
            }
        }
        if want_audio {
            if clip.has_audio {
                args.extend([
                    "-map".into(),
                    "0:a:0".into(),
                    "-c:a".into(),
                    "aac".into(),
                    "-b:a".into(),
                    "192k".into(),
                    "-ar".into(),
                    "48000".into(),
                    "-ac".into(),
                    "2".into(),
                ]);
            } else {
                args.extend([
                    "-f".into(),
                    "lavfi".into(),
                    "-t".into(),
                    format!("{:.6}", duration),
                    "-i".into(),
                    "anullsrc=r=48000:cl=stereo".into(),
                    "-map".into(),
                    "1:a:0".into(),
                    "-c:a".into(),
                    "aac".into(),
                    "-b:a".into(),
                    "192k".into(),
                    "-shortest".into(),
                ]);
            }
        } else {
            args.push("-an".into());
        }
        args.extend(["-f".into(), temp_fmt.into(), out_path.to_string_lossy().to_string()]);
        self.run_temp_ffmpeg(ffmpeg, &args, "切分无损片段").await
    }

    #[allow(clippy::too_many_arguments)]
    async fn normalize_clip_to_primary(
        &self,
        ffmpeg: &Path,
        primary: &ExportVideoClip,
        primary_meta: Option<&SmartCutVideoMeta>,
        clip: &ExportVideoClip,
        duration: f64,
        want_audio: bool,
        temp_fmt: &str,
        out_path: &Path,
    ) -> Result<(), String> {
        let target_codec = primary
            .codec_name
            .as_deref()
            .or_else(|| primary_meta.map(|m| m.codec_name.as_str()))
            .unwrap_or("hevc");
        let target_w = primary
            .width
            .or_else(|| primary_meta.map(|m| m.width))
            .filter(|w| *w >= 64)
            .unwrap_or(1920);
        let target_h = primary
            .height
            .or_else(|| primary_meta.map(|m| m.height))
            .filter(|h| *h >= 64)
            .unwrap_or(1080);
        let target_fps = primary
            .fps
            .or_else(|| primary_meta.map(|m| m.fps))
            .filter(|f| *f >= 1.0 && *f <= 240.0)
            .unwrap_or(30.0);
        let target_pix = primary
            .pix_fmt
            .as_deref()
            .or_else(|| primary_meta.and_then(|m| m.pix_fmt.as_deref()))
            .unwrap_or("yuv420p");
        let is_10bit = target_pix.contains("10") || target_pix.contains("p010");

        let vf = format!(
            "scale={target_w}:{target_h}:force_original_aspect_ratio=decrease,pad={target_w}:{target_h}:(ow-iw)/2:(oh-ih)/2,fps={target_fps:.3}"
        );

        let build_args = |use_hw: bool| -> Vec<String> {
            let mut args: Vec<String> = vec![
                "-y".into(),
                "-hide_banner".into(),
                "-loglevel".into(),
                "error".into(),
            ];
            if clip.source_start > 0.005 {
                args.extend(["-ss".into(), format!("{:.6}", clip.source_start)]);
            }
            args.extend([
                "-t".into(),
                format!("{:.6}", duration),
                "-i".into(),
                clip.file_path.clone(),
            ]);
            if want_audio && !clip.has_audio {
                args.extend([
                    "-f".into(),
                    "lavfi".into(),
                    "-t".into(),
                    format!("{:.6}", duration),
                    "-i".into(),
                    "anullsrc=r=48000:cl=stereo".into(),
                ]);
            }
            args.extend(["-map".into(), "0:v:0".into(), "-vf".into(), vf.clone()]);

            if use_hw {
                if let Some(hw) = resolve_hw_smart_encoder(target_codec, is_10bit) {
                    args.extend(["-c:v".into(), hw.into(), "-q:v".into(), "68".into()]);
                    if hw == "hevc_videotoolbox" {
                        args.extend([
                            "-profile:v".into(),
                            if is_10bit { "main10" } else { "main" }.into(),
                            "-pix_fmt".into(),
                            if is_10bit { "p010le" } else { "nv12" }.into(),
                        ]);
                        if temp_fmt != "matroska" && temp_fmt != "mpegts" {
                            args.extend(["-tag:v".into(), "hvc1".into()]);
                        }
                    } else {
                        args.extend(["-pix_fmt".into(), "nv12".into()]);
                    }
                    if let Some(meta) = primary_meta {
                        if let Some(bsf) = build_vt_vui_metadata_bsf(hw, meta) {
                            args.extend(["-bsf:v".into(), bsf]);
                        }
                    }
                }
            } else {
                let sw = resolve_smart_encoder(target_codec).unwrap_or("libx264");
                args.extend(["-c:v".into(), sw.into()]);
                if sw == "libx265" {
                    args.extend(["-preset".into(), "fast".into(), "-crf".into(), "18".into()]);
                } else {
                    args.extend(["-preset".into(), "fast".into(), "-crf".into(), "18".into()]);
                }
                args.extend([
                    "-pix_fmt".into(),
                    if is_10bit { "yuv420p10le" } else { "yuv420p" }.into(),
                ]);
            }

            if want_audio {
                if clip.has_audio {
                    args.extend([
                        "-map".into(),
                        "0:a:0".into(),
                        "-c:a".into(),
                        "aac".into(),
                        "-b:a".into(),
                        "192k".into(),
                        "-ar".into(),
                        "48000".into(),
                        "-ac".into(),
                        "2".into(),
                    ]);
                } else {
                    args.extend([
                        "-map".into(),
                        "1:a:0".into(),
                        "-c:a".into(),
                        "aac".into(),
                        "-b:a".into(),
                        "192k".into(),
                        "-shortest".into(),
                    ]);
                }
            } else {
                args.push("-an".into());
            }
            args.extend(["-f".into(), temp_fmt.into(), out_path.to_string_lossy().to_string()]);
            args
        };

        if resolve_hw_smart_encoder(target_codec, is_10bit).is_some() {
            let hw_args = build_args(true);
            if self
                .run_temp_ffmpeg(ffmpeg, &hw_args, "硬件对齐片段")
                .await
                .is_ok()
            {
                return Ok(());
            }
        }
        let sw_args = build_args(false);
        self.run_temp_ffmpeg(ffmpeg, &sw_args, "对齐异构片段").await
    }

    async fn run_temp_ffmpeg(
        &self,
        ffmpeg: &Path,
        args: &[String],
        label: &str,
    ) -> Result<(), String> {
        let mut cmd = Command::new(ffmpeg);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("启动 {label} 失败: {e}"))?;
        *self.active_pid.lock() = child.id();
        let output = child
            .wait_with_output()
            .await
            .map_err(|e| format!("等待 {label} 失败: {e}"))?;
        *self.active_pid.lock() = None;
        if *self.cancelled.lock() {
            return Err("导出已取消".to_string());
        }
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(format!("{label} 失败: {}", err.trim()));
        }
        Ok(())
    }

    async fn encode_smart_boundary_clip(
        &self,
        ffmpeg: &Path,
        req: &ExportRequest,
        meta: &SmartCutVideoMeta,
        seek_base: f64,
        start: f64,
        duration: f64,
        temp_fmt: &str,
        out_path: &Path,
    ) -> Result<(), String> {
        let sw_encoder = resolve_smart_encoder(&meta.codec_name)
            .ok_or_else(|| format!("当前编码器暂不支持帧精确切点编码: {}", meta.codec_name))?;
        let is_10bit = meta_is_10bit(meta);

        // Prefer Apple Silicon VideoToolbox hardware encoding on macOS with automatic software fallback
        if let Some(hw_encoder) = resolve_hw_smart_encoder(&meta.codec_name, is_10bit) {
            match self
                .encode_reencode_clip_with_encoder(
                    ffmpeg,
                    req,
                    meta,
                    seek_base,
                    start,
                    duration,
                    temp_fmt,
                    out_path,
                    hw_encoder,
                    is_10bit,
                    true,
                )
                .await
            {
                Ok(()) => return Ok(()),
                Err(_) if *self.cancelled.lock() => return Err("导出已由用户取消".into()),
                Err(hw_err) => {
                    eprintln!(
                        "[HDRCut Export] VideoToolbox ({hw_encoder}) fallback to {sw_encoder}: {hw_err}"
                    );
                }
            }
        }

        self.encode_reencode_clip_with_encoder(
            ffmpeg,
            req,
            meta,
            seek_base,
            start,
            duration,
            temp_fmt,
            out_path,
            sw_encoder,
            is_10bit,
            false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn encode_reencode_clip_with_encoder(
        &self,
        ffmpeg: &Path,
        req: &ExportRequest,
        meta: &SmartCutVideoMeta,
        seek_base: f64,
        start: f64,
        duration: f64,
        temp_fmt: &str,
        out_path: &Path,
        encoder: &str,
        is_10bit: bool,
        use_hw_decode: bool,
    ) -> Result<(), String> {
        let fast_seek = (seek_base - 0.5).max(0.0);
        let fine_seek = (start - fast_seek).max(0.0);

        let mut args: Vec<String> = vec![
            "-y".into(),
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
        ];

        if use_hw_decode {
            crate::ai_tracker::push_hwaccel_decode_args(&mut args);
        }

        // Two-stage accurate seek: instant container jump on 100GB file + frame-exact trim!
        if fast_seek > 0.01 {
            args.push("-ss".into());
            args.push(format!("{fast_seek:.6}"));
        }
        args.push("-i".into());
        args.push(req.input_path.clone());
        if fine_seek > 0.001 {
            args.push("-ss".into());
            args.push(format!("{fine_seek:.6}"));
        }
        args.push("-t".into());
        args.push(format!("{:.6}", duration.max(0.04)));

        // Match source streams 1:1 so ffconcat stitches seamlessly with the untouched source body
        args.push("-map".into());
        args.push("0:v:0".into());
        args.push("-map".into());
        args.push("0:a?".into());
        if req.keep_subtitles && !req.subtitle_codecs.is_empty() {
            args.push("-map".into());
            args.push("0:s?".into());
        }

        args.push("-c:v".into());
        args.push(encoder.into());

        // Match exact pixel format (p010le for 10-bit hevc_videotoolbox, yuv420p10le for libx265, yuv420p for SDR)
        match encoder {
            "hevc_videotoolbox" => {
                args.push("-pix_fmt".into());
                args.push(if is_10bit { "p010le" } else { "yuv420p" }.into());
            }
            "h264_videotoolbox" => {
                args.push("-pix_fmt".into());
                args.push("yuv420p".into());
            }
            "prores_videotoolbox" => {
                args.push("-pix_fmt".into());
                args.push("yuv422p10le".into());
            }
            _ => {
                if let Some(ref pf) = meta.pix_fmt {
                    if !pf.trim().is_empty() {
                        args.push("-pix_fmt".into());
                        args.push(pf.clone());
                    }
                }
            }
        }

        // Preserve exact color primaries / transfer / matrix / range
        if let Some(ref cp) = meta.color_primaries {
            if !cp.is_empty() && cp != "unknown" {
                args.push("-color_primaries".into());
                args.push(cp.clone());
            }
        }
        if let Some(ref ct) = meta.color_transfer {
            if !ct.is_empty() && ct != "unknown" {
                args.push("-color_trc".into());
                args.push(ct.clone());
            }
        }
        if let Some(ref cs) = meta.color_space {
            if !cs.is_empty() && cs != "unknown" {
                args.push("-colorspace".into());
                args.push(cs.clone());
            }
        }
        if let Some(ref cr) = meta.color_range {
            if !cr.is_empty() && cr != "unknown" {
                args.push("-color_range".into());
                args.push(cr.clone());
            }
        }

        match encoder {
            "libx265" => {
                args.extend(["-crf".into(), "14".into(), "-preset".into(), "fast".into()]);
                let mut x265_opts = vec![
                    "repeat-headers=1".to_string(),
                    "open-gop=0".to_string(),
                    "log-level=error".to_string(),
                ];
                let is_pq_or_hlg = meta
                    .color_transfer
                    .as_deref()
                    .map(|t| t == "smpte2084" || t == "arib-std-b67")
                    .unwrap_or(false);
                if is_pq_or_hlg {
                    x265_opts.push("hdr-opt=1".into());
                }
                if let Some(ref cp) = meta.color_primaries {
                    if !cp.is_empty() && cp != "unknown" {
                        x265_opts.push(format!("colorprim={cp}"));
                    }
                }
                if let Some(ref ct) = meta.color_transfer {
                    if !ct.is_empty() && ct != "unknown" {
                        x265_opts.push(format!("transfer={ct}"));
                    }
                }
                if let Some(ref cs) = meta.color_space {
                    if !cs.is_empty() && cs != "unknown" {
                        x265_opts.push(format!("colormatrix={cs}"));
                    }
                }
                if let Some(ref md) = meta.master_display {
                    x265_opts.push(format!("master-display={md}"));
                }
                if let Some(ref cll) = meta.max_cll {
                    x265_opts.push(format!("max-cll={cll}"));
                }
                args.push("-x265-params".into());
                args.push(x265_opts.join(":"));
            }
            "libx264" => {
                args.extend([
                    "-crf".into(),
                    "14".into(),
                    "-preset".into(),
                    "fast".into(),
                    "-x264-params".into(),
                    "repeat-headers=1:open-gop=0".into(),
                ]);
            }
            "libvpx-vp9" => {
                args.extend([
                    "-crf".into(),
                    "16".into(),
                    "-b:v".into(),
                    "0".into(),
                    "-row-mt".into(),
                    "1".into(),
                    "-deadline".into(),
                    "realtime".into(),
                    "-cpu-used".into(),
                    "4".into(),
                ]);
            }
            "libsvtav1" => {
                args.extend(["-crf".into(), "18".into(), "-preset".into(), "8".into()]);
            }
            "prores_ks" => {
                args.extend(["-profile:v".into(), "3".into()]);
            }
            "hevc_videotoolbox" => {
                args.extend([
                    "-profile:v".into(),
                    if is_10bit { "main10" } else { "main" }.into(),
                    "-q:v".into(),
                    "78".into(),
                    "-allow_sw".into(),
                    "1".into(),
                    "-frames_before".into(),
                    "1".into(),
                    "-frames_after".into(),
                    "1".into(),
                ]);
                if temp_fmt != "matroska" {
                    args.extend(["-tag:v".into(), "hvc1".into()]);
                }
                if let Some(bsf) = build_vt_vui_metadata_bsf(encoder, meta) {
                    args.extend(["-bsf:v".into(), bsf]);
                }
            }
            "h264_videotoolbox" => {
                args.extend([
                    "-profile:v".into(),
                    "high".into(),
                    "-q:v".into(),
                    "78".into(),
                    "-allow_sw".into(),
                    "1".into(),
                    "-frames_before".into(),
                    "1".into(),
                    "-frames_after".into(),
                    "1".into(),
                ]);
                if let Some(bsf) = build_vt_vui_metadata_bsf(encoder, meta) {
                    args.extend(["-bsf:v".into(), bsf]);
                }
            }
            "prores_videotoolbox" => {
                args.extend(["-profile:v".into(), "3".into(), "-allow_sw".into(), "1".into()]);
            }
            _ => {}
        }

        // Match exact video_track_timescale for MP4/MOV so ffconcat stitches with zero timestamp jump!
        if temp_fmt != "matroska" && meta.time_base_den > 0 {
            args.push("-video_track_timescale".into());
            args.push(meta.time_base_den.to_string());
        }

        // Keep audio & subtitles untouched inside the tiny boundary clip
        args.extend(["-c:a".into(), "copy".into()]);
        if req.keep_subtitles && !req.subtitle_codecs.is_empty() {
            args.extend(["-c:s".into(), "copy".into()]);
        }

        args.extend([
            "-avoid_negative_ts".into(),
            "make_zero".into(),
            "-f".into(),
            temp_fmt.into(),
            out_path.to_string_lossy().to_string(),
        ]);

        let mut cmd = Command::new(ffmpeg);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("启动帧精确切点编码失败: {e}"))?;
        *self.active_pid.lock() = child.id();

        let output = child
            .wait_with_output()
            .await
            .map_err(|e| format!("等待帧精确切点编码失败: {e}"))?;
        *self.active_pid.lock() = None;

        if *self.cancelled.lock() {
            return Err("导出已由用户取消".into());
        }

        if !output.status.success() {
            let err_str = String::from_utf8_lossy(&output.stderr);
            return Err(format!("帧精确切点编码失败:\n{err_str}"));
        }

        Ok(())
    }

    fn emit_cancelled(
        &self,
        app: &AppHandle,
        req: &ExportRequest,
        expected_duration: f64,
    ) -> Result<String, String> {
        let _ = std::fs::remove_file(&req.output_path);
        let _ = app.emit(
            "export-progress",
            ExportProgressEvent {
                status: "cancelled".into(),
                percent: 0.0,
                out_time_sec: 0.0,
                expected_duration_sec: expected_duration,
                speed: String::new(),
                written_bytes: 0,
                message: "导出已取消".into(),
                output_path: req.output_path.clone(),
                eta_sec: None,
                write_bytes_per_sec: None,
                elapsed_sec: None,
            },
        );
        Err("导出已由用户取消".to_string())
    }
}

/// Collapses noisy repetitive FFmpeg timestamp warnings and surfaces fatal errors at the top
/// so compact error toasts immediately show the root cause while preserving tail context.
pub(crate) fn summarize_ffmpeg_stderr(lines: Vec<String>, total_lines: usize) -> String {
    let is_noisy_ts_warn = |line: &str| {
        line.contains("invalid dropping")
            || line.contains("Non-monotonic DTS")
            || line.contains("Estimating duration from bitrate")
    };
    let is_fatal_line = |line: &str| {
        if is_noisy_ts_warn(line) {
            return false;
        }
        let low = line.to_lowercase();
        low.contains("error")
            || low.contains("invalid argument")
            || low.contains("impossible")
            || low.contains("can't")
            || low.contains("failed")
            || low.contains("unrecognized")
            || low.contains("option not found")
            || low.contains("no such file")
            || low.contains("permission denied")
            || low.contains("not supported")
            || low.contains("unknown")
    };

    let kept_len = lines.len();
    let mut collapsed: Vec<String> = Vec::with_capacity(kept_len);
    let mut noisy_count: usize = 0;

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_noisy_ts_warn(trimmed) {
            noisy_count += 1;
            if noisy_count <= 2 {
                collapsed.push(trimmed.to_string());
            } else if noisy_count == 3 {
                collapsed.push(String::new()); // placeholder for collapsed count
            }
        } else {
            collapsed.push(trimmed.to_string());
        }
    }

    if noisy_count > 2 {
        let suppressed = noisy_count - 2;
        if let Some(slot) = collapsed.iter_mut().find(|s| s.is_empty()) {
            *slot = format!("... (已折叠 {suppressed} 条重复时间戳警告) ...");
        }
    }

    let fatal_tail: Vec<String> = collapsed
        .iter()
        .filter(|l| is_fatal_line(l))
        .rev()
        .take(2)
        .cloned()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();

    let mut out: Vec<String> = Vec::new();
    if !fatal_tail.is_empty() {
        let already_first = collapsed
            .first()
            .map(|first| fatal_tail.first().map(|f| f == first).unwrap_or(false))
            .unwrap_or(false);
        if !already_first {
            out.extend(fatal_tail);
        }
    }

    if total_lines > kept_len {
        out.push(format!(
            "... (已省略前 {} 行日志，仅保留末尾关键错误) ...",
            total_lines - kept_len
        ));
    }

    for line in collapsed {
        if !out.contains(&line) || !is_fatal_line(&line) {
            out.push(line);
        }
    }

    out.join("\n")
}

pub(crate) fn meta_is_10bit(meta: &SmartCutVideoMeta) -> bool {
    meta.pix_fmt
        .as_deref()
        .map(|p| p.contains("10") || p.contains("12") || p.contains("p010"))
        .unwrap_or(false)
        || meta
            .color_transfer
            .as_deref()
            .map(|t| t == "smpte2084" || t == "arib-std-b67")
            .unwrap_or(false)
}

/// Prefer native Apple Silicon VideoToolbox hardware encoders on macOS when the source codec
/// & bit depth are natively supported (8-bit/10-bit HEVC HDR10, 8-bit H.264, ProRes).
pub(crate) fn resolve_hw_smart_encoder(codec_name: &str, is_10bit: bool) -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    {
        match codec_name.to_lowercase().as_str() {
            "hevc" | "h265" => Some("hevc_videotoolbox"),
            "h264" | "avc" | "avc1" if !is_10bit => Some("h264_videotoolbox"),
            "prores" => Some("prores_videotoolbox"),
            _ => None,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (codec_name, is_10bit);
        None
    }
}

/// Build an FFmpeg `hevc_metadata` / `h264_metadata` bitstream filter string so VideoToolbox
/// hardware-encoded GOP clips preserve exact VUI color primaries, transfer (PQ/HLG/BT.709),
/// matrix coefficients, and color range flags for seamless HDR10/SDR lossless splicing.
pub(crate) fn build_vt_vui_metadata_bsf(encoder: &str, meta: &SmartCutVideoMeta) -> Option<String> {
    let filter_name = match encoder {
        "hevc_videotoolbox" => "hevc_metadata",
        "h264_videotoolbox" => "h264_metadata",
        _ => return None,
    };

    let mut kv: Vec<String> = Vec::new();
    if let Some(cp) = meta.color_primaries.as_deref() {
        let code = match cp {
            "bt709" => Some(1),
            "bt470m" => Some(4),
            "bt470bg" => Some(5),
            "smpte170m" => Some(6),
            "smpte240m" => Some(7),
            "film" => Some(8),
            "bt2020" => Some(9),
            "smpte428" => Some(10),
            "smpte431" => Some(11),
            "smpte432" => Some(12),
            _ => None,
        };
        if let Some(c) = code {
            kv.push(format!("colour_primaries={c}"));
        }
    }
    if let Some(ct) = meta.color_transfer.as_deref() {
        let code = match ct {
            "bt709" => Some(1),
            "smpte170m" => Some(6),
            "smpte240m" => Some(7),
            "linear" => Some(8),
            "iec61966-2-1" => Some(13),
            "bt2020-10" => Some(14),
            "bt2020-12" => Some(15),
            "smpte2084" => Some(16),
            "arib-std-b67" => Some(18),
            _ => None,
        };
        if let Some(c) = code {
            kv.push(format!("transfer_characteristics={c}"));
        }
    }
    if let Some(cs) = meta.color_space.as_deref() {
        let code = match cs {
            "bt709" => Some(1),
            "fcc" => Some(4),
            "bt470bg" => Some(5),
            "smpte170m" => Some(6),
            "smpte240m" => Some(7),
            "bt2020nc" => Some(9),
            "bt2020c" => Some(10),
            _ => None,
        };
        if let Some(c) = code {
            kv.push(format!("matrix_coefficients={c}"));
        }
    }
    if let Some(cr) = meta.color_range.as_deref() {
        let flag = match cr {
            "pc" | "jpeg" | "full" => Some(1),
            "tv" | "mpeg" | "limited" => Some(0),
            _ => None,
        };
        if let Some(f) = flag {
            kv.push(format!("video_full_range_flag={f}"));
        }
    }

    if kv.is_empty() {
        None
    } else {
        Some(format!("{filter_name}={}", kv.join(":")))
    }
}

pub(crate) fn resolve_smart_encoder(codec_name: &str) -> Option<&'static str> {
    match codec_name.to_lowercase().as_str() {
        "hevc" | "h265" => Some("libx265"),
        "h264" | "avc" | "avc1" => Some("libx264"),
        "vp9" => Some("libvpx-vp9"),
        "av1" => Some("libsvtav1"),
        "prores" => Some("prores_ks"),
        _ => None,
    }
}

pub(crate) fn has_active_mosaics(req: &ExportRequest) -> bool {
    let active: Vec<&crate::mosaic::MosaicTrack> = req
        .mosaic_tracks
        .iter()
        .filter(|t| t.enabled && !t.keyframes.is_empty() && t.end_time > t.start_time + 0.01)
        .collect();
    if active.is_empty() {
        return false;
    }
    if req.is_full_file {
        return true;
    }
    req.kept_segments.iter().any(|seg| {
        active
            .iter()
            .any(|t| t.end_time > seg.start + 0.01 && t.start_time < seg.end - 0.01)
    })
}

/// Split Smart Cut plan pieces so ONLY keyframe-aligned GOP windows overlapping active mosaic
/// tracks are marked for local mosaic re-encoding while all non-mosaicked sections remain `-c:v copy`.
fn split_smart_plan_for_mosaics(
    base_plan: Vec<SmartPiece>,
    mosaic_tracks: &[crate::mosaic::MosaicTrack],
    keyframes: &[f64],
    total_duration: f64,
    fps: f64,
) -> Vec<SmartPiece> {
    let raw_windows: Vec<(f64, f64)> = mosaic_tracks
        .iter()
        .filter(|t| t.enabled && !t.keyframes.is_empty() && t.end_time > t.start_time + 0.01)
        .map(|t| (t.start_time.max(0.0), t.end_time.min(total_duration)))
        .collect();
    let merged = crate::mosaic::merge_time_windows(raw_windows, 0.4);
    if merged.is_empty() {
        return base_plan;
    }

    let half_frame = if fps > 1.0 { 0.5 / fps } else { 0.015 };
    let mut out = Vec::new();

    for piece in base_plan {
        match piece {
            SmartPiece::ReencodeClip {
                seek_base,
                start,
                duration,
                ..
            } => {
                let end = start + duration;
                let overlaps = merged
                    .iter()
                    .any(|&(ms, me)| me > start + 0.01 && ms < end - 0.01);
                out.push(SmartPiece::ReencodeClip {
                    seek_base,
                    start,
                    duration,
                    has_mosaic: overlaps,
                });
            }
            SmartPiece::CopySource { start, end } => {
                // Find all mosaic windows overlapping [start, end], snap outward to keyframes within [start, end]
                let mut local_wins: Vec<(f64, f64)> = Vec::new();
                for &(ms, me) in &merged {
                    if me <= start + 0.01 || ms >= end - 0.01 {
                        continue;
                    }
                    let cs = ms.max(start);
                    let ce = me.min(end);
                    let snapped_s = last_keyframe_before(cs + 0.04, keyframes)
                        .unwrap_or(start)
                        .max(start);
                    let snapped_e = first_keyframe_after(ce - 0.04, keyframes)
                        .unwrap_or(end)
                        .min(end);
                    local_wins.push((snapped_s, snapped_e));
                }
                let local_wins = crate::mosaic::merge_time_windows(local_wins, 0.25);
                if local_wins.is_empty() {
                    out.push(SmartPiece::CopySource { start, end });
                    continue;
                }

                let mut cursor = start;
                for (ws, we) in local_wins {
                    if ws > cursor + 0.05 {
                        out.push(SmartPiece::CopySource {
                            start: cursor,
                            end: ws,
                        });
                    }
                    let is_tail_eof = we >= total_duration - 0.08 || we >= end - 0.04;
                    let dur = if is_tail_eof {
                        (we - ws).max(0.04)
                    } else {
                        (we - ws - half_frame).max(0.04)
                    };
                    out.push(SmartPiece::ReencodeClip {
                        seek_base: ws,
                        start: ws,
                        duration: dur,
                        has_mosaic: true,
                    });
                    cursor = we;
                }
                if end > cursor + 0.05 {
                    out.push(SmartPiece::CopySource {
                        start: cursor,
                        end,
                    });
                }
            }
        }
    }

    out
}

/// Mosaic exports must NOT splice VideoToolbox/libx265 re-encoded clips between untouched source
/// packets: the two bitstreams carry different parameter sets / packaging, and the concatenated
/// stream becomes undecodable ("No ref lists in the SPS", "Invalid NAL unit size").
/// Instead every kept range is rendered by ONE encoder; contiguous pieces are merged into a single clip.
fn homogenize_plan_for_mosaics(
    plan: Vec<SmartPiece>,
    keyframes: &[f64],
) -> Vec<SmartPiece> {
    let mut ranges: Vec<(f64, f64)> = Vec::new();
    for piece in plan {
        let (s, e) = match piece {
            SmartPiece::CopySource { start, end } => (start, end),
            SmartPiece::ReencodeClip { start, duration, .. } => (start, start + duration),
        };
        if let Some(last) = ranges.last_mut() {
            if (s - last.1).abs() < 0.12 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        ranges.push((s, e));
    }
    ranges
        .into_iter()
        .filter(|(s, e)| e - s > 0.03)
        .map(|(s, e)| SmartPiece::ReencodeClip {
            seek_base: last_keyframe_before(s + 0.04, keyframes).unwrap_or(0.0),
            start: s,
            duration: e - s,
            has_mosaic: true,
        })
        .collect()
}

/// Pre-render ONLY mosaicked GOP clips into an `ffconcat` manifest for Advanced Export so all
/// scaling, tonemapping, target-size 2-pass, audio mixing & subtitle logic stays 100% intact.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn build_mosaic_concat_manifest(
    app: &AppHandle,
    ffmpeg: &Path,
    req: &ExportRequest,
    expected_duration: f64,
    active_pid: &Arc<Mutex<Option<u32>>>,
    cancelled: &Arc<Mutex<bool>>,
    temp_files: &mut Vec<PathBuf>,
) -> Result<PathBuf, String> {
    let effective_segments: Vec<ExportSegment> = if req.is_full_file {
        vec![ExportSegment {
            start: 0.0,
            end: req.total_source_duration,
        }]
    } else {
        req.kept_segments.clone()
    };

    let mut keyframes = req.keyframes.clone();
    if keyframes.is_empty() {
        for mt in req
            .mosaic_tracks
            .iter()
            .filter(|t| t.enabled && !t.keyframes.is_empty())
        {
            if let Ok(k1) = probe_keyframes_near(&req.input_path, mt.start_time, 20.0).await {
                keyframes.extend(k1);
            }
            if let Ok(k2) = probe_keyframes_near(&req.input_path, mt.end_time, 20.0).await {
                keyframes.extend(k2);
            }
        }
        keyframes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        keyframes.dedup_by(|a, b| (*a - *b).abs() < 0.001);
    }

    let fallback_meta = SmartCutVideoMeta {
        codec_name: "hevc".into(),
        fps: 30.0,
        width: 0,
        height: 0,
        pix_fmt: None,
        color_space: None,
        color_transfer: None,
        color_primaries: None,
        color_range: None,
        time_base_den: 0,
        master_display: None,
        max_cll: None,
        format_name: "matroska".into(),
    };
    let video_meta = req.video_meta.as_ref().unwrap_or(&fallback_meta);
    let base_pieces = build_smart_cut_plan(
        &effective_segments,
        &keyframes,
        req.total_source_duration,
        video_meta.fps,
    );
    let pieces = homogenize_plan_for_mosaics(
        split_smart_plan_for_mosaics(
            base_pieces,
            &req.mosaic_tracks,
            &keyframes,
            req.total_source_duration,
            video_meta.fps,
        ),
        &keyframes,
    );

    let mosaic_total = pieces
        .iter()
        .filter(|p| matches!(p, SmartPiece::ReencodeClip { has_mosaic: true, .. }))
        .count();

    let is_mkv_source = video_meta.format_name.contains("matroska")
        || video_meta.format_name.contains("webm");
    let (temp_ext, temp_fmt) = if is_mkv_source {
        ("mkv", "matroska")
    } else {
        ("mov", "mov")
    };

    let mut concat_content = String::from("ffconcat version 1.0\n");
    let escaped_src = escape_ffconcat_path(&req.input_path);
    let mut mosaic_done = 0usize;

    for piece in pieces {
        if *cancelled.lock() {
            return Err("导出已取消".to_string());
        }
        match piece {
            SmartPiece::CopySource { start, end } => {
                concat_content.push_str(&format!("file '{escaped_src}'\n"));
                if start > 0.002 {
                    concat_content.push_str(&format!("inpoint {start:.6}\n"));
                }
                if end < req.total_source_duration - 0.08 {
                    concat_content.push_str(&format!("outpoint {end:.6}\n"));
                }
            }
            SmartPiece::ReencodeClip {
                seek_base,
                start,
                duration,
                has_mosaic,
            } => {
                if !has_mosaic {
                    // In Advanced Export, non-mosaic boundary segments will be re-encoded by the main pass anyway
                    concat_content.push_str(&format!("file '{escaped_src}'\n"));
                    if start > 0.002 {
                        concat_content.push_str(&format!("inpoint {start:.6}\n"));
                    }
                    let end = start + duration;
                    if end < req.total_source_duration - 0.08 {
                        concat_content.push_str(&format!("outpoint {end:.6}\n"));
                    }
                    continue;
                }
                mosaic_done += 1;
                let pct = if mosaic_total > 0 {
                    ((mosaic_done - 1) as f64 / mosaic_total as f64) * 18.0
                } else {
                    4.0
                };
                let _ = app.emit(
                    "export-progress",
                    ExportProgressEvent {
                        status: "running".into(),
                        percent: pct,
                        out_time_sec: 0.0,
                        expected_duration_sec: expected_duration,
                        speed: format!("打码预处理 {mosaic_done}/{mosaic_total}"),
                        written_bytes: 0,
                        message: format!(
                            "进阶导出：正在渲染动态打码片段 ({mosaic_done}/{mosaic_total})..."
                        ),
                        output_path: req.output_path.clone(),
                        eta_sec: None,
                        write_bytes_per_sec: None,
                        elapsed_sec: None,
                    },
                );
                let clip_path = std::env::temp_dir().join(format!(
                    "hdrcut_advmosaic_{}_{}.{temp_ext}",
                    uuid::Uuid::new_v4(),
                    mosaic_done
                ));
                temp_files.push(clip_path.clone());
                let clip_pct_base = if mosaic_total > 0 {
                    ((mosaic_done - 1) as f64 / mosaic_total as f64) * 18.0
                } else {
                    0.0
                };
                let clip_pct_span = if mosaic_total > 0 {
                    18.0 / mosaic_total as f64
                } else {
                    18.0
                };
                let reporter = crate::mosaic_render::MosaicProgressReporter {
                    app: app.clone(),
                    output_path: req.output_path.clone(),
                    expected_duration,
                    pct_base: clip_pct_base,
                    pct_span: clip_pct_span,
                    message: format!(
                        "进阶导出：正在渲染动态打码片段 ({mosaic_done}/{mosaic_total})..."
                    ),
                    started: std::time::Instant::now(),
                };
                crate::mosaic_render::encode_mosaic_clip(
                    ffmpeg,
                    req,
                    video_meta,
                    seek_base,
                    start,
                    duration,
                    temp_fmt,
                    &clip_path,
                    active_pid,
                    cancelled,
                    Some(&reporter),
                )
                .await?;
                let escaped_clip = escape_ffconcat_path(&clip_path.to_string_lossy());
                concat_content.push_str(&format!("file '{escaped_clip}'\n"));
            }
        }
    }

    let concat_path =
        std::env::temp_dir().join(format!("hdrcut_advmosaic_{}.ffconcat", uuid::Uuid::new_v4()));
    std::fs::write(&concat_path, &concat_content)
        .map_err(|e| format!("写入打码分段清单失败: {e}"))?;
    temp_files.push(concat_path.clone());
    Ok(concat_path)
}

/// Plans Head (tiny re-encode) + Keyframe-Bounded Body (99% `-c:v copy`) + Tail (tiny re-encode)
/// so every non-keyframe cut boundary is frame-accurate with ZERO B-frame DTS overlap!
fn build_smart_cut_plan(
    segments: &[ExportSegment],
    keyframes: &[f64],
    total_duration: f64,
    fps: f64,
) -> Vec<SmartPiece> {
    let eps = 0.04;
    let half_frame = if fps > 1.0 { 0.5 / fps } else { 0.015 };
    let mut plan: Vec<SmartPiece> = Vec::new();

    for seg in segments {
        let s = seg.start.max(0.0);
        let e = seg.end.min(total_duration);
        if e <= s + 0.04 {
            continue;
        }

        let start_on_kf = s <= eps || is_near_keyframe(s, keyframes, eps);
        let end_is_eof = e >= total_duration - 0.08;
        let end_on_kf = end_is_eof || is_near_keyframe(e, keyframes, eps);

        if start_on_kf && end_on_kf {
            // Entire segment starts & ends on keyframes -> 100% direct -c:v copy!
            let copy_s = if s <= eps {
                0.0
            } else {
                nearest_keyframe(s, keyframes).unwrap_or(s)
            };
            let copy_e = if end_is_eof {
                total_duration
            } else {
                nearest_keyframe(e, keyframes).unwrap_or(e)
            };
            plan.push(SmartPiece::CopySource {
                start: copy_s,
                end: copy_e,
            });
            continue;
        }

        // Keyframe strictly after S (start of untouched body)
        let body_start = if start_on_kf {
            if s <= eps {
                0.0
            } else {
                nearest_keyframe(s, keyframes).unwrap_or(s)
            }
        } else {
            first_keyframe_after(s + eps, keyframes).unwrap_or(e)
        };

        // Keyframe at or before E (end of untouched body)
        let body_end = if end_is_eof {
            total_duration
        } else if end_on_kf {
            nearest_keyframe(e, keyframes).unwrap_or(e)
        } else {
            last_keyframe_before(e - eps, keyframes).unwrap_or(s)
        };

        // If the segment doesn't span at least one full inner keyframe-bounded GOP,
        // re-encode the short segment [s, e] cleanly in one piece.
        if body_end <= body_start + 0.1 {
            let seek_base = last_keyframe_before(s + eps, keyframes).unwrap_or(0.0);
            plan.push(SmartPiece::ReencodeClip {
                seek_base,
                start: s,
                duration: (e - s).max(0.04),
                has_mosaic: false,
            });
            continue;
        }

        // 1. Head boundary GOP: [s, body_start - half_frame]
        if !start_on_kf && body_start > s + eps {
            let seek_base = last_keyframe_before(s + eps, keyframes).unwrap_or(0.0);
            let dur = (body_start - s - half_frame).max(0.04);
            plan.push(SmartPiece::ReencodeClip {
                seek_base,
                start: s,
                duration: dur,
                has_mosaic: false,
            });
        }

        // 2. Untouched 99% Body: [body_start, body_end] — BOTH endpoints are exact keyframes!
        plan.push(SmartPiece::CopySource {
            start: body_start,
            end: body_end,
        });

        // 3. Tail boundary GOP: [body_end, e]
        if !end_on_kf && e > body_end + eps {
            plan.push(SmartPiece::ReencodeClip {
                seek_base: body_end,
                start: body_end,
                duration: (e - body_end).max(0.04),
                has_mosaic: false,
            });
        }
    }

    plan
}

fn nearest_keyframe(t: f64, keyframes: &[f64]) -> Option<f64> {
    if keyframes.is_empty() {
        return None;
    }
    let idx = keyframes.partition_point(|&k| k < t);
    let cand1 = idx.checked_sub(1).and_then(|i| keyframes.get(i).copied());
    let cand2 = keyframes.get(idx).copied();
    match (cand1, cand2) {
        (Some(a), Some(b)) => Some(if (t - a).abs() <= (b - t).abs() { a } else { b }),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn is_near_keyframe(t: f64, keyframes: &[f64], eps: f64) -> bool {
    nearest_keyframe(t, keyframes)
        .map(|k| (k - t).abs() <= eps)
        .unwrap_or(false)
}

fn first_keyframe_after(t: f64, keyframes: &[f64]) -> Option<f64> {
    let idx = keyframes.partition_point(|&k| k <= t);
    keyframes.get(idx).copied()
}

fn last_keyframe_before(t: f64, keyframes: &[f64]) -> Option<f64> {
    let idx = keyframes.partition_point(|&k| k <= t);
    idx.checked_sub(1).and_then(|i| keyframes.get(i).copied())
}

fn escape_ffconcat_path(path: &str) -> String {
    #[cfg(target_os = "windows")]
    let normalized = path.replace('\\', "/");
    #[cfg(not(target_os = "windows"))]
    let normalized = path.to_string();

    normalized.replace('\'', "'\\''")
}

/// Standalone lossless audio track extraction (single or batch) using `-vn -sn -c:a copy`!
pub async fn extract_audio_tracks(
    input_path: &str,
    items: Vec<ExtractAudioItem>,
) -> Result<Vec<String>, String> {
    let ffmpeg = find_binary("ffmpeg").ok_or_else(|| "未找到 ffmpeg".to_string())?;
    if !Path::new(input_path).is_file() {
        return Err(format!("源文件不存在: {input_path}"));
    }
    if items.is_empty() {
        return Err("未选择需要导出的音轨".to_string());
    }

    // Single FFmpeg invocation can demux & write all requested audio tracks in 1 read pass!
    let mut args: Vec<String> = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-i".into(),
        input_path.to_string(),
    ];

    let mut outputs = Vec::with_capacity(items.len());
    for item in &items {
        if let Some(parent) = Path::new(&item.output_path).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        args.push("-map".into());
        args.push(format!("0:a:{}", item.audio_index));
        args.push("-vn".into());
        args.push("-sn".into());
        args.push("-c:a".into());
        args.push("copy".into());
        args.push(item.output_path.clone());
        outputs.push(item.output_path.clone());
    }

    let mut cmd = Command::new(&ffmpeg);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let output = cmd
        .output()
        .await
        .map_err(|e| format!("启动音频提取失败: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("导出音轨失败:\n{stderr}"));
    }
    Ok(outputs)
}

/// Standalone subtitle track extraction (single or batch) in 1 single read pass!
pub async fn extract_subtitle_tracks(
    input_path: &str,
    items: Vec<ExtractSubtitleItem>,
) -> Result<Vec<String>, String> {
    let ffmpeg = find_binary("ffmpeg").ok_or_else(|| "未找到 ffmpeg".to_string())?;
    if !Path::new(input_path).is_file() {
        return Err(format!("源文件不存在: {input_path}"));
    }
    if items.is_empty() {
        return Err("未选择需要导出的字幕轨".to_string());
    }

    let mut args: Vec<String> = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-i".into(),
        input_path.to_string(),
    ];

    let mut outputs = Vec::with_capacity(items.len());
    for item in &items {
        if let Some(parent) = Path::new(&item.output_path).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let c = item.codec_name.to_lowercase();
        let out_ext = Path::new(&item.output_path)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();

        let sub_codec = match (c.as_str(), out_ext.as_str()) {
            ("ass" | "ssa", "ass" | "ssa") => "copy",
            ("subrip" | "srt", "srt") => "copy",
            ("webvtt", "vtt") => "copy",
            ("hdmv_pgs_subtitle", "sup") => "copy",
            (_, "ass") => "ass",
            (_, "vtt") => "webvtt",
            (_, "sup") => "copy",
            _ => "srt",
        };

        args.push("-map".into());
        args.push(format!("0:s:{}", item.subtitle_index));
        args.push("-vn".into());
        args.push("-an".into());
        args.push("-c:s".into());
        args.push(sub_codec.into());
        args.push(item.output_path.clone());
        outputs.push(item.output_path.clone());
    }

    let mut cmd = Command::new(&ffmpeg);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let output = cmd
        .output()
        .await
        .map_err(|e| format!("启动字幕提取失败: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("导出字幕失败:\n{stderr}"));
    }
    Ok(outputs)
}

fn kill_process(pid: u32) {
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .creation_flags(0x08000000)
            .status();
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AudioPiece {
    pub src_start: f64,
    pub src_end: f64,
    pub out_start: f64,
}

pub(crate) fn audio_needs_timeline_filter(
    gain_db: f64,
    offset_sec: f64,
    trim_start: f64,
    trim_end: Option<f64>,
    sync_with_video: bool,
    cut_ranges: &[ExportSegment],
    is_full_file: bool,
    total_source_duration: f64,
    is_external: bool,
) -> bool {
    if gain_db.abs() > 0.05 || offset_sec.abs() > 0.005 || trim_start > 0.005 || !cut_ranges.is_empty() {
        return true;
    }
    if !sync_with_video && !is_full_file {
        return true;
    }
    if let Some(te) = trim_end {
        if is_external || te < total_source_duration - 0.05 {
            return true;
        }
    }
    false
}

pub(crate) fn resolve_mix_sources(mix: &ExportMixedAudioTrack) -> Vec<ExportMixSource> {
    if !mix.sources.is_empty() {
        return mix.sources.clone();
    }
    mix.source_audio_indices
        .iter()
        .enumerate()
        .map(|(i, &idx)| ExportMixSource {
            source_kind: "internal".to_string(),
            audio_index: Some(idx),
            file_path: None,
            gain_db: mix.gains_db.get(i).copied().unwrap_or(0.0),
            offset_sec: 0.0,
            trim_start: 0.0,
            trim_end: None,
            sync_with_video: true,
            cut_ranges: Vec::new(),
        })
        .collect()
}

/// Computes exact `(src_start, src_end, out_start)` audio slices on the final output timeline,
/// supporting positive/negative offsets, head/tail trims, sync-with-video cuts, and per-track independent cuts.
pub(crate) fn compute_audio_timeline_pieces(
    kept_segments: &[ExportSegment],
    is_full_file: bool,
    total_source_duration: f64,
    expected_output_duration: f64,
    offset_sec: f64,
    trim_start: f64,
    trim_end: Option<f64>,
    sync_with_video: bool,
    cut_ranges: &[ExportSegment],
) -> Vec<AudioPiece> {
    // Step 1: Build base timeline-to-output windows `(tl_start, tl_end, out_base)`
    let mut windows: Vec<(f64, f64, f64)> = Vec::new();
    if sync_with_video {
        if is_full_file || kept_segments.is_empty() {
            let dur = total_source_duration.max(expected_output_duration).max(0.05);
            windows.push((0.0, dur, 0.0));
        } else {
            let mut out_cursor = 0.0;
            for seg in kept_segments {
                let len = (seg.end - seg.start).max(0.0);
                if len > 0.01 {
                    windows.push((seg.start, seg.end, out_cursor));
                    out_cursor += len;
                }
            }
        }
    } else {
        let dur = expected_output_duration.max(0.05);
        windows.push((0.0, dur, 0.0));
    }

    // Step 2: Subtract any per-track independent cut_ranges (timeline coordinates)
    if !cut_ranges.is_empty() {
        let mut sorted_cuts = cut_ranges.to_vec();
        sorted_cuts.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
        for cut in &sorted_cuts {
            if cut.end <= cut.start + 0.01 {
                continue;
            }
            let mut next_windows: Vec<(f64, f64, f64)> = Vec::new();
            for (ws, we, out_base) in windows {
                if cut.end <= ws || cut.start >= we {
                    next_windows.push((ws, we, out_base));
                } else {
                    if cut.start > ws + 0.01 {
                        next_windows.push((ws, cut.start, out_base));
                    }
                    if cut.end < we - 0.01 {
                        next_windows.push((cut.end, we, out_base + (cut.end - ws)));
                    }
                }
            }
            windows = next_windows;
        }
    }

    // Step 3: Intersect with clip's active timeline window `[offset + trim_start, offset + trim_end]`
    let safe_trim_start = trim_start.max(0.0);
    let clip_start = offset_sec + safe_trim_start;
    let clip_end = match trim_end {
        Some(te) => offset_sec + te.max(safe_trim_start),
        None => f64::INFINITY,
    };

    let mut pieces: Vec<AudioPiece> = Vec::new();
    for (ws, we, out_base) in windows {
        let ia = ws.max(clip_start);
        let ib = we.min(clip_end);
        if ib - ia > 0.01 {
            let src_start = (ia - offset_sec).max(0.0);
            let src_end = (ib - offset_sec).max(src_start + 0.01);
            let out_start = (out_base + (ia - ws)).max(0.0);
            pieces.push(AudioPiece {
                src_start,
                src_end,
                out_start,
            });
        }
    }
    pieces
}

/// Appends FFmpeg `filter_complex` stages for a single audio track's timeline pieces + optional gain,
/// returning the output pad label (guaranteed to match `expected_duration`).
pub(crate) fn push_audio_timeline_filter(
    input_spec: &str,
    pieces: &[AudioPiece],
    gain_db: f64,
    expected_duration: f64,
    label_prefix: &str,
    filter_parts: &mut Vec<String>,
) -> String {
    let out_label = format!("{label_prefix}_out");
    let safe_dur = expected_duration.max(0.05);

    if pieces.is_empty() {
        filter_parts.push(format!(
            "anullsrc=r=48000:cl=stereo:d={safe_dur:.6},atrim=0:{safe_dur:.6},asetpts=PTS-STARTPTS[{out_label}]"
        ));
        return out_label;
    }

    if pieces.len() == 1 {
        let p = &pieces[0];
        let mut chain = vec![
            format!("atrim=start={:.6}:end={:.6}", p.src_start, p.src_end),
            "asetpts=PTS-STARTPTS".to_string(),
        ];
        if gain_db.abs() > 0.05 {
            chain.push(format!("volume={gain_db:.2}dB"));
        }
        let delay_ms = (p.out_start * 1000.0).round() as i64;
        if delay_ms >= 5 {
            chain.push(format!("adelay={delay_ms}:all=1"));
        }
        chain.push(format!("apad=whole_dur={safe_dur:.6}"));
        chain.push(format!("atrim=0:{safe_dur:.6}"));
        chain.push("asetpts=PTS-STARTPTS".to_string());
        filter_parts.push(format!("[{input_spec}]{}[{out_label}]", chain.join(",")));
        return out_label;
    }

    // Multiple non-overlapping pieces: split once, trim+delay each, then mix at unity gain (`normalize=0`)
    let k = pieces.len();
    let mut split_outs = String::new();
    for j in 0..k {
        split_outs.push_str(&format!("[{label_prefix}_sp{j}]"));
    }
    filter_parts.push(format!("[{input_spec}]asplit={k}{split_outs}"));

    let mut branch_labels = String::new();
    for (j, p) in pieces.iter().enumerate() {
        let mut chain = vec![
            format!("atrim=start={:.6}:end={:.6}", p.src_start, p.src_end),
            "asetpts=PTS-STARTPTS".to_string(),
        ];
        if gain_db.abs() > 0.05 {
            chain.push(format!("volume={gain_db:.2}dB"));
        }
        let delay_ms = (p.out_start * 1000.0).round() as i64;
        if delay_ms >= 5 {
            chain.push(format!("adelay={delay_ms}:all=1"));
        }
        let pc_lbl = format!("{label_prefix}_pc{j}");
        filter_parts.push(format!(
            "[{label_prefix}_sp{j}]{}[{pc_lbl}]",
            chain.join(",")
        ));
        branch_labels.push_str(&format!("[{pc_lbl}]"));
    }
    filter_parts.push(format!(
        "{branch_labels}amix=inputs={k}:duration=longest:dropout_transition=0:normalize=0,apad=whole_dur={safe_dur:.6},atrim=0:{safe_dur:.6},asetpts=PTS-STARTPTS[{out_label}]"
    ));
    out_label
}

/// Extracts enabled mosaic tracks overlapping a clip's unified timeline span `[tl_start, tl_end]`
/// and shifts their timestamps cleanly into that clip's local source time (`t - tl_start + clip_source_start`).
pub fn slice_mosaics_for_clip(
    tracks: &[crate::mosaic::MosaicTrack],
    tl_start: f64,
    tl_end: f64,
    clip_source_start: f64,
) -> Vec<crate::mosaic::MosaicTrack> {
    let shift = clip_source_start - tl_start;
    let mut out = Vec::new();
    for tr in tracks {
        if !tr.enabled || tr.keyframes.is_empty() {
            continue;
        }
        if tr.end_time <= tl_start + 0.01 || tr.start_time >= tl_end - 0.01 {
            continue;
        }
        let mut local = tr.clone();
        local.start_time = (tr.start_time.max(tl_start) + shift).max(clip_source_start);
        local.end_time = (tr.end_time.min(tl_end) + shift).max(local.start_time + 0.02);
        local.keyframes = tr
            .keyframes
            .iter()
            .map(|kf| {
                let mut lkf = kf.clone();
                lkf.time = kf.time + shift;
                lkf
            })
            .collect();
        out.push(local);
    }
    out
}

/// Merge adjacent contiguous clips from the exact same source file so un-deleted razor splits
/// collapse cleanly into a single zero-reencode stream-copy span.
pub fn merge_contiguous_video_clips(clips: &[ExportVideoClip]) -> Vec<ExportVideoClip> {
    let mut out: Vec<ExportVideoClip> = Vec::new();
    for clip in clips {
        if clip.source_end <= clip.source_start + 0.02 {
            continue;
        }
        if let Some(last) = out.last_mut() {
            if last.file_path == clip.file_path
                && (clip.source_start - last.source_end).abs() < 0.05
            {
                last.source_end = last.source_end.max(clip.source_end);
                continue;
            }
        }
        out.push(clip.clone());
    }
    out
}

fn norm_codec_name(c: Option<&str>) -> String {
    match c.unwrap_or("").to_ascii_lowercase().as_str() {
        "h265" | "hevc" | "hvc1" | "hev1" => "hevc".into(),
        "avc" | "avc1" | "h264" => "h264".into(),
        other => other.to_string(),
    }
}

/// Returns true if `clip` can be losslessly stream-copied alongside `primary` via FFmpeg concat demuxer.
pub fn clips_stream_compatible(primary: &ExportVideoClip, clip: &ExportVideoClip) -> bool {
    if primary.file_path == clip.file_path {
        return true;
    }
    let c1 = norm_codec_name(primary.codec_name.as_deref());
    let c2 = norm_codec_name(clip.codec_name.as_deref());
    if c1.is_empty() || c1 != c2 {
        return false;
    }
    if primary.width != clip.width || primary.height != clip.height {
        return false;
    }
    let p1 = primary.pix_fmt.as_deref().unwrap_or("");
    let p2 = clip.pix_fmt.as_deref().unwrap_or("");
    if !p1.is_empty() && !p2.is_empty() && p1 != p2 {
        return false;
    }
    let t1 = primary.color_transfer.as_deref().unwrap_or("");
    let t2 = clip.color_transfer.as_deref().unwrap_or("");
    if t1 != t2 {
        return false;
    }
    if let (Some(f1), Some(f2)) = (primary.fps, clip.fps) {
        if (f1 - f2).abs() > 0.5 {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_smart_cut_plan_10s_gop() {
        // 26-minute video (1560s) with 10-second keyframes
        let kfs: Vec<f64> = (0..=156).map(|i| (i * 10) as f64).collect();
        let kept = vec![
            ExportSegment { start: 0.0, end: 85.0 },
            ExportSegment { start: 135.5, end: 1560.0 },
        ];
        let plan = build_smart_cut_plan(&kept, &kfs, 1560.0, 60.0);
        // Expected:
        // 1) CopySource [0, 80]
        // 2) ReencodeClip [80, 5.0s] (tiny tail GOP)
        // 3) ReencodeClip [135.5, ~4.5s] (tiny head GOP)
        // 4) CopySource [140, 1560] (99%+ untouched!)
        assert_eq!(plan.len(), 4, "plan: {:?}", plan);
        match &plan[0] {
            SmartPiece::CopySource { start, end } => {
                assert!((*start - 0.0).abs() < 0.01);
                assert!((*end - 80.0).abs() < 0.01);
            }
            _ => panic!("expected CopySource"),
        }
        match &plan[1] {
            SmartPiece::ReencodeClip { start, duration, .. } => {
                assert!((*start - 80.0).abs() < 0.01);
                assert!((*duration - 5.0).abs() < 0.05);
            }
            _ => panic!("expected ReencodeClip tail"),
        }
        match &plan[2] {
            SmartPiece::ReencodeClip { start, duration, .. } => {
                assert!((*start - 135.5).abs() < 0.01);
                assert!((*duration - 4.5).abs() < 0.05);
            }
            _ => panic!("expected ReencodeClip head"),
        }
        match &plan[3] {
            SmartPiece::CopySource { start, end } => {
                assert!((*start - 140.0).abs() < 0.01);
                assert!((*end - 1560.0).abs() < 0.01);
            }
            _ => panic!("expected CopySource body"),
        }
    }

    #[test]
    fn test_audio_timeline_offset_and_trim_pieces() {
        // Full 60s video; audio shifted +5s, head-trimmed 2s, tail-trimmed at 30s
        // Active clip on timeline = [5+2, 5+30] = [7, 35], playing src [2, 30] at out_start = 7
        let pieces = compute_audio_timeline_pieces(
            &[],
            true,
            60.0,
            60.0,
            5.0,
            2.0,
            Some(30.0),
            true,
            &[],
        );
        assert_eq!(pieces.len(), 1);
        assert!((pieces[0].src_start - 2.0).abs() < 0.01);
        assert!((pieces[0].src_end - 30.0).abs() < 0.01);
        assert!((pieces[0].out_start - 7.0).abs() < 0.01);

        // Negative offset (-4s): timeline [0, 60] plays src [4, 64] starting at out_start = 0
        let neg = compute_audio_timeline_pieces(&[], true, 60.0, 60.0, -4.0, 0.0, None, true, &[]);
        assert_eq!(neg.len(), 1);
        assert!((neg[0].src_start - 4.0).abs() < 0.01);
        assert!((neg[0].src_end - 64.0).abs() < 0.01);
        assert!((neg[0].out_start - 0.0).abs() < 0.01);
    }

    #[test]
    fn test_audio_timeline_sync_vs_independent_cuts() {
        // Video keeps [0..10] and [20..40] (output duration = 30s)
        let kept = vec![
            ExportSegment { start: 0.0, end: 10.0 },
            ExportSegment { start: 20.0, end: 40.0 },
        ];
        // Track has independent cut [25..30] on timeline while synced with video
        let cuts = vec![ExportSegment { start: 25.0, end: 30.0 }];
        let pieces = compute_audio_timeline_pieces(
            &kept,
            false,
            40.0,
            30.0,
            0.0,
            0.0,
            None,
            true,
            &cuts,
        );
        // Expect 3 pieces:
        // 1) src [0..10] at out 0
        // 2) src [20..25] at out 10
        // 3) src [30..40] at out 20 (leaving 5s silence gap at out [15..20]!)
        assert_eq!(pieces.len(), 3, "pieces: {:?}", pieces);
        assert!((pieces[0].src_start - 0.0).abs() < 0.01 && (pieces[0].out_start - 0.0).abs() < 0.01);
        assert!((pieces[1].src_start - 20.0).abs() < 0.01 && (pieces[1].out_start - 10.0).abs() < 0.01);
        assert!((pieces[2].src_start - 30.0).abs() < 0.01 && (pieces[2].out_start - 20.0).abs() < 0.01);

        // Unlinked (`sync_with_video = false`): continuous [0..30] ignoring video cut
        let unlinked = compute_audio_timeline_pieces(
            &kept,
            false,
            40.0,
            30.0,
            2.0,
            0.0,
            None,
            false,
            &[],
        );
        assert_eq!(unlinked.len(), 1);
        assert!((unlinked[0].src_start - 0.0).abs() < 0.01);
        assert!((unlinked[0].src_end - 28.0).abs() < 0.01);
        assert!((unlinked[0].out_start - 2.0).abs() < 0.01);
    }

    #[test]
    fn test_push_audio_timeline_filter_graph() {
        let pieces = vec![
            AudioPiece { src_start: 0.0, src_end: 5.0, out_start: 1.5 },
            AudioPiece { src_start: 10.0, src_end: 15.0, out_start: 12.0 },
        ];
        let mut parts = Vec::new();
        let pad = push_audio_timeline_filter("1:a:0", &pieces, 3.0, 20.0, "t0", &mut parts);
        assert_eq!(pad, "t0_out");
        let joined = parts.join(";");
        assert!(joined.contains("asplit=2"), "graph: {joined}");
        assert!(joined.contains("volume=3.00dB"), "graph: {joined}");
        assert!(joined.contains("adelay=1500:all=1"), "graph: {joined}");
        assert!(joined.contains("adelay=12000:all=1"), "graph: {joined}");
        assert!(joined.contains("normalize=0"), "graph: {joined}");
    }

    #[test]
    fn test_smart_mosaic_gop_splitting() {
        let kfs: Vec<f64> = (0..=156).map(|i| (i * 10) as f64).collect();
        let kept = vec![ExportSegment { start: 0.0, end: 1560.0 }];
        let base = build_smart_cut_plan(&kept, &kfs, 1560.0, 60.0);
        let mosaic = crate::mosaic::MosaicTrack {
            id: "m1".into(),
            name: "人物 #1".into(),
            class_label: Some("person".into()),
            enabled: true,
            style: "pixelate".into(),
            shape: "rect".into(),
            intensity: 50.0,
            feather: 15.0,
            padding: 5.0,
            solid_color: "#000000".into(),
            start_time: 374.0,
            end_time: 386.0,
            keyframes: vec![crate::mosaic::MosaicKeyframe {
                time: 375.0,
                x: 0.3,
                y: 0.3,
                w: 0.2,
                h: 0.4,
                confidence: 0.95,
                is_manual: false,
                mask_w: None,
                mask_h: None,
                mask_bits: None,
            }],
        };
        let split = split_smart_plan_for_mosaics(base, &[mosaic], &kfs, 1560.0, 60.0);
        assert_eq!(split.len(), 3, "split: {:?}", split);
        match &split[0] {
            SmartPiece::CopySource { start, end } => {
                assert!((*start - 0.0).abs() < 0.01);
                assert!((*end - 370.0).abs() < 0.01);
            }
            _ => panic!("expected untouched CopySource before mosaic"),
        }
        match &split[1] {
            SmartPiece::ReencodeClip { start, duration, has_mosaic, .. } => {
                assert!(*has_mosaic);
                assert!((*start - 370.0).abs() < 0.01);
                assert!((*duration - 20.0).abs() < 0.05);
            }
            _ => panic!("expected local mosaic ReencodeClip"),
        }
        match &split[2] {
            SmartPiece::CopySource { start, end } => {
                assert!((*start - 390.0).abs() < 0.01);
                assert!((*end - 1560.0).abs() < 0.01);
            }
            _ => panic!("expected untouched CopySource after mosaic"),
        }
    }

    #[test]
    fn test_videotoolbox_vui_metadata_bsf_and_encoder_selection() {
        let hdr_meta = SmartCutVideoMeta {
            codec_name: "hevc".into(),
            width: 3840,
            height: 2160,
            pix_fmt: Some("yuv420p10le".into()),
            color_primaries: Some("bt2020".into()),
            color_transfer: Some("smpte2084".into()),
            color_space: Some("bt2020nc".into()),
            color_range: Some("tv".into()),
            fps: 60.0,
            time_base_den: 60000,
            master_display: None,
            max_cll: None,
            format_name: "matroska".into(),
        };
        assert!(meta_is_10bit(&hdr_meta));
        let bsf = build_vt_vui_metadata_bsf("hevc_videotoolbox", &hdr_meta).unwrap();
        assert_eq!(
            bsf,
            "hevc_metadata=colour_primaries=9:transfer_characteristics=16:matrix_coefficients=9:video_full_range_flag=0"
        );
        #[cfg(target_os = "macos")]
        {
            assert_eq!(resolve_hw_smart_encoder("hevc", true), Some("hevc_videotoolbox"));
            assert_eq!(resolve_hw_smart_encoder("h264", false), Some("h264_videotoolbox"));
            assert_eq!(resolve_hw_smart_encoder("h264", true), None);
            assert_eq!(resolve_hw_smart_encoder("av1", true), None);
        }
    }

    #[test]
    fn test_homogenize_plan_merges_pieces_into_single_encoder_clip() {
        let plan = vec![
            SmartPiece::CopySource { start: 0.0, end: 5.62 },
            SmartPiece::ReencodeClip { seek_base: 5.62, start: 5.62, duration: 6.6, has_mosaic: true },
            SmartPiece::CopySource { start: 12.23, end: 30.2 },
        ];
        let kfs = vec![0.0, 5.62, 12.23];
        let out = homogenize_plan_for_mosaics(plan, &kfs);
        assert_eq!(out.len(), 1, "{out:?}");
        match &out[0] {
            SmartPiece::ReencodeClip { start, duration, has_mosaic, .. } => {
                assert!(*has_mosaic);
                assert!(start.abs() < 0.01);
                assert!((*duration - 30.2).abs() < 0.01);
            }
            _ => panic!("expected single re-encode clip"),
        }
    }

    #[test]
    fn test_summarize_ffmpeg_stderr_surfaces_fatal_error_above_dropping_spam() {
        let mut lines = Vec::new();
        for i in 0..80 {
            lines.push(format!(
                "[aist#0:1/aac @ 0x117e0d4e0] PTS 442721857769272192, next:{} invalid dropping st:1",
                6271990 + i
            ));
        }
        lines.push("[matroska @ 0x12e313ae0] Can't write packet with unknown timestamp".into());
        lines.push("[out#0/matroska @ 0x6000002dc180] Error muxing a packet".into());

        let summary = summarize_ffmpeg_stderr(lines, 140);
        let out_lines: Vec<&str> = summary.lines().collect();
        assert!(
            out_lines.len() >= 3,
            "expected summary + context lines, got: {summary}"
        );
        assert!(
            out_lines[0].contains("Can't write packet with unknown timestamp"),
            "first line should surface fatal error, got: {}",
            out_lines[0]
        );
        assert!(
            out_lines[1].contains("Error muxing a packet"),
            "second line should surface muxer error, got: {}",
            out_lines[1]
        );
        assert!(
            summary.contains("已折叠 78 条重复时间戳警告"),
            "expected collapsed warning count, got: {summary}"
        );
    }

    #[test]
    fn test_merge_contiguous_video_clips_and_compatibility() {
        let base = ExportVideoClip {
            file_path: "/tmp/a.mp4".into(),
            source_start: 0.0,
            source_end: 10.0,
            codec_name: Some("hevc".into()),
            width: Some(3840),
            height: Some(2160),
            fps: Some(60.0),
            pix_fmt: Some("yuv420p10le".into()),
            color_transfer: Some("smpte2084".into()),
            keyframes: vec![],
            has_audio: true,
        };
        let split_right = ExportVideoClip {
            source_start: 10.0,
            source_end: 25.0,
            ..base.clone()
        };
        let same_spec_b = ExportVideoClip {
            file_path: "/tmp/b.mp4".into(),
            source_start: 2.0,
            source_end: 12.0,
            codec_name: Some("h265".into()),
            ..base.clone()
        };
        let diff_spec_c = ExportVideoClip {
            file_path: "/tmp/c.mp4".into(),
            source_start: 0.0,
            source_end: 5.0,
            codec_name: Some("h264".into()),
            width: Some(1920),
            height: Some(1080),
            pix_fmt: Some("yuv420p".into()),
            color_transfer: None,
            ..base.clone()
        };

        let merged = merge_contiguous_video_clips(&[base.clone(), split_right, same_spec_b.clone()]);
        assert_eq!(merged.len(), 2);
        assert!((merged[0].source_start - 0.0).abs() < 1e-6);
        assert!((merged[0].source_end - 25.0).abs() < 1e-6);
        assert_eq!(merged[1].file_path, "/tmp/b.mp4");

        assert!(clips_stream_compatible(&base, &same_spec_b));
        assert!(!clips_stream_compatible(&base, &diff_spec_c));
    }

    #[test]
    fn test_slice_mosaics_for_clip_maps_only_overlapping_clip_to_local_time() {
        let track = crate::mosaic::MosaicTrack {
            id: "m1".into(),
            name: "mask1".into(),
            class_label: None,
            enabled: true,
            style: "pixelate".into(),
            shape: "contour".into(),
            intensity: 45.0,
            feather: 15.0,
            padding: 0.0,
            solid_color: "#000000".into(),
            start_time: 1610.0,
            end_time: 1641.0,
            keyframes: vec![
                crate::mosaic::MosaicKeyframe {
                    time: 1610.5,
                    x: 0.2,
                    y: 0.3,
                    w: 0.4,
                    h: 0.3,
                    confidence: 1.0,
                    is_manual: false,
                    mask_w: None,
                    mask_h: None,
                    mask_bits: None,
                },
                crate::mosaic::MosaicKeyframe {
                    time: 1640.5,
                    x: 0.25,
                    y: 0.32,
                    w: 0.4,
                    h: 0.3,
                    confidence: 1.0,
                    is_manual: false,
                    mask_w: None,
                    mask_h: None,
                    mask_bits: None,
                },
            ],
        };

        // Clip 1: [0..1610s] -> zero overlap -> stays 100% lossless -c:v copy!
        let c1 = slice_mosaics_for_clip(&[track.clone()], 0.0, 1610.0, 0.0);
        assert!(c1.is_empty());

        // Clip 2: [1610..1641s] (with clip.source_start = 2.0) -> shifted cleanly into [2.0..33.0]
        let c2 = slice_mosaics_for_clip(&[track], 1610.0, 1641.0, 2.0);
        assert_eq!(c2.len(), 1);
        assert!((c2[0].start_time - 2.0).abs() < 1e-6);
        assert!((c2[0].end_time - 33.0).abs() < 1e-6);
        assert!((c2[0].keyframes[0].time - 2.5).abs() < 1e-6);
        assert!((c2[0].keyframes[1].time - 32.5).abs() < 1e-6);
    }
}

