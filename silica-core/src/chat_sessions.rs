//! Server-side per-model chat sessions persisted in `chat_sessions.json`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_SESSIONS: usize = 200;
pub const MAX_MESSAGES_PER_SESSION: usize = 500;

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(0);

pub fn default_path() -> PathBuf {
    PathBuf::from("chat_sessions.json")
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn next_id() -> String {
    let counter = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
    format!("s-{}-{}", now_secs(), counter)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTurn {
    pub id: String,
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(default)]
    pub is_thinking_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_traces: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tok_per_sec: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(default)]
    pub is_error: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSession {
    pub id: String,
    pub model_id: String,
    pub title: String,
    pub messages: Vec<ChatTurn>,
    pub message_count: usize,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSessionSummary {
    pub id: String,
    pub model_id: String,
    pub title: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub message_count: usize,
}

impl From<&ChatSession> for ChatSessionSummary {
    fn from(session: &ChatSession) -> Self {
        Self {
            id: session.id.clone(),
            model_id: session.model_id.clone(),
            title: session.title.clone(),
            created_at: session.created_at,
            updated_at: session.updated_at,
            message_count: session.messages.len(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSessionStore {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub sessions: Vec<ChatSession>,
}

fn default_version() -> u32 {
    1
}

impl Default for ChatSessionStore {
    fn default() -> Self {
        Self {
            version: 1,
            sessions: Vec::new(),
        }
    }
}

fn derive_title(messages: &[ChatTurn], fallback: &str) -> String {
    for turn in messages {
        if turn.role == "user" {
            let flat = turn
                .content
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let trimmed: String = flat.chars().take(60).collect();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    }
    fallback.to_string()
}

fn bounded_messages(messages: Vec<ChatTurn>) -> Vec<ChatTurn> {
    if messages.len() <= MAX_MESSAGES_PER_SESSION {
        return messages;
    }
    messages[messages.len() - MAX_MESSAGES_PER_SESSION..].to_vec()
}

impl ChatSessionStore {
    pub fn load_or_default(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str::<Self>(&raw).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Serialize chat_sessions.json failed: {}", e))?;
        let seq = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("chat_sessions.json");
        let temp = path.with_file_name(format!(
            ".{}.{}.{}.tmp",
            file_name,
            std::process::id(),
            seq
        ));
        fs::write(&temp, json)
            .map_err(|e| format!("Write chat sessions temp file failed: {}", e))?;
        match fs::rename(&temp, path) {
            Ok(()) => Ok(()),
            Err(first_err) => {
                #[cfg(windows)]
                {
                    if path.exists() {
                        let _ = fs::remove_file(path);
                        if fs::rename(&temp, path).is_ok() {
                            return Ok(());
                        }
                    }
                }
                let _ = fs::remove_file(&temp);
                Err(format!("Commit chat sessions failed: {}", first_err))
            }
        }
    }

    pub fn list_summaries(&self, model_id: Option<&str>) -> Vec<ChatSessionSummary> {
        let mut sessions = self
            .sessions
            .iter()
            .filter(|session| model_id.is_none_or(|id| session.model_id == id))
            .map(ChatSessionSummary::from)
            .collect::<Vec<_>>();
        sessions.sort_by_key(|b| std::cmp::Reverse(b.updated_at));
        sessions
    }

    pub fn create(
        &mut self,
        model_id: &str,
        title: Option<String>,
        messages: Vec<ChatTurn>,
    ) -> ChatSession {
        let messages = bounded_messages(messages);
        let now = now_secs();
        let session = ChatSession {
            id: next_id(),
            model_id: model_id.to_string(),
            title: title.unwrap_or_else(|| derive_title(&messages, "New chat")),
            message_count: messages.len(),
            messages,
            created_at: now,
            updated_at: now,
        };
        self.sessions.push(session.clone());
        if self.sessions.len() > MAX_SESSIONS {
            self.sessions
                .sort_by_key(|b| std::cmp::Reverse(b.updated_at));
            self.sessions.truncate(MAX_SESSIONS);
        }
        session
    }

    pub fn get(&self, id: &str) -> Option<ChatSession> {
        self.sessions
            .iter()
            .find(|session| session.id == id)
            .cloned()
    }

    pub fn update(
        &mut self,
        id: &str,
        title: Option<String>,
        messages: Option<Vec<ChatTurn>>,
    ) -> Option<ChatSession> {
        let session = self.sessions.iter_mut().find(|session| session.id == id)?;
        if let Some(title) = title {
            session.title = title;
        }
        if let Some(messages) = messages {
            session.messages = bounded_messages(messages);
            session.message_count = session.messages.len();
        }
        session.updated_at = now_secs();
        Some(session.clone())
    }

    pub fn delete(&mut self, id: &str) -> bool {
        let before = self.sessions.len();
        self.sessions.retain(|session| session.id != id);
        self.sessions.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(role: &str, content: &str) -> ChatTurn {
        ChatTurn {
            id: format!("t-{}", role),
            role: role.to_string(),
            content: content.to_string(),
            reasoning: None,
            is_thinking_active: false,
            tool_traces: None,
            ttft_ms: None,
            tok_per_sec: None,
            total_tokens: None,
            is_error: false,
        }
    }

    #[test]
    fn create_update_delete_roundtrip() {
        let mut store = ChatSessionStore::default();
        let mut session = store.create(
            "model-a",
            None,
            vec![turn("user", "Hello cluster this is a title")],
        );
        assert_eq!(session.title, "Hello cluster this is a title");
        session = store
            .update(&session.id, Some("Renamed".to_string()), None)
            .expect("session exists");
        assert_eq!(session.title, "Renamed");
        assert_eq!(store.list_summaries(Some("model-a")).len(), 1);
        assert!(store.delete(&session.id));
        assert!(store.get(&session.id).is_none());
    }

    #[test]
    fn messages_are_bounded_and_images_are_not_persisted() {
        let mut store = ChatSessionStore::default();
        let messages = (0..MAX_MESSAGES_PER_SESSION + 25)
            .map(|i| turn("user", &format!("message {}", i)))
            .collect::<Vec<_>>();
        let session = store.create("model-b", Some("Bounded".to_string()), messages);
        assert_eq!(session.messages.len(), MAX_MESSAGES_PER_SESSION);
        let json = serde_json::to_string(&session).expect("serialize");
        assert!(!json.contains("images"));
    }

    #[test]
    fn save_and_load_preserves_sessions() {
        let dir = std::env::temp_dir().join(format!("silica-chat-sessions-{}", next_id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("chat_sessions.json");
        let mut store = ChatSessionStore::default();
        store.create(
            "model-c",
            Some("Persisted".to_string()),
            vec![turn("user", "hi")],
        );
        store.save(&path).expect("save");
        let loaded = ChatSessionStore::load_or_default(&path);
        assert_eq!(loaded.list_summaries(Some("model-c")).len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
