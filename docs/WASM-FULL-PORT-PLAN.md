# Full WASM Port Plan — opencode backend in the browser

**Target**: `wasm32-unknown-unknown` (browser tab)
**Scope**: Full port of `oc-core` + `oc-ai` + `oc-schema` + `oc-util` — no shortcuts
**Total code**: ~255,000 lines across 4 crates
**Strategy**: cfg-gated dual-target — same codebase compiles for native and WASM

---

## 1. Dependency Replacement Matrix

Every native dependency must have a WASM path. This table is the single source of truth.

| Native Dep | Used In | WASM Replacement | Strategy |
|---|---|---|---|
| `rusqlite` (bundled) | `database/`, `session/store.rs`, `permission/sql.rs`, `bus.rs` | **`idb-store`** — IndexedDB via JS bridge with SQL-like query layer | New crate `oc-db-wasm` implementing same trait interface. JS bridge provides transactional IndexedDB access. Query layer translates Rust queries to IndexedDB operations. |
| `reqwest` 0.12 + `rustls-tls` | `oc-http`, `oc-ai` transport, `integration/`, `tool/webfetch.rs` | **`fetch()` via web-sys** | New `WasmTransport` implementing `oc-ai`'s `Transport` trait. Streaming via `ReadableStream`. Already proven in `oc-wasm/src/provider.rs`. |
| `reqwest` 0.13 + `rustls` | `mcp/` (rmcp StreamableHttp) | **Same fetch transport** | rmcp's HTTP transport swapped for fetch-based. Child-process transport removed on WASM. |
| `git2` (libgit2) | `snapshot.rs`, `reference/repository.rs` | **`isomorphic-git` via JS bridge** | JS bridge exposes git operations (init, add, commit, diff, checkout). Rust calls via wasm-bindgen externs. Snapshots become git commits in OPFS-backed repo. |
| `ring` | `integration/jwks.rs`, `integration/credential.rs` | **WebCrypto via web-sys** | RS256 signing, JWT verification via `crypto.subtle`. Async API matches ring's usage patterns. |
| `portable-pty` + `libc` + `vt100` | `pty.rs`, `persistent_pty/`, `shell.rs`, `environment/pty.rs` | **Stub + xterm.js** | Shell tool returns "not available in browser" error. PTY modules cfg-gated out. xterm.js can provide terminal UI later. |
| `notify` | `filesystem/watcher.rs`, `config/watch.rs` | **Polling + OPFS observation** | Poll OPFS directory listing on interval. Config watch uses same polling. No real-time events (browser limitation). |
| `tree-sitter` + grammars | `oc-syntax`, `tool/read.rs` (code parsing) | **Pre-compiled WASM grammars** | tree-sitter has WASM target. Grammars compiled to .wasm, loaded on demand. Or: stub syntax highlighting initially. |
| `rmcp` child-process | `mcp/client.rs` | **HTTP-only MCP** | StreamableHttp transport only. Stdio/SSE transports cfg-gated out. |
| `image` | `image.rs` (model input resize) | **`image` crate with WASM features** | Pure Rust image crate should work. Verify PNG/JPEG codecs compile to wasm32. Fallback: browser Canvas API via JS bridge. |
| `sha2` | `oc-util`, `oc-ai`, various | **Pure Rust feature** | `sha2` has `force-soft` feature for WASM. Or use WebCrypto `crypto.subtle.digest()`. |
| `sha1` | `oc-util`, `oc-ai` | **Pure Rust** | `sha1` crate is pure Rust, should compile as-is. |
| `walkdir` | `filesystem/`, `tool/glob.rs` | **OPFS recursive walk via JS bridge** | JS bridge provides recursive directory listing. Rust consumes as stream. |
| `parking_lot` | Throughout | **As-is** | Pure Rust, compiles to WASM. |
| `dashmap` | Throughout | **As-is** | Pure Rust, compiles to WASM. |
| `tokio` (full) | Throughout | **`tokio` with `rt,sync,macros,time`** | Single-threaded runtime. No `net`, `fs`, `process`, `signal`. Already proven in `oc-wasm`. |
| `tokio-util` | `oc-core` (cancellation) | **As-is** | Pure Rust. |
| `futures` | Throughout | **As-is** | Pure Rust. |
| `async-trait` | Throughout | **As-is** | Pure Rust. |
| `serde`/`serde_json` | Throughout | **As-is** | Pure Rust. |
| `regex` | Throughout | **As-is** | Pure Rust. |
| `unicode-normalization` | `tool/read.rs` | **As-is** | Pure Rust. |
| `base64` | Throughout | **As-is** | Pure Rust. |
| `urlencoding` | `oc-core` | **As-is** | Pure Rust. |
| `bytes` | `oc-ai` | **As-is** | Pure Rust. |
| `rand` | `oc-core`, `oc-util` | **As-is with `js` feature** | `rand` with `wasm-bindgen` feature for JS RNG. |
| `uuid` | `oc-util` | **As-is with `js` feature** | Already using `uuid` with `v4,js` in `oc-wasm`. |
| `json5` | `config/` | **As-is** | Pure Rust. |
| `serde_yaml` | `config/` | **As-is** | Pure Rust. |
| `thiserror` | Throughout | **As-is** | Pure Rust. |
| `sse-stream` | `mcp/` | **Replace with fetch SSE parser** | Already have SSE parsing in `oc-wasm/src/provider.rs`. |
| `libc` (unix-only) | `oc-util` | **cfg-gate out** | Only used for `flock` and file permissions. Stub on WASM. |

---

## 2. Architecture: cfg-Gated Dual Target

### Crate structure

```
oc-schema/          — Pure Rust, compiles as-is ✅ (8.6k lines)
oc-util/            — cfg-gate libc/flock/XDG (~2k lines)
oc-ai/              — cfg-gate transport layer, keep protocols (~71k lines)
  ├── protocols/    — Pure Rust state machines, compile as-is
  ├── schema/       — Pure Rust types, compile as-is
  ├── route/        — cfg-gate transport, keep routing logic
  └── transport/    — NEW: WasmTransport (fetch-based)
oc-core/            — Major cfg-gating throughout (~175k lines)
  ├── database/     — NEW: oc-db-wasm backend (IndexedDB)
  ├── session/      — cfg-gate store, keep runner state machines
  ├── tool/         — cfg-gate shell/pty tools, port file tools to OPFS
  ├── bus/          — cfg-gate SQLite event store, keep broadcast
  ├── permission/   — cfg-gate SQL backend, keep rule engine
  ├── config/       — cfg-gate file watching, keep parsing
  ├── integration/  — cfg-gate reqwest, use fetch transport
  ├── mcp/          — HTTP-only transport
  ├── snapshot/     — isomorphic-git via JS bridge
  ├── pty/          — Stub out entirely
  ├── persistent_pty/ — Stub out entirely
  ├── shell/        — Stub out entirely
  ├── environment/  — cfg-gate PTY/stdio, keep env vars
  └── filesystem/   — OPFS via JS bridge, polling watcher
oc-server/          — Replace axum with wasm-bindgen exports (~30k lines)
oc-wasm/            — JS bindings, JS bridge, web UI (existing, expanded)
```

### cfg pattern

```rust
#[cfg(target_arch = "wasm32")]
mod wasm_impl;
#[cfg(not(target_arch = "wasm32"))]
mod native_impl;

#[cfg(target_arch = "wasm32")]
pub use wasm_impl::*;
#[cfg(not(target_arch = "wasm32"))]
pub use native_impl::*;
```

### JS Bridge (extends existing `web/bridge.js`)

```javascript
globalThis.rscode = {
  fs: { read, write, list, mkdir, remove, walk },       // OPFS (exists)
  db: { exec, query, transaction },                       // IndexedDB (new)
  git: { init, add, commit, diff, checkout, log },        // isomorphic-git (new)
  crypto: { sign, verify, digest, randomUUID },           // WebCrypto (new)
  fetch: { request, stream },                             // fetch wrapper (new)
  py: { run },                                            // Pyodide (exists)
};
```

---

## 3. Phase Breakdown & Agent Tasks

### Phase 0: Foundation & Build System (Week 1)

**Goal**: CI pipeline that compiles every crate for both `x86_64-unknown-linux-gnu` and `wasm32-unknown-unknown`.

| # | Task | Agent | Depends On | Est. Lines |
|---|------|-------|-----------|-----------|
| 0.1 | Add `wasm32-unknown-unknown` target to CI matrix for all crates | DevOps | — | ~50 |
| 0.2 | Create `oc-db-wasm` crate skeleton with trait definitions matching `oc-core::database` interface | Backend | 0.1 | ~500 |
| 0.3 | Create `oc-wasm-transport` crate: `WasmTransport` implementing `oc-ai::Transport` trait via fetch | Backend | 0.1 | ~800 |
| 0.4 | Extend `web/bridge.js` with `db`, `git`, `crypto` stubs (return "not implemented" errors) | Frontend | 0.1 | ~300 |
| 0.5 | Set up wasm-bindgen-test runner for browser-based integration tests | DevOps | 0.1 | ~200 |
| 0.6 | Create `docs/WASM-PORT-PROGRESS.md` tracking dashboard (auto-updated by CI) | DevOps | 0.1 | ~100 |

**Exit criteria**: `cargo build --target wasm32-unknown-unknown --workspace` runs in CI. Currently failing crates are tracked, not blocking.

---

### Phase 1: Portable Crates (Week 1-2)

**Goal**: `oc-schema`, `oc-util` compile for WASM with zero changes (or minimal cfg-gating).

| # | Task | Agent | Depends On | Est. Lines |
|---|------|-------|-----------|-----------|
| 1.1 | Verify `oc-schema` compiles for wasm32. Fix any issues. (Expected: zero changes — pure serde) | Backend | 0.1 | ~0-100 |
| 1.2 | cfg-gate `oc-util::flock` (libc-dependent) — stub on WASM | Backend | 1.1 | ~100 |
| 1.3 | cfg-gate `oc-util::global_roots` (XDG dirs) — use OPFS paths on WASM | Backend | 1.1 | ~200 |
| 1.4 | Add `rand` `js` feature and `uuid` `js` feature for WASM targets | Backend | 1.1 | ~20 |
| 1.5 | Verify `oc-theme` compiles for wasm32 (already proven in oc-wasm) | Backend | 1.1 | ~0 |
| 1.6 | Verify `oc-tui-core` compiles for wasm32 (pure text editing logic) | Backend | 1.1 | ~0-200 |

**Exit criteria**: `cargo build -p oc-schema -p oc-util -p oc-theme -p oc-tui-core --target wasm32-unknown-unknown` passes.

---

### Phase 2: Storage Layer — Replace SQLite (Week 2-4)

**Goal**: All persistence works via IndexedDB. Same query semantics as SQLite layer.

This is the **most critical phase**. Everything depends on storage.

| # | Task | Agent | Depends On | Est. Lines |
|---|------|-------|-----------|-----------|
| 2.1 | Implement `oc-db-wasm` connection type: open, close, execute, query | Backend | 0.2, 0.4 | ~1500 |
| 2.2 | Implement transaction support: BEGIN/COMMIT/ROLLBACK via IndexedDB transactions | Backend | 2.1 | ~800 |
| 2.3 | Implement migration system: schema versioning, upgrade path | Backend | 2.1 | ~600 |
| 2.4 | Port `database/schema.rs` — table definitions as IndexedDB object stores | Backend | 2.3 | ~400 |
| 2.5 | Port `session/store.rs` — session CRUD operations | Backend | 2.4 | ~1200 |
| 2.6 | Port `session/store.rs` — message CRUD operations | Backend | 2.5 | ~1500 |
| 2.7 | Port `session/store.rs` — part CRUD operations (tool calls, results) | Backend | 2.6 | ~1500 |
| 2.8 | Port `permission/sql.rs` — permission rule storage | Backend | 2.4 | ~600 |
| 2.9 | Port `bus.rs` event persistence — event log storage | Backend | 2.4 | ~800 |
| 2.10 | Port `database/v1_migration.rs` — v1→v2 data migration | Backend | 2.3 | ~1000 |
| 2.11 | JS bridge: IndexedDB transactional wrapper with query interface | Frontend | 0.4 | ~800 |
| 2.12 | Integration tests: full session lifecycle (create, message, tool call, persist, reload) | QA | 2.5-2.9 | ~600 |

**Exit criteria**: Create a session, send messages, restart the browser, session is still there. All CRUD operations work.

---

### Phase 3: HTTP/Transport Layer — Replace reqwest (Week 3-4)

**Goal**: All LLM provider calls work via browser `fetch()`.

| # | Task | Agent | Depends On | Est. Lines |
|---|------|-------|-----------|-----------|
| 3.1 | Implement `WasmTransport` — basic POST with JSON body via fetch | Backend | 0.3 | ~400 |
| 3.2 | Implement `WasmTransport` — streaming SSE response parsing | Backend | 3.1 | ~600 |
| 3.3 | Implement `WasmTransport` — request headers, auth, error handling | Backend | 3.1 | ~300 |
| 3.4 | Wire `WasmTransport` into `oc-ai` route client (cfg-gated) | Backend | 3.3, 1.1 | ~500 |
| 3.5 | Port `integration/providers.rs` — provider config, auth headers | Backend | 3.4 | ~800 |
| 3.6 | Port `integration/providers_enterprise.rs` — enterprise auth flows | Backend | 3.5 | ~1000 |
| 3.7 | Port `tool/webfetch.rs` — URL fetching tool via fetch | Backend | 3.3 | ~400 |
| 3.8 | Port `tool/websearch.rs` — web search via fetch | Backend | 3.3 | ~600 |
| 3.9 | cfg-gate `oc-http` crate — empty on WASM (fetch replaces it) | Backend | 3.1 | ~100 |
| 3.10 | Test: real LLM call through each protocol (OpenAI, Anthropic, Gemini) | QA | 3.4 | ~400 |

**Exit criteria**: Send a message to a real LLM (OpenAI/Anthropic/Ollama) through the WASM transport. Streaming response works.

---

### Phase 4: Crypto Layer — Replace ring (Week 4)

**Goal**: JWT signing, credential encryption, and hashing work via WebCrypto.

| # | Task | Agent | Depends On | Est. Lines |
|---|------|-------|-----------|-----------|
| 4.1 | JS bridge: WebCrypto wrapper (sign, verify, digest, randomUUID) | Frontend | 0.4 | ~400 |
| 4.2 | Port `integration/jwks.rs` — JWKS fetching and key parsing | Backend | 4.1, 3.3 | ~600 |
| 4.3 | Port `integration/credential.rs` — credential storage (encrypted via WebCrypto) | Backend | 4.1, 2.4 | ~800 |
| 4.4 | Replace `ring` RS256 signing with WebCrypto in service account auth | Backend | 4.1 | ~400 |
| 4.5 | Replace `sha2` with pure-Rust or WebCrypto digest | Backend | 4.1 | ~200 |
| 4.6 | cfg-gate `ring` dependency out for WASM target | Backend | 4.4, 4.5 | ~50 |

**Exit criteria**: `cargo build -p oc-core --target wasm32-unknown-unknown` no longer needs `ring`.

---

### Phase 5: Filesystem Layer — Replace std::fs, notify, walkdir (Week 4-5)

**Goal**: All file operations work via OPFS. File watching via polling.

| # | Task | Agent | Depends On | Est. Lines |
|---|------|-------|-----------|-----------|
| 5.1 | Create `oc-fs-wasm` crate: `FileSystem` trait + OPFS implementation | Backend | 0.4 | ~600 |
| 5.2 | Implement read/write/list/mkdir/remove via JS bridge | Backend | 5.1 | ~800 |
| 5.3 | Implement recursive walk (replace `walkdir`) | Backend | 5.2 | ~300 |
| 5.4 | Implement glob matching (replace `glob` crate usage) | Backend | 5.3 | ~400 |
| 5.5 | Port `filesystem/watcher.rs` — polling-based file watcher | Backend | 5.2 | ~400 |
| 5.6 | Port `file_access.rs` — file read/write tracking | Backend | 5.2 | ~600 |
| 5.7 | Port `file_mutation.rs` — file edit tracking | Backend | 5.2 | ~400 |
| 5.8 | Port `tool/read.rs` — read tool via OPFS | Backend | 5.2 | ~800 |
| 5.9 | Port `tool/write.rs` — write tool via OPFS | Backend | 5.2 | ~600 |
| 5.10 | Port `tool/edit.rs` — edit tool via OPFS | Backend | 5.2 | ~800 |
| 5.11 | Port `tool/glob.rs` — glob tool via OPFS walk | Backend | 5.4 | ~400 |
| 5.12 | Port `tool/grep.rs` — grep tool via OPFS read + regex | Backend | 5.2 | ~600 |
| 5.13 | Port `tool/patch.rs` — patch tool via OPFS | Backend | 5.2 | ~600 |
| 5.14 | cfg-gate `tool/shell.rs`, `tool/ripgrep_runner.rs` — stub on WASM | Backend | 5.1 | ~200 |
| 5.15 | Port `config/` file loading — config from OPFS | Backend | 5.2 | ~800 |
| 5.16 | Port `config/watch.rs` — polling-based config reload | Backend | 5.5 | ~300 |

**Exit criteria**: Agent can read, write, edit, glob, and grep files in OPFS. Config loads from OPFS.

---

### Phase 6: Git/Snapshot Layer — Replace git2 (Week 5-6)

**Goal**: Snapshot and revert work via isomorphic-git in OPFS.

| # | Task | Agent | Depends On | Est. Lines |
|---|------|-------|-----------|-----------|
| 6.1 | JS bridge: isomorphic-git wrapper (init, add, commit, diff, log, checkout) | Frontend | 0.4, 5.2 | ~600 |
| 6.2 | Port `snapshot.rs` — snapshot creation via isomorphic-git | Backend | 6.1 | ~800 |
| 6.3 | Port `session/revert.rs` — revert to snapshot | Backend | 6.2 | ~600 |
| 6.4 | Port `session/diff.rs` — diff generation via isomorphic-git | Backend | 6.1 | ~400 |
| 6.5 | Port `reference/repository.rs` — repo caching via isomorphic-git | Backend | 6.1 | ~800 |
| 6.6 | cfg-gate `git2` dependency out for WASM target | Backend | 6.5 | ~50 |

**Exit criteria**: Agent can create snapshots, diff against them, and revert changes.

---

### Phase 7: Session Runner — The Agent Loop (Week 6-8)

**Goal**: The real opencode session runner state machine runs in WASM.

This is the **heart of the port**. The runner is ~30k lines of state machine logic.

| # | Task | Agent | Depends On | Est. Lines |
|---|------|-------|-----------|-----------|
| 7.1 | Port `session/runner/mod.rs` — module structure, cfg-gating | Backend | Phase 2-6 | ~500 |
| 7.2 | Port `session/runner/drain.rs` — the drain() outer loop | Backend | 7.1 | ~1500 |
| 7.3 | Port `session/runner/step.rs` — single attempt state machine | Backend | 7.2 | ~2000 |
| 7.4 | Port `session/runner/publisher.rs` — LLM event publisher | Backend | 7.1 | ~800 |
| 7.5 | Port `session/runner/retry.rs` — retry schedule with jitter | Backend | 7.1 | ~400 |
| 7.6 | Port `session/runner/context.rs` — two-phase context select/load | Backend | 2.5-2.7 | ~1700 |
| 7.7 | Port `session/runner/model_request.rs` — request preparation | Backend | 3.4, 7.6 | ~2000 |
| 7.8 | Port `session/runner/to_llm_message.rs` — history projection | Backend | 7.6 | ~800 |
| 7.9 | Port `session/runner/system_prompt.rs` — system prompt template | Backend | 7.1 | ~600 |
| 7.10 | Port `session/runner/compaction.rs` — context compaction | Backend | 7.3, 3.4 | ~1600 |
| 7.11 | Port `session/runner/title.rs` — session title generation | Backend | 3.4 | ~400 |
| 7.12 | Port `session/runner/max_steps.rs` — max-steps handling | Backend | 7.3 | ~200 |
| 7.13 | Port `session/runner/prompt_prepare.rs` — prompt preparation | Backend | 7.6 | ~600 |
| 7.14 | Port `session/runner/generate.rs` — text generation | Backend | 7.3, 3.4 | ~800 |
| 7.15 | Port `session/execution.rs` — SessionExecution with injectable DrainFn | Backend | 7.2 | ~1000 |
| 7.16 | Port `session/inbox.rs` — message inbox/queue | Backend | 2.5 | ~600 |
| 7.17 | Port `session/projector.rs` — message projection for display | Backend | 2.6 | ~800 |
| 7.18 | Port `session/prompt.rs` — prompt processing | Backend | 7.13 | ~600 |
| 7.19 | Port `session/fork.rs` — session forking | Backend | 2.5 | ~400 |
| 7.20 | Port `session/transfer.rs` — session transfer | Backend | 2.5 | ~400 |
| 7.21 | Port `session/message_updater.rs` — message state updates | Backend | 2.6 | ~600 |
| 7.22 | E2E test: full agent loop (user msg → LLM → tool call → result → LLM → response) | QA | 7.2-7.15 | ~800 |

**Exit criteria**: Full agent loop works. User sends message, LLM responds with tool calls, tools execute, results feed back to LLM, final response delivered. All via real oc-core runner code.

---

### Phase 8: Tool System (Week 8-10)

**Goal**: All browser-compatible tools ported and registered.

| # | Task | Agent | Depends On | Est. Lines |
|---|------|-------|-----------|-----------|
| 8.1 | Port `tool/registry.rs` — tool registry and dispatch | Backend | Phase 7 | ~800 |
| 8.2 | Port `tool/mod.rs` — tool trait definitions | Backend | 8.1 | ~400 |
| 8.3 | Port `tool/opencode_tools.rs` — built-in tool definitions | Backend | 8.1 | ~600 |
| 8.4 | Port `tool/question.rs` — question/clarification tool | Backend | 8.1 | ~400 |
| 8.5 | Port `tool/skill.rs` — skill loading tool | Backend | 5.2 | ~600 |
| 8.6 | Port `tool/subagent.rs` — subagent spawning | Backend | Phase 7 | ~1000 |
| 8.7 | Port `tool/codemode.rs` — code mode tool | Backend | 5.2 | ~1500 |
| 8.8 | Port `tool/html_markdown.rs` — HTML→markdown conversion | Backend | — | ~2000 |
| 8.9 | Port `tool/file_diff.rs` — file diff tool | Backend | 6.4 | ~400 |
| 8.10 | Port `tool/tool_input_repair.rs` — tool input repair | Backend | 8.1 | ~400 |
| 8.11 | Port `tool/mcp_resource.rs` — MCP resource tool | Backend | Phase 9 | ~600 |
| 8.12 | Port `tool_output.rs` — tool output formatting | Backend | 8.1 | ~700 |
| 8.13 | Stub `tool/shell.rs` — returns "not available in browser" | Backend | 5.14 | ~100 |
| 8.14 | E2E test: each tool executes correctly via agent loop | QA | 8.1-8.13 | ~600 |

**Exit criteria**: All browser-compatible tools work. Shell/PTY tools return clear errors.

---

### Phase 9: MCP — HTTP-Only Transport (Week 9-10)

**Goal**: MCP servers connect via StreamableHttp (no stdio).

| # | Task | Agent | Depends On | Est. Lines |
|---|------|-------|-----------|-----------|
| 9.1 | cfg-gate `mcp/client.rs` — remove child-process transport | Backend | 3.3 | ~500 |
| 9.2 | Wire fetch-based transport into rmcp StreamableHttp | Backend | 3.3, 9.1 | ~800 |
| 9.3 | Port `mcp/registry.rs` — MCP server registry | Backend | 9.2, 2.4 | ~1000 |
| 9.4 | Port `mcp/oauth.rs` — OAuth flow for MCP auth | Backend | 4.1, 3.3 | ~800 |
| 9.5 | Port `mcp/elicitation.rs` — MCP elicitation | Backend | 9.2 | ~400 |
| 9.6 | Test: connect to a real MCP server via HTTP | QA | 9.2 | ~300 |

**Exit criteria**: MCP servers connect and tools are callable.

---

### Phase 10: Permission System (Week 10)

**Goal**: Permission rules engine works with IndexedDB storage.

| # | Task | Agent | Depends On | Est. Lines |
|---|------|-------|-----------|-----------|
| 10.1 | Port `permission.rs` — permission rule engine (pure logic) | Backend | 2.8 | ~1000 |
| 10.2 | Port `permission/` module — rule matching, evaluation | Backend | 10.1 | ~600 |
| 10.3 | Wire permission checks into tool execution path | Backend | 8.1, 10.1 | ~400 |
| 10.4 | Test: permission deny/allow/ask flows | QA | 10.3 | ~300 |

**Exit criteria**: Permission system blocks/allows tool calls based on rules.

---

### Phase 11: Config & Project (Week 10-11)

**Goal**: Configuration loading, project detection, and provider catalog work.

| # | Task | Agent | Depends On | Est. Lines |
|---|------|-------|-----------|-----------|
| 11.1 | Port `config.rs` + `config/` — config parsing (json5, yaml) | Backend | 5.15 | ~1600 |
| 11.2 | Port `config/normalize.rs` — config normalization | Backend | 11.1 | ~3500 |
| 11.3 | Port `project.rs` — project detection | Backend | 5.2 | ~2100 |
| 11.4 | Port `provider_catalog/` — model catalog | Backend | 3.5 | ~3000 |
| 11.5 | Port `engine/mod.rs` — engine resolution | Backend | 11.1, 11.3 | ~3700 |
| 11.6 | Port `engine/resolver.rs` — model/provider resolution | Backend | 11.5 | ~2200 |
| 11.7 | Port `engine/skills.rs` + `engine/instructions.rs` | Backend | 5.2 | ~1500 |
| 11.8 | Port `hooks.rs` — hook system | Backend | 11.1 | ~2200 |
| 11.9 | Port `formatter.rs` — code formatting | Backend | 5.2 | ~1800 |
| 11.10 | Port `jobs.rs` — background job system | Backend | Phase 7 | ~800 |
| 11.11 | Port `subagent.rs` — subagent management | Backend | Phase 7 | ~600 |

**Exit criteria**: Config loads, project detected, models resolved, hooks fire.

---

### Phase 12: Server/API Layer — Replace axum (Week 11-12)

**Goal**: HTTP API exposed via wasm-bindgen instead of axum TCP server.

| # | Task | Agent | Depends On | Est. Lines |
|---|------|-------|-----------|-----------|
| 12.1 | Map all `oc-server` routes to wasm-bindgen exported functions | Backend | Phase 7-11 | ~1000 |
| 12.2 | Implement request/routing layer in JS (matches OpenAPI spec) | Frontend | 12.1 | ~800 |
| 12.3 | Implement SSE event streaming via JS event source | Frontend | 12.1 | ~400 |
| 12.4 | Port `oc-client` to use JS bridge instead of reqwest | Backend | 3.3 | ~1000 |
| 12.5 | Generate TypeScript bindings from OpenAPI spec | DevOps | 12.1 | ~200 |
| 12.6 | E2E test: full API surface via JS bindings | QA | 12.2 | ~600 |

**Exit criteria**: All opencode API endpoints callable from JS. SSE events stream correctly.

---

### Phase 13: Polish & Optimization (Week 12-14)

**Goal**: Production-ready WASM module.

| # | Task | Agent | Depends On | Est. Lines |
|---|------|-------|-----------|-----------|
| 13.1 | WASM binary size optimization (wee_alloc, LTO, strip) | Backend | All | ~200 |
| 13.2 | Lazy loading: split into core + on-demand modules | Backend | All | ~800 |
| 13.3 | Web Worker: run engine off main thread | Frontend | All | ~600 |
| 13.4 | Performance profiling and optimization | Backend | 13.3 | ~400 |
| 13.5 | Error handling audit — all errors surface correctly in JS | QA | All | ~600 |
| 13.6 | Full parity test suite — native vs WASM behavior comparison | QA | All | ~2000 |
| 13.7 | Documentation: architecture guide, API reference, migration guide | Docs | All | ~1000 |

**Exit criteria**: WASM binary <10MB. All parity tests pass. Documentation complete.

---

## 4. What Gets Stubbed (Browser Limitations)

These features **cannot** work in a browser and will return clear errors:

| Feature | Reason | Error Message |
|---|---|---|
| Shell tool (`bash`, `sh`) | No process spawning | "Shell execution is not available in the browser. Use run_python for code execution." |
| PTY / terminal | No PTY device | "Terminal emulation is not available in the browser." |
| stdio MCP servers | No process spawning | "Stdio MCP transport is not available. Use HTTP-based MCP servers." |
| File watching (real-time) | No filesystem events | "Real-time file watching is not available. Using polling." |
| Native git operations | No libgit2 | Falls back to isomorphic-git (full functionality) |
| Tree-sitter parsing | C dependencies | Falls back to regex-based parsing or pre-compiled WASM grammars |

---

## 5. Swarm Dispatch Strategy

### Wave 1: Foundation (parallel, 6 agents)
Agents: 0.1-0.6 — CI, crate skeletons, JS bridge stubs, test runner

### Wave 2: Portable Crates (parallel, 4 agents)
Agents: 1.1-1.6 — Verify/port pure-Rust crates

### Wave 3: Storage + Transport (parallel, 8 agents)
Agents: 2.1-2.4 (storage foundation), 3.1-3.4 (transport foundation)
Then: 2.5-2.12 (storage CRUD), 3.5-3.10 (provider integration)

### Wave 4: Crypto + Filesystem (parallel, 10 agents)
Agents: 4.1-4.6 (crypto), 5.1-5.8 (filesystem foundation + read/write tools)
Then: 5.9-5.16 (remaining file tools, config)

### Wave 5: Git + Runner Foundation (parallel, 8 agents)
Agents: 6.1-6.6 (git), 7.1-7.5 (runner skeleton)

### Wave 6: Runner Core (parallel, 10 agents)
Agents: 7.6-7.15 (context, model request, step, drain, compaction)

### Wave 7: Runner Completion + Tools (parallel, 12 agents)
Agents: 7.16-7.22 (session management), 8.1-8.8 (tool system)

### Wave 8: MCP + Permissions + Config (parallel, 10 agents)
Agents: 9.1-9.6 (MCP), 10.1-10.4 (permissions), 11.1-11.6 (config)

### Wave 9: Server + Polish (parallel, 8 agents)
Agents: 12.1-12.6 (API layer), 13.1-13.7 (polish)

**Total**: ~130 discrete agent tasks across 9 waves, estimated 14 weeks with full parallelization.

---

## 6. Risk Register

| Risk | Impact | Mitigation |
|---|---|---|
| IndexedDB query semantics don't match SQLite | High | Build compatibility test suite comparing query results. May need SQL parsing layer on top of IndexedDB. |
| wasm-bindgen async recursion limits | Medium | Use `spawn_local` for deep async chains. Profile stack usage. |
| WASM binary too large (>50MB) | Medium | Lazy loading, wee_alloc, LTO, strip debug info. Split into multiple modules. |
| Browser CORS blocks LLM API calls | High | Document CORS requirements. Provide local proxy option. Use Ollama with `OLLAMA_ORIGINS=*`. |
| OPFS storage limits | Medium | Monitor usage. Implement cleanup policies. Warn user at 80% quota. |
| tokio single-threaded runtime limitations | Medium | Careful async design. No `spawn_blocking`. Use JS bridge for CPU-intensive work. |
| rmcp compatibility with fetch transport | Medium | May need to fork rmcp or implement MCP protocol directly. |
| Test parity between native and WASM | High | Build automated parity test suite. Run same test vectors against both targets. |
