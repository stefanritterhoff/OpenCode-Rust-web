//! oc-wasm — opencode runtime compiled to `wasm32-unknown-unknown`.
//!
//! Runs the opencode session engine inside a browser tab. The native server
//! (`oc-server`) listens on a TCP socket; in the browser there are no sockets,
//! so this crate exposes the engine through `wasm-bindgen` and the JS host
//! (or a Service Worker) routes requests to it.
//!
//! Porting strategy (incremental, offline-first):
//!   1. `oc-schema` + `oc-theme` — pure Rust, compile as-is. ✅
//!   2. In-memory engine + event bus (tokio `broadcast` on wasm). ✅
//!   3. LLM providers — browser `fetch()` via `web-sys`. ✅
//!   4. Tools — filesystem via OPFS; shell/PTY unavailable in browser.
//!   5. IndexedDB/OPFS persistence.

// wasm-bindgen export crates: JS callers don't use Rust naming conventions,
// `must_use` is meaningless across the FFI boundary, and `JsValue` interop
// requires several casts that pedantic lints flag.
#![allow(clippy::must_use_candidate)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::missing_panics_doc)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::unused_self)]
#![allow(clippy::needless_pass_by_value)]
#![allow(clippy::cast_possible_truncation)]
#![allow(clippy::cast_sign_loss)]
#![allow(clippy::cast_possible_wrap)]
#![allow(clippy::redundant_closure_for_method_calls)]
#![allow(clippy::too_many_lines)]
#![allow(clippy::doc_markdown)]
#![allow(clippy::new_without_default)]
// wasm is single-threaded; Arc vs Rc is irrelevant here and the engine is
// shared with the native-target test suite which does use threads.
#![allow(clippy::arc_with_non_send_sync)]

pub mod engine;
pub mod provider;
pub mod tools;

use std::sync::Arc;

use engine::{Engine, EngineEvent};
use provider::{create_provider, ChatRequestMessage, Provider, ProviderConfig, StreamChunk};
use wasm_bindgen::prelude::*;

// ---------------------------------------------------------------------------
// Theme / schema utilities (phase 1)
// ---------------------------------------------------------------------------

#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

/// Returns the list of built-in v1 theme names, as a JSON array string.
#[wasm_bindgen]
pub fn builtin_theme_names() -> String {
    let names: Vec<&str> = oc_theme::builtins::BUILTIN_V1_THEMES
        .iter()
        .map(|(name, _)| *name)
        .collect();
    serde_json::to_string(&names).unwrap_or_else(|_| "[]".to_owned())
}

/// Returns a built-in v1 theme's raw JSON source by name.
#[wasm_bindgen]
pub fn builtin_theme_source(name: &str) -> Option<String> {
    oc_theme::builtins::BUILTIN_V1_THEMES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, src)| (*src).to_owned())
}

/// Migrates a v1 theme JSON document to a v2 theme document.
#[wasm_bindgen]
pub fn migrate_theme_v1(v1_json: &str) -> Result<String, JsError> {
    let v1: serde_json::Value =
        serde_json::from_str(v1_json).map_err(|e| JsError::new(&e.to_string()))?;
    let doc = oc_theme::migrate_v1(&v1).map_err(|e| JsError::new(&e.to_string()))?;
    serde_json::to_string(&doc.as_value()).map_err(|e| JsError::new(&e.to_string()))
}

/// Resolves a v2 theme document JSON into resolved theme tokens for a mode.
#[wasm_bindgen]
pub fn resolve_theme(document_json: &str, mode: &str) -> Result<String, JsError> {
    let input: serde_json::Value =
        serde_json::from_str(document_json).map_err(|e| JsError::new(&e.to_string()))?;
    let doc = oc_theme::parse_theme_document(&input, "custom")
        .map_err(|e| JsError::new(&e.to_string()))?;
    let mode = match mode {
        "light" => oc_theme::Mode::Light,
        _ => oc_theme::Mode::Dark,
    };
    let resolved = oc_theme::resolve_theme_document(&doc, Some(mode))
        .map_err(|e| JsError::new(&e.to_string()))?;
    serde_json::to_string(&resolved).map_err(|e| JsError::new(&e.to_string()))
}

/// Round-trip a JSON value. Validates that serde works on wasm.
#[wasm_bindgen]
pub fn echo_json(json: &str) -> Result<String, JsError> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| JsError::new(&e.to_string()))?;
    serde_json::to_string(&value).map_err(|e| JsError::new(&e.to_string()))
}

// ---------------------------------------------------------------------------
// WasmEngine — the JS-facing session engine (phase 2)
// ---------------------------------------------------------------------------

/// The JS-facing engine handle. Create with `new WasmEngine()`, call methods
/// to manage sessions and messages, and subscribe to events with `on_event`.
#[wasm_bindgen]
pub struct WasmEngine {
    inner: Arc<Engine>,
    provider: Arc<std::sync::Mutex<Arc<dyn Provider>>>,
}

#[wasm_bindgen]
impl WasmEngine {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            inner: Engine::new(),
            provider: Arc::new(std::sync::Mutex::new(create_provider(
                &ProviderConfig::default(),
            ))),
        }
    }

    /// Configure the LLM provider. Accepts a JSON string with
    /// `{kind, base_url, api_key, model}`.
    ///
    /// `kind` is "echo" (offline, default) or "openai" (fetch-based).
    pub fn set_provider(&self, config_json: &str) -> Result<(), JsError> {
        let config: ProviderConfig = serde_json::from_str(config_json)
            .map_err(|e| JsError::new(&format!("invalid provider config: {e}")))?;
        let provider = create_provider(&config);
        *self.provider.lock().unwrap_or_else(|e| e.into_inner()) = provider;
        Ok(())
    }

    /// Create a session. Returns the session as a JSON string.
    pub fn create_session(&self, title: Option<String>) -> Result<String, JsError> {
        let session = self.inner.create_session(title);
        to_json(&session)
    }

    /// List all sessions, oldest first. Returns a JSON array string.
    pub fn list_sessions(&self) -> Result<String, JsError> {
        let sessions = self.inner.list_sessions();
        to_json(&sessions)
    }

    /// Get a session by ID. Returns JSON or null.
    pub fn get_session(&self, id: &str) -> Result<String, JsError> {
        match self.inner.get_session(id) {
            Some(session) => to_json(&session),
            None => Ok("null".to_owned()),
        }
    }

    /// Delete a session. Returns true if it existed.
    pub fn delete_session(&self, id: &str) -> bool {
        self.inner.delete_session(id)
    }

    /// List messages for a session. Returns a JSON array string.
    pub fn list_messages(&self, session_id: &str) -> Result<String, JsError> {
        let messages = self.inner.list_messages(session_id);
        to_json(&messages)
    }

    /// Add a message to a session. Returns the message as JSON.
    pub fn add_message(
        &self,
        session_id: &str,
        role: &str,
        content: &str,
    ) -> Result<String, JsError> {
        match self.inner.add_message(session_id, role, content) {
            Some(msg) => to_json(&msg),
            None => Err(JsError::new("failed to add message")),
        }
    }

    /// Send a user message and get an assistant reply (synchronous, echo
    /// provider only). For real providers use `send_message_streaming`.
    ///
    /// Returns the assistant message as a JSON string.
    pub fn send_message(&self, session_id: &str, content: &str) -> Result<String, JsError> {
        self.inner.add_message(session_id, "user", content);
        let reply = format!("You said: {content}");
        let msg = self
            .inner
            .add_message(session_id, "assistant", &reply)
            .ok_or_else(|| JsError::new("failed to add assistant message"))?;
        to_json(&msg)
    }

    /// Send a user message and stream the assistant reply via the configured
    /// provider. Returns a Promise that resolves to the completed assistant
    /// message as a JSON string.
    ///
    /// Text deltas are emitted as `text_delta` events on the event bus;
    /// subscribe with `subscribe()` and poll to observe streaming in real
    /// time. The assistant message is created empty and filled incrementally.
    pub async fn send_message_streaming(
        &self,
        session_id: &str,
        content: &str,
    ) -> Result<String, JsError> {
        // Store the user message.
        self.inner.add_message(session_id, "user", content);

        // Build the conversation history for the provider.
        let history = self.inner.list_messages(session_id);
        let request_messages: Vec<ChatRequestMessage> = history
            .iter()
            .map(|m| ChatRequestMessage::text(&m.role, &m.content))
            .collect();

        // Create the assistant message placeholder.
        let assistant_id = uuid::Uuid::new_v4().to_string();

        let provider = {
            let guard = self.provider.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(&guard)
        };

        let engine = Arc::clone(&self.inner);
        let sid = session_id.to_owned();
        let mid = assistant_id.clone();

        let result = provider
            .chat(&request_messages, None, &move |chunk| match chunk {
                StreamChunk::Delta(delta) => {
                    engine.append_delta(&sid, &mid, &delta);
                }
                StreamChunk::Done => {
                    engine.complete_message(&sid, &mid);
                }
                StreamChunk::Error(err) => {
                    engine.emit_error(&err);
                }
                StreamChunk::ToolCalls(_) => {
                    // No-op in non-tool mode.
                }
            })
            .await;

        if let Err(e) = result {
            return Err(JsError::new(&e));
        }

        // Return the completed assistant message.
        let messages = self.inner.list_messages(session_id);
        let msg = messages
            .iter()
            .find(|m| m.id == assistant_id)
            .ok_or_else(|| JsError::new("assistant message not found after streaming"))?;
        to_json(msg)
    }

    /// Subscribe to engine events. Returns a `WasmEventSubscription` whose
    /// `poll()` method returns the next pending event as JSON (or null).
    ///
    /// The JS host should call `poll()` on a timer or after each operation.
    /// Phase 3 replaces polling with a JS callback registered via
    /// `wasm_bindgen_futures::spawn_local`.
    pub fn subscribe(&self) -> WasmEventSubscription {
        WasmEventSubscription {
            rx: self.inner.subscribe(),
        }
    }

    /// Dump all sessions and messages as a JSON string. The JS host should
    /// persist this to IndexedDB and call `hydrate()` on next boot.
    pub fn dump(&self) -> String {
        self.inner.dump()
    }

    /// Hydrate the engine from a JSON snapshot previously produced by `dump()`.
    pub fn hydrate(&self, json: &str) -> Result<(), JsError> {
        self.inner.hydrate(json).map_err(|e| JsError::new(&e))
    }

    /// Send a user message and run the agent loop: the LLM can call tools
    /// (read_file, write_file, list_files, run_python), and the loop continues
    /// until the LLM responds with plain text or `max_iterations` is reached.
    ///
    /// Returns the final assistant message as a JSON string.
    ///
    /// Tool execution events are emitted on the event bus as they happen:
    /// subscribe with `subscribe()` and poll to observe tool calls in real time.
    pub async fn send_message_with_tools(
        &self,
        session_id: &str,
        content: &str,
        max_iterations: usize,
    ) -> Result<String, JsError> {
        // Store the user message for display.
        self.inner.add_message(session_id, "user", content);

        let tool_defs = tools::tool_definitions();
        let provider = {
            let guard = self.provider.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(&guard)
        };

        // Build the initial conversation from display messages.
        let history = self.inner.list_messages(session_id);
        let mut conversation: Vec<ChatRequestMessage> = history
            .iter()
            .map(|m| ChatRequestMessage::text(&m.role, &m.content))
            .collect();

        let mut final_message_id = String::new();

        for _iteration in 0..max_iterations {
            // Collect tool calls and text from this round.
            let collected_tool_calls = Arc::new(std::sync::Mutex::new(Vec::new()));
            let collected_text = Arc::new(std::sync::Mutex::new(String::new()));
            let assistant_id = uuid::Uuid::new_v4().to_string();

            let tc_clone = Arc::clone(&collected_tool_calls);
            let text_clone = Arc::clone(&collected_text);
            let engine = Arc::clone(&self.inner);
            let sid = session_id.to_owned();
            let mid = assistant_id.clone();

            let result = provider
                .chat(
                    &conversation,
                    Some(&tool_defs),
                    &move |chunk| match chunk {
                        StreamChunk::Delta(delta) => {
                            if let Ok(mut text) = text_clone.lock() {
                                text.push_str(&delta);
                            }
                            engine.append_delta(&sid, &mid, &delta);
                        }
                        StreamChunk::Done => {
                            engine.complete_message(&sid, &mid);
                        }
                        StreamChunk::Error(err) => {
                            engine.emit_error(&err);
                        }
                        StreamChunk::ToolCalls(calls) => {
                            if let Ok(mut tc) = tc_clone.lock() {
                                tc.extend(calls);
                            }
                        }
                    },
                )
                .await;

            if let Err(e) = result {
                return Err(JsError::new(&e));
            }

            let tool_calls = {
                let guard = collected_tool_calls.lock().unwrap_or_else(|e| e.into_inner());
                guard.clone()
            };
            let text = {
                let guard = collected_text.lock().unwrap_or_else(|e| e.into_inner());
                guard.clone()
            };

            // If the LLM made tool calls, execute them and continue the loop.
            if !tool_calls.is_empty() {
                // Add the assistant message with tool_calls to the conversation.
                conversation.push(ChatRequestMessage::assistant_with_tools(
                    tool_calls.clone(),
                    if text.is_empty() { None } else { Some(text.clone()) },
                ));

                // Show tool calls in the UI as a system-style message.
                for call in &tool_calls {
                    let args_preview: String = call.function.arguments.chars().take(120).collect();
                    self.inner.add_message(
                        session_id,
                        "tool_call",
                        &format!("🔧 {} ({})", call.function.name, args_preview),
                    );
                }

                // Execute each tool and add results to the conversation.
                for call in &tool_calls {
                    let tool_result = tools::execute_tool(call).await;

                    // Add to LLM conversation in proper OpenAI format.
                    conversation.push(ChatRequestMessage::tool_result(
                        &tool_result.tool_call_id,
                        &tool_result.content,
                    ));

                    // Show abbreviated result in the UI.
                    let result_preview: String = tool_result.content.chars().take(300).collect();
                    self.inner.add_message(
                        session_id,
                        "tool_result",
                        &format!("📋 {}", result_preview),
                    );
                }

                final_message_id = assistant_id;
                continue;
            }

            // No tool calls — the LLM gave a final text response. Done.
            // The text was already appended to the display via append_delta.
            final_message_id = assistant_id;
            break;
        }

        // Return the final assistant message.
        let messages = self.inner.list_messages(session_id);
        let msg = messages
            .iter()
            .find(|m| m.id == final_message_id)
            .or_else(|| messages.iter().rev().find(|m| m.role == "assistant"))
            .ok_or_else(|| JsError::new("no assistant message found after agent loop"))?;
        to_json(msg)
    }
}

/// A handle to the engine's event stream.
#[wasm_bindgen]
pub struct WasmEventSubscription {
    rx: tokio::sync::broadcast::Receiver<EngineEvent>,
}

#[wasm_bindgen]
impl WasmEventSubscription {
    /// Poll for the next pending event. Returns a JSON string, or null if no
    /// event is pending right now. Non-blocking.
    pub fn poll(&mut self) -> Result<String, JsError> {
        match self.rx.try_recv() {
            Ok(event) => to_json(&event),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => Ok("null".to_owned()),
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(n)) => {
                // Skipped events; report and continue.
                let event = EngineEvent::Error {
                    message: format!("event stream lagged by {n}"),
                };
                to_json(&event)
            }
            Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
                Err(JsError::new("event stream closed"))
            }
        }
    }
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<String, JsError> {
    serde_json::to_string(value).map_err(|e| JsError::new(&e.to_string()))
}

#[wasm_bindgen(start)]
pub fn start() {
    web_sys::console::log_1(&"oc-wasm initialized".into());
}
