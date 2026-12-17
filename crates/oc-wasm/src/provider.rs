//! LLM provider support for the browser.
//!
//! Native opencode uses `reqwest` with rustls for provider API calls. In the
//! browser, TLS and HTTP go through `fetch()` — the browser owns the network
//! stack, handles CORS, and streams response bodies via `ReadableStream`.
//!
//! This module defines a provider trait and two implementations:
//! - `EchoProvider` — offline, returns a deterministic reply (MVP default).
//! - `FetchProvider` — OpenAI-compatible chat completions via `fetch()`.
//!
//! Streaming responses are parsed as SSE (`data: {...}\n\n` frames), matching
//! what OpenAI and most OpenAI-compatible providers emit.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

/// Configuration for an LLM provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// Provider kind: "echo" or "openai".
    pub kind: String,
    /// Base URL for the provider API (e.g. "https://api.openai.com/v1").
    #[serde(default)]
    pub base_url: String,
    /// API key for authentication.
    #[serde(default)]
    pub api_key: String,
    /// Model identifier (e.g. "gpt-4o").
    #[serde(default)]
    pub model: String,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            kind: "echo".to_owned(),
            base_url: String::new(),
            api_key: String::new(),
            model: String::new(),
        }
    }
}

/// A single message in a chat completion request.
/// Supports the full OpenAI format including tool_calls and tool role.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRequestMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<crate::tools::ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl ChatRequestMessage {
    pub fn text(role: &str, content: &str) -> Self {
        Self {
            role: role.to_owned(),
            content: Some(content.to_owned()),
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }

    pub fn assistant_with_tools(tool_calls: Vec<crate::tools::ToolCall>, content: Option<String>) -> Self {
        Self {
            role: "assistant".to_owned(),
            content,
            tool_calls: Some(tool_calls),
            tool_call_id: None,
            name: None,
        }
    }

    pub fn tool_result(tool_call_id: &str, content: &str) -> Self {
        Self {
            role: "tool".to_owned(),
            content: Some(content.to_owned()),
            tool_calls: None,
            tool_call_id: Some(tool_call_id.to_owned()),
            name: None,
        }
    }
}

/// A chat completion request body (OpenAI-compatible).
#[derive(Debug, Clone, Serialize)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatRequestMessage>,
    pub stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<crate::tools::ToolDefinition>>,
}

/// A streamed chunk from the provider.
#[derive(Debug, Clone)]
pub enum StreamChunk {
    /// A text delta to append to the assistant message.
    Delta(String),
    /// The stream finished.
    Done,
    /// An error occurred.
    Error(String),
    /// The LLM wants to call one or more tools.
    ToolCalls(Vec<crate::tools::ToolCall>),
}

/// The provider trait. Implementations handle the actual LLM API call.
///
/// Uses `?Send` since wasm is single-threaded.
#[async_trait::async_trait(?Send)]
pub trait Provider {
    /// Send a chat request and stream back the response.
    ///
    /// `on_chunk` is called for each streaming chunk. The implementation
    /// calls it with `Delta` for each text piece, then `Done` when the
    /// stream ends, or `Error` on failure.
    async fn chat(
        &self,
        messages: &[ChatRequestMessage],
        tools: Option<&[crate::tools::ToolDefinition]>,
        on_chunk: &dyn Fn(StreamChunk),
    ) -> Result<(), String>;
}

// ---------------------------------------------------------------------------
// Echo provider — offline, deterministic
// ---------------------------------------------------------------------------

/// Offline provider that echoes the last user message back.
pub struct EchoProvider;

#[async_trait::async_trait(?Send)]
impl Provider for EchoProvider {
    async fn chat(
        &self,
        messages: &[ChatRequestMessage],
        _tools: Option<&[crate::tools::ToolDefinition]>,
        on_chunk: &dyn Fn(StreamChunk),
    ) -> Result<(), String> {
        let last_user = messages
            .iter()
            .rev()
            .find(|m| m.role == "user")
            .and_then(|m| m.content.as_deref())
            .unwrap_or("");
        let reply = format!("You said: {last_user}");
        // Simulate streaming by emitting word-by-word.
        for word in reply.split_inclusive(' ') {
            on_chunk(StreamChunk::Delta(word.to_owned()));
        }
        on_chunk(StreamChunk::Done);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Fetch provider — OpenAI-compatible chat completions via browser fetch()
// ---------------------------------------------------------------------------

/// OpenAI-compatible provider using the browser's `fetch()` API.
///
/// CORS applies: the provider's API must allow cross-origin requests from
/// this page's origin. For local development, a proxy or a CORS-permissive
/// provider (e.g. a local Ollama with `OLLAMA_ORIGINS=*`) works.
pub struct FetchProvider {
    config: ProviderConfig,
}

impl FetchProvider {
    pub fn new(config: ProviderConfig) -> Self {
        Self { config }
    }
}

#[async_trait::async_trait(?Send)]
impl Provider for FetchProvider {
    async fn chat(
        &self,
        messages: &[ChatRequestMessage],
        tools: Option<&[crate::tools::ToolDefinition]>,
        on_chunk: &dyn Fn(StreamChunk),
    ) -> Result<(), String> {
        let url = format!(
            "{}/chat/completions",
            self.config.base_url.trim_end_matches('/')
        );

        let body = ChatRequest {
            model: self.config.model.clone(),
            messages: messages.to_vec(),
            stream: true,
            tools: tools.map(|t| t.to_vec()),
        };
        let body_json =
            serde_json::to_string(&body).map_err(|e| format!("serialize request: {e}"))?;

        let window = web_sys::window().ok_or("no window")?;

        let headers = web_sys::Headers::new().map_err(|e| format!("headers: {e:?}"))?;
        headers
            .set("Content-Type", "application/json")
            .map_err(|e| format!("content-type header: {e:?}"))?;
        if !self.config.api_key.is_empty() {
            headers
                .set("Authorization", &format!("Bearer {}", self.config.api_key))
                .map_err(|e| format!("auth header: {e:?}"))?;
        }

        let opts = web_sys::RequestInit::new();
        opts.set_method("POST");
        opts.set_body(&JsValue::from_str(&body_json));
        opts.set_headers(&headers);

        let request = web_sys::Request::new_with_str_and_init(&url, &opts)
            .map_err(|e| format!("request: {e:?}"))?;
        let response = JsFuture::from(window.fetch_with_request(&request))
            .await
            .map_err(|e| format!("fetch: {e:?}"))?;
        let response: web_sys::Response = response
            .dyn_into()
            .map_err(|_| "response is not a Response")?;

        if !response.ok() {
            let status = response.status();
            let text = JsFuture::from(response.text().map_err(|e| format!("text: {e:?}"))?)
                .await
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_default();
            let msg = format!("HTTP {status}: {text}");
            on_chunk(StreamChunk::Error(msg.clone()));
            return Err(msg);
        }

        // Stream the response body, parsing SSE frames.
        let body = response.body().ok_or("response has no body")?;
        let reader: web_sys::ReadableStreamDefaultReader = body
            .get_reader()
            .dyn_into()
            .map_err(|_| "failed to get reader")?;

        let mut buffer = String::new();
        let decoder =
            web_sys::TextDecoder::new().map_err(|e| format!("TextDecoder: {e:?}"))?;

        // Accumulate streamed tool calls by index.
        let mut tool_calls_acc: std::collections::HashMap<
            usize,
            (String, String, String),
        > = std::collections::HashMap::new();

        loop {
            let result = JsFuture::from(reader.read()).await;
            let result = match result {
                Ok(r) => r,
                Err(e) => {
                    let msg = format!("read: {e:?}");
                    on_chunk(StreamChunk::Error(msg.clone()));
                    return Err(msg);
                }
            };
            let done = js_sys::Reflect::get(&result, &JsValue::from_str("done"))
                .ok()
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if done {
                break;
            }
            let value = js_sys::Reflect::get(&result, &JsValue::from_str("value"))
                .map_err(|_| "no value in read result")?;
            let array: js_sys::Uint8Array = value
                .dyn_into()
                .map_err(|_| "value is not Uint8Array")?;
            let chunk = decoder
                .decode_with_js_u8_array(&array)
                .map_err(|e| format!("decode: {e:?}"))?;
            buffer.push_str(&chunk);

            // Parse complete SSE frames from the buffer.
            while let Some(pos) = buffer.find("\n\n") {
                let frame: String = buffer.drain(..pos).collect();
                buffer.drain(..2); // skip "\n\n"
                if let Some(data) = frame.strip_prefix("data: ") {
                    let data = data.trim();
                    if data == "[DONE]" {
                        // Emit any accumulated tool calls before Done.
                        if !tool_calls_acc.is_empty() {
                            let mut calls: Vec<_> = tool_calls_acc.into_iter().collect();
                            calls.sort_by_key(|(idx, _)| *idx);
                            let tool_calls: Vec<crate::tools::ToolCall> = calls
                                .into_iter()
                                .map(|(_, (id, name, args))| crate::tools::ToolCall {
                                    id,
                                    kind: "function".to_owned(),
                                    function: crate::tools::ToolCallFunction { name, arguments: args },
                                })
                                .collect();
                            on_chunk(StreamChunk::ToolCalls(tool_calls));
                        }
                        on_chunk(StreamChunk::Done);
                        return Ok(());
                    }
                    if let Ok(json) = serde_json::from_str::<serde_json::Value>(data) {
                        let choice = json.get("choices").and_then(|c| c.get(0));
                        let delta = choice.and_then(|c| c.get("delta"));

                        // Text content delta.
                        if let Some(content) = delta
                            .and_then(|d| d.get("content"))
                            .and_then(|c| c.as_str())
                        {
                            on_chunk(StreamChunk::Delta(content.to_owned()));
                        }

                        // Tool call deltas (streamed incrementally by index).
                        if let Some(tool_calls) = delta
                            .and_then(|d| d.get("tool_calls"))
                            .and_then(|t| t.as_array())
                        {
                            for tc in tool_calls {
                                let index = tc.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                                let entry = tool_calls_acc.entry(index).or_default();
                                if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
                                    entry.0 = id.to_owned();
                                }
                                if let Some(func) = tc.get("function") {
                                    if let Some(name) = func.get("name").and_then(|v| v.as_str()) {
                                        entry.1 = name.to_owned();
                                    }
                                    if let Some(args) = func.get("arguments").and_then(|v| v.as_str()) {
                                        entry.2.push_str(args);
                                    }
                                }
                            }
                        }

                        // Check finish_reason — if "tool_calls", emit accumulated calls.
                        if let Some(finish) = choice.and_then(|c| c.get("finish_reason")).and_then(|f| f.as_str()) {
                            if finish == "tool_calls" && !tool_calls_acc.is_empty() {
                                let mut calls: Vec<_> = tool_calls_acc.drain().collect();
                                calls.sort_by_key(|(idx, _)| *idx);
                                let tool_calls: Vec<crate::tools::ToolCall> = calls
                                    .into_iter()
                                    .map(|(_, (id, name, args))| crate::tools::ToolCall {
                                        id,
                                        kind: "function".to_owned(),
                                        function: crate::tools::ToolCallFunction { name, arguments: args },
                                    })
                                    .collect();
                                on_chunk(StreamChunk::ToolCalls(tool_calls));
                            }
                        }
                    }
                }
            }
        }

        // Stream ended without [DONE] — emit any pending tool calls.
        if !tool_calls_acc.is_empty() {
            let mut calls: Vec<_> = tool_calls_acc.drain().collect();
            calls.sort_by_key(|(idx, _)| *idx);
            let tool_calls: Vec<crate::tools::ToolCall> = calls
                .into_iter()
                .map(|(_, (id, name, args))| crate::tools::ToolCall {
                    id,
                    kind: "function".to_owned(),
                    function: crate::tools::ToolCallFunction { name, arguments: args },
                })
                .collect();
            on_chunk(StreamChunk::ToolCalls(tool_calls));
        }

        on_chunk(StreamChunk::Done);
        Ok(())
    }
}

/// Create a provider from a config.
pub fn create_provider(config: &ProviderConfig) -> Arc<dyn Provider> {
    match config.kind.as_str() {
        "openai" => Arc::new(FetchProvider::new(config.clone())),
        _ => Arc::new(EchoProvider),
    }
}
