# oc-wasm → rscode-web Integration Plan

Goal: opencode AI agent running in the browser, inside rscode-web, with Python
code execution via Waspy (fast path) and Pyodide (fallback).

Architecture: three sidecar WASM modules coordinated by a JS integration layer.
See README.md for the full architecture diagram.

---

## Phase 1: Foundation ✅ DONE

- [x] `oc-wasm` crate: wasm-bindgen exports, in-memory engine, event bus
- [x] `EchoProvider` (offline) + `FetchProvider` (OpenAI-compatible SSE)
- [x] Chat UI (`web/index.html`) with streaming, session list, theme browser
- [x] Native tests (10/10), clippy clean on native + wasm32
- [x] WASM build pipeline (`build.sh` → `pkg/`)
- [x] PR #1 opened

## Phase 2: Persistence (IndexedDB/OPFS) ✅ DONE

- [x] JS storage adapter: save/load session JSON to IndexedDB (`bridge.js` → `rscode.db`)
- [x] Rust engine: `hydrate(json)` on boot, `dump()` returning JSON
- [x] Wire up in `web/index.html`: load on start, save on every mutation (debounced)
- [x] Auto-save on `session_created`, `session_deleted`, `message_added`, `message_completed`

## Phase 3: Filesystem Tools (OPFS) ✅ DONE

- [x] JS OPFS adapter: `read(path)`, `write(path, content)`, `list(dir)`, `mkdir(path)`, `remove(path)`, `walk()`
- [x] Published on `globalThis.rscode.fs` (rscode-web compatible pattern)
- [x] Rust `tools` module: `read_file`, `write_file`, `list_files`, `run_python`
- [x] Tool definitions exposed to LLM via provider `tools` field (OpenAI-compatible)
- [x] Tool call parsing from LLM SSE response (accumulates streamed `tool_calls` by index)
- [x] Tool execution loop: LLM → tool_call → execute → result → LLM (max 10 iterations)
- [x] Files tab in UI: browse OPFS, read files, create demo files

## Phase 3a: Python Execution — Pyodide ✅ DONE

- [x] Pyodide in a Web Worker (`pyodide-worker.js`, loaded from CDN)
- [x] OPFS ↔ MEMFS sync: push files before run, pull written files after
- [x] `run_python(code)` → `{ stdout, stderr, exitCode, result, written_files }`
- [x] Rust tool: `run_python` with code parameter, calls `globalThis.rscode.py.run()`
- [x] Tool calls and results shown in chat UI with distinct styling (🔧 / 📋)
- [x] Pyodide preloaded in background on page load

## Phase 3b: Python Execution — Waspy (performance path)

- [ ] Compile Waspy Rust library to WASM module
- [ ] JS bridge: `waspy.compile(code) → wasm_bytes`
- [ ] Dynamic `WebAssembly.instantiate()` + run
- [ ] WASI imports: stdin/stdout/stderr, file access via OPFS cache
- [ ] Fallback chain: Waspy → Pyodide when Waspy refuses to compile
- [ ] Demo: same Python runs via both paths, compare speed

## Phase 4: Agent Loop (multi-turn with tools)

- [ ] System prompt with tool definitions
- [ ] Multi-turn loop: LLM → tool_calls → execute → results → LLM → ...
- [ ] Max iteration cap (prevent infinite loops)
- [ ] Permission model: auto-approve reads, confirm writes/exec
- [ ] Demo: "fix the bug in main.py" → agent reads, edits, runs Python to verify

## Phase 5: rscode-web Integration

- [ ] JS integration layer as shared backplane (`globalThis.rscode`)
- [ ] Message router between oc-wasm and rscode-web modules
- [ ] Shared OPFS cache (rscode-web's `files::browser` pattern)
- [ ] Chat panel UI inside rscode-web
- [ ] Context sharing: current file, selection sent to oc-wasm
- [ ] Diff view: agent proposes edits, user accepts/rejects in editor
- [ ] Demo: full flow inside rscode-web

## Phase 6: LLM Provider Parity

- [ ] Port `oc-ai` providers (Anthropic, Gemini, etc.) via WasmTransport
- [ ] Provider config UI (API keys stored in IndexedDB)
- [ ] Model selection per session

## Phase 7: Advanced (later)

- [ ] MCP server support (HTTP-based, via fetch)
- [ ] Plugin system
- [ ] Multi-session with shared context
- [ ] Streaming tool execution (see Python output live)

---

## Current sprint: Phase 2 + 3 + 3a ✅ DONE

All shipped in this PR. To try it:

```sh
./crates/oc-wasm/build.sh
cd crates/oc-wasm && python3 -m http.server 8080
open http://localhost:8080/web/index.html
```

1. Click "Files" tab → "Create demo files" to populate OPFS
2. Go to "Provider" tab → configure an OpenAI-compatible endpoint
3. Go to "Chat" tab → enable "Agent mode (tools + Python)"
4. Ask: "Read hello.py and run it with Python"
5. Watch the agent: read_file → run_python → respond with output

## Next sprint: Phase 3b (Waspy) + Phase 4 (agent loop polish)

1. Waspy WASM module integration (AOT Python → WASM, fast path)
2. Fallback chain: Waspy → Pyodide
3. Permission model: confirm before writes/exec
4. Streaming Python stdout (see output live, not just at the end)
