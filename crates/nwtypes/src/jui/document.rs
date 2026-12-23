//! Source-aware JUI document ownership.
//!
//! This layer deliberately lives beside the JUI parser rather than in an
//! editor integration. It owns exact source retention, recovery-mode source
//! repairs, dirty tracking, save validation, and exhaustive source inverses.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{JuiError, JuiFile, JuiValidationOptions, write_jui};

/// Whether a source-aware JUI document has a semantic tree or requires source
/// repair before semantic editing and saving.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum JuiDocumentMode {
    /// The current source is unique-key, valid UTF-8 JSON.
    Semantic,
    /// The current bytes cannot be represented losslessly by [`JuiFile`].
    Recovery,
}

/// Losslessly retained source that cannot currently be represented as a
/// semantic JUI tree.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JuiRecoverySource {
    /// Exact current source bytes.
    pub bytes:          Vec<u8>,
    /// Best-effort ordinary JSON value, when parsing reached one.
    pub partial_value:  Option<Value>,
    /// Human-readable parse or duplicate-key error.
    pub error:          String,
    /// Whether recovery was entered because object keys were duplicated.
    pub duplicate_keys: bool,
}

/// Authoritative content held by a source-aware JUI document.
#[derive(Clone, Debug)]
pub enum JuiDocumentContent {
    /// A lossless semantic JUI tree.
    Semantic(JuiFile),
    /// Exact malformed or otherwise non-representable source.
    Recovery(JuiRecoverySource),
}

/// A source-level JUI edit. Semantic tree edits use [`JuiFile`]'s typed
/// mutation APIs; these variants are reserved for recovery/source mode.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum JuiSourceEdit {
    /// Replace the complete source byte stream.
    ReplaceSource {
        /// Replacement bytes.
        bytes: Vec<u8>,
    },
    /// Replace one half-open source byte range.
    PatchSource {
        /// Inclusive byte offset.
        start: usize,
        /// Exclusive byte offset.
        end:   usize,
        /// Replacement bytes.
        bytes: Vec<u8>,
    },
}

/// The result of a source edit, including an exhaustive inverse.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JuiSourceEditResult {
    /// User-facing undo label.
    pub label:   String,
    /// Exact inverse restoring the complete pre-edit source.
    pub inverse: JuiSourceEdit,
}

/// A source-aware, frontend-independent JUI document.
#[derive(Clone, Debug)]
pub struct JuiDocument {
    content:        JuiDocumentContent,
    original_bytes: Vec<u8>,
    dirty:          bool,
}

impl JuiDocument {
    /// Opens arbitrary bytes without discarding malformed, duplicate-key, or
    /// non-UTF-8 source.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            content:        parse_content(bytes),
            original_bytes: bytes.to_vec(),
            dirty:          false,
        }
    }

    /// Creates a source-aware document from an authored semantic file.
    pub fn from_file(file: JuiFile) -> Result<Self, JuiError> {
        let bytes = serialize_file(&file)?;
        Ok(Self {
            content:        JuiDocumentContent::Semantic(file),
            original_bytes: bytes,
            dirty:          true,
        })
    }

    /// Returns the current document mode.
    #[must_use]
    pub const fn mode(&self) -> JuiDocumentMode {
        match self.content {
            JuiDocumentContent::Semantic(_) => JuiDocumentMode::Semantic,
            JuiDocumentContent::Recovery(_) => JuiDocumentMode::Recovery,
        }
    }

    /// Checks whether the current document differs from its saved baseline.
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Returns the current semantic file, when source repair is not required.
    #[must_use]
    pub const fn file(&self) -> Option<&JuiFile> {
        match &self.content {
            JuiDocumentContent::Semantic(file) => Some(file),
            JuiDocumentContent::Recovery(_) => None,
        }
    }

    /// Returns mutable semantic access and marks the source-aware document
    /// dirty. Callers should prefer [`JuiFile`]'s typed mutation methods.
    pub fn file_mut(&mut self) -> Option<&mut JuiFile> {
        match &mut self.content {
            JuiDocumentContent::Semantic(file) => {
                self.dirty = true;
                Some(file)
            }
            JuiDocumentContent::Recovery(_) => None,
        }
    }

    /// Returns recovery details, when the current source is not semantic.
    #[must_use]
    pub const fn recovery(&self) -> Option<&JuiRecoverySource> {
        match &self.content {
            JuiDocumentContent::Semantic(_) => None,
            JuiDocumentContent::Recovery(recovery) => Some(recovery),
        }
    }

    /// Serializes the current authoritative content. Untouched valid and
    /// recovery documents return their exact source bytes.
    pub fn to_bytes(&self) -> Result<Vec<u8>, JuiError> {
        match &self.content {
            JuiDocumentContent::Semantic(file) => serialize_file(file),
            JuiDocumentContent::Recovery(recovery) => Ok(recovery.bytes.clone()),
        }
    }

    /// Applies a source repair transactionally and returns an exact inverse.
    pub fn apply_source_edit(
        &mut self,
        edit: JuiSourceEdit,
    ) -> Result<JuiSourceEditResult, JuiError> {
        let before = self.to_bytes()?;
        let mut after = before.clone();
        let label = match edit {
            JuiSourceEdit::ReplaceSource {
                bytes,
            } => {
                after = bytes;
                "Replace JUI source"
            }
            JuiSourceEdit::PatchSource {
                start,
                end,
                bytes,
            } => {
                if start > end || end > after.len() {
                    return Err(JuiError::msg(format!(
                        "JUI source patch range {start}..{end} is outside {} bytes",
                        after.len()
                    )));
                }
                after.splice(start..end, bytes);
                "Edit JUI source"
            }
        };
        self.content = parse_content(&after);
        self.dirty = after != self.original_bytes;
        Ok(JuiSourceEditResult {
            label:   label.to_string(),
            inverse: JuiSourceEdit::ReplaceSource {
                bytes: before
            },
        })
    }

    /// Ensures the source can be saved semantically for the requested game
    /// build. Recovery source is retained but deliberately save-blocking.
    pub fn validate_for_save(&self, options: &JuiValidationOptions) -> Result<(), JuiError> {
        let file = self.file().ok_or_else(|| {
            JuiError::msg("JUI recovery source must parse cleanly before it can be saved")
        })?;
        if let Some(diagnostic) = file
            .validate(options)
            .into_iter()
            .find(super::JuiDiagnostic::save_blocking)
        {
            return Err(JuiError::msg(format!(
                "{}: {}",
                diagnostic.code, diagnostic.message
            )));
        }
        let _ = file.to_json_bytes()?;
        Ok(())
    }

    /// Establishes the current bytes as the saved baseline while retaining
    /// them exactly for future no-op writes.
    pub fn mark_saved(&mut self) -> Result<(), JuiError> {
        let bytes = self.to_bytes()?;
        self.content = parse_content(&bytes);
        self.original_bytes = bytes;
        self.dirty = false;
        Ok(())
    }

    /// Restores the exact saved baseline.
    pub fn revert(&mut self) {
        self.content = parse_content(&self.original_bytes);
        self.dirty = false;
    }
}

fn parse_content(bytes: &[u8]) -> JuiDocumentContent {
    match JuiFile::parse(bytes) {
        Ok(file) => JuiDocumentContent::Semantic(file),
        Err(error) => JuiDocumentContent::Recovery(JuiRecoverySource {
            bytes:          bytes.to_vec(),
            partial_value:  serde_json::from_slice(bytes).ok(),
            duplicate_keys: matches!(error, JuiError::DuplicateKey { .. }),
            error:          error.to_string(),
        }),
    }
}

fn serialize_file(file: &JuiFile) -> Result<Vec<u8>, JuiError> {
    let mut bytes = Vec::new();
    write_jui(&mut bytes, file)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jui::CURRENT_JUI_GAME_BUILD;

    #[test]
    fn untouched_semantic_source_is_byte_exact() {
        let source = b"{\r\n  \"version\": 1, \"root\": {\"type\": \"col\"}\r\n}";
        let document = JuiDocument::from_bytes(source);
        assert_eq!(document.mode(), JuiDocumentMode::Semantic);
        assert_eq!(document.to_bytes().expect("serialize"), source);
        assert!(!document.is_dirty());
    }

    #[test]
    fn recovery_repairs_have_exact_inverse() {
        let source = br#"{"root":{"type":"col", "type":"row"}}"#;
        let mut document = JuiDocument::from_bytes(source);
        assert_eq!(document.mode(), JuiDocumentMode::Recovery);
        assert!(document.recovery().expect("recovery").duplicate_keys);

        let repaired = br#"{"version":1,"root":{"type":"col"}}"#.to_vec();
        let result = document
            .apply_source_edit(JuiSourceEdit::ReplaceSource {
                bytes: repaired.clone(),
            })
            .expect("repair");
        assert_eq!(document.mode(), JuiDocumentMode::Semantic);
        assert_eq!(document.to_bytes().expect("serialize"), repaired);
        assert!(document.is_dirty());

        document.apply_source_edit(result.inverse).expect("inverse");
        assert_eq!(document.mode(), JuiDocumentMode::Recovery);
        assert_eq!(document.to_bytes().expect("serialize"), source);
        assert!(!document.is_dirty());
    }

    #[test]
    fn semantic_edits_remain_dirty_after_mark_saved() {
        let mut document = JuiDocument::from_bytes(br#"{"version":1}"#);
        document
            .file_mut()
            .expect("semantic")
            .set_property_at("", "root", serde_json::json!({"type":"col"}))
            .expect("edit");
        assert!(document.is_dirty());
        document
            .validate_for_save(&JuiValidationOptions::for_target(CURRENT_JUI_GAME_BUILD))
            .expect("valid");
        let authored = document.to_bytes().expect("serialize");
        document.mark_saved().expect("mark saved");
        assert!(!document.is_dirty());
        assert_eq!(document.to_bytes().expect("serialize"), authored);
    }
}
