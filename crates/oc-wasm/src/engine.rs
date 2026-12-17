//! In-memory session engine for the browser.
//!
//! The native `oc-core` engine persists to SQLite and coordinates through a
//! durable event bus backed by database transactions. In the browser there is
//! no SQLite (rusqlite needs C) and no filesystem, so this module provides a
//! minimal in-memory equivalent: sessions and messages live in `HashMap`s,
//! and events flow through a tokio `broadcast` channel.
//!
//! The wire shapes come from `oc-schema` so the JS host sees the same JSON
//! the native HTTP API returns.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

/// A chat message in the simplified wasm engine. Mirrors the wire shape of
/// `Session.Message` but stripped to what the MVP needs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    #[serde(rename = "sessionID")]
    pub session_id: String,
    pub role: String,
    pub content: String,
    pub created: u64,
}

/// A session in the simplified wasm engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatSession {
    pub id: String,
    pub title: String,
    pub created: u64,
    pub updated: u64,
}

/// Events emitted by the engine. The JS host subscribes via `on_event`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EngineEvent {
    SessionCreated { session: ChatSession },
    SessionUpdated { session: ChatSession },
    SessionDeleted { session_id: String },
    MessageAdded { message: ChatMessage },
    /// Streaming text delta from the assistant.
    TextDelta { session_id: String, message_id: String, delta: String },
    /// Assistant message finished streaming.
    MessageCompleted { session_id: String, message_id: String },
    Error { message: String },
}

/// The in-memory engine state.
pub struct Engine {
    sessions: Mutex<HashMap<String, ChatSession>>,
    messages: Mutex<HashMap<String, Vec<ChatMessage>>>,
    tx: broadcast::Sender<EngineEvent>,
    clock: Clock,
}

/// Millisecond clock. On wasm this reads `js_sys::Date::now()`; on native
/// targets it reads the system clock. Keeping it behind a fn pointer lets
/// tests inject a fixed clock.
#[derive(Clone, Copy)]
pub struct Clock(pub fn() -> u64);

impl Clock {
    #[cfg(target_arch = "wasm32")]
    pub fn js() -> Self {
        Clock(|| js_sys::Date::now() as u64)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn system() -> Self {
        Clock(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64)
        })
    }

    pub fn now(&self) -> u64 {
        (self.0)()
    }
}

impl Engine {
    #[cfg(target_arch = "wasm32")]
    pub fn new() -> Arc<Self> {
        Self::with_clock(Clock::js())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn new() -> Arc<Self> {
        Self::with_clock(Clock::system())
    }

    pub fn with_clock(clock: Clock) -> Arc<Self> {
        let (tx, _) = broadcast::channel(256);
        Arc::new(Self {
            sessions: Mutex::new(HashMap::new()),
            messages: Mutex::new(HashMap::new()),
            tx,
            clock,
        })
    }

    /// Subscribe to engine events.
    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.tx.subscribe()
    }

    fn emit(&self, event: EngineEvent) {
        let _ = self.tx.send(event);
    }

    /// Emit an error event (used by provider error paths).
    pub fn emit_error(&self, message: &str) {
        self.emit(EngineEvent::Error {
            message: message.to_owned(),
        });
    }

    pub fn create_session(&self, title: Option<String>) -> ChatSession {
        let now = self.clock.now();
        let session = ChatSession {
            id: uuid::Uuid::new_v4().to_string(),
            title: title.unwrap_or_else(|| "New session".to_owned()),
            created: now,
            updated: now,
        };
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session.id.clone(), session.clone());
        self.messages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session.id.clone(), Vec::new());
        self.emit(EngineEvent::SessionCreated {
            session: session.clone(),
        });
        session
    }

    pub fn list_sessions(&self) -> Vec<ChatSession> {
        let sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let mut list: Vec<ChatSession> = sessions.values().cloned().collect();
        list.sort_by_key(|s| s.created);
        list
    }

    pub fn get_session(&self, id: &str) -> Option<ChatSession> {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    pub fn delete_session(&self, id: &str) -> bool {
        let removed = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id)
            .is_some();
        if removed {
            self.messages
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(id);
            self.emit(EngineEvent::SessionDeleted {
                session_id: id.to_owned(),
            });
        }
        removed
    }

    pub fn list_messages(&self, session_id: &str) -> Vec<ChatMessage> {
        self.messages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn add_message(&self, session_id: &str, role: &str, content: &str) -> Option<ChatMessage> {
        let now = self.clock.now();
        let message = ChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.to_owned(),
            role: role.to_owned(),
            content: content.to_owned(),
            created: now,
        };
        let mut messages = self.messages.lock().unwrap_or_else(|e| e.into_inner());
        let list = messages.entry(session_id.to_owned()).or_default();
        list.push(message.clone());
        drop(messages);

        // Touch the session's updated timestamp.
        if let Some(session) = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(session_id)
        {
            session.updated = now;
        }

        self.emit(EngineEvent::MessageAdded {
            message: message.clone(),
        });
        Some(message)
    }

    /// Append a streaming text delta to an assistant message. If the message
    /// doesn't exist yet, creates it. Emits `text_delta` events.
    pub fn append_delta(&self, session_id: &str, message_id: &str, delta: &str) {
        let mut messages = self.messages.lock().unwrap_or_else(|e| e.into_inner());
        let list = messages.entry(session_id.to_owned()).or_default();
        if let Some(msg) = list.iter_mut().find(|m| m.id == message_id) {
            msg.content.push_str(delta);
        } else {
            let now = self.clock.now();
            list.push(ChatMessage {
                id: message_id.to_owned(),
                session_id: session_id.to_owned(),
                role: "assistant".to_owned(),
                content: delta.to_owned(),
                created: now,
            });
        }
        drop(messages);
        self.emit(EngineEvent::TextDelta {
            session_id: session_id.to_owned(),
            message_id: message_id.to_owned(),
            delta: delta.to_owned(),
        });
    }

    pub fn complete_message(&self, session_id: &str, message_id: &str) {
        self.emit(EngineEvent::MessageCompleted {
            session_id: session_id.to_owned(),
            message_id: message_id.to_owned(),
        });
    }

    /// Dump all sessions and messages as a JSON string for persistence.
    pub fn dump(&self) -> String {
        let sessions: Vec<ChatSession> = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        let messages: HashMap<String, Vec<ChatMessage>> = self
            .messages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let snapshot = serde_json::json!({
            "sessions": sessions,
            "messages": messages,
        });
        serde_json::to_string(&snapshot).unwrap_or_else(|_| "{}".to_owned())
    }

    /// Hydrate the engine from a JSON snapshot produced by `dump()`.
    pub fn hydrate(&self, json: &str) -> Result<(), String> {
        let snapshot: serde_json::Value =
            serde_json::from_str(json).map_err(|e| format!("parse snapshot: {e}"))?;

        if let Some(sessions) = snapshot.get("sessions").and_then(|v| v.as_array()) {
            let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            for s in sessions {
                if let Ok(session) = serde_json::from_value::<ChatSession>(s.clone()) {
                    map.insert(session.id.clone(), session);
                }
            }
        }

        if let Some(messages) = snapshot.get("messages").and_then(|v| v.as_object()) {
            let mut map = self.messages.lock().unwrap_or_else(|e| e.into_inner());
            for (sid, msgs) in messages {
                if let Ok(list) = serde_json::from_value::<Vec<ChatMessage>>(msgs.clone()) {
                    map.insert(sid.clone(), list);
                }
            }
        }

        Ok(())
    }
}
