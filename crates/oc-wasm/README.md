# oc-wasm

opencode runtime compiled to `wasm32-unknown-unknown` — runs the session engine
inside a browser tab, offline-first.

## Why

The native server (`oc-server`) listens on a TCP socket. Browsers have no raw
sockets, no filesystem, and no process spawning. This crate ports the opencode
runtime to WASM so the engine itself runs in the browser, with the JS host
routing requests to it via `wasm-bindgen` exports.

## What's ported (MVP)

| Component | Native | WASM |
|---|---|---|
| Wire types | `oc-schema` | ✅ Same crate, compiles as-is |
| Theme engine | `oc-theme` | ✅ Same crate, 33 builtin themes |
| Event bus | `oc-core::bus` (SQLite-backed) | ✅ In-memory tokio `broadcast` |
| Session store | `oc-core` (SQLite) | ✅ In-memory `HashMap` |
| LLM providers | `oc-ai` (reqwest+rustls) | ✅ `fetch()` + SSE streaming |
| HTTP API | `oc-server` (axum, 141 ops) | 🔲 JS calls WASM exports directly |
| Tools (fs, shell) | `oc-core::tool` | 🔲 OPFS planned; shell/PTY N/A |
| Plugins | `oc-plugin-host` (Bun subprocess) | 🔲 Not planned (no process spawn) |
| Persistence | SQLite files | 🔲 IndexedDB/OPFS planned |

## Platform constraints → adaptations

| Native | Browser | Adaptation |
|---|---|---|
| TCP listener (axum) | No sockets | `wasm-bindgen` exports; JS routes calls |
| SQLite (rusqlite) | No native C deps | In-memory store → IndexedDB later |
| Filesystem (std::fs) | Sandboxed | OPFS (Origin Private File System) |
| Process spawn (plugins, PTY) | Not available | Disabled |
| reqwest + rustls | CORS, browser-owned TLS | `fetch()` via `web-sys` |
| tokio multi-thread | Single-threaded | `tokio` `rt` + `sync` features only |

## Build

```sh
./build.sh          # cargo build --target wasm32-unknown-unknown + wasm-bindgen → pkg/
```

Requires: `rustup target add wasm32-unknown-unknown` and `wasm-bindgen-cli`
(`cargo install wasm-bindgen-cli --version 0.2.129`).

## Run

```sh
cd web && python3 -m http.server 8080
# open http://localhost:8080
```

The web harness (`web/index.html`) provides:
- **Chat** — session list, message thread, streaming assistant replies
- **Provider** — configure echo (offline) or OpenAI-compatible (fetch) providers
- **Themes** — browse and resolve the 33 builtin themes
- **Events** — live event stream from the tokio broadcast bus

## Test

```sh
cargo test -p oc-wasm          # native tests (10 engine tests)
cargo clippy -p oc-wasm         # native lint
cargo clippy -p oc-wasm --target wasm32-unknown-unknown  # wasm lint
```

## Architecture

```
┌─────────────────────────────────────────┐
│  Browser tab                            │
│  ┌───────────────────────────────────┐  │
│  │  web/index.html (JS host)         │  │
│  │  - Chat UI, theme browser         │  │
│  │  - Polls event subscription       │  │
│  └─────────────┬─────────────────────┘  │
│                │ wasm-bindgen           │
│  ┌─────────────▼─────────────────────┐  │
│  │  oc-wasm (WASM module, ~788KB)    │  │
│  │  ┌─────────────────────────────┐  │  │
│  │  │ WasmEngine                  │  │  │
│  │  │  ├── Engine (in-memory)     │  │  │
│  │  │  │   ├── sessions: HashMap  │  │  │
│  │  │  │   ├── messages: HashMap  │  │  │
│  │  │  │   └── tx: broadcast      │  │  │
│  │  │  └── Provider               │  │  │
│  │  │      ├── EchoProvider       │  │  │
│  │  │      └── FetchProvider ─────┼──┼──┼──► fetch() ──► LLM API
│  │  ├─────────────────────────────┤  │  │
│  │  │ oc-schema (wire types)      │  │  │
│  │  │ oc-theme (33 builtin themes)│  │  │
│  │  └─────────────────────────────┘  │  │
│  └───────────────────────────────────┘  │
└─────────────────────────────────────────┘
```

## Crate dependencies (WASM-safe subset)

- `oc-schema` — wire types, pure serde/schemars
- `oc-theme` — theme engine, pure Rust + embedded JSON assets
- `tokio` (rt, sync, macros, time) — single-threaded async + broadcast bus
- `wasm-bindgen` / `wasm-bindgen-futures` / `js-sys` / `web-sys` — JS interop
- `uuid` (v4, js) — ID generation via browser crypto

Crates intentionally **not** ported (platform blockers):
- `oc-util` — flock, procutil, bunman, global_roots (Unix/filesystem)
- `oc-core` — rusqlite, git2, portable-pty, notify, tree-sitter, rmcp child-process
- `oc-http` — rustls aws-lc-rs (C), platform verifier (OS cert store)
- `oc-server` — axum (TCP), tower-http, plugin-host (Bun subprocess)
- `oc-ai` — needs feature-gating for wasm (tokio `net`, reqwest rustls)
