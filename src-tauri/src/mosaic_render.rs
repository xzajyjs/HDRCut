use parking_lot::Mutex;
use rayon::prelude::*;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::exporter::{
    build_vt_vui_metadata_bsf, meta_is_10bit, resolve_hw_smart_encoder, resolve_smart_encoder,
    ExportProgressEvent, ExportRequest, ExportVideoClip, SmartCutVideoMeta,
};
use crate::mosaic::{sample_mask_bilinear, MosaicTrack, NormalizedBox};

/// Real-time progress emitter passed into mosaic encoding loops so the UI
/// never appears stuck at 0% during long frame-by-frame hardware/software encoding.
pub struct MosaicProgressReporter {
    pub app: AppHandle,
    pub output_path: String,
    pub expected_duration: f64,
    pub pct_base: f64,
    pub pct_span: f64,
    pub message: String,
    pub started: Instant,
}

impl MosaicProgressReporter {
    fn emit(&self, frac: f64, processed_sec: f64, clip_elapsed_sec: f64, out_path: &Path) {
        let clamped_frac = frac.clamp(0.0, 1.0);
        let pct = (self.pct_base + clamped_frac * self.pct_span).clamp(0.0, 99.0);
        let speed_x = if clip_elapsed_sec > 0.15 && processed_sec > 0.05 {
            processed_sec / clip_elapsed_sec
        } else {
            0.0
        };
        let speed = if speed_x > 0.01 {
            format!("{speed_x:.2}x")
        } else {
            "编码中...".to_string()
        };
        let eta_sec = if clamped_frac > 0.02 && clip_elapsed_sec > 0.25 {
            Some(((1.0 - clamped_frac) / clamped_frac * clip_elapsed_sec).max(0.0))
        } else {
            None
        };
        let written_bytes = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
        let _ = self.app.emit(
            "export-progress",
            ExportProgressEvent {
                status: "running".into(),
                percent: pct,
                out_time_sec: processed_sec,
                expected_duration_sec: self.expected_duration,
                speed,
                written_bytes,
                message: self.message.clone(),
                output_path: self.output_path.clone(),
                eta_sec,
                write_bytes_per_sec: None,
                elapsed_sec: Some(self.started.elapsed().as_secs_f64()),
            },
        );
    }
}

fn spawn_stderr_collector(stderr: Option<tokio::process::ChildStderr>) -> tokio::task::JoinHandle<String> {
    tokio::spawn(async move {
        let mut lines = Vec::new();
        if let Some(err) = stderr {
            let mut reader = BufReader::new(err).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if lines.len() < 80 {
                    lines.push(line);
                }
            }
        }
        lines.join("\n")
    })
}

fn has_track_active_at(tracks: &[MosaicTrack], source_time: f64) -> bool {
    tracks.iter().any(|t| {
        t.enabled
            && !t.keyframes.is_empty()
            && source_time >= t.start_time - 0.05
            && source_time <= t.end_time + 0.05
    })
}

/// Smoothstep interpolation `3t^2 - 2t^3` on `[0, 1]`.
#[inline]
fn smoothstep(t: f32) -> f32 {
    let c = t.clamp(0.0, 1.0);
    c * c * (3.0 - 2.0 * c)
}

/// Compute soft mask alpha `[0.0..1.0]` for a pixel `(px, py)` inside box `[x1..x2, y1..y2]`,
/// supporting `rect`, `ellipse`, AND SAM 2.1 pixel-accurate `contour` silhouette masks.
#[inline]
#[allow(clippy::too_many_arguments)]
fn shape_alpha(
    px: f32,
    py: f32,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    is_ellipse: bool,
    feather_frac: f32,
    contour_mask: Option<&(usize, usize, Vec<u8>)>,
) -> f32 {
    let rw = (x2 - x1).max(1.0);
    let rh = (y2 - y1).max(1.0);
    if let Some((mw, mh, mask_px)) = contour_mask {
        if px < x1 || px >= x2 || py < y1 || py >= y2 {
            return 0.0;
        }
        let u = ((px - x1) / rw).clamp(0.0, 1.0);
        let v = ((py - y1) / rh).clamp(0.0, 1.0);
        let mut m = sample_mask_bilinear(mask_px, *mw, *mh, u, v);
        if feather_frac > 0.05 {
            let d = feather_frac * 0.045;
            let s = m * 2.0
                + sample_mask_bilinear(mask_px, *mw, *mh, (u - d).clamp(0.0, 1.0), v)
                + sample_mask_bilinear(mask_px, *mw, *mh, (u + d).clamp(0.0, 1.0), v)
                + sample_mask_bilinear(mask_px, *mw, *mh, u, (v - d).clamp(0.0, 1.0))
                + sample_mask_bilinear(mask_px, *mw, *mh, u, (v + d).clamp(0.0, 1.0));
            m = s / 6.0;
        }
        let edge = (0.08 + feather_frac * 0.42).clamp(0.06, 0.49);
        let lo = 0.5 - edge;
        let hi = 0.5 + edge;
        return smoothstep((m - lo) / (hi - lo).max(1e-4));
    }
    if is_ellipse {
        let cx = (x1 + x2) * 0.5;
        let cy = (y1 + y2) * 0.5;
        let dx = (px - cx) / (rw * 0.5);
        let dy = (py - cy) / (rh * 0.5);
        let dist = (dx * dx + dy * dy).sqrt();
        if dist >= 1.0 {
            return 0.0;
        }
        if feather_frac <= 0.001 {
            return 1.0;
        }
        let inner = (1.0 - feather_frac).clamp(0.0, 0.99);
        if dist <= inner {
            1.0
        } else {
            1.0 - smoothstep((dist - inner) / (1.0 - inner).max(1e-4))
        }
    } else {
        if px < x1 || px >= x2 || py < y1 || py >= y2 {
            return 0.0;
        }
        if feather_frac <= 0.001 {
            return 1.0;
        }
        let fpx = (rw.min(rh) * 0.35 * feather_frac).max(1.0);
        let d_edge = (px - x1)
            .min(x2 - 1.0 - px)
            .min(py - y1)
            .min(y2 - 1.0 - py);
        if d_edge >= fpx {
            1.0
        } else {
            smoothstep(d_edge / fpx)
        }
    }
}

/// Convert RGB (0..255) to limited-range YUV (BT.709 for SDR, BT.2020 for HDR) scaled to `max_scale`
/// (`1.0` for 8-bit, `4.0` for 10-bit).
fn rgb_to_limited_yuv(r: u8, g: u8, b: u8, is_bt2020: bool, is_10bit: bool) -> (f32, f32, f32) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;

    let (kr, kb) = if is_bt2020 {
        (0.2627_f32, 0.0593_f32)
    } else {
        (0.2126_f32, 0.0722_f32)
    };
    let kg = 1.0 - kr - kb;

    let y = kr * rf + kg * gf + kb * bf;
    let cb = 0.5 * (bf - y) / (1.0 - kb);
    let cr = 0.5 * (rf - y) / (1.0 - kr);

    if is_10bit {
        (
            (64.0 + y * 876.0).clamp(64.0, 940.0),
            (512.0 + cb * 896.0).clamp(64.0, 960.0),
            (512.0 + cr * 896.0).clamp(64.0, 960.0),
        )
    } else {
        (
            (16.0 + y * 219.0).clamp(16.0, 235.0),
            (128.0 + cb * 224.0).clamp(16.0, 240.0),
            (128.0 + cr * 224.0).clamp(16.0, 240.0),
        )
    }
}

/// Separable O(1)-per-pixel 3-pass box blur (= accurate Gaussian blur) on an f32 ROI buffer `(rw x rh)`.
fn separable_gaussian_blur_f32(buf: &mut [f32], rw: usize, rh: usize, radius: usize) {
    if rw < 2 || rh < 2 || radius == 0 {
        return;
    }
    let r = radius.min(rw.max(rh));
    let mut tmp = vec![0.0_f32; rw * rh];

    for _pass in 0..3 {
        // Horizontal pass
        let r_h = r.min(rw - 1);
        let denom_h = (2 * r_h + 1) as f32;
        tmp.par_chunks_mut(rw).enumerate().for_each(|(y, dst_row)| {
            let src_row = &buf[y * rw..(y + 1) * rw];
            let mut acc = src_row[0] * (r_h as f32 + 1.0);
            for dx in 1..=r_h {
                acc += src_row[dx.min(rw - 1)];
            }
            dst_row[0] = acc / denom_h;
            for x in 1..rw {
                let add_idx = (x + r_h).min(rw - 1);
                let sub_idx = x.saturating_sub(r_h + 1);
                acc += src_row[add_idx] - src_row[sub_idx];
                dst_row[x] = acc / denom_h;
            }
        });

        // Vertical pass
        let r_v = r.min(rh - 1);
        let denom_v = (2 * r_v + 1) as f32;
        for x in 0..rw {
            let mut acc = tmp[x] * (r_v as f32 + 1.0);
            for dy in 1..=r_v {
                acc += tmp[dy.min(rh - 1) * rw + x];
            }
            buf[x] = acc / denom_v;
            for y in 1..rh {
                let add_y = (y + r_v).min(rh - 1);
                let sub_y = y.saturating_sub(r_v + 1);
                acc += tmp[add_y * rw + x] - tmp[sub_y * rw + x];
                buf[y * rw + x] = acc / denom_v;
            }
        }
    }
}

/// Apply one mosaic effect to a single 2D plane (either 8-bit `u8` or 10-bit `u16` via closures).
#[allow(clippy::too_many_arguments)]
fn apply_plane_effect<T, FGet, FSet>(
    plane: &mut [T],
    pw: usize,
    ph: usize,
    box_norm: NormalizedBox,
    style: &str,
    is_ellipse: bool,
    contour_mask: Option<&(usize, usize, Vec<u8>)>,
    block_size: usize,
    blur_radius: usize,
    feather_frac: f32,
    solid_val: f32,
    get_f32: FGet,
    set_f32: FSet,
) where
    T: Copy,
    FGet: Fn(T) -> f32,
    FSet: Fn(f32) -> T,
{
    let x1_f = (box_norm.x * pw as f64) as f32;
    let y1_f = (box_norm.y * ph as f64) as f32;
    let x2_f = ((box_norm.x + box_norm.w) * pw as f64) as f32;
    let y2_f = ((box_norm.y + box_norm.h) * ph as f64) as f32;

    let rx1 = (x1_f.floor().max(0.0) as usize).min(pw);
    let ry1 = (y1_f.floor().max(0.0) as usize).min(ph);
    let rx2 = (x2_f.ceil().min(pw as f32).max(0.0) as usize).min(pw);
    let ry2 = (y2_f.ceil().min(ph as f32).max(0.0) as usize).min(ph);
    if rx2 <= rx1 || ry2 <= ry1 {
        return;
    }

    match style {
        "solid" => {
            for y in ry1..ry2 {
                let row_off = y * pw;
                for x in rx1..rx2 {
                    let a = shape_alpha(
                        x as f32 + 0.5,
                        y as f32 + 0.5,
                        x1_f,
                        y1_f,
                        x2_f,
                        y2_f,
                        is_ellipse,
                        feather_frac,
                        contour_mask,
                    );
                    if a > 0.001 {
                        let orig = get_f32(plane[row_off + x]);
                        plane[row_off + x] = set_f32(orig * (1.0 - a) + solid_val * a);
                    }
                }
            }
        }
        "blur" => {
            let margin = blur_radius.min(48);
            let ex1 = rx1.saturating_sub(margin);
            let ey1 = ry1.saturating_sub(margin);
            let ex2 = (rx2 + margin).min(pw);
            let ey2 = (ry2 + margin).min(ph);
            let ew = ex2 - ex1;
            let eh = ey2 - ey1;

            let mut roi = vec![0.0_f32; ew * eh];
            for y in ey1..ey2 {
                let src_off = y * pw + ex1;
                let dst_off = (y - ey1) * ew;
                for x in 0..ew {
                    roi[dst_off + x] = get_f32(plane[src_off + x]);
                }
            }

            separable_gaussian_blur_f32(&mut roi, ew, eh, blur_radius.max(1));

            for y in ry1..ry2 {
                let dst_row = y * pw;
                let roi_row = (y - ey1) * ew;
                for x in rx1..rx2 {
                    let a = shape_alpha(
                        x as f32 + 0.5,
                        y as f32 + 0.5,
                        x1_f,
                        y1_f,
                        x2_f,
                        y2_f,
                        is_ellipse,
                        feather_frac,
                        contour_mask,
                    );
                    if a > 0.001 {
                        let orig = get_f32(plane[dst_row + x]);
                        let blurred = roi[roi_row + (x - ex1)];
                        plane[dst_row + x] = set_f32(orig * (1.0 - a) + blurred * a);
                    }
                }
            }
        }
        _ => {
            // "pixelate"
            let bs = block_size.max(2);
            let mut by = ry1;
            while by < ry2 {
                let by_end = (by + bs).min(ry2);
                let mut bx = rx1;
                while bx < rx2 {
                    let bx_end = (bx + bs).min(rx2);
                    let mut sum = 0.0_f32;
                    let mut cnt = 0.0_f32;
                    for y in by..by_end {
                        let row = y * pw;
                        for x in bx..bx_end {
                            sum += get_f32(plane[row + x]);
                            cnt += 1.0;
                        }
                    }
                    let avg = if cnt > 0.0 { sum / cnt } else { 0.0 };
                    for y in by..by_end {
                        let row = y * pw;
                        for x in bx..bx_end {
                            let a = shape_alpha(
                                x as f32 + 0.5,
                                y as f32 + 0.5,
                                x1_f,
                                y1_f,
                                x2_f,
                                y2_f,
                                is_ellipse,
                                feather_frac,
                                contour_mask,
                            );
                            if a > 0.001 {
                                let orig = get_f32(plane[row + x]);
                                plane[row + x] = set_f32(orig * (1.0 - a) + avg * a);
                            }
                        }
                    }
                    bx += bs;
                }
                by += bs;
            }
        }
    }
}

/// Apply all enabled dynamic mosaic tracks active at `source_time` to an 8-bit `yuv420p` frame buffer.
pub fn apply_mosaics_yuv420p8(
    frame: &mut [u8],
    w: usize,
    h: usize,
    tracks: &[MosaicTrack],
    source_time: f64,
    is_bt2020: bool,
) {
    if !has_track_active_at(tracks, source_time) {
        return;
    }
    let y_len = w * h;
    let cw = w / 2;
    let ch = h / 2;
    let c_len = cw * ch;
    if frame.len() < y_len + 2 * c_len {
        return;
    }

    let (y_plane, uv) = frame.split_at_mut(y_len);
    let (u_plane, v_plane) = uv.split_at_mut(c_len);
    let min_dim = w.min(h) as f64;

    for track in tracks {
        let Some((b, contour_mask)) = track.sample_box_and_mask(source_time) else {
            continue;
        };
        let is_ellipse = track.shape == "ellipse";
        let feather_frac = (track.feather / 100.0).clamp(0.0, 1.0) as f32;
        let intensity = track.intensity.clamp(1.0, 100.0) / 100.0;
        let block_y = ((min_dim * (0.008 + intensity * 0.044)).round() as usize)
            .clamp(4, 160)
            & !1;
        let block_c = (block_y / 2).max(2);
        let blur_y = ((min_dim * (0.012 + intensity * 0.048)).round() as usize).clamp(6, 110);
        let blur_c = (blur_y / 2).max(1);
        let (sr, sg, sb) = track.parse_solid_rgb();
        let (sy, su, sv) = rgb_to_limited_yuv(sr, sg, sb, is_bt2020, false);

        apply_plane_effect(
            y_plane,
            w,
            h,
            b,
            &track.style,
            is_ellipse,
            contour_mask.as_ref(),
            block_y,
            blur_y,
            feather_frac,
            sy,
            |v| v as f32,
            |v| v.round().clamp(0.0, 255.0) as u8,
        );
        apply_plane_effect(
            u_plane,
            cw,
            ch,
            b,
            &track.style,
            is_ellipse,
            contour_mask.as_ref(),
            block_c,
            blur_c,
            feather_frac,
            su,
            |v| v as f32,
            |v| v.round().clamp(0.0, 255.0) as u8,
        );
        apply_plane_effect(
            v_plane,
            cw,
            ch,
            b,
            &track.style,
            is_ellipse,
            contour_mask.as_ref(),
            block_c,
            blur_c,
            feather_frac,
            sv,
            |v| v as f32,
            |v| v.round().clamp(0.0, 255.0) as u8,
        );
    }
}

fn apply_mosaics_yuv420p10_slice(
    samples: &mut [u16],
    w: usize,
    h: usize,
    tracks: &[MosaicTrack],
    source_time: f64,
    is_bt2020: bool,
) {
    let y_samples = w * h;
    let cw = w / 2;
    let ch = h / 2;
    let c_samples = cw * ch;
    let (y_plane, uv) = samples.split_at_mut(y_samples);
    let (u_plane, v_plane) = uv.split_at_mut(c_samples);
    let min_dim = w.min(h) as f64;

    for track in tracks {
        let Some((b, contour_mask)) = track.sample_box_and_mask(source_time) else {
            continue;
        };
        let is_ellipse = track.shape == "ellipse";
        let feather_frac = (track.feather / 100.0).clamp(0.0, 1.0) as f32;
        let intensity = track.intensity.clamp(1.0, 100.0) / 100.0;
        let block_y = ((min_dim * (0.008 + intensity * 0.044)).round() as usize)
            .clamp(4, 160)
            & !1;
        let block_c = (block_y / 2).max(2);
        let blur_y = ((min_dim * (0.012 + intensity * 0.048)).round() as usize).clamp(6, 110);
        let blur_c = (blur_y / 2).max(1);
        let (sr, sg, sb) = track.parse_solid_rgb();
        let (sy, su, sv) = rgb_to_limited_yuv(sr, sg, sb, is_bt2020, true);

        apply_plane_effect(
            y_plane,
            w,
            h,
            b,
            &track.style,
            is_ellipse,
            contour_mask.as_ref(),
            block_y,
            blur_y,
            feather_frac,
            sy,
            |v| v as f32,
            |v| v.round().clamp(0.0, 1023.0) as u16,
        );
        apply_plane_effect(
            u_plane,
            cw,
            ch,
            b,
            &track.style,
            is_ellipse,
            contour_mask.as_ref(),
            block_c,
            blur_c,
            feather_frac,
            su,
            |v| v as f32,
            |v| v.round().clamp(0.0, 1023.0) as u16,
        );
        apply_plane_effect(
            v_plane,
            cw,
            ch,
            b,
            &track.style,
            is_ellipse,
            contour_mask.as_ref(),
            block_c,
            blur_c,
            feather_frac,
            sv,
            |v| v as f32,
            |v| v.round().clamp(0.0, 1023.0) as u16,
        );
    }
}

/// Apply all enabled dynamic mosaic tracks active at `source_time` to a 10-bit HDR `yuv420p10le` frame buffer.
/// On little-endian CPUs (all Apple Silicon & x86_64 Macs/PCs), operates 100% zero-copy in-place on `frame_bytes`
/// without allocating a 25MB scratch `Vec<u16>` per 4K frame!
pub fn apply_mosaics_yuv420p10le(
    frame_bytes: &mut [u8],
    w: usize,
    h: usize,
    tracks: &[MosaicTrack],
    source_time: f64,
    is_bt2020: bool,
) {
    if !has_track_active_at(tracks, source_time) {
        return;
    }
    let y_samples = w * h;
    let cw = w / 2;
    let ch = h / 2;
    let c_samples = cw * ch;
    let total_bytes = (y_samples + 2 * c_samples) * 2;
    if frame_bytes.len() < total_bytes {
        return;
    }

    #[cfg(target_endian = "little")]
    {
        let (head, mid, tail) = unsafe { frame_bytes[..total_bytes].align_to_mut::<u16>() };
        if head.is_empty() && tail.is_empty() && mid.len() == y_samples + 2 * c_samples {
            apply_mosaics_yuv420p10_slice(mid, w, h, tracks, source_time, is_bt2020);
            return;
        }
    }

    let mut samples: Vec<u16> = frame_bytes[..total_bytes]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    apply_mosaics_yuv420p10_slice(&mut samples, w, h, tracks, source_time, is_bt2020);
    for (dst, &val) in frame_bytes[..total_bytes]
        .chunks_exact_mut(2)
        .zip(samples.iter())
    {
        let le = val.to_le_bytes();
        dst[0] = le[0];
        dst[1] = le[1];
    }
}

/// Probe upright display `(width, height)` via `ffprobe` accounting for rotation / displaymatrix
/// (so 90°/270° rotated phone videos match FFmpeg's auto-rotated decoded frames & SAM 2.1 coordinates!).
pub async fn probe_display_video_dims(
    input_path: &str,
    fallback_w: u32,
    fallback_h: u32,
) -> (usize, usize) {
    let fb_w = ((fallback_w as usize).max(16)) & !1;
    let fb_h = ((fallback_h as usize).max(16)) & !1;
    let Some(ffprobe) = crate::bins::find_binary("ffprobe") else {
        return (fb_w, fb_h);
    };
    let mut cmd = Command::new(ffprobe);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=width,height:stream_tags=rotate:stream_side_data=rotation",
        "-of",
        "json",
        input_path,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let Ok(out) = cmd.output().await else {
        return (fb_w, fb_h);
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return (fb_w, fb_h);
    };
    let Some(stream) = val
        .get("streams")
        .and_then(|s| s.as_array())
        .and_then(|a| a.first())
    else {
        return (fb_w, fb_h);
    };
    let mut w = stream
        .get("width")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(fb_w);
    let mut h = stream
        .get("height")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(fb_h);

    let mut rot_deg: i64 = stream
        .get("tags")
        .and_then(|t| t.get("rotate"))
        .and_then(|r| {
            r.as_i64()
                .or_else(|| r.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
        .unwrap_or(0);
    if rot_deg == 0 {
        if let Some(sd_arr) = stream.get("side_data_list").and_then(|v| v.as_array()) {
            for sd in sd_arr {
                if let Some(r) = sd.get("rotation").and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_f64().map(|f| f.round() as i64))
                        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                }) {
                    if r != 0 {
                        rot_deg = r;
                        break;
                    }
                }
            }
        }
    }
    if rot_deg.unsigned_abs() % 180 == 90 {
        std::mem::swap(&mut w, &mut h);
    }
    (((w.max(16)) & !1).max(16), ((h.max(16)) & !1).max(16))
}

/// Probe `(width, height)` via `ffprobe` if `SmartCutVideoMeta` didn't provide them.
async fn ensure_video_dims(input_path: &str, meta: &SmartCutVideoMeta) -> Result<(usize, usize), String> {
    let (w, h) = probe_display_video_dims(input_path, meta.width, meta.height).await;
    Ok((w, h))
}

/// Stream-decode a GOP clip `[start, start + duration]` into raw planar YUV (`yuv420p` or 10-bit HDR
/// `yuv420p10le`), render all dynamic mosaics in Rust, and stream-encode into a stream-compatible
/// temporary clip matching source codec, pixel format, HDR color metadata, timescale, audio & subtitles!
#[allow(clippy::too_many_arguments)]
pub async fn encode_mosaic_clip(
    ffmpeg: &Path,
    req: &ExportRequest,
    meta: &SmartCutVideoMeta,
    seek_base: f64,
    start: f64,
    duration: f64,
    temp_fmt: &str,
    out_path: &Path,
    active_pid: &Arc<Mutex<Option<u32>>>,
    cancelled: &Arc<Mutex<bool>>,
    progress: Option<&MosaicProgressReporter>,
) -> Result<(), String> {
    let sw_encoder = resolve_smart_encoder(&meta.codec_name).unwrap_or("libx265");
    let is_10bit = meta_is_10bit(meta);

    // Prefer Apple Silicon VideoToolbox hardware acceleration on macOS with automatic software fallback
    if let Some(hw_encoder) = resolve_hw_smart_encoder(&meta.codec_name, is_10bit) {
        match encode_mosaic_clip_with_encoder(
            ffmpeg,
            req,
            meta,
            seek_base,
            start,
            duration,
            temp_fmt,
            out_path,
            active_pid,
            cancelled,
            progress,
            hw_encoder,
            is_10bit,
            true,
        )
        .await
        {
            Ok(()) => return Ok(()),
            Err(_) if *cancelled.lock() => return Err("导出已取消".to_string()),
            Err(hw_err) => {
                eprintln!(
                    "[HDRCut Mosaic Export] VideoToolbox ({hw_encoder}) fallback to {sw_encoder}: {hw_err}"
                );
            }
        }
    }

    encode_mosaic_clip_with_encoder(
        ffmpeg,
        req,
        meta,
        seek_base,
        start,
        duration,
        temp_fmt,
        out_path,
        active_pid,
        cancelled,
        progress,
        sw_encoder,
        is_10bit,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn encode_mosaic_clip_with_encoder(
    ffmpeg: &Path,
    req: &ExportRequest,
    meta: &SmartCutVideoMeta,
    seek_base: f64,
    start: f64,
    duration: f64,
    temp_fmt: &str,
    out_path: &Path,
    active_pid: &Arc<Mutex<Option<u32>>>,
    cancelled: &Arc<Mutex<bool>>,
    progress: Option<&MosaicProgressReporter>,
    encoder: &str,
    is_10bit: bool,
    use_hw_decode: bool,
) -> Result<(), String> {
    let (w, h) = ensure_video_dims(&req.input_path, meta).await?;
    let fps = if meta.fps > 1.0 && meta.fps < 241.0 {
        meta.fps
    } else {
        30.0
    };

    let is_bt2020 = meta
        .color_primaries
        .as_deref()
        .map(|p| p.contains("2020"))
        .unwrap_or(false)
        || meta
            .color_space
            .as_deref()
            .map(|s| s.contains("2020"))
            .unwrap_or(false);

    let pipe_pix_fmt = if is_10bit { "yuv420p10le" } else { "yuv420p" };
    let bytes_per_sample = if is_10bit { 2usize } else { 1usize };
    let frame_bytes = (w * h + 2 * (w / 2) * (h / 2)) * bytes_per_sample;

    let fast_seek = (seek_base - 0.5).max(0.0);
    let fine_seek = (start - fast_seek).max(0.0);
    let clip_dur = duration.max(0.04);

    // 1) Decoder process: extracts exact frames [start, start+clip_dur] in raw planar YUV
    let mut dec_args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
    ];
    if use_hw_decode {
        crate::ai_tracker::push_hwaccel_decode_args(&mut dec_args);
    }
    if fast_seek > 0.01 {
        dec_args.extend(["-ss".into(), format!("{fast_seek:.6}")]);
    }
    dec_args.extend(["-i".into(), req.input_path.clone()]);
    if fine_seek > 0.001 {
        dec_args.extend(["-ss".into(), format!("{fine_seek:.6}")]);
    }
    dec_args.extend([
        "-t".into(),
        format!("{clip_dur:.6}"),
        "-an".into(),
        "-sn".into(),
        "-dn".into(),
        "-fps_mode".into(),
        "cfr".into(),
        "-r".into(),
        format!("{fps:.6}"),
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        pipe_pix_fmt.into(),
        "pipe:1".into(),
    ]);

    let mut dec_cmd = Command::new(ffmpeg);
    dec_cmd
        .args(&dec_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        dec_cmd.creation_flags(0x08000000);
    }

    // 2) Encoder process: input 0 = mosaicked rawvideo from pipe:0; input 1 = source clip audio & subtitles (copy)
    let mut enc_args: Vec<String> = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        pipe_pix_fmt.into(),
        "-s:v".into(),
        format!("{w}x{h}"),
        "-r".into(),
        format!("{fps:.6}"),
        "-i".into(),
        "pipe:0".into(),
    ];

    let is_video_only_ts = temp_fmt == "mpegts";
    if is_video_only_ts {
        enc_args.extend(["-map".into(), "0:v:0".into(), "-an".into(), "-sn".into(), "-dn".into()]);
    } else {
        // Seek Input 1 directly before -i with -seek2any 1 so audio/subtitles align cleanly without keyframe snapback.
        enc_args.extend(["-seek2any".into(), "1".into()]);
        if start > 0.001 {
            enc_args.extend(["-ss".into(), format!("{start:.6}")]);
        }
        enc_args.extend([
            "-t".into(),
            format!("{clip_dur:.6}"),
            "-i".into(),
            req.input_path.clone(),
        ]);

        enc_args.extend(["-map".into(), "0:v:0".into(), "-map".into(), "1:a?".into()]);
        if req.keep_subtitles && !req.subtitle_codecs.is_empty() {
            enc_args.extend(["-map".into(), "1:s?".into()]);
        }
    }

    enc_args.extend(["-c:v".into(), encoder.into()]);
    let out_pix_fmt: &str = match encoder {
        "hevc_videotoolbox" => {
            if is_10bit {
                "p010le"
            } else {
                "yuv420p"
            }
        }
        "h264_videotoolbox" => "yuv420p",
        "prores_videotoolbox" => "yuv422p10le",
        _ => meta
            .pix_fmt
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(pipe_pix_fmt),
    };
    enc_args.extend(["-pix_fmt".into(), out_pix_fmt.into()]);

    if let Some(ref cp) = meta.color_primaries {
        if !cp.is_empty() && cp != "unknown" {
            enc_args.extend(["-color_primaries".into(), cp.clone()]);
        }
    }
    if let Some(ref ct) = meta.color_transfer {
        if !ct.is_empty() && ct != "unknown" {
            enc_args.extend(["-color_trc".into(), ct.clone()]);
        }
    }
    if let Some(ref cs) = meta.color_space {
        if !cs.is_empty() && cs != "unknown" {
            enc_args.extend(["-colorspace".into(), cs.clone()]);
        }
    }
    if let Some(ref cr) = meta.color_range {
        if !cr.is_empty() && cr != "unknown" {
            enc_args.extend(["-color_range".into(), cr.clone()]);
        }
    }

    match encoder {
        "libx265" => {
            enc_args.extend(["-crf".into(), "15".into(), "-preset".into(), "fast".into()]);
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
            enc_args.extend(["-x265-params".into(), x265_opts.join(":")]);
        }
        "libx264" => {
            enc_args.extend([
                "-crf".into(),
                "15".into(),
                "-preset".into(),
                "fast".into(),
                "-x264-params".into(),
                "repeat-headers=1:open-gop=0".into(),
            ]);
        }
        "libvpx-vp9" => {
            enc_args.extend([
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
            enc_args.extend(["-crf".into(), "18".into(), "-preset".into(), "8".into()]);
        }
        "prores_ks" => {
            enc_args.extend(["-profile:v".into(), "3".into()]);
        }
        "hevc_videotoolbox" => {
            enc_args.extend([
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
            if temp_fmt != "matroska" && temp_fmt != "mpegts" {
                enc_args.extend(["-tag:v".into(), "hvc1".into()]);
            }
            if let Some(bsf) = build_vt_vui_metadata_bsf(encoder, meta) {
                enc_args.extend(["-bsf:v".into(), bsf]);
            }
        }
        "h264_videotoolbox" => {
            enc_args.extend([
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
                enc_args.extend(["-bsf:v".into(), bsf]);
            }
        }
        "prores_videotoolbox" => {
            enc_args.extend(["-profile:v".into(), "3".into(), "-allow_sw".into(), "1".into()]);
        }
        _ => {}
    }

    if temp_fmt != "matroska" && temp_fmt != "mpegts" && meta.time_base_den > 0 {
        enc_args.extend([
            "-video_track_timescale".into(),
            meta.time_base_den.to_string(),
        ]);
    }

    if !is_video_only_ts {
        enc_args.extend(["-c:a".into(), "copy".into()]);
        if req.keep_subtitles && !req.subtitle_codecs.is_empty() {
            enc_args.extend(["-c:s".into(), "copy".into()]);
        }
        enc_args.push("-shortest".into());
    }
    enc_args.extend([
        "-avoid_negative_ts".into(),
        "make_zero".into(),
        "-f".into(),
        temp_fmt.into(),
        out_path.to_string_lossy().to_string(),
    ]);

    let mut enc_cmd = Command::new(ffmpeg);
    enc_cmd
        .args(&enc_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        enc_cmd.creation_flags(0x08000000);
    }

    let mut dec_child = dec_cmd
        .spawn()
        .map_err(|e| format!("启动打码解码进程失败: {e}"))?;
    let mut enc_child = enc_cmd
        .spawn()
        .map_err(|e| {
            let _ = dec_child.start_kill();
            format!("启动打码编码进程失败: {e}")
        })?;

    *active_pid.lock() = enc_child.id();

    let mut dec_out = dec_child.stdout.take().unwrap();
    let mut enc_in = enc_child.stdin.take().unwrap();
    // Drain BOTH stderr pipes concurrently so neither ffmpeg process can ever deadlock on a full 64KB OS buffer!
    let dec_stderr_task = spawn_stderr_collector(dec_child.stderr.take());
    let enc_stderr_task = spawn_stderr_collector(enc_child.stderr.take());

    // Filter only enabled mosaic tracks overlapping this clip window
    let clip_tracks: Vec<MosaicTrack> = req
        .mosaic_tracks
        .iter()
        .filter(|t| {
            t.enabled
                && !t.keyframes.is_empty()
                && t.end_time >= start - 0.1
                && t.start_time <= start + clip_dur + 0.1
        })
        .cloned()
        .collect();

    let total_frames = (clip_dur * fps).max(1.0);
    let clip_started = Instant::now();
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    // Concurrent pipelined writer with 3 recycled frame buffers so FFmpeg decode, Rust mosaic,
    // and Apple Silicon VideoToolbox encode run in parallel instead of lockstep!
    let (write_tx, mut write_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(3);
    let (recycle_tx, mut recycle_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(4);
    for _ in 0..4 {
        let _ = recycle_tx.try_send(vec![0u8; frame_bytes]);
    }
    let writer_handle = tokio::spawn(async move {
        let mut err_out: Option<String> = None;
        while let Some(buf) = write_rx.recv().await {
            if let Err(e) = enc_in.write_all(&buf).await {
                err_out = Some(format!("写入打码编码帧失败: {e}"));
                break;
            }
            let _ = recycle_tx.send(buf).await;
        }
        drop(enc_in);
        err_out
    });

    let mut frame_idx = 0usize;
    let mut pipe_err: Option<String> = None;

    loop {
        if *cancelled.lock() {
            let _ = dec_child.kill().await;
            let _ = enc_child.kill().await;
            *active_pid.lock() = None;
            return Err("导出已取消".to_string());
        }

        let mut buf = match recycle_rx.recv().await {
            Some(b) => b,
            None => break,
        };

        let mut read_total = 0usize;
        while read_total < frame_bytes {
            match dec_out.read(&mut buf[read_total..]).await {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(e) => {
                    pipe_err = Some(format!("读取打码视频帧失败: {e}"));
                    break;
                }
            }
        }
        if pipe_err.is_some() || read_total < frame_bytes {
            break;
        }

        let source_time = start + frame_idx as f64 / fps;
        if !clip_tracks.is_empty() && has_track_active_at(&clip_tracks, source_time) {
            if is_10bit {
                apply_mosaics_yuv420p10le(&mut buf, w, h, &clip_tracks, source_time, is_bt2020);
            } else {
                apply_mosaics_yuv420p8(&mut buf, w, h, &clip_tracks, source_time, is_bt2020);
            }
        }

        if write_tx.send(buf).await.is_err() {
            break;
        }
        frame_idx += 1;

        if let Some(rep) = progress {
            if last_emit.elapsed() >= Duration::from_millis(180) {
                let processed_sec = frame_idx as f64 / fps;
                rep.emit(
                    frame_idx as f64 / total_frames,
                    processed_sec,
                    clip_started.elapsed().as_secs_f64(),
                    out_path,
                );
                last_emit = Instant::now();
            }
        }
    }

    drop(write_tx);
    if let Ok(Some(w_err)) = writer_handle.await {
        if pipe_err.is_none() {
            pipe_err = Some(w_err);
        }
    }
    let dec_status = dec_child
        .wait()
        .await
        .map_err(|e| format!("等待打码解码进程失败: {e}"))?;
    let enc_status = enc_child
        .wait()
        .await
        .map_err(|e| format!("等待打码编码进程失败: {e}"))?;
    let dec_stderr = dec_stderr_task.await.unwrap_or_default();
    let enc_stderr = enc_stderr_task.await.unwrap_or_default();
    *active_pid.lock() = None;

    if *cancelled.lock() {
        return Err("导出已取消".to_string());
    }
    if !dec_status.success() {
        return Err(format!("打码片段解码失败: {}", dec_stderr.trim()));
    }
    if let Some(e) = pipe_err {
        return Err(e);
    }
    if frame_idx == 0 {
        return Err(format!(
            "打码片段未解码出任何视频帧 (start={start:.3}s, dur={clip_dur:.3}s): {}",
            dec_stderr.trim()
        ));
    }
    if !enc_status.success() {
        return Err(format!("打码片段编码失败: {}", enc_stderr.trim()));
    }
    if let Some(rep) = progress {
        rep.emit(
            1.0,
            frame_idx as f64 / fps,
            clip_started.elapsed().as_secs_f64(),
            out_path,
        );
    }
    Ok(())
}

/// Multi-clip per-segment mosaic + hardware normalization in ONE single pass:
/// 1) Decodes `clip` at its own upright display resolution (matching SAM 2.1's native coordinates!),
/// 2) Renders only `clip_tracks` (already shifted into clip-local source timestamps) in Rust,
/// 3) Hardware-scales/pads/encodes to match `primary` spec directly into Annex-B MPEG-TS (or MKV)
///    so all unmosaicked sibling clips remain 100% `-c:v copy` zero-reencode!
#[allow(clippy::too_many_arguments)]
pub async fn encode_multiclip_mosaic_segment(
    ffmpeg: &Path,
    primary: &ExportVideoClip,
    primary_meta: Option<&SmartCutVideoMeta>,
    clip: &ExportVideoClip,
    clip_tracks: &[MosaicTrack],
    duration: f64,
    want_audio: bool,
    temp_fmt: &str,
    out_path: &Path,
    active_pid: &Arc<Mutex<Option<u32>>>,
    cancelled: &Arc<Mutex<bool>>,
    progress: Option<&MosaicProgressReporter>,
) -> Result<(), String> {
    let target_codec = primary
        .codec_name
        .as_deref()
        .or_else(|| primary_meta.map(|m| m.codec_name.as_str()))
        .unwrap_or("hevc");
    let target_pix = primary
        .pix_fmt
        .as_deref()
        .or_else(|| primary_meta.and_then(|m| m.pix_fmt.as_deref()))
        .unwrap_or("yuv420p");
    let is_10bit = target_pix.contains("10") || target_pix.contains("p010");
    let sw_encoder = resolve_smart_encoder(target_codec).unwrap_or("libx265");

    if let Some(hw_encoder) = resolve_hw_smart_encoder(target_codec, is_10bit) {
        match encode_multiclip_mosaic_segment_with_encoder(
            ffmpeg,
            primary,
            primary_meta,
            clip,
            clip_tracks,
            duration,
            want_audio,
            temp_fmt,
            out_path,
            active_pid,
            cancelled,
            progress,
            hw_encoder,
            is_10bit,
            true,
        )
        .await
        {
            Ok(()) => return Ok(()),
            Err(_) if *cancelled.lock() => return Err("导出已取消".to_string()),
            Err(hw_err) => {
                eprintln!(
                    "[HDRCut MultiClip Mosaic] VideoToolbox ({hw_encoder}) fallback to {sw_encoder}: {hw_err}"
                );
            }
        }
    }

    encode_multiclip_mosaic_segment_with_encoder(
        ffmpeg,
        primary,
        primary_meta,
        clip,
        clip_tracks,
        duration,
        want_audio,
        temp_fmt,
        out_path,
        active_pid,
        cancelled,
        progress,
        sw_encoder,
        is_10bit,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn encode_multiclip_mosaic_segment_with_encoder(
    ffmpeg: &Path,
    primary: &ExportVideoClip,
    primary_meta: Option<&SmartCutVideoMeta>,
    clip: &ExportVideoClip,
    clip_tracks: &[MosaicTrack],
    duration: f64,
    want_audio: bool,
    temp_fmt: &str,
    out_path: &Path,
    active_pid: &Arc<Mutex<Option<u32>>>,
    cancelled: &Arc<Mutex<bool>>,
    progress: Option<&MosaicProgressReporter>,
    encoder: &str,
    is_10bit: bool,
    use_hw_decode: bool,
) -> Result<(), String> {
    let (dec_w, dec_h) = probe_display_video_dims(
        &clip.file_path,
        clip.width.unwrap_or(1920),
        clip.height.unwrap_or(1080),
    )
    .await;

    let target_w = (primary
        .width
        .or_else(|| primary_meta.map(|m| m.width))
        .filter(|w| *w >= 64)
        .unwrap_or(dec_w as u32) as usize)
        & !1;
    let target_h = (primary
        .height
        .or_else(|| primary_meta.map(|m| m.height))
        .filter(|h| *h >= 64)
        .unwrap_or(dec_h as u32) as usize)
        & !1;
    let target_fps = primary
        .fps
        .or_else(|| primary_meta.map(|m| m.fps))
        .filter(|f| *f >= 1.0 && *f <= 240.0)
        .unwrap_or(30.0);

    let is_bt2020 = clip
        .color_transfer
        .as_deref()
        .map(|t| t == "smpte2084" || t == "arib-std-b67")
        .unwrap_or(false)
        || primary_meta
            .and_then(|m| m.color_primaries.as_deref())
            .map(|p| p.contains("2020"))
            .unwrap_or(false);

    // Pipe clip at its own bit depth (10-bit only when clip or target is 10-bit) for max speed
    let clip_is_10bit = clip
        .pix_fmt
        .as_deref()
        .map(|p| p.contains("10") || p.contains("p010"))
        .unwrap_or(false);
    let pipe_10bit = is_10bit && clip_is_10bit;
    let pipe_pix_fmt = if pipe_10bit { "yuv420p10le" } else { "yuv420p" };
    let bytes_per_sample = if pipe_10bit { 2usize } else { 1usize };
    let frame_bytes = (dec_w * dec_h + 2 * (dec_w / 2) * (dec_h / 2)) * bytes_per_sample;
    let clip_dur = duration.max(0.05);
    let start = clip.source_start.max(0.0);

    // 1) Decoder: extracts upright display-oriented frames of THIS clip at target_fps
    // Uses fast+fine seeking when starting mid-clip so GOP-split segments stay frame-accurate!
    let fast_seek = (start - 0.5).max(0.0);
    let fine_seek = (start - fast_seek).max(0.0);
    let mut dec_args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
    ];
    if use_hw_decode {
        crate::ai_tracker::push_hwaccel_decode_args(&mut dec_args);
    }
    if fast_seek > 0.005 {
        dec_args.extend(["-ss".into(), format!("{fast_seek:.6}")]);
    }
    dec_args.extend(["-i".into(), clip.file_path.clone()]);
    if fine_seek > 0.001 {
        dec_args.extend(["-ss".into(), format!("{fine_seek:.6}")]);
    }
    dec_args.extend([
        "-t".into(),
        format!("{clip_dur:.6}"),
        "-an".into(),
        "-sn".into(),
        "-dn".into(),
        "-fps_mode".into(),
        "cfr".into(),
        "-r".into(),
        format!("{target_fps:.6}"),
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        pipe_pix_fmt.into(),
        "pipe:1".into(),
    ]);

    let mut dec_cmd = Command::new(ffmpeg);
    dec_cmd
        .args(&dec_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        dec_cmd.creation_flags(0x08000000);
    }

    // 2) Encoder: scales/pads mosaicked upright clip to primary spec + encodes audio cleanly
    let mut enc_args: Vec<String> = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        pipe_pix_fmt.into(),
        "-s:v".into(),
        format!("{dec_w}x{dec_h}"),
        "-r".into(),
        format!("{target_fps:.6}"),
        "-i".into(),
        "pipe:0".into(),
    ];

    if want_audio {
        if clip.has_audio {
            if start > 0.005 {
                enc_args.extend(["-ss".into(), format!("{start:.6}")]);
            }
            enc_args.extend([
                "-t".into(),
                format!("{clip_dur:.6}"),
                "-i".into(),
                clip.file_path.clone(),
            ]);
        } else {
            enc_args.extend([
                "-f".into(),
                "lavfi".into(),
                "-t".into(),
                format!("{clip_dur:.6}"),
                "-i".into(),
                "anullsrc=r=48000:cl=stereo".into(),
            ]);
        }
    }

    enc_args.extend(["-map".into(), "0:v:0".into()]);
    if dec_w != target_w || dec_h != target_h {
        enc_args.extend([
            "-vf".into(),
            format!(
                "scale={target_w}:{target_h}:force_original_aspect_ratio=decrease,pad={target_w}:{target_h}:(ow-iw)/2:(oh-ih)/2"
            ),
        ]);
    }

    enc_args.extend(["-c:v".into(), encoder.into()]);
    let out_pix_fmt: &str = match encoder {
        "hevc_videotoolbox" => {
            if is_10bit {
                "p010le"
            } else {
                "nv12"
            }
        }
        "h264_videotoolbox" => "nv12",
        "prores_videotoolbox" => "yuv422p10le",
        _ => {
            if is_10bit {
                "yuv420p10le"
            } else {
                "yuv420p"
            }
        }
    };
    enc_args.extend(["-pix_fmt".into(), out_pix_fmt.into()]);

    if let Some(meta) = primary_meta {
        if let Some(ref cp) = meta.color_primaries {
            if !cp.is_empty() && cp != "unknown" {
                enc_args.extend(["-color_primaries".into(), cp.clone()]);
            }
        }
        if let Some(ref ct) = meta.color_transfer {
            if !ct.is_empty() && ct != "unknown" {
                enc_args.extend(["-color_trc".into(), ct.clone()]);
            }
        }
        if let Some(ref cs) = meta.color_space {
            if !cs.is_empty() && cs != "unknown" {
                enc_args.extend(["-colorspace".into(), cs.clone()]);
            }
        }
        if let Some(ref cr) = meta.color_range {
            if !cr.is_empty() && cr != "unknown" {
                enc_args.extend(["-color_range".into(), cr.clone()]);
            }
        }
    }

    match encoder {
        "hevc_videotoolbox" => {
            enc_args.extend([
                "-profile:v".into(),
                if is_10bit { "main10" } else { "main" }.into(),
                "-q:v".into(),
                "72".into(),
                "-allow_sw".into(),
                "1".into(),
            ]);
            if temp_fmt != "matroska" && temp_fmt != "mpegts" {
                enc_args.extend(["-tag:v".into(), "hvc1".into()]);
            }
            if let Some(meta) = primary_meta {
                if let Some(bsf) = build_vt_vui_metadata_bsf(encoder, meta) {
                    enc_args.extend(["-bsf:v".into(), bsf]);
                }
            }
        }
        "h264_videotoolbox" => {
            enc_args.extend([
                "-profile:v".into(),
                "high".into(),
                "-q:v".into(),
                "72".into(),
                "-allow_sw".into(),
                "1".into(),
            ]);
            if let Some(meta) = primary_meta {
                if let Some(bsf) = build_vt_vui_metadata_bsf(encoder, meta) {
                    enc_args.extend(["-bsf:v".into(), bsf]);
                }
            }
        }
        "libx265" => {
            enc_args.extend([
                "-crf".into(),
                "17".into(),
                "-preset".into(),
                "fast".into(),
                "-x265-params".into(),
                "repeat-headers=1:open-gop=0:log-level=error".into(),
            ]);
        }
        "libx264" => {
            enc_args.extend([
                "-crf".into(),
                "17".into(),
                "-preset".into(),
                "fast".into(),
                "-x264-params".into(),
                "repeat-headers=1:open-gop=0".into(),
            ]);
        }
        "libvpx-vp9" => {
            enc_args.extend(["-crf".into(), "18".into(), "-b:v".into(), "0".into(), "-row-mt".into(), "1".into()]);
        }
        "libsvtav1" => {
            enc_args.extend(["-crf".into(), "18".into(), "-preset".into(), "8".into()]);
        }
        _ => {}
    }

    if want_audio {
        enc_args.extend([
            "-map".into(),
            "1:a:0?".into(),
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            "192k".into(),
            "-ar".into(),
            "48000".into(),
            "-ac".into(),
            "2".into(),
            "-shortest".into(),
        ]);
    } else {
        enc_args.push("-an".into());
    }

    enc_args.extend([
        "-f".into(),
        temp_fmt.into(),
        out_path.to_string_lossy().to_string(),
    ]);

    let mut enc_cmd = Command::new(ffmpeg);
    enc_cmd
        .args(&enc_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        enc_cmd.creation_flags(0x08000000);
    }

    let mut dec_child = dec_cmd
        .spawn()
        .map_err(|e| format!("启动多段打码解码进程失败: {e}"))?;
    let mut enc_child = enc_cmd.spawn().map_err(|e| {
        let _ = dec_child.start_kill();
        format!("启动多段打码编码进程失败: {e}")
    })?;

    *active_pid.lock() = enc_child.id();

    let mut dec_out = dec_child.stdout.take().unwrap();
    let mut enc_in = enc_child.stdin.take().unwrap();
    let dec_stderr_task = spawn_stderr_collector(dec_child.stderr.take());
    let enc_stderr_task = spawn_stderr_collector(enc_child.stderr.take());

    let total_frames = (clip_dur * target_fps).max(1.0);
    let clip_started = Instant::now();
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    // Concurrent pipelined writer with 3 recycled frame buffers for max Apple Silicon VideoToolbox throughput!
    let (write_tx, mut write_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(3);
    let (recycle_tx, mut recycle_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(4);
    for _ in 0..4 {
        let _ = recycle_tx.try_send(vec![0u8; frame_bytes]);
    }
    let writer_handle = tokio::spawn(async move {
        let mut err_out: Option<String> = None;
        while let Some(buf) = write_rx.recv().await {
            if let Err(e) = enc_in.write_all(&buf).await {
                err_out = Some(format!("写入多段打码编码帧失败: {e}"));
                break;
            }
            let _ = recycle_tx.send(buf).await;
        }
        drop(enc_in);
        err_out
    });

    let mut frame_idx = 0usize;
    let mut pipe_err: Option<String> = None;

    loop {
        if *cancelled.lock() {
            let _ = dec_child.kill().await;
            let _ = enc_child.kill().await;
            *active_pid.lock() = None;
            return Err("导出已取消".to_string());
        }

        let mut buf = match recycle_rx.recv().await {
            Some(b) => b,
            None => break,
        };

        let mut read_total = 0usize;
        while read_total < frame_bytes {
            match dec_out.read(&mut buf[read_total..]).await {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(e) => {
                    pipe_err = Some(format!("读取多段打码帧失败: {e}"));
                    break;
                }
            }
        }
        if pipe_err.is_some() || read_total < frame_bytes {
            break;
        }

        let source_time = start + frame_idx as f64 / target_fps;
        if !clip_tracks.is_empty() && has_track_active_at(clip_tracks, source_time) {
            if pipe_10bit {
                apply_mosaics_yuv420p10le(&mut buf, dec_w, dec_h, clip_tracks, source_time, is_bt2020);
            } else {
                apply_mosaics_yuv420p8(&mut buf, dec_w, dec_h, clip_tracks, source_time, is_bt2020);
            }
        }

        if write_tx.send(buf).await.is_err() {
            break;
        }
        frame_idx += 1;

        if let Some(rep) = progress {
            if last_emit.elapsed() >= Duration::from_millis(180) {
                let processed_sec = frame_idx as f64 / target_fps;
                rep.emit(
                    frame_idx as f64 / total_frames,
                    processed_sec,
                    clip_started.elapsed().as_secs_f64(),
                    out_path,
                );
                last_emit = Instant::now();
            }
        }
    }

    drop(write_tx);
    if let Ok(Some(w_err)) = writer_handle.await {
        if pipe_err.is_none() {
            pipe_err = Some(w_err);
        }
    }
    let dec_status = dec_child
        .wait()
        .await
        .map_err(|e| format!("等待多段打码解码进程失败: {e}"))?;
    let enc_status = enc_child
        .wait()
        .await
        .map_err(|e| format!("等待多段打码编码进程失败: {e}"))?;
    let dec_stderr = dec_stderr_task.await.unwrap_or_default();
    let enc_stderr = enc_stderr_task.await.unwrap_or_default();
    *active_pid.lock() = None;

    if *cancelled.lock() {
        return Err("导出已取消".to_string());
    }
    if !dec_status.success() {
        return Err(format!("多段打码解码失败: {}", dec_stderr.trim()));
    }
    if let Some(e) = pipe_err {
        return Err(e);
    }
    if frame_idx == 0 {
        return Err(format!(
            "多段打码未解码出视频帧 (start={start:.3}s, dur={clip_dur:.3}s): {}",
            dec_stderr.trim()
        ));
    }
    if !enc_status.success() {
        return Err(format!("多段打码编码失败: {}", enc_stderr.trim()));
    }
    if let Some(rep) = progress {
        rep.emit(
            1.0,
            frame_idx as f64 / target_fps,
            clip_started.elapsed().as_secs_f64(),
            out_path,
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mosaic::MosaicKeyframe;

    #[test]
    fn test_8bit_and_10bit_mosaic_renders_inside_box_only() {
        let w = 64;
        let h = 64;
        let track = MosaicTrack {
            id: "t1".into(),
            name: "test".into(),
            class_label: None,
            enabled: true,
            style: "solid".into(),
            shape: "rect".into(),
            intensity: 50.0,
            feather: 0.0,
            padding: 0.0,
            solid_color: "#FF0000".into(),
            start_time: 0.0,
            end_time: 5.0,
            keyframes: vec![MosaicKeyframe {
                time: 1.0,
                x: 0.25,
                y: 0.25,
                w: 0.5,
                h: 0.5,
                confidence: 1.0,
                is_manual: true,
                mask_w: None,
                mask_h: None,
                mask_bits: None,
            }],
        };

        // 8-bit check
        let mut buf8 = vec![128u8; w * h + 2 * (w / 2) * (h / 2)];
        apply_mosaics_yuv420p8(&mut buf8, w, h, &[track.clone()], 1.0, false);
        assert_eq!(buf8[0], 128, "top-left outside box must remain untouched");
        assert_ne!(buf8[32 * w + 32], 128, "center inside box must be modified");

        // 10-bit HDR check
        let mut buf10 = vec![0u8; (w * h + 2 * (w / 2) * (h / 2)) * 2];
        for c in buf10.chunks_exact_mut(2) {
            let le = 512u16.to_le_bytes();
            c[0] = le[0];
            c[1] = le[1];
        }
        apply_mosaics_yuv420p10le(&mut buf10, w, h, &[track], 1.0, true);
        let corner = u16::from_le_bytes([buf10[0], buf10[1]]);
        let center_off = (32 * w + 32) * 2;
        let center = u16::from_le_bytes([buf10[center_off], buf10[center_off + 1]]);
        assert_eq!(corner, 512, "10-bit corner outside box must stay bit-exact");
        assert_ne!(center, 512, "10-bit center inside box must be mosaicked");
    }

    #[test]
    fn test_contour_silhouette_mask_renders_exact_pixels() {
        let w = 64;
        let h = 64;
        // Build an L-shaped 64x64 silhouette mask: top-left quadrant = 1, bottom-right quadrant = 0
        let mut grid = vec![0u8; 64 * 64];
        for gy in 0..32 {
            for gx in 0..32 {
                grid[gy * 64 + gx] = 1;
            }
        }
        let bits = crate::mosaic::encode_mask_bits(&grid);
        let track = MosaicTrack {
            id: "contour1".into(),
            name: "人物 #1".into(),
            class_label: Some("person".into()),
            enabled: true,
            style: "solid".into(),
            shape: "contour".into(),
            intensity: 50.0,
            feather: 0.0,
            padding: 0.0,
            solid_color: "#FF0000".into(),
            start_time: 0.0,
            end_time: 5.0,
            keyframes: vec![MosaicKeyframe {
                time: 1.0,
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
                confidence: 0.98,
                is_manual: false,
                mask_w: Some(64),
                mask_h: Some(64),
                mask_bits: Some(bits),
            }],
        };

        let mut buf8 = vec![128u8; w * h + 2 * (w / 2) * (h / 2)];
        apply_mosaics_yuv420p8(&mut buf8, w, h, &[track], 1.0, false);
        assert_ne!(buf8[10 * w + 10], 128, "inside silhouette must be mosaicked");
        assert_eq!(buf8[50 * w + 50], 128, "inside bbox but outside silhouette must remain untouched!");
    }

    #[test]
    fn test_pixelate_and_blur_preserve_outside_pixels() {
        let w = 64;
        let h = 64;
        let mut buf = vec![0u8; w * h + 2 * (w / 2) * (h / 2)];
        for y in 0..h {
            for x in 0..w {
                buf[y * w + x] = ((x * 4 + y * 2) % 255) as u8;
            }
        }
        let orig_corner = buf[2 * w + 2];

        for style in ["pixelate", "blur"] {
            let mut copy = buf.clone();
            let track = MosaicTrack {
                id: "t".into(),
                name: "t".into(),
                class_label: None,
                enabled: true,
                style: style.into(),
                shape: "ellipse".into(),
                intensity: 60.0,
                feather: 20.0,
                padding: 0.0,
                solid_color: "#000000".into(),
                start_time: 0.0,
                end_time: 2.0,
                keyframes: vec![MosaicKeyframe {
                    time: 1.0,
                    x: 0.25,
                    y: 0.25,
                    w: 0.5,
                    h: 0.5,
                    confidence: 1.0,
                    is_manual: true,
                    mask_w: None,
                    mask_h: None,
                    mask_bits: None,
                }],
            };
            apply_mosaics_yuv420p8(&mut copy, w, h, &[track], 1.0, false);
            assert_eq!(copy[2 * w + 2], orig_corner, "{style} must not touch outside ellipse");
        }
    }

    #[tokio::test]
    async fn test_encode_mosaic_clip_and_concat_on_ffmpeg() {
        let Some(ffmpeg) = crate::bins::find_binary("ffmpeg") else {
            return;
        };
        let Some(ffprobe) = crate::bins::find_binary("ffprobe") else {
            return;
        };

        let dir = std::env::temp_dir().join(format!("hdrcut_mosaic_e2e_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let src_mp4 = dir.join("src.mp4");
        let clip_mov = dir.join("clip.mov");
        let concat_txt = dir.join("list.ffconcat");
        let out_mkv = dir.join("out.mkv");
        let out_mp4 = dir.join("out.mp4");

        // Create a 6s 10-bit HEVC + AAC MP4 fixture
        let gen_status = std::process::Command::new(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=30:duration=6",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=6",
                "-c:v",
                "libx265",
                "-pix_fmt",
                "yuv420p10le",
                "-crf",
                "24",
                "-x265-params",
                "keyint=30:min-keyint=30:scenecut=0",
                "-tag:v",
                "hvc1",
                "-c:a",
                "aac",
                "-b:a",
                "128k",
                src_mp4.to_str().unwrap(),
            ])
            .status()
            .expect("spawn ffmpeg fixture generator");
        assert!(gen_status.success(), "fixture generation failed");

        let meta = crate::exporter::SmartCutVideoMeta {
            codec_name: "hevc".into(),
            fps: 30.0,
            width: 320,
            height: 180,
            pix_fmt: Some("yuv420p10le".into()),
            color_space: Some("bt709".into()),
            color_transfer: Some("bt709".into()),
            color_primaries: Some("bt709".into()),
            color_range: Some("tv".into()),
            time_base_den: 15360,
            master_display: None,
            max_cll: None,
            format_name: "mov,mp4".into(),
        };

        let req = crate::exporter::ExportRequest {
            input_path: src_mp4.to_string_lossy().to_string(),
            output_path: out_mkv.to_string_lossy().to_string(),
            output_format: "mkv".into(),
            total_source_duration: 6.0,
            is_full_file: true,
            kept_segments: vec![],
            keep_audio_tracks: vec![],
            external_audio_tracks: vec![],
            mixed_audio_tracks: vec![],
            keep_subtitles: false,
            subtitle_codecs: vec![],
            subtitle_tracks: vec![],
            smart_cut: true,
            keyframes: vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0],
            video_meta: Some(meta.clone()),
            advanced: None,
            mosaic_tracks: vec![MosaicTrack {
                id: "m1".into(),
                name: "test".into(),
                class_label: None,
                enabled: true,
                style: "pixelate".into(),
                shape: "rect".into(),
                intensity: 50.0,
                feather: 0.0,
                padding: 0.0,
                solid_color: "#000000".into(),
                start_time: 1.5,
                end_time: 3.5,
                keyframes: vec![MosaicKeyframe {
                    time: 2.0,
                    x: 0.25,
                    y: 0.25,
                    w: 0.3,
                    h: 0.3,
                    confidence: 1.0,
                    is_manual: true,
                    mask_w: None,
                    mask_h: None,
                    mask_bits: None,
                }],
            }],
            video_clips: vec![],
        };

        let active_pid = Arc::new(Mutex::new(None));
        let cancelled = Arc::new(Mutex::new(false));
        encode_mosaic_clip(
            &ffmpeg,
            &req,
            &meta,
            1.0,
            1.0,
            2.966667,
            "mov",
            &clip_mov,
            &active_pid,
            &cancelled,
            None,
        )
        .await
        .expect("encode_mosaic_clip should succeed");

        let clip_probe = std::process::Command::new(&ffprobe)
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-count_packets",
                "-show_entries",
                "stream=nb_read_packets",
                "-of",
                "csv=p=0",
                clip_mov.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        let clip_pkts: usize = String::from_utf8_lossy(&clip_probe.stdout)
            .trim()
            .parse()
            .unwrap_or(0);
        assert!(clip_pkts >= 60, "expected >=60 video packets in clip, got {clip_pkts}");

        let ffconcat_body = format!(
            "ffconcat version 1.0\nfile '{}'\noutpoint 1.000000\nfile '{}'\nfile '{}'\ninpoint 4.000000\n",
            src_mp4.to_string_lossy().replace('\'', "'\\''"),
            clip_mov.to_string_lossy().replace('\'', "'\\''"),
            src_mp4.to_string_lossy().replace('\'', "'\\''"),
        );
        std::fs::write(&concat_txt, ffconcat_body).unwrap();

        let mkv_status = std::process::Command::new(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "concat",
                "-safe",
                "0",
                "-auto_convert",
                "1",
                "-i",
                concat_txt.to_str().unwrap(),
                "-i",
                src_mp4.to_str().unwrap(),
                "-map",
                "0:v:0",
                "-c:v",
                "copy",
                "-map",
                "1:a:0",
                "-c:a:0",
                "copy",
                "-avoid_negative_ts",
                "make_zero",
                "-max_interleave_delta",
                "0",
                "-f",
                "matroska",
                out_mkv.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(mkv_status.success(), "ffconcat MKV mux should succeed");

        let mp4_status = std::process::Command::new(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "concat",
                "-safe",
                "0",
                "-auto_convert",
                "1",
                "-i",
                concat_txt.to_str().unwrap(),
                "-i",
                src_mp4.to_str().unwrap(),
                "-map",
                "0:v:0",
                "-c:v",
                "copy",
                "-tag:v",
                "hvc1",
                "-map",
                "1:a:0",
                "-c:a:0",
                "copy",
                "-avoid_negative_ts",
                "make_zero",
                "-max_interleave_delta",
                "0",
                "-f",
                "mp4",
                out_mp4.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(mp4_status.success(), "ffconcat MP4 mux should succeed");

        for out_file in [&out_mkv, &out_mp4] {
            let probe = std::process::Command::new(&ffprobe)
                .args([
                    "-v",
                    "error",
                    "-count_packets",
                    "-show_entries",
                    "stream=codec_type,nb_read_packets",
                    "-of",
                    "compact",
                    out_file.to_str().unwrap(),
                ])
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&probe.stdout);
            assert!(text.contains("codec_type=video"), "missing video stream in {:?}", out_file);
            assert!(text.contains("codec_type=audio"), "missing audio stream in {:?}", out_file);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
