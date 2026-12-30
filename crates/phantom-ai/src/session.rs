use std::fmt;

use serde::{Deserialize, Serialize};

use crate::providers::ProviderId;
use crate::turn::TurnUsage;

pub const MAX_CONVERSATION_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_SESSION_ID_LEN: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionError {
    InvalidId,
    ExceedsMaxBytes { max_bytes: usize },
    NotJsonArray,
    InvalidJson(String),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId => f.write_str("invalid conversation id"),
            Self::ExceedsMaxBytes { max_bytes } => {
                write!(f, "conversation exceeds {} MiB", max_bytes / (1024 * 1024))
            }
            Self::NotJsonArray => f.write_str("conversation messages must be an array"),
            Self::InvalidJson(e) => write!(f, "conversation is not valid JSON: {e}"),
        }
    }
}

impl std::error::Error for SessionError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub provider: ProviderId,
    pub model_id: String,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub message_count: u32,
    pub usage: TurnUsage,
}

pub fn validate_session_id(id: &str) -> Result<(), SessionError> {
    if id.is_empty()
        || id.len() > MAX_SESSION_ID_LEN
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(SessionError::InvalidId);
    }
    Ok(())
}

pub fn validate_conversation_json(bytes: &[u8]) -> Result<(), SessionError> {
    if bytes.len() > MAX_CONVERSATION_BYTES {
        return Err(SessionError::ExceedsMaxBytes {
            max_bytes: MAX_CONVERSATION_BYTES,
        });
    }
    let first = bytes.iter().find(|b| !b.is_ascii_whitespace());
    let last = bytes.iter().rev().find(|b| !b.is_ascii_whitespace());
    if first != Some(&b'[') || last != Some(&b']') {
        return Err(SessionError::NotJsonArray);
    }
    serde_json::from_slice::<serde::de::IgnoredAny>(bytes)
        .map(|_| ())
        .map_err(|e| SessionError::InvalidJson(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_id_validation_blocks_traversal_and_oversized_ids() {
        assert_eq!(validate_session_id("session_01-abc"), Ok(()));
        for bad in ["", "../escape", "a/b", "a\\b", ".", "a b", &"x".repeat(129)] {
            assert_eq!(validate_session_id(bad), Err(SessionError::InvalidId));
        }
    }

    #[test]
    fn conversation_json_validation_requires_single_valid_array() {
        assert_eq!(validate_conversation_json(b"[]"), Ok(()));
        assert_eq!(validate_conversation_json(b" [{\"role\":\"user\"}] \n"), Ok(()));
        assert_eq!(validate_conversation_json(b"{}"), Err(SessionError::NotJsonArray));
        assert!(matches!(
            validate_conversation_json(b"[1, 2,]"),
            Err(SessionError::InvalidJson(_))
        ));
        assert!(matches!(
            validate_conversation_json(b"[] []"),
            Err(SessionError::InvalidJson(_))
        ));
    }
}
