//! Real binary GGUF v2/v3 header & tensor-table parser, model-card inspector,
//! companion `*mmproj*.gguf` auto-detector, non-uniform per-layer memory profiler,
//! and deterministic vocabulary hash calculator for speculative draft validation.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const GGUF_MAGIC: &[u8; 4] = b"GGUF";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelArchMode {
    Dense,
    MoE,
    Ternary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayerFootprint {
    pub layer_index: u32,
    pub attention_weight_mb: f64,
    pub ffn_or_expert_weight_mb: f64,
    pub total_weight_mb: f64,
    pub kv_cache_mb: f64,
    pub is_moe_layer: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GgufModelCard {
    pub path: String,
    pub file_size_mb: f64,
    pub gguf_version: u32,
    pub name: String,
    pub basename: String,
    pub architecture: String,
    pub arch_mode: ModelArchMode,
    pub quant_label: String,
    pub block_count: u32,
    pub embedding_length: u32,
    pub feed_forward_length: u32,
    pub head_count: u32,
    pub head_count_kv: u32,
    pub expert_count: u32,
    pub expert_used_count: u32,
    pub context_length: u32,
    pub profiled_context: u32,
    #[serde(default)]
    pub profiled_kv_quant: Option<String>,
    pub has_chat_template: bool,
    pub has_native_mtp: bool,
    pub vocab_size: u32,
    pub vocab_hash: String,
    pub mmproj_path: Option<String>,
    pub mmproj_size_mb: f64,
    pub master_pinned_overhead_mb: f64,
    #[serde(default)]
    pub lazy_engram_mb: f64,
    #[serde(default)]
    pub lazy_engram_external: bool,
    pub per_layer_profiles: Vec<LayerFootprint>,
    pub estimated_params_b: f64,
    pub active_params_b: f64,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
enum GgufValue {
    U8(u8),
    I8(i8),
    U16(u16),
    I16(i16),
    U32(u32),
    I32(i32),
    F32(f32),
    Bool(bool),
    Str(String),
    U64(u64),
    I64(i64),
    F64(f64),
    ArraySummary { len: u64, hash: u64 },
}

fn read_u8<R: Read>(r: &mut R) -> std::io::Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}
fn read_u16<R: Read>(r: &mut R) -> std::io::Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_le_bytes(b))
}
fn read_u32<R: Read>(r: &mut R) -> std::io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}
fn read_u64<R: Read>(r: &mut R) -> std::io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}
const MAX_GGUF_STRING_LEN: u64 = 4 * 1024 * 1024;
const MAX_GGUF_ARRAY_LEN: u64 = 2_000_000;

fn read_string<R: Read>(r: &mut R) -> std::io::Result<String> {
    let raw_len = read_u64(r)?;
    if raw_len > MAX_GGUF_STRING_LEN {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "GGUF string exceeds 4 MiB bound",
        ));
    }
    let len = usize::try_from(raw_len).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "GGUF string length exceeds addressable memory",
        )
    })?;
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn checked_skip_bytes<R: Seek>(
    r: &mut R,
    count: u64,
    remaining_bytes: &mut u64,
) -> std::io::Result<()> {
    if count > *remaining_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            format!(
                "GGUF skip of {} bytes exceeds remaining file size {}",
                count, *remaining_bytes
            ),
        ));
    }
    let offset = i64::try_from(count).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "GGUF skip offset exceeds i64::MAX",
        )
    })?;
    r.seek(SeekFrom::Current(offset))?;
    *remaining_bytes = remaining_bytes.saturating_sub(count);
    Ok(())
}

fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn read_value<R: Read + Seek>(
    r: &mut R,
    vtype: u32,
    hash_strings: bool,
    file_len: u64,
) -> std::io::Result<GgufValue> {
    match vtype {
        0 => Ok(GgufValue::U8(read_u8(r)?)),
        1 => Ok(GgufValue::I8(read_u8(r)? as i8)),
        2 => Ok(GgufValue::U16(read_u16(r)?)),
        3 => Ok(GgufValue::I16(read_u16(r)? as i16)),
        4 => Ok(GgufValue::U32(read_u32(r)?)),
        5 => Ok(GgufValue::I32(read_u32(r)? as i32)),
        6 => Ok(GgufValue::F32(f32::from_bits(read_u32(r)?))),
        7 => Ok(GgufValue::Bool(read_u8(r)? != 0)),
        8 => Ok(GgufValue::Str(read_string(r)?)),
        9 => {
            let elem_type = read_u32(r)?;
            let len = read_u64(r)?;
            if len > MAX_GGUF_ARRAY_LEN {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(
                        "GGUF array length {} exceeds bound {}",
                        len, MAX_GGUF_ARRAY_LEN
                    ),
                ));
            }
            let pos = r.stream_position()?;
            let mut remaining = file_len.saturating_sub(pos);
            let mut h = 0xcbf29ce484222325u64;
            h = fnv1a_update(h, &len.to_le_bytes());
            match elem_type {
                8 => {
                    for _ in 0..len {
                        if remaining < 8 {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::UnexpectedEof,
                                "GGUF string array truncated before element length",
                            ));
                        }
                        let slen = read_u64(r)?;
                        remaining = remaining.saturating_sub(8);
                        if slen > MAX_GGUF_STRING_LEN || slen > remaining {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                format!("GGUF array string length {} out of bounds", slen),
                            ));
                        }
                        if hash_strings && slen <= 1024 {
                            let sbuf_len = usize::try_from(slen).map_err(|_| {
                                std::io::Error::new(
                                    std::io::ErrorKind::InvalidData,
                                    "GGUF array string length exceeds usize",
                                )
                            })?;
                            let mut sbuf = vec![0u8; sbuf_len];
                            r.read_exact(&mut sbuf)?;
                            remaining = remaining.saturating_sub(slen);
                            h = fnv1a_update(h, &sbuf);
                            h = fnv1a_update(h, &[0xff]);
                        } else {
                            checked_skip_bytes(r, slen, &mut remaining)?;
                        }
                    }
                }
                0 | 1 | 7 => {
                    checked_skip_bytes(r, len, &mut remaining)?;
                }
                2 | 3 => {
                    let bytes = len.checked_mul(2).ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "GGUF array byte length overflow",
                        )
                    })?;
                    checked_skip_bytes(r, bytes, &mut remaining)?;
                }
                4..=6 => {
                    let bytes = len.checked_mul(4).ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "GGUF array byte length overflow",
                        )
                    })?;
                    checked_skip_bytes(r, bytes, &mut remaining)?;
                }
                10..=12 => {
                    let bytes = len.checked_mul(8).ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "GGUF array byte length overflow",
                        )
                    })?;
                    checked_skip_bytes(r, bytes, &mut remaining)?;
                }
                _ => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("Unsupported GGUF array element type {}", elem_type),
                    ));
                }
            }
            Ok(GgufValue::ArraySummary { len, hash: h })
        }
        10 => Ok(GgufValue::U64(read_u64(r)?)),
        11 => Ok(GgufValue::I64(read_u64(r)? as i64)),
        12 => Ok(GgufValue::F64(f64::from_bits(read_u64(r)?))),
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("Unsupported GGUF value type {}", vtype),
        )),
    }
}

/// Bytes per element (average) for standard GGML tensor types.
fn ggml_type_bytes_per_elem(t: u32) -> (f64, &'static str) {
    match t {
        0 => (4.0, "F32"),
        1 => (2.0, "F16"),
        2 => (18.0 / 32.0, "Q4_0"),
        3 => (20.0 / 32.0, "Q4_1"),
        6 => (22.0 / 32.0, "Q5_0"),
        7 => (24.0 / 32.0, "Q5_1"),
        8 => (34.0 / 32.0, "Q8_0"),
        9 => (36.0 / 32.0, "Q8_1"),
        10 => (84.0 / 256.0, "Q2_K"),
        11 => (110.0 / 256.0, "Q3_K"),
        12 => (144.0 / 256.0, "Q4_K_M"),
        13 => (176.0 / 256.0, "Q5_K_M"),
        14 => (210.0 / 256.0, "Q6_K"),
        15 => (292.0 / 256.0, "Q8_K"),
        16 => (66.0 / 256.0, "IQ2_XXS"),
        17 => (74.0 / 256.0, "IQ2_XS"),
        18 => (98.0 / 256.0, "IQ3_XXS"),
        19 => (50.0 / 256.0, "IQ1_S"),
        20 => (18.0 / 32.0, "IQ4_NL"),
        21 => (110.0 / 256.0, "IQ3_S"),
        22 => (82.0 / 256.0, "IQ2_S"),
        23 => (136.0 / 256.0, "IQ4_XS"),
        24 => (1.0, "I8"),
        25 => (2.0, "I16"),
        26 => (4.0, "I32"),
        27 => (8.0, "I64"),
        28 => (8.0, "F64"),
        29 => (56.0 / 256.0, "IQ1_M"),
        30 => (2.0, "BF16"),
        34 => (54.0 / 256.0, "TQ1_0"),
        35 => (66.0 / 256.0, "TQ2_0"),
        39 => (17.0 / 32.0, "MXFP4"),
        40 => (36.0 / 64.0, "NVFP4"),
        41 => (18.0 / 128.0, "Q1_0"),
        42 => (18.0 / 64.0, "Q2_0"),
        43 => (1.0, "F8_E4M3"),
        other => {
            tracing::warn!(
                "Unknown GGML tensor type {} — using conservative 0.5625 B/element estimate",
                other
            );
            (0.5625, "Q4_K_M")
        }
    }
}

fn file_type_to_quant_label(ft: u32) -> &'static str {
    match ft {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        7 => "Q8_0",
        10 => "Q2_K",
        11 => "Q3_K_S",
        12 => "Q3_K_M",
        13 => "Q3_K_L",
        14 => "Q4_K_S",
        15 => "Q4_K_M",
        16 => "Q5_K_S",
        17 => "Q5_K_M",
        18 => "Q6_K",
        19 => "IQ2_XXS",
        20 => "IQ2_XS",
        21 => "Q2_K_S",
        22 => "IQ3_XS",
        23 => "IQ3_XXS",
        24 => "IQ1_S",
        25 => "IQ4_NL",
        26 => "IQ3_S",
        27 => "IQ3_M",
        28 => "IQ2_S",
        29 => "IQ2_M",
        30 => "IQ4_XS",
        31 => "IQ1_M",
        32 => "BF16",
        36 => "TQ1_0",
        37 => "TQ2_0",
        38 => "MXFP4",
        39 => "NVFP4",
        40 => "Q1_0",
        41 => "Q2_0",
        42 => "F8_E4M3",
        _ => {
            tracing::warn!("Unknown GGUF file_type {} — reporting Q4_K_M estimate", ft);
            "Q4_K_M"
        }
    }
}

pub(crate) fn kv_bytes_per_elem(kv_quant: &str) -> f64 {
    match kv_quant.to_ascii_lowercase().as_str() {
        "q4_0" | "q4_1" => 0.5625,
        "q8_0" => 1.0625,
        _ => 2.0,
    }
}

/// Auto-detects companion `*mmproj*.gguf` in the same or parent directory.
pub fn find_companion_mmproj(model_path: &Path) -> Option<(PathBuf, f64)> {
    let model_name = model_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if model_name.contains("mmproj") {
        return None;
    }

    let mut search_dirs = Vec::new();
    if let Some(dir) = model_path.parent() {
        search_dirs.push(dir.to_path_buf());
        if let Some(parent) = dir.parent() {
            search_dirs.push(parent.to_path_buf());
        }
    }

    let stem_prefix: String = model_name
        .split(['-', '_', '.'])
        .next()
        .unwrap_or("")
        .to_string();

    let mut best: Option<(i32, PathBuf, f64)> = None;
    for dir in search_dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let lower = fname.to_ascii_lowercase();
            if lower.ends_with(".gguf") && lower.contains("mmproj") {
                let size_mb = entry
                    .metadata()
                    .map(|m| m.len() as f64 / (1024.0 * 1024.0))
                    .unwrap_or(0.0);
                let mut score = 10;
                if !stem_prefix.is_empty() && lower.contains(&stem_prefix) {
                    score += 50;
                }
                if path.parent() == model_path.parent() {
                    score += 20;
                }
                if best.as_ref().map(|b| score > b.0).unwrap_or(true) {
                    best = Some((score, path, size_mb));
                }
            }
        }
    }
    best.map(|(_, p, mb)| (p, mb))
}

/// Auto-detects an external companion PLE/engram file in `<dir>/engram/`
/// (for split GGUFs where `per_layer_token_embd` was moved into `engram/*.gguf*`).
/// Sibling files in the model directory are intentionally ignored because unrelated
/// models there may contain "engram" in their names.
pub fn find_companion_engram(model_path: &Path) -> Option<(PathBuf, f64)> {
    let engram_dir = model_path.parent()?.join("engram");
    let entries = fs::read_dir(engram_dir).ok()?;
    let mut best: Option<(PathBuf, f64)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = fname.to_ascii_lowercase();
        let is_gguf_like = lower.ends_with(".gguf") || lower.ends_with(".gguf_file");
        if !is_gguf_like || !lower.contains("engram") {
            continue;
        }
        let size_mb = entry
            .metadata()
            .map(|m| m.len() as f64 / (1024.0 * 1024.0))
            .unwrap_or(0.0);
        if best
            .as_ref()
            .map(|(_, best_mb)| size_mb > *best_mb)
            .unwrap_or(true)
        {
            best = Some((path, size_mb));
        }
    }
    best
}

/// Detects llama.cpp / HuggingFace split GGUF filenames like
/// `Model-00001-of-00002.gguf` and returns all sibling shard paths in order.
pub(crate) fn collect_split_gguf_paths(path: &Path) -> Vec<PathBuf> {
    let fallback = vec![path.to_path_buf()];
    let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
        return fallback;
    };
    let lower = file_name.to_ascii_lowercase();
    if !lower.ends_with(".gguf") || file_name.len() < 18 {
        return fallback;
    }
    let stem = &file_name[..file_name.len() - 5];
    let Some(of_pos) = stem.rfind("-of-") else {
        return fallback;
    };
    let total_str = &stem[of_pos + 4..];
    if of_pos < 6 || stem.as_bytes()[of_pos - 6] != b'-' {
        return fallback;
    }
    let idx_str = &stem[of_pos - 5..of_pos];
    if !idx_str.bytes().all(|b| b.is_ascii_digit())
        || !total_str.bytes().all(|b| b.is_ascii_digit())
    {
        return fallback;
    }
    let Ok(total_shards) = total_str.parse::<u32>() else {
        return fallback;
    };
    if total_shards <= 1 || total_shards > 256 {
        return fallback;
    }
    let Some(parent) = path.parent() else {
        return fallback;
    };
    let prefix = &stem[..of_pos - 5];
    let width = total_str.len();
    let mut found = Vec::with_capacity(total_shards as usize);
    for idx in 1..=total_shards {
        let candidate = parent.join(format!(
            "{prefix}{idx:05}-of-{total_shards:0w$}.gguf",
            w = width
        ));
        if candidate.is_file() {
            found.push(candidate);
        }
    }
    if found.len() > 1 {
        found
    } else {
        fallback
    }
}

struct TensorAccumulator {
    block_count: usize,
    layer_attn_bytes: Vec<f64>,
    layer_ffn_bytes: Vec<f64>,
    master_pinned_bytes: f64,
    lazy_engram_bytes: f64,
    saw_nextn_tensor: bool,
    saw_ternary_tensor: bool,
    quant_label: String,
}

impl TensorAccumulator {
    fn new(block_count: usize, quant_label: String) -> Self {
        Self {
            block_count,
            layer_attn_bytes: vec![0.0f64; block_count],
            layer_ffn_bytes: vec![0.0f64; block_count],
            master_pinned_bytes: 0.0f64,
            lazy_engram_bytes: 0.0f64,
            saw_nextn_tensor: false,
            saw_ternary_tensor: false,
            quant_label,
        }
    }

    fn accumulate<R: Read>(&mut self, reader: &mut R, tensor_count: u64) -> u64 {
        let mut parsed_tensors = 0u64;
        for _ in 0..tensor_count.min(32768) {
            let Ok(tname) = read_string(reader) else {
                break;
            };
            let Ok(ndims) = read_u32(reader) else {
                break;
            };
            if ndims > 32 {
                tracing::warn!(
                    tensor = %tname,
                    ndims,
                    "Stopping GGUF tensor table parse: unreasonable tensor rank > 32"
                );
                break;
            }
            let mut elems: u64 = 1;
            let mut dims_ok = true;
            for dim_idx in 0..ndims {
                let Ok(d) = read_u64(reader) else {
                    dims_ok = false;
                    break;
                };
                if dim_idx < 8 {
                    elems = elems.saturating_mul(d);
                } else {
                    // Drain extra dimensions past 8 so the tensor stream stays aligned.
                    elems = elems.saturating_mul(d.max(1));
                }
            }
            if !dims_ok {
                break;
            }
            let Ok(ttype) = read_u32(reader) else {
                break;
            };
            let Ok(_offset) = read_u64(reader) else {
                break;
            };
            parsed_tensors += 1;

            let (bpe, tlabel) = ggml_type_bytes_per_elem(ttype);
            if ttype == 34 || ttype == 35 {
                self.saw_ternary_tensor = true;
                self.quant_label = tlabel.to_string();
            }
            let tensor_bytes = elems as f64 * bpe;
            if tname.contains(".nextn.") || tname.starts_with("nextn.") || tname.contains(".mtp.") {
                self.saw_nextn_tensor = true;
            }
            if tname.contains("per_layer_token_embd")
                || (tname.contains("per_layer_") && !tname.starts_with("blk."))
                || (!tname.starts_with("blk.") && tname.contains("engram"))
            {
                // Per-layer embeddings (PLE / engram) stream lazily from NVMe via `--lazy-mode on`
                // rather than pinning host RAM alongside core transformer weights.
                self.lazy_engram_bytes += tensor_bytes;
                continue;
            }

            if let Some(rest) = tname.strip_prefix("blk.") {
                if let Some((idx_str, suffix)) = rest.split_once('.') {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        if idx < self.block_count {
                            if suffix.contains("ffn") || suffix.contains("exp") {
                                self.layer_ffn_bytes[idx] += tensor_bytes;
                            } else {
                                self.layer_attn_bytes[idx] += tensor_bytes;
                            }
                            continue;
                        }
                    }
                }
            }
            self.master_pinned_bytes += tensor_bytes;
        }
        parsed_tensors
    }
}

/// Scans `path.parent()` for compact (`20 MB ..= 2500 MB`) sibling GGUF files sharing the exact
/// `(vocab_hash, vocab_size)` so users can pick a compatible local draft model in 1 click.
pub fn find_suggested_draft_paths(
    model_path: &Path,
    vocab_hash: &str,
    vocab_size: u32,
) -> Vec<String> {
    if vocab_size == 0 || vocab_hash.trim().is_empty() {
        return Vec::new();
    }
    let Some(dir) = model_path.parent() else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let self_name = model_path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase());
    let mut matches: Vec<(u64, String)> = Vec::new();
    for entry in entries.flatten().take(32) {
        let cand = entry.path();
        if !cand.is_file() {
            continue;
        }
        let Some(fname) = cand
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
        else {
            continue;
        };
        if Some(&fname) == self_name.as_ref()
            || !fname.ends_with(".gguf")
            || fname.contains("mmproj")
        {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let len = meta.len();
        if !(20 * 1024 * 1024..=2500 * 1024 * 1024).contains(&len) {
            continue;
        }
        if let Ok(card) = inspect_gguf_file(&cand, 4096, "f16") {
            if card.vocab_size == vocab_size && card.vocab_hash == vocab_hash {
                matches.push((len, cand.to_string_lossy().into_owned()));
            }
        }
    }
    matches.sort_by_key(|(len, _)| *len);
    matches.into_iter().take(3).map(|(_, p)| p).collect()
}

/// Parses a binary GGUF v2/v3 file header + tensor table to construct a full ModelCard
/// with non-uniform per-layer memory footprints and auto-paired companion mmproj.
pub fn inspect_gguf_file(
    path: &Path,
    target_context: u32,
    kv_quant: &str,
) -> Result<GgufModelCard, String> {
    let shard_paths = collect_split_gguf_paths(path);
    let mut total_bytes: u64 = 0;
    for sp in &shard_paths {
        let meta = fs::metadata(sp).map_err(|e| format!("Cannot stat {}: {}", sp.display(), e))?;
        total_bytes = total_bytes.saturating_add(meta.len());
    }
    let file_size_mb = total_bytes as f64 / (1024.0 * 1024.0);
    let primary_file_len = fs::metadata(path).map(|m| m.len()).unwrap_or(total_bytes);
    let file = File::open(path).map_err(|e| format!("Cannot open {}: {}", path.display(), e))?;
    let mut reader = BufReader::new(file);

    let mut magic = [0u8; 4];
    reader
        .read_exact(&mut magic)
        .map_err(|e| format!("Failed reading GGUF magic: {}", e))?;
    if &magic != GGUF_MAGIC {
        return Err("Not a valid GGUF binary file (bad magic)".to_string());
    }

    let version = read_u32(&mut reader).map_err(|e| format!("Bad GGUF version: {}", e))?;
    if !(2..=3).contains(&version) {
        return Err(format!("Unsupported GGUF version {}", version));
    }

    let tensor_count = read_u64(&mut reader).map_err(|e| format!("Bad tensor_count: {}", e))?;
    let kv_count = read_u64(&mut reader).map_err(|e| format!("Bad kv_count: {}", e))?;

    let mut kv_map: HashMap<String, GgufValue> = HashMap::new();
    for _ in 0..kv_count.min(4096) {
        let key = read_string(&mut reader).map_err(|e| format!("Bad KV key: {}", e))?;
        let vtype = read_u32(&mut reader).map_err(|e| format!("Bad KV type for {}: {}", key, e))?;
        let hash_tokens = key == "tokenizer.ggml.tokens";
        let val = read_value(&mut reader, vtype, hash_tokens, primary_file_len)
            .map_err(|e| format!("Bad KV value for {}: {}", key, e))?;
        kv_map.insert(key, val);
    }

    let get_str = |k: &str| -> Option<String> {
        match kv_map.get(k) {
            Some(GgufValue::Str(s)) => Some(s.clone()),
            _ => None,
        }
    };
    let get_u32 = |k: &str| -> Option<u32> {
        match kv_map.get(k) {
            Some(GgufValue::U32(v)) => Some(*v),
            Some(GgufValue::I32(v)) => Some((*v).max(0) as u32),
            Some(GgufValue::U64(v)) => u32::try_from(*v).ok(),
            _ => None,
        }
    };

    let arch = get_str("general.architecture").unwrap_or_else(|| {
        kv_map
            .keys()
            .find_map(|k| k.strip_suffix(".block_count").map(|s| s.to_string()))
            .unwrap_or_else(|| "unknown".to_string())
    });
    let default_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("custom-model")
        .to_string();
    let name = get_str("general.name")
        .map(|s| s.trim().to_string())
        .filter(|s| !is_generic_model_name(s))
        .unwrap_or_else(|| default_name.clone());
    let basename = get_str("general.basename")
        .map(|s| s.trim().to_string())
        .filter(|s| !is_generic_model_name(s))
        .unwrap_or_else(|| name.clone());

    let block_count = get_u32(&format!("{}.block_count", arch))
        .unwrap_or(32)
        .clamp(1, 4096);
    let embedding_length = get_u32(&format!("{}.embedding_length", arch)).unwrap_or(4096);
    let feed_forward_length = get_u32(&format!("{}.feed_forward_length", arch)).unwrap_or(11008);
    let head_count = get_u32(&format!("{}.attention.head_count", arch))
        .unwrap_or(32)
        .clamp(1, 1024);
    let head_count_kv = get_u32(&format!("{}.attention.head_count_kv", arch))
        .unwrap_or(head_count)
        .max(1);
    let expert_count = get_u32(&format!("{}.expert_count", arch)).unwrap_or(0);
    let expert_used_count = get_u32(&format!("{}.expert_used_count", arch)).unwrap_or(0);
    let context_length = get_u32(&format!("{}.context_length", arch)).unwrap_or(8192);
    let has_chat_template = kv_map.contains_key("tokenizer.chat_template");
    let kv_native_mtp = get_u32(&format!("{}.nextn_predict_layers", arch)).unwrap_or(0) > 0
        || kv_map
            .keys()
            .any(|k| k.contains("nextn") || k.contains("mtp"));
    let explicit_key_dim = get_u32(&format!("{}.attention.key_length", arch))
        .max(get_u32(&format!("{}.attention.value_length", arch)));
    let full_attn_interval = get_u32(&format!("{}.full_attention_interval", arch))
        .unwrap_or(1)
        .max(1);

    let (vocab_size, vocab_hash) = match kv_map.get("tokenizer.ggml.tokens") {
        Some(GgufValue::ArraySummary { len, hash }) => (
            u32::try_from(*len).unwrap_or(u32::MAX),
            format!("{:016x}", hash),
        ),
        _ => (
            32000,
            format!("{:016x}", fnv1a_update(0xcbf29ce484222325, arch.as_bytes())),
        ),
    };

    let quant_label = get_u32("general.file_type")
        .map(file_type_to_quant_label)
        .unwrap_or("Q4_K_M")
        .to_string();

    // Parse tensor table across primary and any sibling split shards.
    let mut acc = TensorAccumulator::new(block_count as usize, quant_label);
    let mut parsed_tensors = acc.accumulate(&mut reader, tensor_count);
    let mut expected_total_tensors = tensor_count;
    let primary_canon = fs::canonicalize(path).ok();
    for sp in &shard_paths {
        if primary_canon
            .as_ref()
            .is_some_and(|p| fs::canonicalize(sp).ok().as_ref() == Some(p))
            || sp == path
        {
            continue;
        }
        let Ok(f) = File::open(sp) else {
            continue;
        };
        let shard_file_len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let mut r = BufReader::new(f);
        let mut smagic = [0u8; 4];
        if r.read_exact(&mut smagic).is_err() || &smagic != GGUF_MAGIC {
            continue;
        }
        let Ok(sver) = read_u32(&mut r) else {
            continue;
        };
        if !(2..=3).contains(&sver) {
            continue;
        }
        let Ok(stensors) = read_u64(&mut r) else {
            continue;
        };
        let Ok(skvs) = read_u64(&mut r) else {
            continue;
        };
        let mut kv_ok = true;
        for _ in 0..skvs.min(4096) {
            if read_string(&mut r).is_err() {
                kv_ok = false;
                break;
            }
            let Ok(vt) = read_u32(&mut r) else {
                kv_ok = false;
                break;
            };
            if read_value(&mut r, vt, false, shard_file_len).is_err() {
                kv_ok = false;
                break;
            }
        }
        if !kv_ok {
            continue;
        }
        expected_total_tensors = expected_total_tensors.saturating_add(stensors);
        parsed_tensors = parsed_tensors.saturating_add(acc.accumulate(&mut r, stensors));
    }
    let layer_attn_bytes = acc.layer_attn_bytes;
    let layer_ffn_bytes = acc.layer_ffn_bytes;
    let master_pinned_bytes = acc.master_pinned_bytes;
    let has_native_mtp = kv_native_mtp || acc.saw_nextn_tensor;
    let (lazy_engram_mb, lazy_engram_external) = if acc.lazy_engram_bytes > 0.0 {
        (acc.lazy_engram_bytes / (1024.0 * 1024.0), false)
    } else if let Some((_, mb)) = find_companion_engram(path) {
        (mb, true)
    } else {
        (0.0, false)
    };
    let saw_ternary_tensor = acc.saw_ternary_tensor;
    let quant_label = acc.quant_label;

    let arch_mode =
        if saw_ternary_tensor || quant_label.starts_with("TQ") || arch.contains("bitnet") {
            ModelArchMode::Ternary
        } else if expert_count > 1 {
            ModelArchMode::MoE
        } else {
            ModelArchMode::Dense
        };

    let (mmproj_path, mmproj_size_mb) = match find_companion_mmproj(path) {
        Some((p, mb)) => (Some(p.to_string_lossy().into_owned()), mb),
        None => (None, 0.0),
    };

    // Exact per-layer GQA KV cache formula: 2 (K+V) * head_count_kv * head_dim * ctx * kv_bytes,
    // scaled per-layer when hybrid architectures use `full_attention_interval > 1`.
    let head_dim = explicit_key_dim.map(|d| d as f64).unwrap_or_else(|| {
        if head_count > 0 {
            embedding_length as f64 / head_count as f64
        } else {
            128.0
        }
    });
    let kv_bpe = kv_bytes_per_elem(kv_quant);
    let eff_ctx_u32 = target_context.min(context_length.max(4096));
    let eff_ctx = eff_ctx_u32 as f64;
    let per_layer_kv_mb =
        (2.0 * head_count_kv as f64 * head_dim * eff_ctx * kv_bpe) / (1024.0 * 1024.0);

    let active_resident_mb = (file_size_mb - acc.lazy_engram_bytes / (1024.0 * 1024.0)).max(64.0);
    let fallback_layer_mb = (active_resident_mb * 0.90) / block_count as f64;
    let mut per_layer_profiles = Vec::with_capacity(block_count as usize);
    let exact_tensor_table =
        kv_count <= 4096 && parsed_tensors == expected_total_tensors && expected_total_tensors > 0;
    for i in 0..block_count as usize {
        let (attn_mb, ffn_mb) =
            if exact_tensor_table && (layer_attn_bytes[i] + layer_ffn_bytes[i]) > 0.0 {
                (
                    layer_attn_bytes[i] / (1024.0 * 1024.0),
                    layer_ffn_bytes[i] / (1024.0 * 1024.0),
                )
            } else if arch_mode == ModelArchMode::MoE {
                (fallback_layer_mb * 0.18, fallback_layer_mb * 0.82)
            } else {
                (fallback_layer_mb * 0.34, fallback_layer_mb * 0.66)
            };
        let layer_kv_mb = if full_attn_interval > 1 {
            if (i + 1) % (full_attn_interval as usize) == 0 {
                per_layer_kv_mb
            } else {
                // Recurrent/linear-attention layers hold compact fixed state rather than O(ctx) KV.
                2.0
            }
        } else {
            per_layer_kv_mb
        };
        per_layer_profiles.push(LayerFootprint {
            layer_index: i as u32,
            attention_weight_mb: attn_mb,
            ffn_or_expert_weight_mb: ffn_mb,
            total_weight_mb: attn_mb + ffn_mb,
            kv_cache_mb: layer_kv_mb,
            is_moe_layer: arch_mode == ModelArchMode::MoE && ffn_mb > attn_mb * 1.5,
        });
    }

    let master_pinned_overhead_mb = if parsed_tensors > 0 && master_pinned_bytes > 0.0 {
        (master_pinned_bytes / (1024.0 * 1024.0)) + mmproj_size_mb
    } else {
        (active_resident_mb * 0.08).max(96.0) + mmproj_size_mb
    };

    let estimated_params_b = ((file_size_mb * 1024.0 * 1024.0) / 0.58) / 1e9;
    let active_params_b = if expert_count > 1 && expert_used_count > 0 {
        estimated_params_b * (0.12 + 0.88 * (expert_used_count as f64 / expert_count as f64))
    } else {
        estimated_params_b
    };

    Ok(GgufModelCard {
        path: path.to_string_lossy().into_owned(),
        file_size_mb,
        gguf_version: version,
        name,
        basename,
        architecture: arch,
        arch_mode,
        quant_label,
        block_count,
        embedding_length,
        feed_forward_length,
        head_count,
        head_count_kv,
        expert_count,
        expert_used_count,
        context_length,
        profiled_context: eff_ctx_u32,
        profiled_kv_quant: Some(kv_quant.to_string()),
        has_chat_template,
        has_native_mtp,
        vocab_size,
        vocab_hash,
        mmproj_path,
        mmproj_size_mb,
        master_pinned_overhead_mb,
        lazy_engram_mb,
        lazy_engram_external,
        per_layer_profiles,
        estimated_params_b,
        active_params_b,
    })
}

fn is_generic_model_name(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.len() <= 1
        || matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "src"
                | "hf"
                | "tmp"
                | "out"
                | "dir"
                | "llm"
                | "bin"
                | "model"
                | "models"
                | "output"
                | "gguf"
                | "weights"
                | "checkpoint"
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_gguf_str(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    }

    fn build_synthetic_gguf(
        arch: &str,
        blocks: u32,
        experts: u32,
        tensor_type: u32,
        tokens: &[&str],
    ) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"GGUF");
        buf.extend_from_slice(&3u32.to_le_bytes()); // v3
                                                    // 3 tensors: token_embd + blk.0.attn_q + blk.0.ffn_gate_exps
        buf.extend_from_slice(&3u64.to_le_bytes());
        let kv_count: u64 = if experts > 0 { 8 } else { 7 };
        buf.extend_from_slice(&kv_count.to_le_bytes());

        // 1. general.architecture
        write_gguf_str(&mut buf, "general.architecture");
        buf.extend_from_slice(&8u32.to_le_bytes());
        write_gguf_str(&mut buf, arch);

        // 2. general.name
        write_gguf_str(&mut buf, "general.name");
        buf.extend_from_slice(&8u32.to_le_bytes());
        write_gguf_str(&mut buf, "Test-Model-GGUF");

        // 3. block_count
        write_gguf_str(&mut buf, &format!("{}.block_count", arch));
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&blocks.to_le_bytes());

        // 4. context_length
        write_gguf_str(&mut buf, &format!("{}.context_length", arch));
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&32768u32.to_le_bytes());

        // 5. head_count_kv
        write_gguf_str(&mut buf, &format!("{}.attention.head_count_kv", arch));
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&8u32.to_le_bytes());

        // 6. chat_template
        write_gguf_str(&mut buf, "tokenizer.chat_template");
        buf.extend_from_slice(&8u32.to_le_bytes());
        write_gguf_str(
            &mut buf,
            "{% for m in messages %}{{ m.content }}{% endfor %}",
        );

        // 7. tokenizer.ggml.tokens
        write_gguf_str(&mut buf, "tokenizer.ggml.tokens");
        buf.extend_from_slice(&9u32.to_le_bytes()); // array
        buf.extend_from_slice(&8u32.to_le_bytes()); // string elem
        buf.extend_from_slice(&(tokens.len() as u64).to_le_bytes());
        for t in tokens {
            write_gguf_str(&mut buf, t);
        }

        if experts > 0 {
            write_gguf_str(&mut buf, &format!("{}.expert_count", arch));
            buf.extend_from_slice(&4u32.to_le_bytes());
            buf.extend_from_slice(&experts.to_le_bytes());
        }

        // Tensors
        for (name, d0, d1) in [
            ("token_embd.weight", 4096u64, 32000u64),
            ("blk.0.attn_q.weight", 4096u64, 4096u64),
            ("blk.0.ffn_gate_exps.weight", 4096u64, 16384u64),
        ] {
            write_gguf_str(&mut buf, name);
            buf.extend_from_slice(&2u32.to_le_bytes());
            buf.extend_from_slice(&d0.to_le_bytes());
            buf.extend_from_slice(&d1.to_le_bytes());
            buf.extend_from_slice(&tensor_type.to_le_bytes());
            buf.extend_from_slice(&0u64.to_le_bytes());
        }
        buf
    }

    #[test]
    fn parses_moe_header_non_uniform_layers_and_pairs_mmproj() {
        let dir = std::env::temp_dir().join("silica_gguf_test_moe");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let model_path = dir.join("qwen3-vl-30b-q4_k_m.gguf");
        let mmproj_path = dir.join("qwen3-mmproj-f16.gguf");
        let bytes = build_synthetic_gguf("qwen3moe", 48, 128, 12, &["<bos>", "hello", "world"]);
        fs::File::create(&model_path)
            .unwrap()
            .write_all(&bytes)
            .unwrap();
        fs::File::create(&mmproj_path)
            .unwrap()
            .write_all(&vec![0u8; 2 * 1024 * 1024])
            .unwrap();

        let card = inspect_gguf_file(&model_path, 32768, "q8_0").expect("should parse GGUF");
        assert_eq!(card.architecture, "qwen3moe");
        assert_eq!(card.arch_mode, ModelArchMode::MoE);
        assert_eq!(card.block_count, 48);
        assert_eq!(card.expert_count, 128);
        assert!(card.has_chat_template);
        assert_eq!(card.vocab_size, 3);
        assert!(card.mmproj_path.as_deref().unwrap_or("").contains("mmproj"));
        assert!(card.mmproj_size_mb >= 1.9);
        assert!(card.master_pinned_overhead_mb > card.mmproj_size_mb);
        assert_eq!(card.per_layer_profiles.len(), 48);
        assert!(
            card.per_layer_profiles[0].ffn_or_expert_weight_mb
                > card.per_layer_profiles[0].attention_weight_mb
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn infers_architecture_from_metadata_when_general_architecture_is_missing() {
        let dir = std::env::temp_dir().join("silica_gguf_arch_infer_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut bytes = build_synthetic_gguf("qwen3moe", 8, 0, 1, &["a", "b"]);
        let needle = b"general.architecture";
        if let Some(pos) = bytes.windows(needle.len()).position(|w| w == needle) {
            bytes[pos + needle.len() - 1] = b'X';
        }
        let path = dir.join("arch-infer.gguf");
        fs::write(&path, &bytes).unwrap();

        let card = inspect_gguf_file(&path, 4096, "q8_0").expect("should parse");
        assert_eq!(card.architecture, "qwen3moe");
        assert_eq!(card.block_count, 8);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_ternary_tq1_0_and_vocab_hash_changes() {
        let dir = std::env::temp_dir().join("silica_gguf_test_tq1");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let p1 = dir.join("bitnet-tq1.gguf");
        let p2 = dir.join("bitnet-other-vocab.gguf");
        fs::write(
            &p1,
            build_synthetic_gguf("bitnet", 36, 0, 34, &["a", "b", "c"]),
        )
        .unwrap();
        fs::write(
            &p2,
            build_synthetic_gguf("bitnet", 36, 0, 34, &["x", "y", "z"]),
        )
        .unwrap();

        let c1 = inspect_gguf_file(&p1, 8192, "f16").unwrap();
        let c2 = inspect_gguf_file(&p2, 8192, "f16").unwrap();
        assert_eq!(c1.arch_mode, ModelArchMode::Ternary);
        assert_eq!(c1.quant_label, "TQ1_0");
        assert_ne!(c1.vocab_hash, c2.vocab_hash);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn generic_general_name_falls_back_to_file_stem() {
        assert!(is_generic_model_name(""));
        assert!(is_generic_model_name("   "));
        assert!(is_generic_model_name("x"));
        assert!(is_generic_model_name("Src"));
        assert!(is_generic_model_name("Hf"));
        assert!(is_generic_model_name("model"));
        assert!(is_generic_model_name("  output  "));
        assert!(!is_generic_model_name("Yi"));
        assert!(!is_generic_model_name("Phi"));
        assert!(!is_generic_model_name("Test-Model-GGUF"));

        let dir = std::env::temp_dir().join("silica_gguf_generic_name_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let build_named_gguf = |name: &str, basename: Option<&str>| -> Vec<u8> {
            let kv_count: u64 = if basename.is_some() { 4 } else { 3 };
            let mut buf = Vec::new();
            buf.extend_from_slice(b"GGUF");
            buf.extend_from_slice(&3u32.to_le_bytes());
            buf.extend_from_slice(&0u64.to_le_bytes());
            buf.extend_from_slice(&kv_count.to_le_bytes());
            write_gguf_str(&mut buf, "general.architecture");
            buf.extend_from_slice(&8u32.to_le_bytes());
            write_gguf_str(&mut buf, "qwen35");
            write_gguf_str(&mut buf, "general.name");
            buf.extend_from_slice(&8u32.to_le_bytes());
            write_gguf_str(&mut buf, name);
            if let Some(base) = basename {
                write_gguf_str(&mut buf, "general.basename");
                buf.extend_from_slice(&8u32.to_le_bytes());
                write_gguf_str(&mut buf, base);
            }
            write_gguf_str(&mut buf, "qwen35.block_count");
            buf.extend_from_slice(&4u32.to_le_bytes());
            buf.extend_from_slice(&24u32.to_le_bytes());
            buf
        };

        let path = dir.join("Inkling-2-Mini-Uncensored-AD-IQ4_XS.gguf");
        let missing_base_bytes = build_named_gguf("Src", None);
        fs::write(&path, missing_base_bytes).unwrap();
        let card = inspect_gguf_file(&path, 4096, "q8_0").expect("should parse");
        assert_eq!(card.name, "Inkling-2-Mini-Uncensored-AD-IQ4_XS");
        assert_eq!(card.basename, "Inkling-2-Mini-Uncensored-AD-IQ4_XS");

        let generic_bytes = build_named_gguf("Src", Some("Hf"));
        fs::write(&path, generic_bytes).unwrap();
        let card2 = inspect_gguf_file(&path, 4096, "q8_0").expect("should parse");
        assert_eq!(card2.name, "Inkling-2-Mini-Uncensored-AD-IQ4_XS");
        assert_eq!(card2.basename, "Inkling-2-Mini-Uncensored-AD-IQ4_XS");

        let path2 = dir.join("fallback-stem-unused.gguf");
        let valid_name_bytes = build_named_gguf("Inkling-2-Mini", Some("Hf"));
        fs::write(&path2, valid_name_bytes).unwrap();
        let card3 = inspect_gguf_file(&path2, 4096, "q8_0").expect("should parse");
        assert_eq!(card3.name, "Inkling-2-Mini");
        assert_eq!(card3.basename, "Inkling-2-Mini");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn maps_modern_ggml_quant_types_and_file_types_accurately() {
        assert_eq!(file_type_to_quant_label(30), "IQ4_XS");
        assert_eq!(file_type_to_quant_label(41), "Q2_0");
        assert_eq!(ggml_type_bytes_per_elem(20), (18.0 / 32.0, "IQ4_NL"));
        assert_eq!(ggml_type_bytes_per_elem(23), (136.0 / 256.0, "IQ4_XS"));
        assert_eq!(ggml_type_bytes_per_elem(42), (18.0 / 64.0, "Q2_0"));
    }

    #[test]
    fn sums_all_shards_and_tensors_for_split_gguf() {
        let dir = std::env::temp_dir().join(format!(
            "silica-split-gguf-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let make_shard = |pad_bytes: usize| {
            let mut buf = Vec::new();
            buf.extend_from_slice(GGUF_MAGIC);
            buf.extend_from_slice(&3u32.to_le_bytes());
            buf.extend_from_slice(&0u64.to_le_bytes());
            buf.extend_from_slice(&2u64.to_le_bytes());
            write_gguf_str(&mut buf, "general.architecture");
            buf.extend_from_slice(&8u32.to_le_bytes());
            write_gguf_str(&mut buf, "qwen35");
            write_gguf_str(&mut buf, "qwen35.block_count");
            buf.extend_from_slice(&4u32.to_le_bytes());
            buf.extend_from_slice(&16u32.to_le_bytes());
            buf.resize(buf.len() + pad_bytes, 0);
            buf
        };
        let p1 = dir.join("Demo-IQ3_XXS-00001-of-00002.gguf");
        let p2 = dir.join("Demo-IQ3_XXS-00002-of-00002.gguf");
        fs::write(&p1, make_shard(1024 * 1024)).unwrap();
        fs::write(&p2, make_shard(2 * 1024 * 1024)).unwrap();
        let card = inspect_gguf_file(&p1, 4096, "q8_0").expect("split gguf inspect");
        assert!(
            card.file_size_mb > 2.9,
            "expected sum of both shards >2.9 MB, got {}",
            card.file_size_mb
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn separates_per_layer_token_embd_engram_from_pinned_overhead() {
        let dir = std::env::temp_dir().join(format!(
            "silica-engram-gguf-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let mut buf = Vec::new();
        buf.extend_from_slice(GGUF_MAGIC);
        buf.extend_from_slice(&3u32.to_le_bytes());
        buf.extend_from_slice(&3u64.to_le_bytes()); // 3 tensors
        buf.extend_from_slice(&4u64.to_le_bytes()); // 4 KVs
        write_gguf_str(&mut buf, "general.architecture");
        buf.extend_from_slice(&8u32.to_le_bytes());
        write_gguf_str(&mut buf, "qwen4exp");
        write_gguf_str(&mut buf, "qwen4exp.block_count");
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&4u32.to_le_bytes());
        write_gguf_str(&mut buf, "qwen4exp.expert_count");
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&64u32.to_le_bytes());
        write_gguf_str(&mut buf, "qwen4exp.full_attention_interval");
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&4u32.to_le_bytes());

        // Tensor 1: token_embd (F32 = 4 B/elem => 16 MB)
        for (tname, dims, ttype) in [
            ("token_embd.weight", (2048u64, 2048u64), 0u32),
            ("per_layer_token_embd.weight", (2048u64, 65536u64), 0u32),
            ("blk.0.nextn.eh_proj.weight", (2048u64, 2048u64), 0u32),
        ] {
            write_gguf_str(&mut buf, tname);
            buf.extend_from_slice(&2u32.to_le_bytes());
            buf.extend_from_slice(&dims.0.to_le_bytes());
            buf.extend_from_slice(&dims.1.to_le_bytes());
            buf.extend_from_slice(&ttype.to_le_bytes());
            buf.extend_from_slice(&0u64.to_le_bytes());
        }
        let path = dir.join("Qwen4-Test-IQ4_XS.gguf");
        fs::write(&path, buf).unwrap();

        let card = inspect_gguf_file(&path, 8192, "q8_0").expect("should parse engram gguf");
        assert!(card.has_native_mtp, "nextn tensor must detect Native MTP");
        assert!(
            (card.lazy_engram_mb - 512.0).abs() < 1.0,
            "per_layer_token_embd should be tracked in lazy_engram_mb (~512 MB), got {}",
            card.lazy_engram_mb
        );
        assert!(
            card.master_pinned_overhead_mb < 32.0,
            "engram must not inflate master_pinned_overhead_mb, got {}",
            card.master_pinned_overhead_mb
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn companion_engram_requires_dedicated_subdir_and_marks_external() {
        let dir = std::env::temp_dir().join(format!(
            "silica-engram-companion-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let model_path = dir.join("Model-engram.gguf");
        fs::write(
            &model_path,
            build_synthetic_gguf("qwen3", 4, 0, 12, &["<bos>", "hello"]),
        )
        .unwrap();
        // An unrelated sibling containing "engram" must never be treated as this model's PLE file.
        fs::write(dir.join("Other-engram.gguf"), vec![0u8; 512 * 1024]).unwrap();
        assert!(find_companion_engram(&model_path).is_none());
        let inline = inspect_gguf_file(&model_path, 8192, "q8_0").unwrap();
        assert_eq!(inline.lazy_engram_mb, 0.0);
        assert!(!inline.lazy_engram_external);

        let engram_dir = dir.join("engram");
        fs::create_dir_all(&engram_dir).unwrap();
        fs::write(engram_dir.join("Model-engram.gguf"), vec![0u8; 1024 * 1024]).unwrap();
        let card = inspect_gguf_file(&model_path, 8192, "q8_0").unwrap();
        assert!(card.lazy_engram_external);
        assert!((card.lazy_engram_mb - 1.0).abs() < 0.05);
        let _ = fs::remove_dir_all(&dir);
    }
}
