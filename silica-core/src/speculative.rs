//! Speculative decoding coordinator:
//! - Native MTP (`NextN`) detection
//! - Pure-Rust Prompt Lookup (N-gram) speculative token predictor
//! - External Draft Model (`--model-draft`) with strict GGUF vocab-hash verification

use crate::gguf::GgufModelCard;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeculativeMode {
    Off,
    NativeMtp,
    #[serde(alias = "prompt_lookup")]
    PromptLookupNgram,
    ExternalDraft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftSpecType {
    ServerAuto,
    DraftSimple,
    DraftDflash,
}

impl DraftSpecType {
    pub fn as_llama_spec_type(self) -> Option<&'static str> {
        match self {
            Self::ServerAuto => None,
            Self::DraftSimple => Some("draft-simple"),
            Self::DraftDflash => Some("draft-dflash"),
        }
    }
}

/// Resolves the optional UI draft algorithm without overriding llama.cpp's GGUF metadata
/// auto-detection for ordinary drafts. DFlash needs an explicit type when ngram-mod is stacked.
pub fn resolve_draft_spec_type(
    requested: Option<&str>,
    draft_path: Option<&str>,
) -> Result<DraftSpecType, String> {
    let requested = requested
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("auto")
        .to_ascii_lowercase();
    match requested.as_str() {
        "auto" => {
            let is_dflash = draft_path
                .and_then(|path| std::path::Path::new(path).file_name())
                .map(|name| {
                    name.to_string_lossy()
                        .to_ascii_lowercase()
                        .contains("dflash")
                })
                .unwrap_or(false);
            Ok(if is_dflash {
                DraftSpecType::DraftDflash
            } else {
                DraftSpecType::ServerAuto
            })
        }
        "draft-simple" => Ok(DraftSpecType::DraftSimple),
        "draft-dflash" => Ok(DraftSpecType::DraftDflash),
        other => Err(format!(
            "Unsupported draftSpecType '{}'; expected auto, draft-simple, or draft-dflash",
            other
        )),
    }
}

pub fn validate_draft_spec_compatibility(
    draft_type: DraftSpecType,
    draft_architecture: &str,
) -> Result<(), String> {
    if draft_type == DraftSpecType::DraftDflash && draft_architecture != "dflash" {
        return Err(format!(
            "draft-dflash requires a DFlash draft GGUF, but the selected draft architecture is '{}'",
            draft_architecture
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DraftValidationResult {
    pub compatible: bool,
    pub main_vocab_hash: String,
    pub draft_vocab_hash: String,
    pub reason: String,
}

/// Validates that a draft GGUF model shares the exact tokenizer vocabulary hash of the main model.
pub fn validate_draft_vocab(
    main_card: &GgufModelCard,
    draft_card: &GgufModelCard,
) -> DraftValidationResult {
    let compatible = !main_card.vocab_hash.is_empty()
        && main_card.vocab_hash == draft_card.vocab_hash
        && main_card.vocab_size == draft_card.vocab_size;

    let reason = if compatible {
        format!(
            "Verified identical vocabulary hash ({}, {} tokens)",
            main_card.vocab_hash, main_card.vocab_size
        )
    } else {
        format!(
            "Vocab hash mismatch: main={} ({} tokens) vs draft={} ({} tokens) — draft model rejected",
            main_card.vocab_hash, main_card.vocab_size, draft_card.vocab_hash, draft_card.vocab_size
        )
    };

    DraftValidationResult {
        compatible,
        main_vocab_hash: main_card.vocab_hash.clone(),
        draft_vocab_hash: draft_card.vocab_hash.clone(),
        reason,
    }
}

/// Pure-Rust N-gram Prompt Lookup decoder: searches prompt history for the longest suffix match
/// and proposes up to `max_draft` continuation tokens with zero extra VRAM cost.
#[allow(dead_code)]
pub fn prompt_lookup_ngram(tokens: &[u32], ngram_size: usize, max_draft: usize) -> Vec<u32> {
    if ngram_size == 0 || max_draft == 0 || tokens.len() <= ngram_size {
        return Vec::new();
    }
    let needle = &tokens[tokens.len() - ngram_size..];
    let search_limit = tokens.len() - ngram_size;
    for pos in (0..search_limit).rev() {
        if &tokens[pos..pos + ngram_size] == needle {
            let start = pos + ngram_size;
            let end = (start + max_draft).min(tokens.len());
            if end > start {
                return tokens[start..end].to_vec();
            }
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_lookup_predicts_repeated_code_patterns() {
        let stream = vec![10, 20, 30, 40, 50, 60, 99, 10, 20, 30];
        let predicted = prompt_lookup_ngram(&stream, 3, 4);
        assert_eq!(predicted, vec![40, 50, 60, 99]);
    }

    #[test]
    fn draft_type_auto_preserves_server_detection_and_recognizes_dflash() {
        assert_eq!(
            resolve_draft_spec_type(None, Some("tiny-draft.gguf")).unwrap(),
            DraftSpecType::ServerAuto
        );
        assert_eq!(
            resolve_draft_spec_type(
                Some("auto"),
                Some("C:/models/dflash-Qwen4-35B-A3B-Q4_K_M.gguf")
            )
            .unwrap(),
            DraftSpecType::DraftDflash
        );
        assert_eq!(
            resolve_draft_spec_type(Some("draft-simple"), Some("dflash-draft.gguf")).unwrap(),
            DraftSpecType::DraftSimple
        );
    }

    #[test]
    fn draft_type_rejects_unknown_values_and_architecture_mismatch() {
        assert!(resolve_draft_spec_type(Some("draft-eagle3"), Some("draft.gguf")).is_err());
        assert!(validate_draft_spec_compatibility(DraftSpecType::DraftDflash, "qwen3moe").is_err());
        assert!(validate_draft_spec_compatibility(DraftSpecType::DraftDflash, "dflash").is_ok());
        assert!(validate_draft_spec_compatibility(DraftSpecType::ServerAuto, "qwen3moe").is_ok());
    }
}
