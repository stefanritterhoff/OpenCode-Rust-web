//! Tool implementations for the browser environment.
//!
//! Native opencode has tools that shell out to `ripgrep`, `bash`, etc. In the
//! browser there is no shell and no native filesystem. Instead:
//! - Filesystem tools go through `globalThis.rscode.fs` — a JS adapter backed
//!   by OPFS (Origin Private File System), shared with rscode-web.
//! - Python execution goes through a Pyodide Web Worker (or Waspy-compiled
//!   WASM modules), coordinated by the JS host.
//!
//! All tools are exposed to the LLM via OpenAI-compatible tool definitions
//! and invoked through a JSON tool_call from the provider response.

use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

/// A tool definition sent to the LLM (OpenAI-compatible shape).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    #[serde(rename = "type")]
    pub kind: String,
    pub function: FunctionDefinition,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionDefinition {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

/// A tool call parsed from the LLM response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ToolCallFunction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallFunction {
    pub name: String,
    pub arguments: String,
}

/// Result of executing a tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResult {
    pub tool_call_id: String,
    pub role: String,
    pub content: String,
}

/// Returns the tool definitions to send to the LLM.
pub fn tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            kind: "function".to_owned(),
            function: FunctionDefinition {
                name: "read_file".to_owned(),
                description: "Read the contents of a file from the workspace. Returns the file content as text.".to_owned(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path to the file, relative to workspace root" }
                    },
                    "required": ["path"]
                }),
            },
        },
        ToolDefinition {
            kind: "function".to_owned(),
            function: FunctionDefinition {
                name: "write_file".to_owned(),
                description: "Write content to a file in the workspace. Creates the file if it doesn't exist, overwrites if it does.".to_owned(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path to the file, relative to workspace root" },
                        "content": { "type": "string", "description": "Content to write to the file" }
                    },
                    "required": ["path", "content"]
                }),
            },
        },
        ToolDefinition {
            kind: "function".to_owned(),
            function: FunctionDefinition {
                name: "list_files".to_owned(),
                description: "List files and directories in a directory. Returns a JSON array of entries with name, path, and type (file/directory).".to_owned(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Directory path, relative to workspace root. Use '.' for root." }
                    },
                    "required": ["path"]
                }),
            },
        },
        ToolDefinition {
            kind: "function".to_owned(),
            function: FunctionDefinition {
                name: "run_python".to_owned(),
                description: "Execute Python code in a sandboxed environment. Returns stdout, stderr, and exit code. Files in the workspace are available. Use this to run scripts, analyze data, or verify changes.".to_owned(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "code": { "type": "string", "description": "Python code to execute" }
                    },
                    "required": ["code"]
                }),
            },
        },
    ]
}

/// Execute a tool call. Returns the result as a JSON string.
///
/// Filesystem tools call into `globalThis.rscode.fs` (JS adapter).
/// Python execution calls into `globalThis.rscode.py` (Pyodide worker bridge).
pub async fn execute_tool(call: &ToolCall) -> ToolResult {
    let content = match call.function.name.as_str() {
        "read_file" => exec_read_file(&call.function.arguments).await,
        "write_file" => exec_write_file(&call.function.arguments).await,
        "list_files" => exec_list_files(&call.function.arguments).await,
        "run_python" => exec_run_python(&call.function.arguments).await,
        other => format!(r#"{{"error": "unknown tool: {other}"}}"#),
    };

    ToolResult {
        tool_call_id: call.id.clone(),
        role: "tool".to_owned(),
        content,
    }
}

// ---------------------------------------------------------------------------
// Filesystem tools — call into globalThis.rscode.fs (JS/OPFS adapter)
// ---------------------------------------------------------------------------

fn fs_bridge() -> Result<js_sys::Object, String> {
    let global = js_sys::global();
    let rscode = js_sys::Reflect::get(&global, &JsValue::from_str("rscode"))
        .map_err(|_| "globalThis.rscode not found — is the JS bridge loaded?")?;
    if rscode.is_undefined() || rscode.is_null() {
        return Err("globalThis.rscode is undefined — is the JS bridge loaded?".to_owned());
    }
    let fs = js_sys::Reflect::get(&rscode, &JsValue::from_str("fs"))
        .map_err(|_| "globalThis.rscode.fs not found")?;
    if fs.is_undefined() || fs.is_null() {
        return Err("globalThis.rscode.fs is undefined".to_owned());
    }
    fs.dyn_into::<js_sys::Object>()
        .map_err(|_| "globalThis.rscode.fs is not an object".to_owned())
}

/// Call an async JS function on the fs bridge and await the result.
async fn call_fs(method: &str, args: &js_sys::Array) -> Result<JsValue, String> {
    let fs = fs_bridge()?;
    let func = js_sys::Reflect::get(&fs, &JsValue::from_str(method))
        .map_err(|_| format!("rscode.fs.{method} not found"))?;
    let func: js_sys::Function = func
        .dyn_into()
        .map_err(|_| format!("rscode.fs.{method} is not a function"))?;
    let promise = func
        .apply(&fs, args)
        .map_err(|e| format!("rscode.fs.{method} call failed: {e:?}"))?;
    let future = wasm_bindgen_futures::JsFuture::from(promise.dyn_into::<js_sys::Promise>()
        .map_err(|_| format!("rscode.fs.{method} did not return a Promise"))?);
    future.await.map_err(|e| format!("rscode.fs.{method} rejected: {e:?}"))
}

async fn exec_read_file(arguments: &str) -> String {
    let args: serde_json::Value = match serde_json::from_str(arguments) {
        Ok(v) => v,
        Err(e) => return format!(r#"{{"error": "invalid arguments: {e}"}}"#),
    };
    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");

    let js_args = js_sys::Array::new();
    js_args.push(&JsValue::from_str(path));

    match call_fs("read", &js_args).await {
        Ok(result) => {
            let content = result.as_string().unwrap_or_default();
            serde_json::json!({ "content": content }).to_string()
        }
        Err(e) => serde_json::json!({ "error": e }).to_string(),
    }
}

async fn exec_write_file(arguments: &str) -> String {
    let args: serde_json::Value = match serde_json::from_str(arguments) {
        Ok(v) => v,
        Err(e) => return format!(r#"{{"error": "invalid arguments: {e}"}}"#),
    };
    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let content = args.get("content").and_then(|v| v.as_str()).unwrap_or("");

    let js_args = js_sys::Array::new();
    js_args.push(&JsValue::from_str(path));
    js_args.push(&JsValue::from_str(content));

    match call_fs("write", &js_args).await {
        Ok(_) => serde_json::json!({ "success": true, "path": path }).to_string(),
        Err(e) => serde_json::json!({ "error": e }).to_string(),
    }
}

async fn exec_list_files(arguments: &str) -> String {
    let args: serde_json::Value = match serde_json::from_str(arguments) {
        Ok(v) => v,
        Err(e) => return format!(r#"{{"error": "invalid arguments: {e}"}}"#),
    };
    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");

    let js_args = js_sys::Array::new();
    js_args.push(&JsValue::from_str(path));

    match call_fs("list", &js_args).await {
        Ok(result) => {
            let json_str = result.as_string().unwrap_or_else(|| "[]".to_owned());
            serde_json::json!({ "entries": serde_json::from_str::<serde_json::Value>(&json_str).unwrap_or(serde_json::json!([])) }).to_string()
        }
        Err(e) => serde_json::json!({ "error": e }).to_string(),
    }
}

// ---------------------------------------------------------------------------
// Python execution — calls into globalThis.rscode.py (Pyodide worker bridge)
// ---------------------------------------------------------------------------

async fn exec_run_python(arguments: &str) -> String {
    let args: serde_json::Value = match serde_json::from_str(arguments) {
        Ok(v) => v,
        Err(e) => return format!(r#"{{"error": "invalid arguments: {e}"}}"#),
    };
    let code = args.get("code").and_then(|v| v.as_str()).unwrap_or("");

    let global = js_sys::global();
    let rscode = match js_sys::Reflect::get(&global, &JsValue::from_str("rscode")) {
        Ok(v) => v,
        Err(_) => return serde_json::json!({ "error": "globalThis.rscode not found" }).to_string(),
    };
    let py = match js_sys::Reflect::get(&rscode, &JsValue::from_str("py")) {
        Ok(v) => v,
        Err(_) => return serde_json::json!({ "error": "globalThis.rscode.py not found — is the Pyodide worker loaded?" }).to_string(),
    };
    if py.is_undefined() || py.is_null() {
        return serde_json::json!({ "error": "globalThis.rscode.py is not available" }).to_string();
    }

    let run_fn = match js_sys::Reflect::get(&py, &JsValue::from_str("run")) {
        Ok(v) => v,
        Err(_) => return serde_json::json!({ "error": "rscode.py.run not found" }).to_string(),
    };
    let run_fn: js_sys::Function = match run_fn.dyn_into() {
        Ok(f) => f,
        Err(_) => return serde_json::json!({ "error": "rscode.py.run is not a function" }).to_string(),
    };

    let js_args = js_sys::Array::new();
    js_args.push(&JsValue::from_str(code));

    let promise = match run_fn.apply(&py, &js_args) {
        Ok(p) => p,
        Err(e) => return serde_json::json!({ "error": format!("rscode.py.run call failed: {e:?}") }).to_string(),
    };
    let promise: js_sys::Promise = match promise.dyn_into() {
        Ok(p) => p,
        Err(_) => return serde_json::json!({ "error": "rscode.py.run did not return a Promise" }).to_string(),
    };

    match wasm_bindgen_futures::JsFuture::from(promise).await {
        Ok(result) => result.as_string().unwrap_or_else(|| "{}".to_owned()),
        Err(e) => serde_json::json!({ "error": format!("Python execution failed: {e:?}") }).to_string(),
    }
}
