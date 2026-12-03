use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use tokio::process::Command;
use tract_onnx::prelude::*;

use crate::ai_tracker::{prepare_runnable, push_hwaccel_decode_args, TractRunnable};
use crate::bins::find_binary;
use crate::mosaic::{DetectedObject, NormalizedBox};

const CLIP_SEQ_LEN: usize = 77;
const CLIP_BOS_ID: i64 = 49406;
const CLIP_EOS_ID: i64 = 49407;
const CLIP_DIM: usize = 512;
const WORLD_SLOTS: usize = 8;

/// Pure-Rust OpenAI CLIP BPE Tokenizer (identical to `openai/clip-vit-base-patch32`).
struct ClipBpeTokenizer {
    byte_encoder: [char; 256],
    encoder: HashMap<String, i64>,
    bpe_ranks: HashMap<(String, String), usize>,
    bos_id: i64,
    eos_id: i64,
}

impl ClipBpeTokenizer {
    fn load(vocab_path: &Path, merges_path: &Path) -> Result<Self, String> {
        let vocab_str = std::fs::read_to_string(vocab_path)
            .map_err(|e| format!("读取 CLIP vocab.json 失败: {e}"))?;
        let encoder: HashMap<String, i64> = serde_json::from_str(&vocab_str)
            .map_err(|e| format!("解析 CLIP vocab.json 失败: {e}"))?;

        let merges_str = std::fs::read_to_string(merges_path)
            .map_err(|e| format!("读取 CLIP merges.txt 失败: {e}"))?;
        let mut bpe_ranks = HashMap::new();
        for (idx, line) in merges_str.lines().skip(1).enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((a, b)) = trimmed.split_once(' ') {
                bpe_ranks.insert((a.to_string(), b.to_string()), idx);
            }
        }

        let bos_id = encoder
            .get("<|startoftext|>")
            .copied()
            .unwrap_or(CLIP_BOS_ID);
        let eos_id = encoder.get("<|endoftext|>").copied().unwrap_or(CLIP_EOS_ID);

        Ok(Self {
            byte_encoder: build_bytes_to_unicode(),
            encoder,
            bpe_ranks,
            bos_id,
            eos_id,
        })
    }

    fn bpe(&self, token: &str) -> Vec<String> {
        let chars: Vec<char> = token.chars().collect();
        if chars.is_empty() {
            return Vec::new();
        }
        let mut word: Vec<String> = chars[..chars.len() - 1]
            .iter()
            .map(|c| c.to_string())
            .collect();
        word.push(format!("{}</w>", chars[chars.len() - 1]));

        while word.len() > 1 {
            let mut best_rank = usize::MAX;
            let mut best_pair: Option<(String, String)> = None;
            for i in 0..word.len() - 1 {
                let key = (word[i].clone(), word[i + 1].clone());
                if let Some(&rank) = self.bpe_ranks.get(&key) {
                    if rank < best_rank {
                        best_rank = rank;
                        best_pair = Some(key);
                    }
                }
            }
            let Some((first, second)) = best_pair else {
                break;
            };
            let mut next = Vec::with_capacity(word.len());
            let mut i = 0;
            while i < word.len() {
                if i + 1 < word.len() && word[i] == first && word[i + 1] == second {
                    next.push(format!("{first}{second}"));
                    i += 2;
                } else {
                    next.push(word[i].clone());
                    i += 1;
                }
            }
            word = next;
        }
        word
    }

    fn encode_padded(&self, text: &str) -> [i64; CLIP_SEQ_LEN] {
        let mut ids = [0_i64; CLIP_SEQ_LEN];
        ids[0] = self.bos_id;
        let mut pos = 1usize;

        let cleaned = text
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");

        // Split into alphanumeric / punctuation chunks matching OpenAI CLIP pattern
        let mut chunks: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut cur_is_alpha = false;
        for ch in cleaned.chars() {
            if ch.is_whitespace() {
                if !cur.is_empty() {
                    chunks.push(std::mem::take(&mut cur));
                }
                continue;
            }
            let is_alpha = ch.is_alphanumeric() || ch == '\'';
            if !cur.is_empty() && is_alpha != cur_is_alpha {
                chunks.push(std::mem::take(&mut cur));
            }
            cur.push(ch);
            cur_is_alpha = is_alpha;
        }
        if !cur.is_empty() {
            chunks.push(cur);
        }

        for chunk in chunks {
            let encoded_bytes: String = chunk
                .as_bytes()
                .iter()
                .map(|&b| self.byte_encoder[b as usize])
                .collect();
            for piece in self.bpe(&encoded_bytes) {
                if let Some(&id) = self.encoder.get(&piece) {
                    if pos < CLIP_SEQ_LEN - 1 {
                        ids[pos] = id;
                        pos += 1;
                    }
                }
            }
        }

        ids[pos.min(CLIP_SEQ_LEN - 1)] = self.eos_id;
        ids
    }
}

fn build_bytes_to_unicode() -> [char; 256] {
    let mut bs: Vec<u8> = Vec::new();
    bs.extend(b'!'..=b'~');
    bs.extend(0xA1u8..=0xACu8);
    bs.extend(0xAEu8..=0xFFu8);
    let mut cs: Vec<u32> = bs.iter().map(|&b| b as u32).collect();
    let mut n = 0u32;
    for b in 0u8..=255u8 {
        if !bs.contains(&b) {
            bs.push(b);
            cs.push(256 + n);
            n += 1;
        }
    }
    let mut table = ['\0'; 256];
    for (b, c) in bs.into_iter().zip(cs.into_iter()) {
        table[b as usize] = char::from_u32(c).unwrap_or('?');
    }
    table
}

/// Translate Chinese (or mixed Chinese/English) search queries into crisp English phrases
/// optimized for OpenAI CLIP + YOLOv8-World v2 open-vocabulary object detection.
pub fn translate_semantic_query(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // Pure ASCII English passes straight through untouched
    if trimmed.is_ascii() {
        return trimmed.to_lowercase();
    }

    // 1. Direct dictionary lookup for common video-editing / privacy censoring targets
    const EXACT_DICT: &[(&str, &str)] = &[
        ("车牌", "license plate"),
        ("车牌号", "license plate"),
        ("牌照", "license plate"),
        ("人脸", "human face"),
        ("脸", "human face"),
        ("脸部", "human face"),
        ("头像", "face"),
        ("人头", "human head"),
        ("头部", "head"),
        ("人物", "person"),
        ("人", "person"),
        ("行人", "person"),
        ("男人", "man"),
        ("男士", "man"),
        ("男生", "man"),
        ("女人", "woman"),
        ("女士", "woman"),
        ("女生", "woman"),
        ("美女", "woman"),
        ("小孩", "child"),
        ("儿童", "child"),
        ("孩子", "child"),
        ("婴儿", "baby"),
        ("老人", "elderly person"),
        ("警察", "police officer"),
        ("司机", "driver"),
        ("手机", "cell phone"),
        ("手机屏幕", "smartphone screen"),
        ("屏幕", "screen"),
        ("电脑", "laptop"),
        ("笔记本", "laptop"),
        ("笔记本电脑", "laptop"),
        ("显示器", "computer monitor"),
        ("电视", "tv screen"),
        ("平板", "tablet"),
        ("商标", "brand logo"),
        ("标志", "logo"),
        ("标牌", "sign"),
        ("招牌", "shop sign"),
        ("路标", "street sign"),
        ("路牌", "road sign"),
        ("广告牌", "billboard"),
        ("海报", "poster"),
        ("水印", "watermark"),
        ("字幕", "subtitle text"),
        ("文字", "text"),
        ("二维码", "qr code"),
        ("条形码", "barcode"),
        ("身份证", "id card"),
        ("证件", "id card"),
        ("银行卡", "credit card"),
        ("护照", "passport"),
        ("快递单", "shipping label"),
        ("纹身", "tattoo"),
        ("香烟", "cigarette"),
        ("抽烟", "cigarette"),
        ("电子烟", "vape"),
        ("酒瓶", "bottle"),
        ("瓶子", "bottle"),
        ("杯子", "cup"),
        ("枪", "gun"),
        ("手枪", "handgun"),
        ("步枪", "rifle"),
        ("刀", "knife"),
        ("武器", "weapon"),
        ("汽车", "car"),
        ("小汽车", "car"),
        ("轿车", "car"),
        ("跑车", "sports car"),
        ("越野车", "suv"),
        ("卡车", "truck"),
        ("货车", "truck"),
        ("公交车", "bus"),
        ("大巴", "bus"),
        ("出租车", "taxi"),
        ("警车", "police car"),
        ("摩托车", "motorcycle"),
        ("电动车", "scooter"),
        ("自行车", "bicycle"),
        ("飞机", "airplane"),
        ("船", "boat"),
        ("狗", "dog"),
        ("小狗", "dog"),
        ("猫", "cat"),
        ("小猫", "cat"),
        ("鸟", "bird"),
        ("马", "horse"),
        ("沙发", "couch"),
        ("椅子", "chair"),
        ("桌子", "table"),
        ("餐桌", "dining table"),
        ("床", "bed"),
        ("眼镜", "glasses"),
        ("墨镜", "sunglasses"),
        ("太阳镜", "sunglasses"),
        ("帽子", "hat"),
        ("头盔", "helmet"),
        ("口罩", "face mask"),
        ("手表", "wristwatch"),
        ("项链", "necklace"),
        ("背包", "backpack"),
        ("书包", "backpack"),
        ("包", "bag"),
        ("手提包", "handbag"),
        ("行李箱", "suitcase"),
        ("雨伞", "umbrella"),
        ("衣服", "clothes"),
        ("上衣", "shirt"),
        ("外套", "jacket"),
        ("裤子", "pants"),
        ("裙子", "dress"),
        ("鞋子", "shoes"),
        ("手", "hand"),
        ("镜子", "mirror"),
        ("窗户", "window"),
        ("门", "door"),
        ("门牌", "house number sign"),
        ("门牌号", "house number sign"),
        ("摄像头", "camera"),
        ("相机", "camera"),
        ("麦克风", "microphone"),
        ("耳机", "headphones"),
        ("红绿灯", "traffic light"),
        ("盆栽", "potted plant"),
        ("花", "flower"),
        ("树", "tree"),
        ("垃圾桶", "trash can"),
        ("足球", "soccer ball"),
        ("篮球", "basketball"),
        ("球", "ball"),
        ("书", "book"),
        ("时钟", "clock"),
    ];

    for &(zh, en) in EXACT_DICT {
        if trimmed == zh {
            return en.to_string();
        }
    }

    // 2. Compositional Chinese attribute + object parsing (e.g. "穿红衣服的人" -> "red shirt person",
    //    "白色汽车" -> "white car", "戴墨镜的女人" -> "woman wearing sunglasses")
    const COLORS: &[(&str, &str)] = &[
        ("红色", "red"),
        ("红", "red"),
        ("蓝色", "blue"),
        ("蓝", "blue"),
        ("绿色", "green"),
        ("绿", "green"),
        ("黄色", "yellow"),
        ("黄", "yellow"),
        ("白色", "white"),
        ("白", "white"),
        ("黑色", "black"),
        ("黑", "black"),
        ("粉色", "pink"),
        ("粉红", "pink"),
        ("粉", "pink"),
        ("紫色", "purple"),
        ("紫", "purple"),
        ("橙色", "orange"),
        ("橘色", "orange"),
        ("灰色", "gray"),
        ("灰", "gray"),
        ("棕色", "brown"),
        ("褐色", "brown"),
        ("金色", "gold"),
        ("银色", "silver"),
    ];

    let mut parts: Vec<String> = Vec::new();
    let mut rem = trimmed.to_string();

    // Extract any embedded ASCII English words too (e.g. "红色logo" -> "red logo")
    for &(zh_c, en_c) in COLORS {
        if rem.contains(zh_c) {
            parts.push(en_c.to_string());
            rem = rem.replace(zh_c, " ");
            break;
        }
    }

    // Match longest dictionary nouns contained inside the phrase
    let mut sorted_dict: Vec<(&str, &str)> = EXACT_DICT.to_vec();
    sorted_dict.sort_by(|a, b| b.0.chars().count().cmp(&a.0.chars().count()));

    let mut matched_nouns: Vec<&str> = Vec::new();
    for &(zh, en) in &sorted_dict {
        if rem.contains(zh) {
            if !matched_nouns.contains(&en) {
                matched_nouns.push(en);
            }
            rem = rem.replace(zh, " ");
            if matched_nouns.len() >= 3 {
                break;
            }
        }
    }

    // Collect any leftover ASCII words (e.g. "nike", "logo", "bmw")
    for tok in rem.split(|c: char| !c.is_ascii_alphanumeric()) {
        if tok.len() >= 2 {
            parts.push(tok.to_lowercase());
        }
    }

    // Reorder naturally: if both a person noun and clothing/accessory noun matched, put subject first
    if matched_nouns.len() >= 2 {
        let is_person = |s: &&str| matches!(*s, "person" | "man" | "woman" | "child" | "baby");
        if let Some(p_idx) = matched_nouns.iter().position(is_person) {
            let subj = matched_nouns.remove(p_idx);
            let mut phrase = vec![subj.to_string()];
            if !parts.is_empty() || !matched_nouns.is_empty() {
                phrase.push("wearing".to_string());
                phrase.extend(parts);
                phrase.extend(matched_nouns.into_iter().map(|s| s.to_string()));
            }
            return phrase.join(" ");
        }
    }

    parts.extend(matched_nouns.into_iter().map(|s| s.to_string()));
    if parts.is_empty() {
        trimmed.to_string()
    } else {
        parts.join(" ")
    }
}

struct TextSearchEngine {
    dir: PathBuf,
    tokenizer: ClipBpeTokenizer,
    clip_text: TractRunnable,
    yolo_world: TractRunnable,
    embed_cache: Mutex<HashMap<String, Vec<f32>>>,
}

static CACHED_TEXT_ENGINE: OnceLock<Mutex<Option<Arc<TextSearchEngine>>>> = OnceLock::new();

fn text_engine_cache() -> &'static Mutex<Option<Arc<TextSearchEngine>>> {
    CACHED_TEXT_ENGINE.get_or_init(|| Mutex::new(None))
}

pub fn clear_cached_text_search() {
    *text_engine_cache().lock() = None;
}

fn load_text_search_engine(dir: &Path) -> Result<Arc<TextSearchEngine>, String> {
    {
        let guard = text_engine_cache().lock();
        if let Some(ref eng) = *guard {
            if eng.dir == dir {
                return Ok(eng.clone());
            }
        }
    }

    let tokenizer = ClipBpeTokenizer::load(&dir.join("vocab.json"), &dir.join("merges.txt"))?;

    // Load CLIP ViT-B/32 text encoder with concrete [1, 77] I64 input
    let mut clip_m = tract_onnx::onnx()
        .with_ignore_value_info(true)
        .with_ignore_output_shapes(true)
        .model_for_path(dir.join("clip_text_fp16.onnx"))
        .map_err(|e| format!("无法解析 CLIP 文本编码器: {e}"))?;
    clip_m
        .set_input_fact(
            0,
            InferenceFact::dt_shape(i64::datum_type(), tvec!(1, CLIP_SEQ_LEN as i64)),
        )
        .map_err(|e| format!("设置 CLIP 输入维度失败: {e}"))?;
    let clip_typed = clip_m
        .into_typed()
        .map_err(|e| format!("推导 CLIP 维度失败: {e}"))?
        .into_decluttered()
        .map_err(|e| format!("精简 CLIP 模型失败: {e}"))?;
    let (clip_text, _) = prepare_runnable(clip_typed, true)?;

    // Load YOLOv8s-World v2 with concrete [1, 3, 640, 640] & [1, 8, 512] inputs
    let mut world_m = tract_onnx::onnx()
        .with_ignore_value_info(true)
        .with_ignore_output_shapes(true)
        .model_for_path(dir.join("yolov8s-worldv2.onnx"))
        .map_err(|e| format!("无法解析 YOLO-World 模型: {e}"))?;
    world_m
        .set_input_fact(
            0,
            InferenceFact::dt_shape(f32::datum_type(), tvec!(1, 3, 640, 640)),
        )
        .map_err(|e| format!("设置 YOLO-World 图像输入维度失败: {e}"))?;
    world_m
        .set_input_fact(
            1,
            InferenceFact::dt_shape(f32::datum_type(), tvec!(1, WORLD_SLOTS as i64, CLIP_DIM as i64)),
        )
        .map_err(|e| format!("设置 YOLO-World 文本特征维度失败: {e}"))?;
    let world_typed = world_m
        .into_typed()
        .map_err(|e| format!("推导 YOLO-World 维度失败: {e}"))?
        .into_decluttered()
        .map_err(|e| format!("精简 YOLO-World 模型失败: {e}"))?;
    let (yolo_world, _) = prepare_runnable(world_typed, true)?;

    let engine = Arc::new(TextSearchEngine {
        dir: dir.to_path_buf(),
        tokenizer,
        clip_text,
        yolo_world,
        embed_cache: Mutex::new(HashMap::new()),
    });
    *text_engine_cache().lock() = Some(engine.clone());
    Ok(engine)
}

impl TextSearchEngine {
    fn encode_text_embedding(&self, en_prompt: &str) -> Result<Vec<f32>, String> {
        if let Some(cached) = self.embed_cache.lock().get(en_prompt) {
            return Ok(cached.clone());
        }
        let ids = self.tokenizer.encode_padded(en_prompt);
        let input = Tensor::from_shape(&[1, CLIP_SEQ_LEN], &ids)
            .map_err(|e| format!("构造 CLIP token 张量失败: {e}"))?;
        let mut outs = self
            .clip_text
            .run(tvec!(input.into()))
            .map_err(|e| format!("CLIP 文本编码推理失败: {e}"))?;
        let out_t = outs
            .pop()
            .ok_or_else(|| "CLIP 无输出".to_string())?
            .into_tensor();
        let out_plain = out_t
            .try_as_plain_ram()
            .map_err(|e| format!("读取 CLIP plain 向量失败: {e}"))?;
        let raw = out_plain
            .as_slice::<f32>()
            .map_err(|e| format!("读取 CLIP 向量失败: {e}"))?;
        if raw.len() < CLIP_DIM {
            return Err(format!("CLIP 向量维度异常: {}", raw.len()));
        }
        // L2-normalize
        let norm = raw[..CLIP_DIM]
            .iter()
            .map(|&v| v * v)
            .sum::<f32>()
            .sqrt()
            .max(1e-8);
        let emb: Vec<f32> = raw[..CLIP_DIM].iter().map(|&v| v / norm).collect();
        self.embed_cache.lock().insert(en_prompt.to_string(), emb.clone());
        Ok(emb)
    }

    fn detect_on_letterboxed_rgb(
        &self,
        rgb640: &[u8],
        video_w: f64,
        video_h: f64,
        queries: &[(String, String)], // (display_label, english_prompt)
        conf_threshold: f32,
    ) -> Result<Vec<DetectedObject>, String> {
        if queries.is_empty() {
            return Ok(Vec::new());
        }
        let n_active = queries.len().min(WORLD_SLOTS);
        let mut txt_feats = vec![0.0_f32; WORLD_SLOTS * CLIP_DIM];
        for (i, (_, en_prompt)) in queries.iter().take(n_active).enumerate() {
            let emb = self.encode_text_embedding(en_prompt)?;
            txt_feats[i * CLIP_DIM..(i + 1) * CLIP_DIM].copy_from_slice(&emb);
        }

        // Convert 640×640 RGB24 into NCHW [1, 3, 640, 640] normalized [0, 1]
        let plane = 640 * 640;
        let mut chw = vec![0.0_f32; 3 * plane];
        let (r_ch, rest) = chw.split_at_mut(plane);
        let (g_ch, b_ch) = rest.split_at_mut(plane);
        const INV255: f32 = 1.0 / 255.0;
        for i in 0..plane {
            let p = i * 3;
            r_ch[i] = rgb640[p] as f32 * INV255;
            g_ch[i] = rgb640[p + 1] as f32 * INV255;
            b_ch[i] = rgb640[p + 2] as f32 * INV255;
        }
        let img_t = Tensor::from_shape(&[1, 3, 640, 640], &chw)
            .map_err(|e| format!("构造 YOLO-World 图像张量失败: {e}"))?;
        let txt_t = Tensor::from_shape(&[1, WORLD_SLOTS, CLIP_DIM], &txt_feats)
            .map_err(|e| format!("构造 YOLO-World 文本张量失败: {e}"))?;

        let outs = self
            .yolo_world
            .run(tvec!(img_t.into(), txt_t.into()))
            .map_err(|e| format!("YOLO-World 推理失败: {e}"))?;
        let view = outs[0]
            .to_plain_array_view::<f32>()
            .map_err(|e| format!("读取 YOLO-World 输出失败: {e}"))?;
        let shape = view.shape();
        if shape.len() != 3 || shape[1] < 4 + n_active {
            return Err(format!("YOLO-World 输出维度异常: {:?}", shape));
        }
        let n_boxes = shape[2];

        // Exact inverse of ffmpeg 640×640 letterbox
        let scale = (640.0 / video_w.max(1.0)).min(640.0 / video_h.max(1.0));
        let new_w = (video_w * scale).round().max(1.0);
        let new_h = (video_h * scale).round().max(1.0);
        let pad_x = ((640.0 - new_w) * 0.5).floor();
        let pad_y = ((640.0 - new_h) * 0.5).floor();

        let mut cands: Vec<(usize, f32, NormalizedBox)> = Vec::new();
        for i in 0..n_boxes {
            let mut best_c = 0usize;
            let mut best_score = 0.0_f32;
            for c in 0..n_active {
                let raw_val = view[[0, 4 + c, i]];
                // Ultralytics WorldDetect outputs raw logits (or probabilities depending on export);
                // handle cleanly: if values can be negative/outside [0,1] apply sigmoid, else use directly
                let prob = if raw_val < 0.0 || raw_val > 1.0 {
                    1.0 / (1.0 + (-raw_val).exp())
                } else {
                    raw_val
                };
                if prob > best_score {
                    best_score = prob;
                    best_c = c;
                }
            }
            if best_score < conf_threshold {
                continue;
            }
            let cx = view[[0, 0, i]] as f64;
            let cy = view[[0, 1, i]] as f64;
            let bw = view[[0, 2, i]] as f64;
            let bh = view[[0, 3, i]] as f64;

            let x1 = ((cx - bw * 0.5) - pad_x) / new_w;
            let y1 = ((cy - bh * 0.5) - pad_y) / new_h;
            let x2 = ((cx + bw * 0.5) - pad_x) / new_w;
            let y2 = ((cy + bh * 0.5) - pad_y) / new_h;
            let nx1 = x1.clamp(0.0, 1.0);
            let ny1 = y1.clamp(0.0, 1.0);
            let nx2 = x2.clamp(0.0, 1.0);
            let ny2 = y2.clamp(0.0, 1.0);
            let nw = nx2 - nx1;
            let nh = ny2 - ny1;
            if nw < 0.008 || nh < 0.008 {
                continue;
            }
            cands.push((
                best_c,
                best_score,
                NormalizedBox {
                    x: nx1,
                    y: ny1,
                    w: nw,
                    h: nh,
                },
            ));
        }

        cands.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let mut kept: Vec<(usize, f32, NormalizedBox)> = Vec::new();
        for cand in cands {
            let suppressed = kept
                .iter()
                .any(|k| k.0 == cand.0 && k.2.iou(cand.2) > 0.45);
            if !suppressed {
                kept.push(cand);
                if kept.len() >= 25 {
                    break;
                }
            }
        }

        let results = kept
            .into_iter()
            .enumerate()
            .map(|(idx, (c_idx, score, b))| {
                let (ref display, ref en) = queries[c_idx];
                DetectedObject {
                    id: idx,
                    class_id: 1000 + c_idx, // open-vocab custom class id
                    label: en.clone(),
                    label_zh: display.clone(),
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
}

/// Parse user text query string (supports comma / Chinese comma / semicolon separation for multi-target search).
pub fn parse_user_queries(query_text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in query_text.split([',', '，', '、', ';', '；', '\n']) {
        let disp = part.trim();
        if disp.is_empty() {
            continue;
        }
        let en = translate_semantic_query(disp);
        if !en.is_empty() {
            out.push((disp.to_string(), en));
            if out.len() >= WORLD_SLOTS {
                break;
            }
        }
    }
    out
}

/// Run open-vocabulary text-prompt object search on the anchor frame at `time_sec`.
pub async fn search_objects_by_text(
    text_dir: &Path,
    input_path: &str,
    time_sec: f64,
    video_w: u32,
    video_h: u32,
    query_text: &str,
    conf_threshold: f64,
) -> Result<Vec<DetectedObject>, String> {
    let queries = parse_user_queries(query_text);
    if queries.is_empty() {
        return Err("请输入要查找的物体关键词（如：车牌、人脸、手机屏幕、红衣服的人）".into());
    }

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
        .map_err(|e| format!("启动 ffmpeg 解码语义查找帧失败: {e}"))?;
    let expected = 640 * 640 * 3;
    if !out.status.success() || out.stdout.len() < expected {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("解码语义查找帧失败: {}", err.trim()));
    }

    let rgb = out.stdout;
    let dir = text_dir.to_path_buf();
    let vw = video_w.max(1) as f64;
    let vh = video_h.max(1) as f64;
    let thresh = conf_threshold.clamp(0.05, 0.90) as f32;

    tokio::task::spawn_blocking(move || {
        let engine = load_text_search_engine(&dir)?;
        engine.detect_on_letterboxed_rgb(&rgb[..expected], vw, vh, &queries, thresh)
    })
    .await
    .map_err(|e| format!("语义查找线程异常: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chinese_semantic_query_translation() {
        assert_eq!(translate_semantic_query("车牌"), "license plate");
        assert_eq!(translate_semantic_query("人脸"), "human face");
        assert_eq!(translate_semantic_query("手机屏幕"), "smartphone screen");
        assert_eq!(translate_semantic_query("白色汽车"), "white car");
        assert_eq!(
            translate_semantic_query("穿红衣服的人"),
            "person wearing red clothes"
        );
        assert_eq!(translate_semantic_query("license plate"), "license plate");
        let parsed = parse_user_queries("车牌，人脸, logo");
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0], ("车牌".into(), "license plate".into()));
        assert_eq!(parsed[1], ("人脸".into(), "human face".into()));
        assert_eq!(parsed[2], ("logo".into(), "logo".into()));
    }
}
