use parking_lot::Mutex;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use tauri::{AppHandle, Emitter};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tract_onnx::prelude::*;

use crate::ai_tracker::{
    compute_frame_signature, decode_rgb_chunk, is_scene_cut, kill_pid, prepare_runnable,
    push_hwaccel_decode_args, AiTrackerState, FrameSignature, TractRunnable,
};
use crate::bins::find_binary;
use crate::mosaic::{
    encode_mask_bits, MosaicKeyframe, NormalizedBox, PromptPoint, SegmentPreviewResult,
    TrackProgressEvent, TrackRequest, TrackResult, MASK_GRID_SIZE,
};

pub const SAM2_IMG_SIZE: usize = 512;
const FEAT_SIDE: usize = 32;
const FEAT_TOKENS: usize = FEAT_SIDE * FEAT_SIDE; // 1024
const MEM_DIM: usize = 64;
const MEM_FRAMES: usize = 7; // 1 conditioning + 6 recent
const MAX_OBJ_PTRS: usize = 16;
const PTR_TOKENS_EACH: usize = 4; // 256 / 64 = 4
const TOTAL_MEM_ROWS: usize = MEM_FRAMES * FEAT_TOKENS + MAX_OBJ_PTRS * PTR_TOKENS_EACH; // 7232

#[derive(Debug, Clone, Deserialize)]
struct Sam2Constants {
    image_size: usize,
    memory_frames: usize,
    image_mean: [f32; 3],
    image_std: [f32; 3],
    memory_temporal_positional_encoding: Vec<Vec<f32>>,
}

struct Sam2Engine {
    dir: PathBuf,
    constants: Sam2Constants,
    vision_encoder: TractRunnable,
    memory_encoder: TractRunnable,
    memory_attention: TractRunnable,
    pointer_tpos: TractRunnable,
    /// Mask decoders keyed by concrete `num_points` (1 = single click/tracked, 2 = box/2-click, ...)
    decoders: Mutex<HashMap<usize, TractRunnable>>,
}

#[derive(Clone)]
struct CachedVisionFeatures {
    input_path: String,
    time_sec_ms: i64,
    feats0: Tensor,
    feats1: Tensor,
    feats2_no_mem: Tensor,
}

static CACHED_SAM2_ENGINE: OnceLock<Mutex<Option<Arc<Sam2Engine>>>> = OnceLock::new();
static CACHED_ANCHOR_VISION: OnceLock<Mutex<Option<CachedVisionFeatures>>> = OnceLock::new();

fn sam2_cache() -> &'static Mutex<Option<Arc<Sam2Engine>>> {
    CACHED_SAM2_ENGINE.get_or_init(|| Mutex::new(None))
}

fn anchor_vision_cache() -> &'static Mutex<Option<CachedVisionFeatures>> {
    CACHED_ANCHOR_VISION.get_or_init(|| Mutex::new(None))
}

pub fn clear_cached_sam2() {
    *sam2_cache().lock() = None;
    *anchor_vision_cache().lock() = None;
}

fn load_onnx_static(path: &Path, prefer_metal: bool) -> Result<TractRunnable, String> {
    let typed = tract_onnx::onnx()
        .with_ignore_value_info(true)
        .with_ignore_output_shapes(true)
        .model_for_path(path)
        .map_err(|e| format!("无法解析 SAM 2.1 模型 {}: {e}", path.display()))?
        .into_typed()
        .map_err(|e| format!("推导 SAM 2.1 维度失败 {}: {e}", path.display()))?
        .into_decluttered()
        .map_err(|e| format!("精简 SAM 2.1 图失败 {}: {e}", path.display()))?;
    let (plan, _) = prepare_runnable(typed, prefer_metal)?;
    Ok(plan)
}

fn load_mask_decoder_for_n(dir: &Path, num_points: usize) -> Result<TractRunnable, String> {
    let path = dir.join("mask_decoder.onnx");
    let mut m = tract_onnx::onnx()
        .with_ignore_value_info(true)
        .with_ignore_output_shapes(true)
        .model_for_path(&path)
        .map_err(|e| format!("无法解析 SAM 2.1 mask_decoder: {e}"))?;
    m.set_input_fact(
        3,
        InferenceFact::dt_shape(f32::datum_type(), tvec!(1, 1, num_points as i64, 2)),
    )
    .map_err(|e| format!("设置 mask_decoder input_points 维度失败: {e}"))?;
    m.set_input_fact(
        4,
        InferenceFact::dt_shape(i32::datum_type(), tvec!(1, 1, num_points as i64)),
    )
    .map_err(|e| format!("设置 mask_decoder input_labels 维度失败: {e}"))?;
    let typed = m
        .into_typed()
        .map_err(|e| format!("推导 mask_decoder 维度失败: {e}"))?
        .into_decluttered()
        .map_err(|e| format!("精简 mask_decoder 失败: {e}"))?;
    let (plan, _) = prepare_runnable(typed, true)?;
    Ok(plan)
}

fn load_sam2_engine(dir: &Path) -> Result<Arc<Sam2Engine>, String> {
    {
        let guard = sam2_cache().lock();
        if let Some(ref eng) = *guard {
            if eng.dir == dir {
                return Ok(eng.clone());
            }
        }
    }

    let const_path = dir.join("constants.json");
    let const_str = std::fs::read_to_string(&const_path)
        .map_err(|e| format!("读取 SAM 2.1 constants.json 失败: {e}"))?;
    let constants: Sam2Constants = serde_json::from_str(&const_str)
        .map_err(|e| format!("解析 SAM 2.1 constants.json 失败: {e}"))?;
    if constants.image_size != SAM2_IMG_SIZE || constants.memory_frames != MEM_FRAMES {
        return Err(format!(
            "SAM 2.1 配置不匹配: image_size={} memory_frames={}",
            constants.image_size, constants.memory_frames
        ));
    }
    if constants.memory_temporal_positional_encoding.len() < MEM_FRAMES {
        return Err("SAM 2.1 时间位置编码表维度不足".into());
    }

    let vision_encoder = load_onnx_static(&dir.join("vision_encoder.onnx"), true)?;
    let memory_encoder = load_onnx_static(&dir.join("memory_encoder.onnx"), true)?;
    let memory_attention = load_onnx_static(&dir.join("memory_attention.onnx"), true)?;
    // pointer_tpos is tiny (33 KB); CPU takes <0.05ms with zero GPU dispatch overhead
    let pointer_tpos = load_onnx_static(&dir.join("pointer_tpos.onnx"), false)?;
    let dec1 = load_mask_decoder_for_n(dir, 1)?;
    let dec2 = load_mask_decoder_for_n(dir, 2)?;

    let mut decoders = HashMap::new();
    decoders.insert(1, dec1);
    decoders.insert(2, dec2);

    let engine = Arc::new(Sam2Engine {
        dir: dir.to_path_buf(),
        constants,
        vision_encoder,
        memory_encoder,
        memory_attention,
        pointer_tpos,
        decoders: Mutex::new(decoders),
    });
    *sam2_cache().lock() = Some(engine.clone());
    Ok(engine)
}

impl Sam2Engine {
    fn decoder_for_n(&self, num_points: usize) -> Result<TractRunnable, String> {
        let n = num_points.max(1);
        if let Some(plan) = self.decoders.lock().get(&n) {
            return Ok(plan.clone());
        }
        let plan = load_mask_decoder_for_n(&self.dir, n)?;
        self.decoders.lock().insert(n, plan.clone());
        Ok(plan)
    }

    fn rgb512_to_tensor(&self, rgb: &[u8]) -> Result<Tensor, String> {
        let expected = SAM2_IMG_SIZE * SAM2_IMG_SIZE * 3;
        if rgb.len() < expected {
            return Err("SAM 2.1 输入帧字节不足".into());
        }
        let plane = SAM2_IMG_SIZE * SAM2_IMG_SIZE;
        let mean = self.constants.image_mean;
        let inv_std = [
            1.0 / (255.0 * self.constants.image_std[0]),
            1.0 / (255.0 * self.constants.image_std[1]),
            1.0 / (255.0 * self.constants.image_std[2]),
        ];
        let mean_div_std = [
            mean[0] / self.constants.image_std[0],
            mean[1] / self.constants.image_std[1],
            mean[2] / self.constants.image_std[2],
        ];
        let mut chw = vec![0.0_f32; 3 * plane];
        let (r_ch, rest) = chw.split_at_mut(plane);
        let (g_ch, b_ch) = rest.split_at_mut(plane);
        for i in 0..plane {
            let p = i * 3;
            r_ch[i] = rgb[p] as f32 * inv_std[0] - mean_div_std[0];
            g_ch[i] = rgb[p + 1] as f32 * inv_std[1] - mean_div_std[1];
            b_ch[i] = rgb[p + 2] as f32 * inv_std[2] - mean_div_std[2];
        }
        Tensor::from_shape(&[1, 3, SAM2_IMG_SIZE, SAM2_IMG_SIZE], &chw)
            .map_err(|e| format!("构造 SAM 2.1 图像张量失败: {e}"))
    }

    fn run_vision(&self, rgb512: &[u8]) -> Result<(Tensor, Tensor, Tensor, Tensor, Tensor), String> {
        let input = self.rgb512_to_tensor(rgb512)?;
        let mut outs = self
            .vision_encoder
            .run(tvec!(input.into()))
            .map_err(|e| format!("SAM 2.1 图像编码推理失败: {e}"))?;
        if outs.len() < 5 {
            return Err(format!("SAM 2.1 vision_encoder 输出数量异常: {}", outs.len()));
        }
        let vision_pos = outs.pop().unwrap().into_tensor();
        let feats2_no_mem = outs.pop().unwrap().into_tensor();
        let feats2 = outs.pop().unwrap().into_tensor();
        let feats1 = outs.pop().unwrap().into_tensor();
        let feats0 = outs.pop().unwrap().into_tensor();
        Ok((feats0, feats1, feats2, feats2_no_mem, vision_pos))
    }

    fn run_decoder(
        &self,
        feats0: &Tensor,
        feats1: &Tensor,
        feats2_cond: &Tensor,
        points_xy: &[(f32, f32)],
        labels: &[i32],
    ) -> Result<(Tensor, f32, f32, Vec<f32>), String> {
        let n = points_xy.len().max(1);
        let plan = self.decoder_for_n(n)?;
        let mut pts_flat = Vec::with_capacity(n * 2);
        for &(x, y) in points_xy {
            pts_flat.push(x);
            pts_flat.push(y);
        }
        let pts_t = Tensor::from_shape(&[1, 1, n, 2], &pts_flat)
            .map_err(|e| format!("构造 prompt points 张量失败: {e}"))?;
        let lbl_t = Tensor::from_shape(&[1, 1, n], labels)
            .map_err(|e| format!("构造 prompt labels 张量失败: {e}"))?;

        let mut outs = plan
            .run(tvec!(
                feats0.clone().into(),
                feats1.clone().into(),
                feats2_cond.clone().into(),
                pts_t.into(),
                lbl_t.into(),
            ))
            .map_err(|e| format!("SAM 2.1 掩码解码推理失败: {e}"))?;
        if outs.len() < 5 {
            return Err("SAM 2.1 mask_decoder 输出不足".into());
        }
        let obj_ptr_t = outs.pop().unwrap().into_tensor();
        let obj_score_t = outs.pop().unwrap().into_tensor();
        let iou_t = outs.pop().unwrap().into_tensor();
        let high_res_mask = outs.pop().unwrap().into_tensor();

        let iou = iou_t
            .try_as_plain_ram()
            .and_then(|p| p.as_slice::<f32>())
            .ok()
            .and_then(|s| s.first().copied())
            .unwrap_or(0.0);
        let obj_logit = obj_score_t
            .try_as_plain_ram()
            .and_then(|p| p.as_slice::<f32>())
            .ok()
            .and_then(|s| s.first().copied())
            .unwrap_or(0.0);
        let obj_ptr = obj_ptr_t
            .try_as_plain_ram()
            .and_then(|p| p.as_slice::<f32>())
            .map_err(|e| format!("读取 object_pointer 失败: {e}"))?
            .to_vec();
        Ok((high_res_mask, iou, obj_logit, obj_ptr))
    }

    fn run_memory_encoder(
        &self,
        feats2: &Tensor,
        high_res_mask: &Tensor,
        obj_logit: f32,
        binarize: bool,
    ) -> Result<(Vec<f32>, Vec<f32>), String> {
        let score_t = Tensor::from_shape(&[1, 1], &[obj_logit])
            .map_err(|e| format!("构造 object_score_logits 失败: {e}"))?;
        let bin_t = Tensor::from_shape(&[], &[if binarize { 1.0_f32 } else { 0.0_f32 }])
            .map_err(|e| format!("构造 binarize 标量失败: {e}"))?;

        let mut outs = self
            .memory_encoder
            .run(tvec!(
                feats2.clone().into(),
                high_res_mask.clone().into(),
                score_t.into(),
                bin_t.into(),
            ))
            .map_err(|e| format!("SAM 2.1 记忆编码失败: {e}"))?;
        if outs.len() < 2 {
            return Err("SAM 2.1 memory_encoder 输出不足".into());
        }
        let mem_pos_t = outs.pop().unwrap().into_tensor();
        let mem_pos = mem_pos_t
            .try_as_plain_ram()
            .and_then(|p| p.as_slice::<f32>())
            .map_err(|e| format!("读取 memory_pos 失败: {e}"))?
            .to_vec();
        let mem_tok_t = outs.pop().unwrap().into_tensor();
        let mem_tokens = mem_tok_t
            .try_as_plain_ram()
            .and_then(|p| p.as_slice::<f32>())
            .map_err(|e| format!("读取 memory_tokens 失败: {e}"))?
            .to_vec();
        Ok((mem_tokens, mem_pos))
    }

    fn run_pointer_tpos(&self, diffs: &[f32; MAX_OBJ_PTRS]) -> Result<Vec<f32>, String> {
        let diff_t = Tensor::from_shape(&[MAX_OBJ_PTRS], diffs)
            .map_err(|e| format!("构造 pointer_tpos 输入失败: {e}"))?;
        let mut outs = self
            .pointer_tpos
            .run(tvec!(diff_t.into()))
            .map_err(|e| format!("SAM 2.1 pointer_tpos 推理失败: {e}"))?;
        let out_t = outs
            .pop()
            .ok_or_else(|| "pointer_tpos 无输出".to_string())?
            .into_tensor();
        let out = out_t
            .try_as_plain_ram()
            .and_then(|p| p.as_slice::<f32>())
            .map_err(|e| format!("读取 pointer_pos 失败: {e}"))?
            .to_vec();
        Ok(out)
    }

    fn run_memory_attention(
        &self,
        feats2: &Tensor,
        vision_pos_embed: &Tensor,
        memory: Vec<f32>,
        memory_pos: Vec<f32>,
    ) -> Result<Tensor, String> {
        let cur_feats = transpose_c_hw_to_hw_1_c(feats2)?;
        let cur_pos = transpose_c_hw_to_hw_1_c(vision_pos_embed)?;
        let mem_t = Tensor::from_shape(&[TOTAL_MEM_ROWS, 1, MEM_DIM], &memory)
            .map_err(|e| format!("构造 memory 张量失败: {e}"))?;
        let mem_pos_t = Tensor::from_shape(&[TOTAL_MEM_ROWS, 1, MEM_DIM], &memory_pos)
            .map_err(|e| format!("构造 memory_pos 张量失败: {e}"))?;

        let mut outs = self
            .memory_attention
            .run(tvec!(
                cur_feats.into(),
                cur_pos.into(),
                mem_t.into(),
                mem_pos_t.into(),
            ))
            .map_err(|e| format!("SAM 2.1 记忆注意力推理失败: {e}"))?;
        Ok(outs
            .pop()
            .ok_or_else(|| "memory_attention 无输出".to_string())?
            .into_tensor())
    }
}

/// Transpose `[1, 256, 32, 32]` (NCHW) into `[1024, 1, 256]` (HW, 1, C) for `memory_attention`.
fn transpose_c_hw_to_hw_1_c(t: &Tensor) -> Result<Tensor, String> {
    let plain = t
        .try_as_plain_ram()
        .map_err(|e| format!("读取 feats2 plain 失败: {e}"))?;
    let src = plain
        .as_slice::<f32>()
        .map_err(|e| format!("读取 feats2 切片失败: {e}"))?;
    let c_dim = 256usize;
    if src.len() < c_dim * FEAT_TOKENS {
        return Err(format!("feats2 长度异常: {}", src.len()));
    }
    let mut dst = vec![0.0_f32; FEAT_TOKENS * c_dim];
    for c in 0..c_dim {
        let c_off = c * FEAT_TOKENS;
        for hw in 0..FEAT_TOKENS {
            dst[hw * c_dim + c] = src[c_off + hw];
        }
    }
    Tensor::from_shape(&[FEAT_TOKENS, 1, c_dim], &dst)
        .map_err(|e| format!("构造 [1024,1,256] 张量失败: {e}"))
}

#[derive(Clone)]
struct MemoryEntry {
    tokens: Vec<f32>, // 1024 * 64
    pos: Vec<f32>,    // 1024 * 64
}

#[derive(Clone)]
struct PointerEntry {
    frame_idx: usize,
    ptr: Vec<f32>, // 256
}

struct Sam2MemoryBank {
    cond_mem: MemoryEntry,
    recent_mems: Vec<MemoryEntry>,
    cond_ptr: PointerEntry,
    recent_ptrs: Vec<PointerEntry>,
}

impl Sam2MemoryBank {
    fn new(cond_tokens: Vec<f32>, cond_pos: Vec<f32>, cond_ptr: Vec<f32>) -> Self {
        Self {
            cond_mem: MemoryEntry {
                tokens: cond_tokens,
                pos: cond_pos,
            },
            recent_mems: Vec::with_capacity(8),
            cond_ptr: PointerEntry {
                frame_idx: 0,
                ptr: cond_ptr,
            },
            recent_ptrs: Vec::with_capacity(20),
        }
    }

    fn push(&mut self, frame_idx: usize, tokens: Vec<f32>, pos: Vec<f32>, ptr: Vec<f32>) {
        self.recent_mems.push(MemoryEntry { tokens, pos });
        if self.recent_mems.len() > MEM_FRAMES - 1 {
            self.recent_mems.remove(0);
        }
        self.recent_ptrs.push(PointerEntry { frame_idx, ptr });
        if self.recent_ptrs.len() > MAX_OBJ_PTRS - 1 {
            self.recent_ptrs.remove(0);
        }
    }

    /// Assemble fixed-shape `[7232, 1, 64]` `memory` & `memory_pos` tensors matching SAM 2.1 spec:
    /// - Slot 0: conditioning frame memory (uses temporal PE row 6)
    /// - Slots 1..6: up to 6 most recent tracked frames (`k = 1..6` frames back -> row `k - 1`),
    ///   padded by duplicating the most recent available memory
    /// - Tail 64 rows: 16 object pointers (conditioning + up to 15 most recent) split into 4×64
    ///   tokens each, with `pointer_tpos` temporal positional embeddings.
    fn assemble(&self, engine: &Sam2Engine, current_frame_idx: usize) -> Result<(Vec<f32>, Vec<f32>), String> {
        let mut mem = Vec::with_capacity(TOTAL_MEM_ROWS * MEM_DIM);
        let mut mem_pos = Vec::with_capacity(TOTAL_MEM_ROWS * MEM_DIM);
        let tpos_table = &engine.constants.memory_temporal_positional_encoding;

        let push_spatial_block = |mem: &mut Vec<f32>,
                                  mem_pos: &mut Vec<f32>,
                                  entry: &MemoryEntry,
                                  tpos_row: &[f32]| {
            mem.extend_from_slice(&entry.tokens);
            for hw in 0..FEAT_TOKENS {
                let off = hw * MEM_DIM;
                for c in 0..MEM_DIM {
                    mem_pos.push(entry.pos[off + c] + tpos_row[c]);
                }
            }
        };

        // Block 0: conditioning memory uses row 6
        push_spatial_block(&mut mem, &mut mem_pos, &self.cond_mem, &tpos_table[MEM_FRAMES - 1]);

        // Blocks 1..6: most recent tracked memories (most recent = k=1 -> row 0, ..., oldest = k=6 -> row 5)
        let pad_mem = self.recent_mems.last().unwrap_or(&self.cond_mem);
        let n_rec = self.recent_mems.len();
        for slot in 0..(MEM_FRAMES - 1) {
            // slot 0 -> k=1 (newest recent), slot 5 -> k=6 (oldest recent)
            let entry = if slot < n_rec {
                &self.recent_mems[n_rec - 1 - slot]
            } else {
                pad_mem
            };
            push_spatial_block(&mut mem, &mut mem_pos, entry, &tpos_table[slot]);
        }

        // 16 object pointers: slot 0 = conditioning pointer, slots 1..15 = recent pointers (newest first)
        let mut selected_ptrs: Vec<&PointerEntry> = Vec::with_capacity(MAX_OBJ_PTRS);
        selected_ptrs.push(&self.cond_ptr);
        for p in self.recent_ptrs.iter().rev() {
            if selected_ptrs.len() >= MAX_OBJ_PTRS {
                break;
            }
            selected_ptrs.push(p);
        }
        let pad_ptr = self.recent_ptrs.last().unwrap_or(&self.cond_ptr);
        while selected_ptrs.len() < MAX_OBJ_PTRS {
            selected_ptrs.push(pad_ptr);
        }

        let denom = ((current_frame_idx + 1).min(MAX_OBJ_PTRS).saturating_sub(1)).max(1) as f32;
        let mut norm_diffs = [0.0_f32; MAX_OBJ_PTRS];
        for (i, p) in selected_ptrs.iter().enumerate() {
            let diff = current_frame_idx.saturating_sub(p.frame_idx) as f32;
            norm_diffs[i] = (diff / denom).clamp(0.0, 1.0);
        }
        let ptr_tpos = engine.run_pointer_tpos(&norm_diffs)?;

        for (i, p) in selected_ptrs.iter().enumerate() {
            // Each 256-dim pointer splits into 4 tokens of 64 dims
            mem.extend_from_slice(&p.ptr[..PTR_TOKENS_EACH * MEM_DIM]);
            let tpos_slice = &ptr_tpos[i * MEM_DIM..(i + 1) * MEM_DIM];
            for _ in 0..PTR_TOKENS_EACH {
                mem_pos.extend_from_slice(tpos_slice);
            }
        }

        debug_assert_eq!(mem.len(), TOTAL_MEM_ROWS * MEM_DIM);
        debug_assert_eq!(mem_pos.len(), TOTAL_MEM_ROWS * MEM_DIM);
        Ok((mem, mem_pos))
    }
}

/// Extract tight normalized bounding box + compact `64×64` bitpacked silhouette mask from
/// SAM 2.1's `[1, 1, 512, 512]` logit map. Returns `None` if fewer than `min_pixels` are positive.
pub fn extract_box_and_mask_from_logits(
    high_res_mask: &Tensor,
    min_pixels: usize,
) -> Option<(NormalizedBox, String, usize)> {
    let plain = high_res_mask.try_as_plain_ram().ok()?;
    let logits = plain.as_slice::<f32>().ok()?;
    if logits.len() < SAM2_IMG_SIZE * SAM2_IMG_SIZE {
        return None;
    }

    let mut min_x = SAM2_IMG_SIZE;
    let mut min_y = SAM2_IMG_SIZE;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut pos_count = 0usize;

    for y in 0..SAM2_IMG_SIZE {
        let row = y * SAM2_IMG_SIZE;
        for x in 0..SAM2_IMG_SIZE {
            if logits[row + x] > 0.0 {
                pos_count += 1;
                if x < min_x {
                    min_x = x;
                }
                if x > max_x {
                    max_x = x;
                }
                if y < min_y {
                    min_y = y;
                }
                if y > max_y {
                    max_y = y;
                }
            }
        }
    }

    if pos_count < min_pixels || max_x <= min_x || max_y <= min_y {
        return None;
    }

    let bw = (max_x - min_x + 1) as f64;
    let bh = (max_y - min_y + 1) as f64;
    let norm_box = NormalizedBox {
        x: (min_x as f64 / SAM2_IMG_SIZE as f64).clamp(0.0, 0.995),
        y: (min_y as f64 / SAM2_IMG_SIZE as f64).clamp(0.0, 0.995),
        w: (bw / SAM2_IMG_SIZE as f64).clamp(0.005, 1.0),
        h: (bh / SAM2_IMG_SIZE as f64).clamp(0.005, 1.0),
    }
    .clamped();

    // Downsample cropped silhouette inside [min_x..=max_x, min_y..=max_y] into 64×64 grid
    let mut grid = vec![0u8; MASK_GRID_SIZE * MASK_GRID_SIZE];
    for gy in 0..MASK_GRID_SIZE {
        let sy = min_y as f64 + ((gy as f64 + 0.5) / MASK_GRID_SIZE as f64) * bh;
        let iy = (sy.floor() as usize).clamp(min_y, max_y);
        let row = iy * SAM2_IMG_SIZE;
        for gx in 0..MASK_GRID_SIZE {
            let sx = min_x as f64 + ((gx as f64 + 0.5) / MASK_GRID_SIZE as f64) * bw;
            let ix = (sx.floor() as usize).clamp(min_x, max_x);
            if logits[row + ix] > 0.0 {
                grid[gy * MASK_GRID_SIZE + gx] = 1;
            }
        }
    }

    let mask_bits = encode_mask_bits(&grid);
    Some((norm_box, mask_bits, pos_count))
}

fn build_prompt_tensors(
    points: Option<&[PromptPoint]>,
    box_opt: Option<NormalizedBox>,
) -> (Vec<(f32, f32)>, Vec<i32>) {
    let mut pts = Vec::new();
    let mut lbls = Vec::new();
    if let Some(b) = box_opt {
        let bc = b.clamped();
        pts.push(((bc.x * SAM2_IMG_SIZE as f64) as f32, (bc.y * SAM2_IMG_SIZE as f64) as f32));
        lbls.push(2); // top-left corner of box
        pts.push((
            ((bc.x + bc.w) * SAM2_IMG_SIZE as f64) as f32,
            ((bc.y + bc.h) * SAM2_IMG_SIZE as f64) as f32,
        ));
        lbls.push(3); // bottom-right corner of box
    }
    if let Some(ps) = points {
        for p in ps {
            pts.push((
                (p.x.clamp(0.0, 1.0) * SAM2_IMG_SIZE as f64) as f32,
                (p.y.clamp(0.0, 1.0) * SAM2_IMG_SIZE as f64) as f32,
            ));
            lbls.push(if p.label <= 0 { 0 } else { 1 });
        }
    }
    if pts.is_empty() {
        pts.push((0.0, 0.0));
        lbls.push(-1);
    }
    (pts, lbls)
}

#[inline]
fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// Decode a single frame at `time_sec` into exact `512×512` RGB24 for SAM 2.1.
async fn decode_single_frame_512(input_path: &str, time_sec: f64) -> Result<Vec<u8>, String> {
    let ffmpeg =
        find_binary("ffmpeg").ok_or_else(|| "未找到 ffmpeg，无法解码视频帧".to_string())?;
    let t = time_sec.max(0.0);
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
    ];
    push_hwaccel_decode_args(&mut args);
    if t > 0.001 {
        args.extend(["-ss".into(), format!("{t:.6}")]);
    }
    args.extend([
        "-i".into(),
        input_path.to_string(),
        "-an".into(),
        "-sn".into(),
        "-dn".into(),
        "-vframes".into(),
        "1".into(),
        "-vf".into(),
        format!("scale={SAM2_IMG_SIZE}:{SAM2_IMG_SIZE}:flags=bilinear"),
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
        .map_err(|e| format!("启动 ffmpeg 解码 SAM 2.1 帧失败: {e}"))?;
    let expected = SAM2_IMG_SIZE * SAM2_IMG_SIZE * 3;
    if !out.status.success() || out.stdout.len() < expected {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("解码 SAM 2.1 帧失败: {}", err.trim()));
    }
    Ok(out.stdout[..expected].to_vec())
}

/// Instant Click-to-Segment / Box-to-Segment preview on the anchor frame.
/// Caches `vision_encoder` features per `(input_path, time_sec)` so subsequent refinement clicks
/// run ONLY `mask_decoder` in ~8 ms on Apple Metal GPU!
pub async fn sam2_segment_frame(
    sam2_dir: &Path,
    input_path: &str,
    time_sec: f64,
    points: Vec<PromptPoint>,
    box_opt: Option<NormalizedBox>,
) -> Result<SegmentPreviewResult, String> {
    let time_ms = (time_sec.max(0.0) * 1000.0).round() as i64;
    let cached = {
        let guard = anchor_vision_cache().lock();
        guard
            .as_ref()
            .filter(|c| c.input_path == input_path && (c.time_sec_ms - time_ms).abs() <= 15)
            .cloned()
    };

    let rgb_opt = if cached.is_none() {
        Some(decode_single_frame_512(input_path, time_sec).await?)
    } else {
        None
    };

    let dir = sam2_dir.to_path_buf();
    let in_path = input_path.to_string();

    tokio::task::spawn_blocking(move || {
        let engine = load_sam2_engine(&dir)?;
        let feats = if let Some(c) = cached {
            c
        } else {
            let rgb = rgb_opt.unwrap();
            let (f0, f1, _f2, f2_no_mem, _vpos) = engine.run_vision(&rgb)?;
            let c = CachedVisionFeatures {
                input_path: in_path,
                time_sec_ms: time_ms,
                feats0: f0,
                feats1: f1,
                feats2_no_mem: f2_no_mem,
            };
            *anchor_vision_cache().lock() = Some(c.clone());
            c
        };

        let pts_slice = if points.is_empty() {
            None
        } else {
            Some(points.as_slice())
        };
        let (pts_xy, lbls) = build_prompt_tensors(pts_slice, box_opt);
        let (high_res_mask, iou, obj_logit, _ptr) = engine.run_decoder(
            &feats.feats0,
            &feats.feats1,
            &feats.feats2_no_mem,
            &pts_xy,
            &lbls,
        )?;

        let (norm_box, mask_bits, _count) = extract_box_and_mask_from_logits(&high_res_mask, 8)
            .ok_or_else(|| "未能在该位置分割出有效物体，请换个位置点击或扩大框选".to_string())?;

        Ok(SegmentPreviewResult {
            r#box: norm_box,
            mask_w: MASK_GRID_SIZE as u32,
            mask_h: MASK_GRID_SIZE as u32,
            mask_bits,
            iou: iou as f64,
            object_score: sigmoid(obj_logit) as f64,
        })
    })
    .await
    .map_err(|e| format!("SAM 2.1 分割线程异常: {e}"))?
}

/// Run full **SAM 2.1 Hiera-Tiny** video object tracking with 7-frame spatial memory bank,
/// 16 object pointers, built-in occlusion recovery, scene-cut detection, and per-frame
/// 64×64 pixel-accurate silhouette masks — forward (and optionally backward) from `anchor_time`.
pub async fn sam2_track_object(
    app: &AppHandle,
    tracker_state: &AiTrackerState,
    sam2_dir: &Path,
    req: TrackRequest,
) -> Result<TrackResult, String> {
    let started = std::time::Instant::now();
    let ffmpeg =
        find_binary("ffmpeg").ok_or_else(|| "未找到 ffmpeg，无法执行 SAM 2.1 追踪".to_string())?;
    tracker_state.cancel_flag.store(false, Ordering::SeqCst);

    let dir_buf = sam2_dir.to_path_buf();
    let engine = tokio::task::spawn_blocking(move || load_sam2_engine(&dir_buf))
        .await
        .map_err(|e| format!("加载 SAM 2.1 引擎线程异常: {e}"))??;

    // 10 FPS full SAM 2.1 memory tracking (~1s per video second on Apple Metal GPU) with smooth
    // 60 FPS keyframe interpolation during live preview and export!
    let sample_fps = req.sample_fps.clamp(6.0, 15.0);
    let max_dur = req.max_duration_sec.clamp(2.0, 600.0);
    let anchor_time = req.anchor_time.max(0.0);
    let frame_bytes = SAM2_IMG_SIZE * SAM2_IMG_SIZE * 3;
    let prompt_pts = req.prompt_points.clone();
    let prompt_box = if prompt_pts.as_ref().map(|v| !v.is_empty()).unwrap_or(false) {
        None
    } else {
        Some(req.initial_box.clamped())
    };
    let (seed_pts_xy, seed_lbls) = build_prompt_tensors(prompt_pts.as_deref(), prompt_box);

    // -----------------------------------------------------------------------
    // 1. FORWARD PASS (streaming ffmpeg 512×512 RGB24 pipe from anchor_time)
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
            message: "[SAM 2.1] 正在向后记忆追踪物体轮廓...".into(),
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
        format!("fps={sample_fps:.4},scale={SAM2_IMG_SIZE}:{SAM2_IMG_SIZE}:flags=bilinear"),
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
        .map_err(|e| format!("启动 SAM 2.1 前向解码流失败: {e}"))?;
    *tracker_state.active_pid.lock() = child.id();
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "无法读取 ffmpeg 输出流".to_string())?;

    let mut anchor_rgb: Option<Vec<u8>> = None;
    let mut fwd_bank: Option<Sam2MemoryBank> = None;
    let mut cond_init_cache: Option<(Vec<f32>, Vec<f32>, Vec<f32>, MosaicKeyframe)> = None;
    let mut prev_sig: Option<FrameSignature> = None;
    let mut forward_kfs: Vec<MosaicKeyframe> = Vec::new();
    let mut lost_streak = 0usize;
    let mut stop_reason_fwd = "end_of_video".to_string();
    let mut total_frames = 0usize;
    let mut fwd_idx = 0usize;
    // Allow ~1.4s of temporary occlusion so SAM 2.1 memory bank can automatically re-acquire!
    let max_lost_streak = ((sample_fps * 1.4).round() as usize).clamp(8, 18);

    let mut buf = vec![0u8; frame_bytes];
    loop {
        if tracker_state.cancel_flag.load(Ordering::SeqCst) {
            if let Some(pid) = *tracker_state.active_pid.lock() {
                kill_pid(pid);
            }
            let _ = child.wait().await;
            *tracker_state.active_pid.lock() = None;
            let _ = app.emit(
                "ai-track-progress",
                TrackProgressEvent {
                    status: "cancelled".into(),
                    phase: "forward".into(),
                    current_time: anchor_time + fwd_idx as f64 / sample_fps,
                    frames_processed: total_frames,
                    confidence: 0.0,
                    message: "追踪已取消".into(),
                },
            );
            return Err("追踪已取消".into());
        }

        let mut read_total = 0usize;
        while read_total < frame_bytes {
            match stdout.read(&mut buf[read_total..]).await {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(_) => break,
            }
        }
        if read_total < frame_bytes {
            break;
        }

        let frame_time = anchor_time + fwd_idx as f64 / sample_fps;
        let cur_sig = compute_frame_signature(&buf, SAM2_IMG_SIZE, SAM2_IMG_SIZE);

        if fwd_idx == 0 {
            anchor_rgb = Some(buf.clone());
            prev_sig = Some(cur_sig);
            let eng = engine.clone();
            let frame_copy = buf.clone();
            let pts_c = seed_pts_xy.clone();
            let lbls_c = seed_lbls.clone();

            let (cond_toks, cond_pos, cond_ptr, kf0) = tokio::task::spawn_blocking(move || {
                let (f0, f1, f2, f2_no_mem, _vpos) = eng.run_vision(&frame_copy)?;
                let (hmask, iou, obj_logit, ptr) =
                    eng.run_decoder(&f0, &f1, &f2_no_mem, &pts_c, &lbls_c)?;
                let (mtoks, mpos) = eng.run_memory_encoder(&f2, &hmask, obj_logit, true)?;
                let (b, mask_bits, _) = extract_box_and_mask_from_logits(&hmask, 6)
                    .unwrap_or((req.initial_box.clamped(), String::new(), 0));
                let kf = MosaicKeyframe {
                    time: anchor_time,
                    x: b.x,
                    y: b.y,
                    w: b.w,
                    h: b.h,
                    confidence: (iou.clamp(0.0, 1.0) * sigmoid(obj_logit)) as f64,
                    is_manual: true,
                    mask_w: if mask_bits.is_empty() {
                        None
                    } else {
                        Some(MASK_GRID_SIZE as u32)
                    },
                    mask_h: if mask_bits.is_empty() {
                        None
                    } else {
                        Some(MASK_GRID_SIZE as u32)
                    },
                    mask_bits: if mask_bits.is_empty() {
                        None
                    } else {
                        Some(mask_bits)
                    },
                };
                Ok::<_, String>((mtoks, mpos, ptr, kf))
            })
            .await
            .map_err(|e| format!("SAM 2.1 首帧线程异常: {e}"))??;

            fwd_bank = Some(Sam2MemoryBank::new(
                cond_toks.clone(),
                cond_pos.clone(),
                cond_ptr.clone(),
            ));
            cond_init_cache = Some((cond_toks, cond_pos, cond_ptr, kf0.clone()));
            forward_kfs.push(kf0);
            total_frames += 1;
            fwd_idx += 1;
            continue;
        }

        if req.stop_on_scene_cut {
            if let Some(ref ps) = prev_sig {
                if is_scene_cut(ps, &cur_sig, false) {
                    stop_reason_fwd = "scene_cut".into();
                    break;
                }
            }
        }
        prev_sig = Some(cur_sig);

        let eng = engine.clone();
        let frame_copy = buf.clone();
        let mut bank = fwd_bank.take().unwrap();
        let step_num = fwd_idx;

        let (bank_back, step_res) = tokio::task::spawn_blocking(move || {
            let res = (|| -> Result<Option<(NormalizedBox, String, f64)>, String> {
                let (f0, f1, f2, _f2_no_mem, vpos) = eng.run_vision(&frame_copy)?;
                let (mem, mem_pos) = bank.assemble(&eng, step_num)?;
                let cond_feats = eng.run_memory_attention(&f2, &vpos, mem, mem_pos)?;
                let (hmask, iou, obj_logit, ptr) =
                    eng.run_decoder(&f0, &f1, &cond_feats, &[(0.0, 0.0)], &[-1])?;
                let (mtoks, mpos) = eng.run_memory_encoder(&f2, &hmask, obj_logit, false)?;
                bank.push(step_num, mtoks, mpos, ptr);

                let obj_prob = sigmoid(obj_logit);
                if obj_logit <= 0.0 || obj_prob < 0.45 {
                    return Ok(None);
                }
                if let Some((b, mask_bits, _cnt)) = extract_box_and_mask_from_logits(&hmask, 10) {
                    let conf = (iou.clamp(0.0, 1.0) * obj_prob) as f64;
                    Ok(Some((b, mask_bits, conf)))
                } else {
                    Ok(None)
                }
            })();
            (bank, res)
        })
        .await
        .map_err(|e| format!("SAM 2.1 前向追踪线程异常: {e}"))?;

        fwd_bank = Some(bank_back);
        let step_opt = step_res?;

        if let Some((b, mask_bits, conf)) = step_opt {
            lost_streak = 0;
            forward_kfs.push(MosaicKeyframe {
                time: frame_time,
                x: b.x,
                y: b.y,
                w: b.w,
                h: b.h,
                confidence: conf,
                is_manual: false,
                mask_w: Some(MASK_GRID_SIZE as u32),
                mask_h: Some(MASK_GRID_SIZE as u32),
                mask_bits: Some(mask_bits),
            });
            if fwd_idx % 3 == 0 {
                let _ = app.emit(
                    "ai-track-progress",
                    TrackProgressEvent {
                        status: "running".into(),
                        phase: "forward".into(),
                        current_time: frame_time,
                        frames_processed: total_frames,
                        confidence: conf,
                        message: format!(
                            "[SAM 2.1] 向后记忆追踪中... 已处理 {} 帧 (置信度 {:.0}%)",
                            total_frames,
                            conf * 100.0
                        ),
                    },
                );
            }
        } else {
            lost_streak += 1;
            if lost_streak >= max_lost_streak {
                stop_reason_fwd = "exited_frame".into();
                break;
            }
        }

        total_frames += 1;
        fwd_idx += 1;
    }

    if let Some(pid) = *tracker_state.active_pid.lock() {
        kill_pid(pid);
    }
    let _ = child.wait().await;
    *tracker_state.active_pid.lock() = None;

    // -----------------------------------------------------------------------
    // 2. BACKWARD PASS (reverse chunk decoding into independent SAM 2.1 memory bank)
    // -----------------------------------------------------------------------
    let mut backward_kfs: Vec<MosaicKeyframe> = Vec::new();
    let mut stop_reason_bwd: Option<String> = None;

    if req.direction == "bidirectional" && anchor_time > 0.08 {
        if let (Some(a_rgb), Some((cond_toks, cond_pos, cond_ptr, _))) =
            (anchor_rgb.as_ref(), cond_init_cache.as_ref())
        {
            let _ = app.emit(
                "ai-track-progress",
                TrackProgressEvent {
                    status: "running".into(),
                    phase: "backward".into(),
                    current_time: anchor_time,
                    frames_processed: total_frames,
                    confidence: 1.0,
                    message: "[SAM 2.1] 正在向前追溯物体入画时间...".into(),
                },
            );

            let mut bwd_bank = Sam2MemoryBank::new(
                cond_toks.clone(),
                cond_pos.clone(),
                cond_ptr.clone(),
            );
            let mut bwd_prev_sig = compute_frame_signature(a_rgb, SAM2_IMG_SIZE, SAM2_IMG_SIZE);
            let mut bwd_lost = 0usize;
            let bwd_max_lost = ((sample_fps * 0.9).round() as usize).clamp(5, 10);
            let bwd_min_time = (anchor_time - max_dur).max(0.0);
            let chunk_sec = 4.0_f64;
            let mut cursor_end = anchor_time;
            let mut bwd_step = 0usize;
            let mut reason = "start_of_video".to_string();

            'bwd_outer: while cursor_end > bwd_min_time + 0.04 {
                if tracker_state.cancel_flag.load(Ordering::SeqCst) {
                    return Err("追踪已取消".into());
                }
                let chunk_start = (cursor_end - chunk_sec).max(bwd_min_time);
                let chunk_dur = cursor_end - chunk_start;
                if chunk_dur < 0.04 {
                    break;
                }

                let frames = decode_rgb_chunk(
                    &ffmpeg,
                    &req.input_path,
                    chunk_start,
                    chunk_dur,
                    sample_fps,
                    SAM2_IMG_SIZE,
                    SAM2_IMG_SIZE,
                    &tracker_state.active_pid,
                    &tracker_state.cancel_flag,
                )
                .await?;

                if frames.is_empty() {
                    break;
                }

                for (ft, rgb_frame) in frames.into_iter().rev() {
                    if ft >= anchor_time - 0.02 {
                        continue;
                    }
                    if tracker_state.cancel_flag.load(Ordering::SeqCst) {
                        return Err("追踪已取消".into());
                    }

                    let sig = compute_frame_signature(&rgb_frame, SAM2_IMG_SIZE, SAM2_IMG_SIZE);
                    if req.stop_on_scene_cut && is_scene_cut(&bwd_prev_sig, &sig, true) {
                        reason = "scene_cut".into();
                        break 'bwd_outer;
                    }
                    bwd_prev_sig = sig;
                    bwd_step += 1;

                    let eng = engine.clone();
                    let cur_step = bwd_step;
                    let mut bank_moved = bwd_bank;
                    let (bank_back, step_res) = tokio::task::spawn_blocking(move || {
                        let res = (|| -> Result<Option<(NormalizedBox, String, f64)>, String> {
                            let (f0, f1, f2, _f2_no_mem, vpos) = eng.run_vision(&rgb_frame)?;
                            let (mem, mem_pos) = bank_moved.assemble(&eng, cur_step)?;
                            let cond_feats =
                                eng.run_memory_attention(&f2, &vpos, mem, mem_pos)?;
                            let (hmask, iou, obj_logit, ptr) =
                                eng.run_decoder(&f0, &f1, &cond_feats, &[(0.0, 0.0)], &[-1])?;
                            let (mtoks, mpos) =
                                eng.run_memory_encoder(&f2, &hmask, obj_logit, false)?;
                            bank_moved.push(cur_step, mtoks, mpos, ptr);

                            let obj_prob = sigmoid(obj_logit);
                            if obj_logit <= 0.1 || obj_prob < 0.52 {
                                return Ok(None);
                            }
                            if let Some((b, mask_bits, _cnt)) =
                                extract_box_and_mask_from_logits(&hmask, 12)
                            {
                                let conf = (iou.clamp(0.0, 1.0) * obj_prob) as f64;
                                Ok(Some((b, mask_bits, conf)))
                            } else {
                                Ok(None)
                            }
                        })();
                        (bank_moved, res)
                    })
                    .await
                    .map_err(|e| format!("SAM 2.1 向前追溯线程异常: {e}"))?;

                    bwd_bank = bank_back;
                    let step_opt = step_res?;

                    if let Some((b, mask_bits, conf)) = step_opt {
                        bwd_lost = 0;
                        backward_kfs.push(MosaicKeyframe {
                            time: ft,
                            x: b.x,
                            y: b.y,
                            w: b.w,
                            h: b.h,
                            confidence: conf,
                            is_manual: false,
                            mask_w: Some(MASK_GRID_SIZE as u32),
                            mask_h: Some(MASK_GRID_SIZE as u32),
                            mask_bits: Some(mask_bits),
                        });
                        if total_frames % 3 == 0 {
                            let _ = app.emit(
                                "ai-track-progress",
                                TrackProgressEvent {
                                    status: "running".into(),
                                    phase: "backward".into(),
                                    current_time: ft,
                                    frames_processed: total_frames,
                                    confidence: conf,
                                    message: format!(
                                        "[SAM 2.1] 向前追溯入画中... 已处理 {} 帧 (置信度 {:.0}%)",
                                        total_frames,
                                        conf * 100.0
                                    ),
                                },
                            );
                        }
                    } else {
                        bwd_lost += 1;
                        if bwd_lost >= bwd_max_lost {
                            reason = "exited_frame".into();
                            break 'bwd_outer;
                        }
                    }
                    total_frames += 1;
                }

                cursor_end = chunk_start;
            }
            stop_reason_bwd = Some(reason);
        }
    }

    // Merge backward + forward keyframes chronologically
    backward_kfs.reverse();
    let mut all_kfs = backward_kfs;
    all_kfs.extend(forward_kfs);
    all_kfs.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
    all_kfs.dedup_by(|a, b| (a.time - b.time).abs() < 0.005);

    if all_kfs.is_empty() {
        let init_b = req.initial_box.clamped();
        all_kfs.push(MosaicKeyframe {
            time: anchor_time,
            x: init_b.x,
            y: init_b.y,
            w: init_b.w,
            h: init_b.h,
            confidence: 1.0,
            is_manual: true,
            mask_w: None,
            mask_h: None,
            mask_bits: None,
        });
    }

    let start_time = all_kfs.first().unwrap().time;
    let end_time = (all_kfs.last().unwrap().time + (1.0 / sample_fps)).min(
        if req.total_duration > 0.1 {
            req.total_duration
        } else {
            f64::MAX
        },
    );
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
                "SAM 2.1 轮廓追踪完成：共 {} 个关键帧 ({:.1}s → {:.1}s)",
                all_kfs.len(),
                start_time,
                end_time
            ),
        },
    );

    Ok(TrackResult {
        keyframes: all_kfs,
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

    #[tokio::test]
    async fn test_optional_real_sam2_and_text_search_e2e() {
        let Ok(img) = std::env::var("HDRCUT_E2E_IMAGE") else {
            return;
        };
        let sam_dir = Path::new("/tmp/hdrcut_v21_probe/sam21");
        let txt_dir = Path::new("/tmp/hdrcut_v21_probe/textsearch");
        if !sam_dir.is_dir() || !txt_dir.is_dir() {
            return;
        }

        // 1. Test SAM 2.1 Click-to-Segment on a point (x=0.35, y=0.50)
        let t0 = std::time::Instant::now();
        let seg = sam2_segment_frame(
            sam_dir,
            &img,
            0.0,
            vec![PromptPoint { x: 0.35, y: 0.50, label: 1 }],
            None,
        )
        .await
        .expect("sam2_segment_frame failed");
        println!(
            "[E2E SAM2 Click] box=({:.3},{:.3},{:.3},{:.3}) iou={:.3} obj_score={:.3} elapsed={}ms",
            seg.r#box.x,
            seg.r#box.y,
            seg.r#box.w,
            seg.r#box.h,
            seg.iou,
            seg.object_score,
            t0.elapsed().as_millis()
        );
        assert!(seg.iou > 0.5, "SAM2 click iou too low: {}", seg.iou);
        assert!(seg.object_score > 0.5, "SAM2 click object_score too low: {}", seg.object_score);
        assert!(!seg.mask_bits.is_empty());

        // 2. Test Cached Second Refinement Click (must be <30ms!)
        let t1 = std::time::Instant::now();
        let seg2 = sam2_segment_frame(
            sam_dir,
            &img,
            0.0,
            vec![
                PromptPoint { x: 0.35, y: 0.50, label: 1 },
                PromptPoint { x: 0.35, y: 0.42, label: 1 },
            ],
            None,
        )
        .await
        .expect("sam2_segment_frame 2nd click failed");
        println!(
            "[E2E SAM2 2nd Click (cached vision)] iou={:.3} elapsed={}ms",
            seg2.iou,
            t1.elapsed().as_millis()
        );

        // 3. Test Text Semantic Search in Chinese
        let t2 = std::time::Instant::now();
        let dets = crate::text_search::search_objects_by_text(
            txt_dir,
            &img,
            0.0,
            1024,
            640,
            "人物, 汽车, 路牌",
            0.15,
        )
        .await
        .expect("text_search failed");
        println!(
            "[E2E Text Search] found {} objects in {}ms:",
            dets.len(),
            t2.elapsed().as_millis()
        );
        for d in dets.iter().take(6) {
            println!(
                "  - {} ({}) conf={:.2} box=({:.2},{:.2},{:.2},{:.2})",
                d.label_zh, d.label, d.confidence, d.x, d.y, d.w, d.h
            );
        }
        assert!(!dets.is_empty(), "Text search should find person/car/sign on test image");
    }
}
