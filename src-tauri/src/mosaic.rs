use base64::Engine;
use serde::{Deserialize, Serialize};

pub const MASK_GRID_SIZE: usize = 64;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedBox {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PromptPoint {
    /// Normalized X coordinate in [0.0, 1.0]
    pub x: f64,
    /// Normalized Y coordinate in [0.0, 1.0]
    pub y: f64,
    /// 1 = positive foreground click, 0 = negative background click
    pub label: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentPreviewResult {
    pub r#box: NormalizedBox,
    pub mask_w: u32,
    pub mask_h: u32,
    pub mask_bits: String,
    pub iou: f64,
    pub object_score: f64,
}

/// Bitpack a binary mask (`0` or non-zero per pixel) into LSB-first bytes and base64-encode.
pub fn encode_mask_bits(mask: &[u8]) -> String {
    let n_bytes = (mask.len() + 7) / 8;
    let mut bytes = vec![0u8; n_bytes];
    for (i, &v) in mask.iter().enumerate() {
        if v > 0 {
            bytes[i >> 3] |= 1u8 << (i & 7);
        }
    }
    base64::engine::general_purpose::STANDARD.encode(&bytes)
}

/// Decode a base64 bitpacked mask back into `0u8 | 255u8` alpha values of length `w * h`.
pub fn decode_mask_bits(bits_b64: &str, w: usize, h: usize) -> Option<Vec<u8>> {
    let total = w.checked_mul(h)?;
    if total == 0 || total > 256 * 256 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(bits_b64).ok()?;
    if bytes.len() < (total + 7) / 8 {
        return None;
    }
    let mut out = vec![0u8; total];
    for i in 0..total {
        if (bytes[i >> 3] & (1u8 << (i & 7))) != 0 {
            out[i] = 255;
        }
    }
    Some(out)
}

/// Bilinearly sample a `w × h` `u8` alpha mask at normalized coordinates `(u, v)` in `[0, 1]`.
#[inline]
pub fn sample_mask_bilinear(mask: &[u8], w: usize, h: usize, u: f32, v: f32) -> f32 {
    if w == 0 || h == 0 || mask.len() < w * h {
        return 0.0;
    }
    if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
        return 0.0;
    }
    let fx = (u * (w - 1) as f32).clamp(0.0, (w - 1) as f32);
    let fy = (v * (h - 1) as f32).clamp(0.0, (h - 1) as f32);
    let x0 = fx.floor() as usize;
    let y0 = fy.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;

    let v00 = mask[y0 * w + x0] as f32;
    let v10 = mask[y0 * w + x1] as f32;
    let v01 = mask[y1 * w + x0] as f32;
    let v11 = mask[y1 * w + x1] as f32;
    let top = v00 + (v10 - v00) * tx;
    let bot = v01 + (v11 - v01) * tx;
    (top + (bot - top) * ty) * (1.0 / 255.0)
}

impl NormalizedBox {
    pub fn clamped(self) -> Self {
        let w = self.w.clamp(0.005, 1.0);
        let h = self.h.clamp(0.005, 1.0);
        let x = self.x.clamp(0.0, 1.0 - w);
        let y = self.y.clamp(0.0, 1.0 - h);
        Self { x, y, w, h }
    }

    pub fn expanded(self, padding_pct: f64) -> Self {
        let scale = (1.0 + padding_pct / 100.0).clamp(0.5, 2.5);
        let cx = self.x + self.w * 0.5;
        let cy = self.y + self.h * 0.5;
        let nw = (self.w * scale).clamp(0.005, 1.0);
        let nh = (self.h * scale).clamp(0.005, 1.0);
        let nx = (cx - nw * 0.5).clamp(0.0, 1.0 - nw);
        let ny = (cy - nh * 0.5).clamp(0.0, 1.0 - nh);
        Self {
            x: nx,
            y: ny,
            w: nw,
            h: nh,
        }
    }

    pub fn iou(self, other: Self) -> f64 {
        let x1 = self.x.max(other.x);
        let y1 = self.y.max(other.y);
        let x2 = (self.x + self.w).min(other.x + other.w);
        let y2 = (self.y + self.h).min(other.y + other.h);
        let inter_w = (x2 - x1).max(0.0);
        let inter_h = (y2 - y1).max(0.0);
        let inter = inter_w * inter_h;
        let union = self.w * self.h + other.w * other.h - inter;
        if union <= 1e-9 {
            0.0
        } else {
            inter / union
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MosaicKeyframe {
    pub time: f64,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default = "default_confidence")]
    pub confidence: f64,
    #[serde(default)]
    pub is_manual: bool,
    /// Optional compact bitpacked pixel silhouette mask cropped to `[x..x+w, y..y+h]` (SAM 2.1 Tiny)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_w: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_h: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_bits: Option<String>,
}

fn default_confidence() -> f64 {
    1.0
}

fn default_true() -> bool {
    true
}

fn default_style() -> String {
    "pixelate".to_string()
}

fn default_shape() -> String {
    "rect".to_string()
}

fn default_intensity() -> f64 {
    45.0
}

fn default_feather() -> f64 {
    15.0
}

fn default_solid_color() -> String {
    "#000000".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MosaicTrack {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub class_label: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// "pixelate" | "blur" | "solid"
    #[serde(default = "default_style")]
    pub style: String,
    /// "rect" | "ellipse"
    #[serde(default = "default_shape")]
    pub shape: String,
    /// 1.0 .. 100.0
    #[serde(default = "default_intensity")]
    pub intensity: f64,
    /// 0.0 .. 100.0
    #[serde(default = "default_feather")]
    pub feather: f64,
    /// -20.0 .. 50.0 (%)
    #[serde(default)]
    pub padding: f64,
    #[serde(default = "default_solid_color")]
    pub solid_color: String,
    pub start_time: f64,
    pub end_time: f64,
    #[serde(default)]
    pub keyframes: Vec<MosaicKeyframe>,
}

impl MosaicTrack {
    /// Sample the track's padded bounding box at `source_time` (in seconds),
    /// returning `None` when disabled or outside `[start_time, end_time]`.
    pub fn sample_box(&self, source_time: f64) -> Option<NormalizedBox> {
        if !self.enabled || self.keyframes.is_empty() {
            return None;
        }
        if source_time < self.start_time - 0.002 || source_time > self.end_time + 0.002 {
            return None;
        }

        let kfs = &self.keyframes;
        let raw = if kfs.len() == 1 || source_time <= kfs[0].time {
            let k = &kfs[0];
            NormalizedBox {
                x: k.x,
                y: k.y,
                w: k.w,
                h: k.h,
            }
        } else if source_time >= kfs[kfs.len() - 1].time {
            let k = &kfs[kfs.len() - 1];
            NormalizedBox {
                x: k.x,
                y: k.y,
                w: k.w,
                h: k.h,
            }
        } else {
            // Binary search for the first keyframe with time >= source_time
            let idx = kfs.partition_point(|k| k.time < source_time);
            let a = &kfs[idx.saturating_sub(1)];
            let b = &kfs[idx.min(kfs.len() - 1)];
            let span = (b.time - a.time).max(1e-6);
            let t = ((source_time - a.time) / span).clamp(0.0, 1.0);
            NormalizedBox {
                x: a.x + (b.x - a.x) * t,
                y: a.y + (b.y - a.y) * t,
                w: a.w + (b.w - a.w) * t,
                h: a.h + (b.h - a.h) * t,
            }
        };

        Some(raw.expanded(self.padding))
    }

    /// Sample both the padded bounding box and (when present) the nearest keyframe's decoded
    /// `u8` silhouette alpha mask `(w, h, pixels)` for pixel-accurate `contour` rendering.
    pub fn sample_box_and_mask(
        &self,
        source_time: f64,
    ) -> Option<(NormalizedBox, Option<(usize, usize, Vec<u8>)>)> {
        let b = self.sample_box(source_time)?;
        if self.shape != "contour" {
            return Some((b, None));
        }
        let kfs = &self.keyframes;
        let nearest = if kfs.len() == 1 || source_time <= kfs[0].time {
            &kfs[0]
        } else if source_time >= kfs[kfs.len() - 1].time {
            &kfs[kfs.len() - 1]
        } else {
            let idx = kfs.partition_point(|k| k.time < source_time);
            let a = &kfs[idx.saturating_sub(1)];
            let b_kf = &kfs[idx.min(kfs.len() - 1)];
            if (source_time - a.time).abs() <= (b_kf.time - source_time).abs() {
                a
            } else {
                b_kf
            }
        };
        let mask = match (&nearest.mask_bits, nearest.mask_w, nearest.mask_h) {
            (Some(bits), Some(mw), Some(mh)) => {
                let w = mw as usize;
                let h = mh as usize;
                decode_mask_bits(bits, w, h).map(|px| (w, h, px))
            }
            _ => None,
        };
        Some((b, mask))
    }

    pub fn parse_solid_rgb(&self) -> (u8, u8, u8) {
        let hex = self.solid_color.trim().trim_start_matches('#');
        if hex.len() == 6 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&hex[0..2], 16),
                u8::from_str_radix(&hex[2..4], 16),
                u8::from_str_radix(&hex[4..6], 16),
            ) {
                return (r, g, b);
            }
        }
        (0, 0, 0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedObject {
    pub id: usize,
    pub class_id: usize,
    pub label: String,
    pub label_zh: String,
    pub confidence: f64,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturedFrame {
    pub image_data_url: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackRequest {
    pub input_path: String,
    pub anchor_time: f64,
    pub initial_box: NormalizedBox,
    /// "forward" | "bidirectional"
    pub direction: String,
    /// Active detector/tracking tier model id: "yolo11n" | "yolo11s" | "yolo11m" | "yolo11l" | "yolo11x"
    #[serde(default)]
    pub model_id: Option<String>,
    /// Optional COCO class id when tracking an AI-detected object (enables Hybrid YOLO Re-ID re-anchoring)
    #[serde(default)]
    pub target_class_id: Option<usize>,
    #[serde(default = "default_sample_fps")]
    pub sample_fps: f64,
    #[serde(default = "default_max_duration")]
    pub max_duration_sec: f64,
    #[serde(default = "default_true")]
    pub stop_on_scene_cut: bool,
    #[serde(default = "default_score_threshold")]
    pub score_threshold: f64,
    #[serde(default)]
    pub total_duration: f64,
    /// Optional user point prompts (for SAM 2.1 Click-to-Track any object)
    #[serde(default)]
    pub prompt_points: Option<Vec<PromptPoint>>,
    /// Prefer SAM 2.1 Tiny memory-bank tracker when installed (default true in v2.1)
    #[serde(default = "default_true")]
    pub use_sam2: bool,
}

fn default_sample_fps() -> f64 {
    15.0
}

fn default_max_duration() -> f64 {
    120.0
}

fn default_score_threshold() -> f64 {
    0.28
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackProgressEvent {
    pub status: String, // "running" | "done" | "cancelled" | "error"
    pub phase: String,  // "forward" | "backward"
    pub current_time: f64,
    pub frames_processed: usize,
    pub confidence: f64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackResult {
    pub keyframes: Vec<MosaicKeyframe>,
    pub start_time: f64,
    pub end_time: f64,
    pub stop_reason_forward: String,
    pub stop_reason_backward: Option<String>,
    pub frames_processed: usize,
    pub elapsed_ms: u64,
}

/// COCO 80-class (English, Simplified Chinese) label pairs matching YOLO11n / YOLOv8n output indices 0..79.
pub const COCO_LABELS: [(&str, &str); 80] = [
    ("person", "人物"),
    ("bicycle", "自行车"),
    ("car", "汽车"),
    ("motorcycle", "摩托车"),
    ("airplane", "飞机"),
    ("bus", "公交车"),
    ("train", "火车"),
    ("truck", "卡车"),
    ("boat", "船"),
    ("traffic light", "红绿灯"),
    ("fire hydrant", "消防栓"),
    ("stop sign", "停车标志"),
    ("parking meter", "停车计时器"),
    ("bench", "长椅"),
    ("bird", "鸟"),
    ("cat", "猫"),
    ("dog", "狗"),
    ("horse", "马"),
    ("sheep", "羊"),
    ("cow", "牛"),
    ("elephant", "大象"),
    ("bear", "熊"),
    ("zebra", "斑马"),
    ("giraffe", "长颈鹿"),
    ("backpack", "背包"),
    ("umbrella", "雨伞"),
    ("handbag", "手提包"),
    ("tie", "领带"),
    ("suitcase", "行李箱"),
    ("frisbee", "飞盘"),
    ("skis", "滑雪板"),
    ("snowboard", "单板"),
    ("sports ball", "球类"),
    ("kite", "风筝"),
    ("baseball bat", "棒球棒"),
    ("baseball glove", "棒球手套"),
    ("skateboard", "滑板"),
    ("surfboard", "冲浪板"),
    ("tennis racket", "网球拍"),
    ("bottle", "瓶子"),
    ("wine glass", "酒杯"),
    ("cup", "杯子"),
    ("fork", "叉子"),
    ("knife", "刀"),
    ("spoon", "勺子"),
    ("bowl", "碗"),
    ("banana", "香蕉"),
    ("apple", "苹果"),
    ("sandwich", "三明治"),
    ("orange", "橙子"),
    ("broccoli", "西兰花"),
    ("carrot", "胡萝卜"),
    ("hot dog", "热狗"),
    ("pizza", "披萨"),
    ("donut", "甜甜圈"),
    ("cake", "蛋糕"),
    ("chair", "椅子"),
    ("couch", "沙发"),
    ("potted plant", "盆栽"),
    ("bed", "床"),
    ("dining table", "餐桌"),
    ("toilet", "马桶"),
    ("tv", "电视/屏幕"),
    ("laptop", "笔记本电脑"),
    ("mouse", "鼠标"),
    ("remote", "遥控器"),
    ("keyboard", "键盘"),
    ("cell phone", "手机"),
    ("microwave", "微波炉"),
    ("oven", "烤箱"),
    ("toaster", "烤面包机"),
    ("sink", "水槽"),
    ("refrigerator", "冰箱"),
    ("book", "书"),
    ("clock", "时钟"),
    ("vase", "花瓶"),
    ("scissors", "剪刀"),
    ("teddy bear", "泰迪熊"),
    ("hair drier", "吹风机"),
    ("toothbrush", "牙刷"),
];

pub fn coco_label(class_id: usize) -> (&'static str, &'static str) {
    COCO_LABELS
        .get(class_id)
        .copied()
        .unwrap_or(("object", "物体"))
}

/// Merge overlapping or near-adjacent `[start, end]` time windows (sorted ascending).
pub fn merge_time_windows(mut windows: Vec<(f64, f64)>, gap_tolerance: f64) -> Vec<(f64, f64)> {
    windows.retain(|(s, e)| e > s);
    if windows.is_empty() {
        return windows;
    }
    windows.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut merged = vec![windows[0]];
    for (s, e) in windows.into_iter().skip(1) {
        let last = merged.last_mut().unwrap();
        if s <= last.1 + gap_tolerance {
            last.1 = last.1.max(e);
        } else {
            merged.push((s, e));
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mosaic_track_interpolation_and_padding() {
        let track = MosaicTrack {
            id: "m1".into(),
            name: "人物 #1".into(),
            class_label: Some("person".into()),
            enabled: true,
            style: "pixelate".into(),
            shape: "rect".into(),
            intensity: 50.0,
            feather: 10.0,
            padding: 20.0,
            solid_color: "#000000".into(),
            start_time: 1.0,
            end_time: 3.0,
            keyframes: vec![
                MosaicKeyframe {
                    time: 1.0,
                    x: 0.1,
                    y: 0.2,
                    w: 0.2,
                    h: 0.4,
                    confidence: 0.9,
                    is_manual: false,
                    mask_w: None,
                    mask_h: None,
                    mask_bits: None,
                },
                MosaicKeyframe {
                    time: 3.0,
                    x: 0.5,
                    y: 0.2,
                    w: 0.2,
                    h: 0.4,
                    confidence: 0.9,
                    is_manual: false,
                    mask_w: None,
                    mask_h: None,
                    mask_bits: None,
                },
            ],
        };

        assert!(track.sample_box(0.5).is_none());
        assert!(track.sample_box(3.5).is_none());

        let mid = track.sample_box(2.0).expect("midpoint should be active");
        // Raw midpoint center x = 0.4, width = 0.2 -> +20% padding => width = 0.24, x = 0.28
        assert!((mid.w - 0.24).abs() < 1e-6);
        assert!((mid.x - 0.28).abs() < 1e-6);
        assert!((mid.h - 0.48).abs() < 1e-6);
    }

    #[test]
    fn test_merge_time_windows() {
        let m = merge_time_windows(vec![(5.0, 8.0), (1.0, 3.0), (3.1, 4.5), (7.5, 10.0)], 0.2);
        assert_eq!(m, vec![(1.0, 4.5), (5.0, 10.0)]);
    }

    #[test]
    fn test_mosaic_track_non_destructive_edge_trimming() {
        let mut track = MosaicTrack {
            id: "m_trim".into(),
            name: "人物 #1".into(),
            class_label: Some("person".into()),
            enabled: true,
            style: "blur".into(),
            shape: "rect".into(),
            intensity: 60.0,
            feather: 15.0,
            padding: 0.0,
            solid_color: "#000000".into(),
            start_time: 2.0,
            end_time: 8.0,
            keyframes: vec![
                MosaicKeyframe {
                    time: 2.0,
                    x: 0.1,
                    y: 0.2,
                    w: 0.2,
                    h: 0.3,
                    confidence: 0.95,
                    is_manual: false,
                    mask_w: None,
                    mask_h: None,
                    mask_bits: None,
                },
                MosaicKeyframe {
                    time: 5.0,
                    x: 0.4,
                    y: 0.2,
                    w: 0.2,
                    h: 0.3,
                    confidence: 0.95,
                    is_manual: false,
                    mask_w: None,
                    mask_h: None,
                    mask_bits: None,
                },
                MosaicKeyframe {
                    time: 8.0,
                    x: 0.7,
                    y: 0.2,
                    w: 0.2,
                    h: 0.3,
                    confidence: 0.95,
                    is_manual: false,
                    mask_w: None,
                    mask_h: None,
                    mask_bits: None,
                },
            ],
        };

        // Trim both head & tail inward without mutating keyframes
        track.start_time = 3.5;
        track.end_time = 6.5;
        assert!(track.sample_box(2.5).is_none());
        assert!(track.sample_box(7.5).is_none());
        let mid = track.sample_box(5.0).expect("interior remains active");
        assert!((mid.x - 0.4).abs() < 1e-6);

        // Extend outward beyond tracked keyframes: clamps smoothly to first/last keyframe box
        track.start_time = 0.5;
        track.end_time = 10.0;
        let held_head = track.sample_box(1.0).expect("extended head holds first keyframe");
        assert!((held_head.x - 0.1).abs() < 1e-6);
        let held_tail = track.sample_box(9.0).expect("extended tail holds last keyframe");
        assert!((held_tail.x - 0.7).abs() < 1e-6);
    }
}
