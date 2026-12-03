use parking_lot::Mutex;
use rayon::prelude::*;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::exporter::{
    build_vt_vui_metadata_bsf, meta_is_10bit, resolve_hw_smart_encoder, resolve_smart_encoder,
    ExportRequest, SmartCutVideoMeta,
};
use crate::mosaic::{sample_mask_bilinear, MosaicTrack, NormalizedBox};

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

/// Apply all enabled dynamic mosaic tracks active at `source_time` to a 10-bit HDR `yuv420p10le` frame buffer.
pub fn apply_mosaics_yuv420p10le(
    frame_bytes: &mut [u8],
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
    let total_bytes = (y_samples + 2 * c_samples) * 2;
    if frame_bytes.len() < total_bytes {
        return;
    }

    // Reinterpret little-endian u16 samples safely via aligned scratch copy on non-LE or direct slice
    let mut samples: Vec<u16> = frame_bytes[..total_bytes]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();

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

    for (dst, &val) in frame_bytes[..total_bytes]
        .chunks_exact_mut(2)
        .zip(samples.iter())
    {
        let le = val.to_le_bytes();
        dst[0] = le[0];
        dst[1] = le[1];
    }
}

/// Probe `(width, height)` via `ffprobe` if `SmartCutVideoMeta` didn't provide them.
async fn ensure_video_dims(input_path: &str, meta: &SmartCutVideoMeta) -> Result<(usize, usize), String> {
    if meta.width >= 16 && meta.height >= 16 {
        return Ok(((meta.width as usize) & !1, (meta.height as usize) & !1));
    }
    let ffprobe = crate::bins::find_binary("ffprobe")
        .ok_or_else(|| "未找到 ffprobe，无法确定视频分辨率".to_string())?;
    let mut cmd = Command::new(ffprobe);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=width,height",
        "-of",
        "csv=s=x:p=0",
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

    let out = cmd
        .output()
        .await
        .map_err(|e| format!("读取视频分辨率失败: {e}"))?;
    let txt = String::from_utf8_lossy(&out.stdout);
    let mut parts = txt.trim().split('x');
    let w = parts
        .next()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(1920)
        & !1;
    let h = parts
        .next()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(1080)
        & !1;
    Ok((w.max(16), h.max(16)))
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
        "-vf".into(),
        format!("scale={w}:{h},format={pipe_pix_fmt}"),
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
            if temp_fmt != "matroska" {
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

    if temp_fmt != "matroska" && meta.time_base_den > 0 {
        enc_args.extend([
            "-video_track_timescale".into(),
            meta.time_base_den.to_string(),
        ]);
    }

    enc_args.extend(["-c:a".into(), "copy".into()]);
    if req.keep_subtitles && !req.subtitle_codecs.is_empty() {
        enc_args.extend(["-c:s".into(), "copy".into()]);
    }
    enc_args.extend([
        "-shortest".into(),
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

    let mut buf = vec![0u8; frame_bytes];
    let mut frame_idx = 0usize;
    let mut pipe_err: Option<String> = None;

    loop {
        if *cancelled.lock() {
            let _ = dec_child.kill().await;
            let _ = enc_child.kill().await;
            *active_pid.lock() = None;
            return Err("导出已取消".to_string());
        }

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
        if !clip_tracks.is_empty() {
            if is_10bit {
                apply_mosaics_yuv420p10le(&mut buf, w, h, &clip_tracks, source_time, is_bt2020);
            } else {
                apply_mosaics_yuv420p8(&mut buf, w, h, &clip_tracks, source_time, is_bt2020);
            }
        }

        if let Err(e) = enc_in.write_all(&buf).await {
            pipe_err = Some(format!("写入打码编码帧失败: {e}"));
            break;
        }
        frame_idx += 1;
    }

    drop(enc_in);
    let dec_output = dec_child
        .wait_with_output()
        .await
        .map_err(|e| format!("等待打码解码进程失败: {e}"))?;
    let enc_output = enc_child
        .wait_with_output()
        .await
        .map_err(|e| format!("等待打码编码进程失败: {e}"))?;
    *active_pid.lock() = None;

    if *cancelled.lock() {
        return Err("导出已取消".to_string());
    }
    if !dec_output.status.success() {
        let dec_stderr = String::from_utf8_lossy(&dec_output.stderr);
        return Err(format!("打码片段解码失败: {}", dec_stderr.trim()));
    }
    if let Some(e) = pipe_err {
        return Err(e);
    }
    if frame_idx == 0 {
        let dec_stderr = String::from_utf8_lossy(&dec_output.stderr);
        return Err(format!(
            "打码片段未解码出任何视频帧 (start={start:.3}s, dur={clip_dur:.3}s): {}",
            dec_stderr.trim()
        ));
    }
    if !enc_output.status.success() {
        let stderr = String::from_utf8_lossy(&enc_output.stderr);
        return Err(format!("打码片段编码失败: {}", stderr.trim()));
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
