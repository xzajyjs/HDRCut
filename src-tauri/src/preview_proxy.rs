use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::bins::find_binary;
use crate::mosaic_render::probe_display_video_dims;

/// Half-width (seconds) of the instant Splice-Bridge window encoded on each side of a cut/splice junction
/// when a timeline contains long uncached clips (> 90s). Gives 50s of seamless zero-stutter playback
/// across every splice point in just ~2-4 seconds while the full proxy finishes in the background!
const BRIDGE_HALF_SEC: f64 = 25.0;
const SHORT_CLIP_THRESHOLD_SEC: f64 = 90.0;
const FULL_FAST_TOTAL_THRESHOLD_SEC: f64 = 180.0;
const MAX_CACHE_BYTES: u64 = 2_500_000_000; // 2.5 GB LRU disk cache cap

#[derive(Deserialize, Clone, Debug)]
pub struct ProxyTimelineSegment {
    pub file_path: String,
    pub source_start: f64,
    pub source_end: f64,
    #[serde(default)]
    pub source_duration: f64,
    #[serde(default = "default_true")]
    pub has_audio: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize, Clone, Debug)]
pub struct PreviewProxyRequest {
    pub tab_id: String,
    pub timeline_sig: String,
    pub segments: Vec<ProxyTimelineSegment>,
    /// "720p" (1280x720) | "540p" (960x540)
    #[serde(default = "default_quality")]
    pub quality: String,
}

fn default_quality() -> String {
    "720p".to_string()
}

/// Normalized sub-rectangle inside the unified 16:9 proxy frame occupied by a given timeline span,
/// so live GPU SAM 2.1 mosaics align pixel-accurately on both landscape 4K and rotated portrait clips.
#[derive(Serialize, Clone, Debug)]
pub struct ProxyClipMapping {
    pub tl_start: f64,
    pub tl_end: f64,
    pub pad_x: f64,
    pub pad_y: f64,
    pub inner_w: f64,
    pub inner_h: f64,
    pub is_proxied: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct PreviewProxyPlan {
    pub tab_id: String,
    pub timeline_sig: String,
    pub quality: String,
    /// "full" | "bridge" | "building"
    pub stage: String,
    pub ready_now: bool,
    pub uri: Option<String>,
    pub clip_mappings: Vec<ProxyClipMapping>,
}

#[derive(Serialize, Clone, Debug)]
pub struct PreviewProxyProgressEvent {
    pub tab_id: String,
    pub timeline_sig: String,
    pub quality: String,
    /// "bridge" | "full"
    pub stage: String,
    pub percent: f64,
    pub message: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct PreviewProxyReadyEvent {
    pub tab_id: String,
    pub timeline_sig: String,
    pub quality: String,
    /// "bridge" | "full"
    pub stage: String,
    pub uri: String,
    pub clip_mappings: Vec<ProxyClipMapping>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BridgeSlice {
    pub file_path: String,
    pub source_start: f64,
    pub source_end: f64,
    pub tl_start: f64,
    pub tl_end: f64,
    pub has_audio: bool,
    /// Whether this slice belongs to a contiguous Splice-Bridge unified proxy zone
    pub in_bridge: bool,
    pub bridge_group: usize,
}

pub struct PreviewProxyManager {
    generation: Arc<AtomicU64>,
    active_pids: Arc<Mutex<Vec<u32>>>,
    dims_cache: Arc<Mutex<HashMap<String, (usize, usize)>>>,
}

impl Default for PreviewProxyManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PreviewProxyManager {
    pub fn new() -> Self {
        Self {
            generation: Arc::new(AtomicU64::new(0)),
            active_pids: Arc::new(Mutex::new(Vec::new())),
            dims_cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn cancel_all(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let pids: Vec<u32> = std::mem::take(&mut *self.active_pids.lock());
        for pid in pids {
            kill_pid(pid);
        }
    }

    pub async fn prepare_timeline(
        &self,
        app: AppHandle,
        req: PreviewProxyRequest,
    ) -> Result<PreviewProxyPlan, String> {
        let ffmpeg = find_binary("ffmpeg")
            .ok_or_else(|| "未找到 ffmpeg，无法生成流畅预览代理".to_string())?;

        // Merge contiguous same-file splits first
        let merged = merge_proxy_segments(&req.segments);
        if merged.is_empty() {
            return Err("时间轴为空".to_string());
        }

        let (pw, ph, bitrate) = resolve_quality_spec(&req.quality);
        let cache_dir = get_proxy_cache_dir()?;
        std::fs::create_dir_all(&cache_dir)
            .map_err(|e| format!("无法创建预览缓存目录: {e}"))?;

        // Probe & cache upright display dimensions for each unique clip (accounts for 90/270° rotation!)
        let mut unique_files: Vec<(String, bool, f64)> = Vec::new();
        for seg in &merged {
            if !unique_files.iter().any(|(p, _, _)| p == &seg.file_path) {
                unique_files.push((seg.file_path.clone(), seg.has_audio, seg.source_duration));
            }
        }
        let mut clip_dims: HashMap<String, (usize, usize)> = HashMap::new();
        for (fp, _, _) in &unique_files {
            let cached = self.dims_cache.lock().get(fp).copied();
            if let Some(d) = cached {
                clip_dims.insert(fp.clone(), d);
            } else {
                let d = probe_display_video_dims(fp, 1920, 1080).await;
                self.dims_cache.lock().insert(fp.clone(), d);
                clip_dims.insert(fp.clone(), d);
            }
        }

        // Check which unique source clips already have a valid full unified proxy cached on disk
        let mut proxy_paths: HashMap<String, PathBuf> = HashMap::new();
        let mut missing_files: Vec<(String, bool, f64)> = Vec::new();
        for (fp, has_audio, dur) in &unique_files {
            let key = compute_clip_cache_key(fp, pw, ph);
            let p = cache_dir.join(format!("clip_{key}.mkv"));
            if is_valid_cached_file(&p) {
                proxy_paths.insert(fp.clone(), p);
            } else {
                proxy_paths.insert(fp.clone(), p);
                missing_files.push((fp.clone(), *has_audio, *dur));
            }
        }

        let full_mappings = build_clip_mappings(&merged, &clip_dims, pw, ph, true);

        // FAST PATH: Every clip already cached on disk -> 60ms `-c copy` stitch -> instant 0ms stutter!
        if missing_files.is_empty() {
            let timeline_out = stitch_full_proxy_timeline(
                &ffmpeg,
                &cache_dir,
                &req.timeline_sig,
                pw,
                ph,
                &merged,
                &proxy_paths,
            )
            .await?;
            return Ok(PreviewProxyPlan {
                tab_id: req.tab_id,
                timeline_sig: req.timeline_sig,
                quality: req.quality,
                stage: "full".into(),
                ready_now: true,
                uri: Some(timeline_out.to_string_lossy().to_string()),
                clip_mappings: full_mappings,
            });
        }

        // Cancel any previous in-flight background proxy generation cleanly
        let my_gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let stale_pids: Vec<u32> = std::mem::take(&mut *self.active_pids.lock());
            for pid in stale_pids {
                kill_pid(pid);
            }
        }

        // Spawn background Smart Proxy Worker (Phase 1 Instant Splice-Bridge -> Phase 2 Full Unified Proxy)
        let gen_arc = self.generation.clone();
        let pids_arc = self.active_pids.clone();
        let req_clone = req.clone();
        let merged_clone = merged.clone();
        let clip_dims_clone = clip_dims.clone();
        let proxy_paths_clone = proxy_paths.clone();
        let cache_dir_clone = cache_dir.clone();

        tokio::spawn(async move {
            let _ = run_background_proxy_pipeline(
                app,
                ffmpeg,
                cache_dir_clone,
                gen_arc,
                pids_arc,
                my_gen,
                req_clone,
                merged_clone,
                missing_files,
                proxy_paths_clone,
                clip_dims_clone,
                pw,
                ph,
                bitrate,
            )
            .await;
        });

        Ok(PreviewProxyPlan {
            tab_id: req.tab_id,
            timeline_sig: req.timeline_sig,
            quality: req.quality,
            stage: "building".into(),
            ready_now: false,
            uri: None,
            clip_mappings: Vec::new(),
        })
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_background_proxy_pipeline(
    app: AppHandle,
    ffmpeg: PathBuf,
    cache_dir: PathBuf,
    generation: Arc<AtomicU64>,
    active_pids: Arc<Mutex<Vec<u32>>>,
    my_gen: u64,
    req: PreviewProxyRequest,
    merged: Vec<ProxyTimelineSegment>,
    missing_files: Vec<(String, bool, f64)>,
    proxy_paths: HashMap<String, PathBuf>,
    clip_dims: HashMap<String, (usize, usize)>,
    pw: usize,
    ph: usize,
    bitrate: &'static str,
) -> Result<(), String> {
    let is_stale = || generation.load(Ordering::SeqCst) != my_gen;

    let total_dur: f64 = merged
        .iter()
        .map(|s| (s.source_end - s.source_start).max(0.05))
        .sum();
    let has_long_missing = missing_files
        .iter()
        .any(|(_, _, d)| *d > SHORT_CLIP_THRESHOLD_SEC);

    // PHASE 1: Instant Splice-Bridge for long timelines (> 3 min with a long uncached clip & multiple segments)
    // Encodes ONLY +-25s around every clip junction + short clips in ~2-5s so every splice is 0.0ms stutter IMMEDIATELY!
    if merged.len() > 1 && total_dur > FULL_FAST_TOTAL_THRESHOLD_SEC && has_long_missing {
        let bridge_slices = plan_splice_bridge_zones(&merged, BRIDGE_HALF_SEC, SHORT_CLIP_THRESHOLD_SEC);
        let bridge_slices_to_encode: Vec<&BridgeSlice> =
            bridge_slices.iter().filter(|s| s.in_bridge).collect();
        let bridge_total_dur: f64 = bridge_slices_to_encode
            .iter()
            .map(|s| (s.source_end - s.source_start).max(0.05))
            .sum::<f64>()
            .max(0.1);

        let mut encoded_bridge_dur = 0.0_f64;
        let mut group_files: HashMap<usize, Vec<PathBuf>> = HashMap::new();

        for (i, sl) in bridge_slices_to_encode.iter().enumerate() {
            if is_stale() {
                return Ok(());
            }
            let slice_dur = (sl.source_end - sl.source_start).max(0.05);
            let slice_key = compute_slice_cache_key(&sl.file_path, sl.source_start, sl.source_end, pw, ph);
            let slice_out = cache_dir.join(format!("brs_{slice_key}.mkv"));

            if !is_valid_cached_file(&slice_out) {
                let pct_base = (encoded_bridge_dur / bridge_total_dur) * 90.0;
                let pct_span = (slice_dur / bridge_total_dur) * 90.0;
                encode_unified_proxy_mkv(
                    &ffmpeg,
                    &sl.file_path,
                    Some((sl.source_start, slice_dur)),
                    slice_dur,
                    sl.has_audio,
                    pw,
                    ph,
                    bitrate,
                    &slice_out,
                    &generation,
                    &active_pids,
                    my_gen,
                    Some((&app, &req, "bridge", pct_base, pct_span, format!("构建无缝拼接桥 ({}/{})", i + 1, bridge_slices_to_encode.len()))),
                )
                .await?;
            }
            if is_stale() {
                return Ok(());
            }
            encoded_bridge_dur += slice_dur;
            group_files.entry(sl.bridge_group).or_default().push(slice_out);
        }

        // Stitch each contiguous bridge group into ONE continuous MKV file
        let mut stitched_groups: HashMap<usize, PathBuf> = HashMap::new();
        for (grp, files) in &group_files {
            if is_stale() {
                return Ok(());
            }
            if files.len() == 1 {
                stitched_groups.insert(*grp, files[0].clone());
            } else {
                let grp_hash = hash_strings(
                    &files
                        .iter()
                        .map(|p| p.to_string_lossy().to_string())
                        .collect::<Vec<_>>(),
                );
                let grp_out = cache_dir.join(format!("bridge_{grp_hash}.mkv"));
                if !is_valid_cached_file(&grp_out) {
                    concat_mkv_files_lossless(&ffmpeg, files, &grp_out).await?;
                }
                stitched_groups.insert(*grp, grp_out);
            }
        }

        // Assemble hybrid EDL URI + exact per-span clip mappings
        let mut edl_parts: Vec<String> = Vec::new();
        let mut hybrid_mappings: Vec<ProxyClipMapping> = Vec::new();
        let mut emitted_groups: HashMap<usize, bool> = HashMap::new();

        for sl in &bridge_slices {
            let (cw, ch) = clip_dims.get(&sl.file_path).copied().unwrap_or((pw, ph));
            if sl.in_bridge {
                let (pad_x, pad_y, inner_w, inner_h) = compute_letterbox_mapping(cw, ch, pw, ph);
                hybrid_mappings.push(ProxyClipMapping {
                    tl_start: sl.tl_start,
                    tl_end: sl.tl_end,
                    pad_x,
                    pad_y,
                    inner_w,
                    inner_h,
                    is_proxied: true,
                });
                if !emitted_groups.contains_key(&sl.bridge_group) {
                    emitted_groups.insert(sl.bridge_group, true);
                    if let Some(grp_path) = stitched_groups.get(&sl.bridge_group) {
                        let grp_str = grp_path.to_string_lossy();
                        let grp_dur: f64 = bridge_slices
                            .iter()
                            .filter(|x| x.in_bridge && x.bridge_group == sl.bridge_group)
                            .map(|x| (x.source_end - x.source_start).max(0.05))
                            .sum();
                        edl_parts.push(format!(
                            "%{}%{},0.000000,{:.6}",
                            grp_str.len(),
                            grp_str,
                            grp_dur
                        ));
                    }
                }
            } else {
                hybrid_mappings.push(ProxyClipMapping {
                    tl_start: sl.tl_start,
                    tl_end: sl.tl_end,
                    pad_x: 0.0,
                    pad_y: 0.0,
                    inner_w: 1.0,
                    inner_h: 1.0,
                    is_proxied: false,
                });
                let dur = (sl.source_end - sl.source_start).max(0.05);
                edl_parts.push(format!(
                    "%{}%{},{:.6},{:.6}",
                    sl.file_path.len(),
                    sl.file_path,
                    sl.source_start,
                    dur
                ));
            }
        }

        if !is_stale() && !edl_parts.is_empty() {
            let bridge_uri = if edl_parts.len() == 1 && stitched_groups.len() == 1 && bridge_slices.iter().all(|s| s.in_bridge) {
                stitched_groups.values().next().unwrap().to_string_lossy().to_string()
            } else {
                format!("edl://{}", edl_parts.join(";"))
            };
            let _ = app.emit(
                "preview-proxy-ready",
                PreviewProxyReadyEvent {
                    tab_id: req.tab_id.clone(),
                    timeline_sig: req.timeline_sig.clone(),
                    quality: req.quality.clone(),
                    stage: "bridge".into(),
                    uri: bridge_uri,
                    clip_mappings: hybrid_mappings,
                },
            );
        }
    }

    // PHASE 2: Build complete persistent per-clip proxies & stitch ONE single unified timeline file!
    // Sort missing clips shortest-first so progress moves fast right away.
    let mut sorted_missing = missing_files;
    sorted_missing.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));
    let total_missing_dur: f64 = sorted_missing
        .iter()
        .map(|(_, _, d)| d.max(1.0))
        .sum::<f64>()
        .max(1.0);
    let mut done_dur = 0.0_f64;

    for (idx, (fp, has_audio, clip_dur)) in sorted_missing.iter().enumerate() {
        if is_stale() {
            return Ok(());
        }
        let Some(out_path) = proxy_paths.get(fp) else {
            continue;
        };
        if !is_valid_cached_file(out_path) {
            let pct_base = (done_dur / total_missing_dur) * 95.0;
            let pct_span = (clip_dur.max(1.0) / total_missing_dur) * 95.0;
            encode_unified_proxy_mkv(
                &ffmpeg,
                fp,
                None,
                clip_dur.max(1.0),
                *has_audio,
                pw,
                ph,
                bitrate,
                out_path,
                &generation,
                &active_pids,
                my_gen,
                Some((
                    &app,
                    &req,
                    "full",
                    pct_base,
                    pct_span,
                    format!("流畅预览缓存 ({}/{})", idx + 1, sorted_missing.len()),
                )),
            )
            .await?;
        }
        done_dur += clip_dur.max(1.0);
    }

    if is_stale() {
        return Ok(());
    }

    let timeline_out = stitch_full_proxy_timeline(
        &ffmpeg,
        &cache_dir,
        &req.timeline_sig,
        pw,
        ph,
        &merged,
        &proxy_paths,
    )
    .await?;

    if !is_stale() {
        let full_mappings = build_clip_mappings(&merged, &clip_dims, pw, ph, true);
        let _ = app.emit(
            "preview-proxy-ready",
            PreviewProxyReadyEvent {
                tab_id: req.tab_id.clone(),
                timeline_sig: req.timeline_sig.clone(),
                quality: req.quality.clone(),
                stage: "full".into(),
                uri: timeline_out.to_string_lossy().to_string(),
                clip_mappings: full_mappings,
            },
        );
    }

    // Quietly prune old cache files beyond 2.5 GB cap
    let _ = prune_proxy_cache(&cache_dir, MAX_CACHE_BYTES);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn encode_unified_proxy_mkv(
    ffmpeg: &Path,
    input_path: &str,
    slice_range: Option<(f64, f64)>,
    expected_dur: f64,
    has_audio: bool,
    pw: usize,
    ph: usize,
    bitrate: &str,
    out_path: &Path,
    generation: &Arc<AtomicU64>,
    active_pids: &Arc<Mutex<Vec<u32>>>,
    my_gen: u64,
    progress_ctx: Option<(&AppHandle, &PreviewProxyRequest, &str, f64, f64, String)>,
) -> Result<(), String> {
    let tmp_out = out_path.with_extension(format!("part_{}.mkv", uuid::Uuid::new_v4()));
    let vf = format!(
        "scale={pw}:{ph}:force_original_aspect_ratio=decrease,pad={pw}:{ph}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps=30"
    );

    let run_once = |use_hw: bool| {
        let mut args: Vec<String> = vec![
            "-y".into(),
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-progress".into(),
            "pipe:1".into(),
            "-nostats".into(),
        ];
        if use_hw {
            crate::ai_tracker::push_hwaccel_decode_args(&mut args);
        }
        if let Some((ss, dur)) = slice_range {
            if ss > 0.005 {
                args.extend(["-ss".into(), format!("{ss:.6}")]);
            }
            args.extend(["-t".into(), format!("{dur:.6}")]);
        }
        args.extend(["-i".into(), input_path.to_string()]);

        if !has_audio {
            let mut null_args = vec!["-f".into(), "lavfi".into()];
            if let Some((_, dur)) = slice_range {
                null_args.extend(["-t".into(), format!("{dur:.6}")]);
            }
            null_args.extend(["-i".into(), "anullsrc=r=48000:cl=stereo".into()]);
            args.extend(null_args);
        }

        args.extend(["-map".into(), "0:v:0".into(), "-vf".into(), vf.clone()]);

        #[cfg(target_os = "macos")]
        if use_hw {
            args.extend([
                "-c:v".into(),
                "h264_videotoolbox".into(),
                "-b:v".into(),
                bitrate.into(),
                "-g".into(),
                "15".into(),
                "-bf".into(),
                "0".into(),
                "-pix_fmt".into(),
                "nv12".into(),
                "-allow_sw".into(),
                "1".into(),
            ]);
        } else {
            args.extend([
                "-c:v".into(),
                "libx264".into(),
                "-preset".into(),
                "ultrafast".into(),
                "-crf".into(),
                "23".into(),
                "-g".into(),
                "15".into(),
                "-bf".into(),
                "0".into(),
                "-pix_fmt".into(),
                "yuv420p".into(),
            ]);
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _ = use_hw;
            let _ = bitrate;
            args.extend([
                "-c:v".into(),
                "libx264".into(),
                "-preset".into(),
                "ultrafast".into(),
                "-crf".into(),
                "23".into(),
                "-g".into(),
                "15".into(),
                "-bf".into(),
                "0".into(),
                "-pix_fmt".into(),
                "yuv420p".into(),
            ]);
        }

        if has_audio {
            args.extend([
                "-map".into(),
                "0:a:0?".into(),
                "-c:a".into(),
                "aac".into(),
                "-b:a".into(),
                "128k".into(),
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
                "128k".into(),
                "-shortest".into(),
            ]);
        }

        args.extend([
            "-sn".into(),
            "-dn".into(),
            "-f".into(),
            "matroska".into(),
            tmp_out.to_string_lossy().to_string(),
        ]);
        args
    };

    let expected_dur = expected_dur.max(0.5);

    #[cfg(target_os = "macos")]
    let attempts = [true, false];
    #[cfg(not(target_os = "macos"))]
    let attempts = [false];

    let mut last_err = String::new();
    for use_hw in attempts {
        if generation.load(Ordering::SeqCst) != my_gen {
            let _ = std::fs::remove_file(&tmp_out);
            return Ok(());
        }
        let args = run_once(use_hw);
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

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                last_err = format!("启动预览代理进程失败: {e}");
                continue;
            }
        };
        let pid = child.id();
        if let Some(p) = pid {
            active_pids.lock().push(p);
        }

        let stderr_handle = tokio::spawn({
            let stderr = child.stderr.take();
            async move {
                let mut lines = Vec::new();
                if let Some(err) = stderr {
                    let mut reader = BufReader::new(err).lines();
                    while let Ok(Some(l)) = reader.next_line().await {
                        if lines.len() < 40 {
                            lines.push(l);
                        }
                    }
                }
                lines.join("\n")
            }
        });

        let mut last_emit = Instant::now() - Duration::from_secs(1);
        let mut out_time_sec = 0.0_f64;
        if let Some(stdout) = child.stdout.take() {
            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if generation.load(Ordering::SeqCst) != my_gen {
                    let _ = child.kill().await;
                    break;
                }
                if let Some((k, v)) = line.split_once('=') {
                    match k.trim() {
                        "out_time_us" | "out_time_ms" => {
                            if let Ok(us) = v.trim().parse::<i64>() {
                                if us >= 0 {
                                    out_time_sec = us as f64 / 1_000_000.0;
                                }
                            }
                        }
                        "progress" => {
                            if let Some((app, req, stage, pct_base, pct_span, ref msg)) = progress_ctx {
                                if last_emit.elapsed() >= Duration::from_millis(220) {
                                    let frac = (out_time_sec / expected_dur.max(0.5)).clamp(0.0, 0.99);
                                    let _ = app.emit(
                                        "preview-proxy-progress",
                                        PreviewProxyProgressEvent {
                                            tab_id: req.tab_id.clone(),
                                            timeline_sig: req.timeline_sig.clone(),
                                            quality: req.quality.clone(),
                                            stage: stage.to_string(),
                                            percent: (pct_base + frac * pct_span).clamp(0.0, 99.0),
                                            message: msg.clone(),
                                        },
                                    );
                                    last_emit = Instant::now();
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        let status = child.wait().await;
        if let Some(p) = pid {
            active_pids.lock().retain(|&x| x != p);
        }
        let stderr_txt = stderr_handle.await.unwrap_or_default();

        if generation.load(Ordering::SeqCst) != my_gen {
            let _ = std::fs::remove_file(&tmp_out);
            return Ok(());
        }

        if let Ok(st) = status {
            if st.success() && is_valid_cached_file(&tmp_out) {
                let _ = std::fs::rename(&tmp_out, out_path);
                return Ok(());
            }
        }
        let _ = std::fs::remove_file(&tmp_out);
        last_err = stderr_txt;
    }

    Err(format!("生成流畅预览代理失败: {last_err}"))
}

async fn stitch_full_proxy_timeline(
    ffmpeg: &Path,
    cache_dir: &Path,
    timeline_sig: &str,
    pw: usize,
    ph: usize,
    merged: &[ProxyTimelineSegment],
    proxy_paths: &HashMap<String, PathBuf>,
) -> Result<PathBuf, String> {
    // Single untrimmed clip -> directly use its cached proxy file (0ms!)
    if merged.len() == 1 {
        let s = &merged[0];
        let full_head = s.source_start <= 0.02;
        let full_tail = s.source_duration > 0.05 && s.source_end >= s.source_duration - 0.05;
        if full_head && full_tail {
            if let Some(p) = proxy_paths.get(&s.file_path) {
                return Ok(p.clone());
            }
        }
    }

    let mut sig_parts: Vec<String> = vec![timeline_sig.to_string(), format!("{pw}x{ph}")];
    for s in merged {
        if let Some(p) = proxy_paths.get(&s.file_path) {
            sig_parts.push(format!(
                "{}:{:.3}:{:.3}",
                p.to_string_lossy(),
                s.source_start,
                s.source_end
            ));
        }
    }
    let tl_hash = hash_strings(&sig_parts);
    let out_path = cache_dir.join(format!("timeline_{tl_hash}.mkv"));
    if is_valid_cached_file(&out_path) {
        return Ok(out_path);
    }

    let mut manifest = String::from("ffconcat version 1.0\n");
    for s in merged {
        let Some(p) = proxy_paths.get(&s.file_path) else {
            continue;
        };
        let esc = escape_ffconcat_path(&p.to_string_lossy());
        manifest.push_str(&format!("file '{esc}'\n"));
        if s.source_start > 0.02 {
            manifest.push_str(&format!("inpoint {:.6}\n", s.source_start));
        }
        if s.source_duration <= 0.05 || s.source_end < s.source_duration - 0.05 {
            manifest.push_str(&format!("outpoint {:.6}\n", s.source_end));
        }
    }

    let manifest_path = cache_dir.join(format!("tl_{}.ffconcat", uuid::Uuid::new_v4()));
    let tmp_out = cache_dir.join(format!("tl_part_{}.mkv", uuid::Uuid::new_v4()));
    std::fs::write(&manifest_path, &manifest)
        .map_err(|e| format!("写入预览拼接清单失败: {e}"))?;

    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "concat",
        "-safe",
        "0",
        "-i",
        manifest_path.to_str().unwrap_or(""),
        "-c",
        "copy",
        "-f",
        "matroska",
        tmp_out.to_str().unwrap_or(""),
    ])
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
        .map_err(|e| format!("预览拼接失败: {e}"))?;
    let _ = std::fs::remove_file(&manifest_path);

    if !output.status.success() {
        let _ = std::fs::remove_file(&tmp_out);
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("预览拼接失败: {}", err.trim()));
    }
    let _ = std::fs::rename(&tmp_out, &out_path);
    Ok(out_path)
}

async fn concat_mkv_files_lossless(
    ffmpeg: &Path,
    files: &[PathBuf],
    out_path: &Path,
) -> Result<(), String> {
    let mut manifest = String::from("ffconcat version 1.0\n");
    for f in files {
        let esc = escape_ffconcat_path(&f.to_string_lossy());
        manifest.push_str(&format!("file '{esc}'\n"));
    }
    let manifest_path = out_path.with_extension(format!("ffconcat_{}", uuid::Uuid::new_v4()));
    let tmp_out = out_path.with_extension(format!("part_{}.mkv", uuid::Uuid::new_v4()));
    std::fs::write(&manifest_path, &manifest)
        .map_err(|e| format!("写入桥接拼接清单失败: {e}"))?;

    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "concat",
        "-safe",
        "0",
        "-i",
        manifest_path.to_str().unwrap_or(""),
        "-c",
        "copy",
        "-f",
        "matroska",
        tmp_out.to_str().unwrap_or(""),
    ])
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
        .map_err(|e| format!("拼接预览桥失败: {e}"))?;
    let _ = std::fs::remove_file(&manifest_path);
    if !output.status.success() {
        let _ = std::fs::remove_file(&tmp_out);
        return Err(format!(
            "拼接预览桥失败: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let _ = std::fs::rename(&tmp_out, out_path);
    Ok(())
}

pub fn resolve_quality_spec(quality: &str) -> (usize, usize, &'static str) {
    match quality {
        "540p" => (960, 540, "2500k"),
        _ => (1280, 720, "4000k"),
    }
}

/// Computes normalized letterbox/pillarbox sub-rectangle `(pad_x, pad_y, inner_w, inner_h)`
/// for a clip with upright display dims `(clip_w, clip_h)` fitted inside `(proxy_w, proxy_h)`.
pub fn compute_letterbox_mapping(
    clip_w: usize,
    clip_h: usize,
    proxy_w: usize,
    proxy_h: usize,
) -> (f64, f64, f64, f64) {
    let cw = clip_w.max(1) as f64;
    let ch = clip_h.max(1) as f64;
    let pw = proxy_w.max(1) as f64;
    let ph = proxy_h.max(1) as f64;
    let scale = (pw / cw).min(ph / ch);
    let draw_w = (cw * scale).min(pw);
    let draw_h = (ch * scale).min(ph);
    let inner_w = (draw_w / pw).clamp(0.01, 1.0);
    let inner_h = (draw_h / ph).clamp(0.01, 1.0);
    let pad_x = ((1.0 - inner_w) * 0.5).max(0.0);
    let pad_y = ((1.0 - inner_h) * 0.5).max(0.0);
    (pad_x, pad_y, inner_w, inner_h)
}

fn build_clip_mappings(
    merged: &[ProxyTimelineSegment],
    clip_dims: &HashMap<String, (usize, usize)>,
    pw: usize,
    ph: usize,
    is_proxied: bool,
) -> Vec<ProxyClipMapping> {
    let mut out = Vec::with_capacity(merged.len());
    let mut cursor = 0.0_f64;
    for seg in merged {
        let dur = (seg.source_end - seg.source_start).max(0.05);
        let (cw, ch) = clip_dims.get(&seg.file_path).copied().unwrap_or((pw, ph));
        let (pad_x, pad_y, inner_w, inner_h) = if is_proxied {
            compute_letterbox_mapping(cw, ch, pw, ph)
        } else {
            (0.0, 0.0, 1.0, 1.0)
        };
        out.push(ProxyClipMapping {
            tl_start: cursor,
            tl_end: cursor + dur,
            pad_x,
            pad_y,
            inner_w,
            inner_h,
            is_proxied,
        });
        cursor += dur;
    }
    out
}

/// Splits a multi-clip timeline into raw passthrough regions (for untouched bodies of long clips)
/// and contiguous unified Splice-Bridge zones covering `±bridge_half` around every junction plus
/// every short clip (`<= short_clip_max`).
pub fn plan_splice_bridge_zones(
    merged: &[ProxyTimelineSegment],
    bridge_half: f64,
    short_clip_max: f64,
) -> Vec<BridgeSlice> {
    let n = merged.len();
    if n == 0 {
        return Vec::new();
    }

    let mut raw_slices: Vec<BridgeSlice> = Vec::new();
    let mut tl_cursor = 0.0_f64;

    for (i, seg) in merged.iter().enumerate() {
        let dur = (seg.source_end - seg.source_start).max(0.05);
        let has_prev_junction = i > 0;
        let has_next_junction = i + 1 < n;

        if dur <= short_clip_max || (!has_prev_junction && !has_next_junction) {
            raw_slices.push(BridgeSlice {
                file_path: seg.file_path.clone(),
                source_start: seg.source_start,
                source_end: seg.source_end,
                tl_start: tl_cursor,
                tl_end: tl_cursor + dur,
                has_audio: seg.has_audio,
                in_bridge: true,
                bridge_group: 0,
            });
            tl_cursor += dur;
            continue;
        }

        let head_bridge = if has_prev_junction { bridge_half.min(dur) } else { 0.0 };
        let tail_bridge = if has_next_junction { bridge_half.min(dur) } else { 0.0 };

        // If head + tail bridge windows cover (or nearly cover) this clip, bridge the entire clip
        if head_bridge + tail_bridge >= dur - 10.0 {
            raw_slices.push(BridgeSlice {
                file_path: seg.file_path.clone(),
                source_start: seg.source_start,
                source_end: seg.source_end,
                tl_start: tl_cursor,
                tl_end: tl_cursor + dur,
                has_audio: seg.has_audio,
                in_bridge: true,
                bridge_group: 0,
            });
            tl_cursor += dur;
            continue;
        }

        let mut local_off = 0.0_f64;
        if head_bridge > 0.05 {
            raw_slices.push(BridgeSlice {
                file_path: seg.file_path.clone(),
                source_start: seg.source_start,
                source_end: seg.source_start + head_bridge,
                tl_start: tl_cursor,
                tl_end: tl_cursor + head_bridge,
                has_audio: seg.has_audio,
                in_bridge: true,
                bridge_group: 0,
            });
            local_off = head_bridge;
        }

        let mid_end = dur - tail_bridge;
        if mid_end > local_off + 0.05 {
            raw_slices.push(BridgeSlice {
                file_path: seg.file_path.clone(),
                source_start: seg.source_start + local_off,
                source_end: seg.source_start + mid_end,
                tl_start: tl_cursor + local_off,
                tl_end: tl_cursor + mid_end,
                has_audio: seg.has_audio,
                in_bridge: false,
                bridge_group: 0,
            });
            local_off = mid_end;
        }

        if tail_bridge > 0.05 && dur > local_off + 0.05 {
            raw_slices.push(BridgeSlice {
                file_path: seg.file_path.clone(),
                source_start: seg.source_start + local_off,
                source_end: seg.source_end,
                tl_start: tl_cursor + local_off,
                tl_end: tl_cursor + dur,
                has_audio: seg.has_audio,
                in_bridge: true,
                bridge_group: 0,
            });
        }
        tl_cursor += dur;
    }

    // Assign contiguous `in_bridge == true` runs the same `bridge_group` ID
    let mut next_group = 1usize;
    let mut in_run = false;
    for sl in &mut raw_slices {
        if sl.in_bridge {
            if !in_run {
                in_run = true;
            }
            sl.bridge_group = next_group;
        } else if in_run {
            in_run = false;
            next_group += 1;
        }
    }

    raw_slices
}

fn merge_proxy_segments(segments: &[ProxyTimelineSegment]) -> Vec<ProxyTimelineSegment> {
    let mut merged: Vec<ProxyTimelineSegment> = Vec::new();
    for seg in segments {
        if seg.file_path.is_empty() || seg.source_end <= seg.source_start + 0.02 {
            continue;
        }
        if let Some(last) = merged.last_mut() {
            if last.file_path == seg.file_path
                && (seg.source_start - last.source_end).abs() < 0.05
            {
                last.source_end = last.source_end.max(seg.source_end);
                continue;
            }
        }
        merged.push(seg.clone());
    }
    merged
}

fn get_proxy_cache_dir() -> Result<PathBuf, String> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME").map_err(|_| "无法读取 HOME 目录".to_string())?;
        Ok(PathBuf::from(home)
            .join("Library")
            .join("Caches")
            .join("com.hdrcut.app")
            .join("preview_proxy"))
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var("LOCALAPPDATA")
            .or_else(|_| std::env::var("TEMP"))
            .unwrap_or_else(|_| ".".into());
        Ok(PathBuf::from(base).join("HDRCut").join("preview_proxy"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Ok(std::env::temp_dir().join("hdrcut_preview_proxy"))
    }
}

fn compute_clip_cache_key(file_path: &str, pw: usize, ph: usize) -> String {
    let meta = std::fs::metadata(file_path).ok();
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut h = DefaultHasher::new();
    "v1".hash(&mut h);
    file_path.hash(&mut h);
    size.hash(&mut h);
    mtime.hash(&mut h);
    pw.hash(&mut h);
    ph.hash(&mut h);
    format!("{:016x}", h.finish())
}

fn compute_slice_cache_key(file_path: &str, start: f64, end: f64, pw: usize, ph: usize) -> String {
    let clip_k = compute_clip_cache_key(file_path, pw, ph);
    let mut h = DefaultHasher::new();
    clip_k.hash(&mut h);
    ((start * 100.0).round() as i64).hash(&mut h);
    ((end * 100.0).round() as i64).hash(&mut h);
    format!("{:016x}", h.finish())
}

fn hash_strings(items: &[String]) -> String {
    let mut h = DefaultHasher::new();
    for s in items {
        s.hash(&mut h);
    }
    format!("{:016x}", h.finish())
}

fn is_valid_cached_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.len() > 2048)
        .unwrap_or(false)
}

fn escape_ffconcat_path(path: &str) -> String {
    path.replace('\'', "'\\''")
}

fn prune_proxy_cache(cache_dir: &Path, max_bytes: u64) -> Result<(), String> {
    let Ok(rd) = std::fs::read_dir(cache_dir) else {
        return Ok(());
    };
    let mut entries: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total: u64 = 0;
    for entry in rd.flatten() {
        let p = entry.path();
        if let Ok(m) = entry.metadata() {
            if m.is_file() {
                let sz = m.len();
                total = total.saturating_add(sz);
                let ts = m.modified().unwrap_or(UNIX_EPOCH);
                entries.push((p, sz, ts));
            }
        }
    }
    if total <= max_bytes {
        return Ok(());
    }
    // Delete oldest files first until below 80% of cap
    entries.sort_by_key(|(_, _, ts)| *ts);
    let target = (max_bytes as f64 * 0.8) as u64;
    for (p, sz, _) in entries {
        if total <= target {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(sz);
        }
    }
    Ok(())
}

fn kill_pid(pid: u32) {
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status();
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_letterbox_mapping_landscape_and_portrait() {
        // 4K 16:9 inside 1280x720 -> full frame, zero padding
        let (px, py, iw, ih) = compute_letterbox_mapping(3840, 2160, 1280, 720);
        assert!(px.abs() < 1e-4 && py.abs() < 1e-4);
        assert!((iw - 1.0).abs() < 1e-4 && (ih - 1.0).abs() < 1e-4);

        // Portrait 9:16 (1080x1920) inside 1280x720 -> full height, pillarboxed symmetrically
        let (px2, py2, iw2, ih2) = compute_letterbox_mapping(1080, 1920, 1280, 720);
        assert!(py2.abs() < 1e-4);
        assert!((ih2 - 1.0).abs() < 1e-4);
        let expected_iw = (1080.0 / 1920.0) / (1280.0 / 720.0);
        assert!((iw2 - expected_iw).abs() < 1e-4);
        assert!((px2 - (1.0 - expected_iw) * 0.5).abs() < 1e-4);
    }

    #[test]
    fn test_plan_splice_bridge_zones_long_movie_plus_short_clip() {
        let segs = vec![
            ProxyTimelineSegment {
                file_path: "/tmp/movie4k.mkv".into(),
                source_start: 0.0,
                source_end: 1610.0,
                source_duration: 1610.0,
                has_audio: true,
            },
            ProxyTimelineSegment {
                file_path: "/tmp/phone_vertical.mp4".into(),
                source_start: 0.0,
                source_end: 31.0,
                source_duration: 31.0,
                has_audio: true,
            },
        ];

        let slices = plan_splice_bridge_zones(&segs, 25.0, 90.0);
        assert_eq!(slices.len(), 3);

        // Slice 0: [0..1585s] untouched raw passthrough
        assert!(!slices[0].in_bridge);
        assert!((slices[0].source_start - 0.0).abs() < 1e-6);
        assert!((slices[0].source_end - 1585.0).abs() < 1e-6);

        // Slice 1 + Slice 2: [1585..1610s] + [0..31s] merged into the SAME continuous bridge_group!
        assert!(slices[1].in_bridge && slices[2].in_bridge);
        assert_eq!(slices[1].bridge_group, slices[2].bridge_group);
        assert!((slices[1].tl_start - 1585.0).abs() < 1e-6);
        assert!((slices[2].tl_end - 1641.0).abs() < 1e-6);
    }
}
