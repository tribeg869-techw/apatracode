# M1 Walking Skeleton Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A working terminal agent skeleton: one Rust engine that streams a model reply, executes the `read_file` tool, can be cancelled, resumes a saved session, and is driven by a minimal ratatui client over a stdio protocol — tested by CI on Linux and Windows.

**Architecture:** Cargo workspace. `apatracode-protocol` holds JSON-RPC messages and `TurnEvent`; `apatracode-providers` holds the `Provider` trait and one OpenAI-compatible adapter; `apatracode-tools` holds the `ToolSpec` registry and `read_file`; `apatracode-core` holds the engine loop and JSONL session store; `apps/cli` is the ratatui client that spawns the engine as a child process (`apatracode engine --stdio`). Break down by task below; tests prove streaming, cancellation and resume.

**Tech Stack:** Rust edition 2024, tokio, serde/serde_json, futures, reqwest (stream), async-trait, thiserror, tokio-util, uuid, ratatui, crossterm.

**Spec:** [2026-12-17-apatracode-design.md](../specs/2026-12-17-apatracode-design.md) (rev 3). Read it alongside this plan.

## Global Constraints

- Pure Rust, no `unsafe` (`unsafe_code = "forbid"` in workspace lints), no JS/TS at runtime.
- License MIT. Published name **Apatracode**; crates `apatracode-*`, binary `apatracode`.
- External processes go through one process module; for M1 only the engine child process exists.
- Data directory: `%APPDATA%\Apatracode` on Windows, `$XDG_DATA_HOME/apatracode` otherwise; overridden by `APATRACODE_DATA_DIR` (tests always set it).
- Engine and providers are headless and must pass `cargo test` on Windows CI; no test may depend on a real network or a real API key.
- CI must build and test on `ubuntu-latest` and `windows-latest` from the first commit.
- Every step that adds code ends in a commit with the message given.

## Review Focus

1. Provider stream breaks mid-reply (connection reset or malformed SSE chunk): the turn ends with `TurnFinished{Error}` and the session file stays loadable.
2. `read_file` asked for a path outside the session cwd (`../..`) or a missing file: result is `ok=false` with a message; no panic; the tool error is visible to the model so it can retry.
3. Model sends tool arguments that are not valid JSON, or an unknown tool id: `ToolResult{ok:false}` and the loop continues; the process does not crash.
4. Model never stops calling tools: the loop stops at `MAX_STEPS` and reports `TurnFinished{Error}`.
5. Session file whose last line was truncated by a crash: resume ignores the broken tail and loads the rest.

---

### Task 1: Workspace, protocol crate, CI

**Files:**
- Create: `Cargo.toml`, `crates/protocol/Cargo.toml`, `crates/protocol/src/lib.rs`
- Create: `crates/protocol/tests/it/main.rs`
- Create: `.github/workflows/ci.yml`

**Interfaces:**
- Consumes: nothing.
- Produces: `apatracode_protocol` — `SessionId = String`, `TurnId = String`, `TurnEnd {Completed, Cancelled, Error}`, `TurnEvent` (serde `tag = "kind"`, `rename_all = "snake_case"`; variants `TextDelta{text}`, `ToolCall{call_id, tool, arguments}`, `ToolResult{call_id, ok, content}`, `TurnFinished{reason}`), `Role {User, Assistant, Tool}`, `ToolCall {id, name, arguments}`.

- [ ] **Step 1: Create the workspace root**

`Cargo.toml`:

```toml
[workspace]
resolver = "3"
members = ["crates/protocol", "crates/providers", "crates/tools", "crates/core", "apps/cli"]

[workspace.package]
edition = "2024"
version = "0.1.0"
license = "MIT"

[workspace.lints.rust]
unsafe_code = "forbid"
```

Create `crates/protocol/Cargo.toml` with `name = "apatracode-protocol"`, `version.workspace = true`, `edition.workspace = true`, `lints.workspace = true`, deps `serde` (derive) and `serde_json`. Add empty member stubs for the other four crates now (lib.rs with a doc comment and `Cargo.toml` each) so the workspace check passes.

- [ ] **Step 2: Write the failing test** (`crates/protocol/tests/it/main.rs`)

```rust
use apatracode_protocol::{TurnEnd, TurnEvent};

#[test]
fn turn_event_round_trips_with_kind_tag() {
    let events = vec![
        TurnEvent::TextDelta { text: "hi".into() },
        TurnEvent::ToolCall { call_id: "c1".into(), tool: "read_file".into(), arguments: serde_json::json!({"path": "a.rs"}) },
        TurnEvent::ToolResult { call_id: "c1".into(), ok: true, content: "fn main() {}".into() },
        TurnEvent::TurnFinished { reason: TurnEnd::Cancelled },
    ];
    for event in events {
        let json = serde_json::to_value(&event).unwrap();
        assert!(json.get("kind").is_some(), "missing kind tag: {json}");
        let back: TurnEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back, event);
    }
}
```

- [ ] **Step 3: Run the test and watch it fail**

Run: `cargo test -p apatracode-protocol`
Expected: compile error, `TurnEvent` not found.

- [ ] **Step 4: Define the types in `crates/protocol/src/lib.rs`**

The enums and aliases exactly as listed under Interfaces, deriving `Debug, Clone, PartialEq, Serialize, Deserialize`.

- [ ] **Step 5: Run the test and watch it pass**

Run: `cargo test -p apatracode-protocol`
Expected: PASS.

- [ ] **Step 6: Add CI** (`.github/workflows/ci.yml`)

The matrix has three targets, matching the spec's three-target constraint:

| target | runner | how |
|---|---|---|
| `x86_64-unknown-linux-gnu` (glibc 2.31 floor) | `ubuntu-latest` | build inside the `ubuntu:20.04` container with `cargo test --workspace --locked` |
| `x86_64-pc-windows-msvc` | `windows-latest` | `cargo test --workspace --locked` |
| `aarch64-unknown-linux-gnu` | `ubuntu-latest` | `cross build --target aarch64-unknown-linux-gnu` (no tests, build check only) |

Each target also runs `cargo clippy --workspace --all-targets -- -D warnings`. Commit `Cargo.lock`.

- [ ] **Step 7: Commit**

```bash
git add Cargo.toml Cargo.lock crates .github/workflows/ci.yml
git commit -m "add workspace, protocol events, and CI for Linux and Windows"
```

---

### Task 2: Provider trait and OpenAI-compatible adapter

**Files:**
- Create: `crates/providers/Cargo.toml`, `crates/providers/src/lib.rs`, `crates/providers/src/openai_compat.rs`
- Create: `crates/providers/tests/it/main.rs`

**Interfaces:**
- Consumes: nothing from other crates (own its `Role`/`ToolCall` types for now; core maps them).
- Produces:
  - `ProviderEvent { TextDelta(String), ToolCall { id: String, name: String, arguments: serde_json::Value }, Finished { stop: StopReason } }`
  - `StopReason { EndTurn, ToolCalls, MaxTokens }`
  - `Message { role: Role, content: String, tool_calls: Vec<ToolCall>, tool_call_id: Option<String> }`, `Role { User, Assistant, Tool }`, `ToolCall { id: String, name: String, arguments: serde_json::Value }`
  - `ToolSchema { name: String, description: String, parameters: serde_json::Value }`
  - `ProviderRequest { model: String, messages: Vec<Message>, tools: Vec<ToolSchema> }`
  - `ProviderError` (displayable)
  - `type ProviderStream = Pin<Box<dyn Stream<Item = Result<ProviderEvent, ProviderError>> + Send>>`
  - `pub trait Provider: Send + Sync { fn stream(&self, request: ProviderRequest) -> ProviderStream; }`
  - `OpenAiCompat::new(base_url: String, api_key: Option<String>, model: String) -> OpenAiCompat` implementing `Provider`; posts to `{base_url}/chat/completions` with `stream: true`.

- [ ] **Step 1: Write the failing test**

The test starts a `std::net::TcpListener` on `127.0.0.1:0`, serves one canned SSE response, calls the adapter, and collects events:

```rust
// SSE body (Connection: close):
// data: {"choices":[{"delta":{"content":"Hello"}}]}
// data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"read_file","arguments":"{\"path\":"}}]}}]}
// data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.rs\"}"}}]}}]}
// data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}
// data: [DONE]
```
Assert collected events equal, in order: `TextDelta("Hello")`, `ToolCall { id: "call_1", name: "read_file", arguments: {"path":"a.rs"} }`, `Finished { stop: ToolCalls }`.

Second test: server closes the socket after the first chunk without `[DONE]` → the stream ends with `Err`, not a hang and not a panic.

- [ ] **Step 2: Run the tests and watch them fail**

Run: `cargo test -p apatracode-providers`
Expected: compile error.

- [ ] **Step 3: Implement `OpenAiCompat::stream`**

Read the response with `bytes_stream()`, split on blank lines (`\n\n`), ignore `data: [DONE]`, parse each `data:` JSON, accumulate `delta.content` and `delta.tool_calls[index]` fragments (arguments string concatenated per index), emit `ToolCall` events when the finish reason arrives, then `Finished` mapped from `finish_reason`. Non-2xx status or malformed JSON yields `Err(ProviderError)`.

- [ ] **Step 4: Run the tests and watch them pass**

Run: `cargo test -p apatracode-providers`
Expected: PASS on both.

- [ ] **Step 5: Commit**

```bash
git add crates/providers
git commit -m "add Provider trait and OpenAI-compatible streaming adapter"
```

---

### Task 3: Tool registry and `read_file`

**Files:**
- Create: `crates/tools/Cargo.toml`, `crates/tools/src/lib.rs`, `crates/tools/src/read_file.rs`
- Create: `crates/tools/tests/it/main.rs`

**Interfaces:**
- Produces:
  - `Risk { Read, Write, Execute }` (serde `snake_case`)
  - `ToolSpec { id: &'static str, description: &'static str, parameters: serde_json::Value, risk: Risk }`
  - `ToolOutput { content: String }`, `ToolError` (displayable)
  - `#[async_trait] pub trait Tool: Send + Sync { fn spec(&self) -> ToolSpec; async fn execute(&self, args: serde_json::Value, cwd: &std::path::Path) -> Result<ToolOutput, ToolError>; }`
  - `Registry::new()`, `register(&mut self, Arc<dyn Tool>)`, `get(&self, id: &str) -> Option<Arc<dyn Tool>>`, `specs(&self) -> Vec<ToolSpec>`
  - `ReadFile` with id `read_file`, args `{"path": string, "start_line"?: u32, "limit"?: u32}` (1-based `start_line`, default `limit` 2000 lines), risk `Read`.

- [ ] **Step 1: Write the failing tests** (temp dir from `std::env::temp_dir()` with a unique subdir)

```rust
// 1. reads a file in cwd; returns its content
// 2. {"path":"../secret"} is rejected with an error; no content leaks
// 3. {"path":"missing.rs"} returns Err
// 4. a 5000-line file with limit 10 returns 10 lines and a trailing note "… truncated (showing 10 of 5000 lines)"
// 5. registry.specs() contains one spec with id "read_file" and risk Read
```

- [ ] **Step 2: Run and watch fail** — `cargo test -p apatracode-tools` → compile error.

- [ ] **Step 3: Implement** canonically join `cwd` with `path`, then check the joined path starts with the canonical `cwd`; read with `tokio::fs` or `std::fs` inside `spawn_blocking`.

- [ ] **Step 4: Run and watch pass** — `cargo test -p apatracode-tools` → PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tools
git commit -m "add tool registry and read_file tool"
```

---

### Task 4: JSONL session store

**Files:**
- Create: `crates/core/Cargo.toml`, `crates/core/src/lib.rs`, `crates/core/src/session.rs`
- Create: `crates/core/tests/it/main.rs`

**Interfaces:**
- Produces (crate `apatracode-core`):
  - `Record` (serde `tag = "type"`, `snake_case`): `Session { id: String, cwd: PathBuf, created_at: String }`, `Message { role: apatracode_providers::Role, content: String, tool_calls: Vec<ToolCall>, tool_call_id: Option<String> }`, `TurnEnd { turn_id: String, reason: TurnEnd }`
  - `Session { id: String, cwd: PathBuf, messages: Vec<apatracode_providers::Message> }`
  - `SessionStore::new(dir: PathBuf)` (the `sessions` directory; the caller passes `data_dir.join("sessions")`), `create(&self, cwd: &Path) -> Result<Session, StoreError>`, `append(&self, session_id: &str, record: Record) -> Result<(), StoreError>`, `load(&self, session_id: &str) -> Result<Session, StoreError>`
  - Session ids are UUID v4 strings; file is `<session_id>.jsonl`.

- [ ] **Step 1: Write the failing tests**

```rust
// 1. create(cwd) then load(id) returns the same cwd and empty messages
// 2. append a user Message and a TurnEnd, reload: messages has the user message
// 3. append a line of raw bytes "{\"type\":\"mess" to the file, then load(id) succeeds and returns the earlier messages
// 4. load("missing") is Err
```

- [ ] **Step 2: Run and watch fail** — `cargo test -p apatracode-core` → compile error.

- [ ] **Step 3: Implement** with `serde_json` lines; `load` skips any line that fails to parse only if it is the final line, and returns `Err` otherwise.

- [ ] **Step 4: Run and watch pass** — `cargo test -p apatracode-core` → PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/core
git commit -m "add JSONL session store with crash-tolerant resume"
```

---

### Task 5: Engine loop

**Files:**
- Create: `crates/core/src/engine.rs`
- Modify: `crates/core/src/lib.rs`
- Create: `crates/core/tests/it/engine.rs` (and wire as module in `tests/it/main.rs`)

**Interfaces:**
- Consumes: `Provider`, `ProviderRequest`, `Registry`, `SessionStore`, `TurnEvent`, `TurnEnd`.
- Produces:
  - `pub const MAX_STEPS: usize = 25;`
  - `Engine::new(provider: Arc<dyn Provider>, tools: Arc<Registry>, store: SessionStore, model: String) -> Engine`
  - `Engine::new_session(&mut self, cwd: &Path) -> Result<String, EngineError>`
  - `Engine::resume_session(&mut self, id: &str) -> Result<Session, EngineError>`
  - `Engine::run_turn(&mut self, session_id: &str, prompt: String, events: tokio::sync::mpsc::UnboundedSender<TurnEvent>, cancel: tokio_util::sync::CancellationToken) -> Result<(), EngineError>`
  - `EngineError` (displayable)

- [ ] **Step 1: Write the failing tests** with a scripted `Provider` test double (a `Mutex<VecDeque<Vec<Result<ProviderEvent, ProviderError>>>>`)

```rust
// 1. scripted text reply: events are TextDelta("hi"), TurnFinished{Completed}; session loaded has [user "hello", assistant "hi"]
// 2. scripted tool call: emit ToolCall then ToolResult{ok:true, content has file text}; second provider call receives messages [user, assistant(tool_calls:[..]), tool(result)]; next scripted reply "done" → TurnFinished{Completed}
// 3. unknown tool id in scripted call → ToolResult{ok:false}; loop continues
// 4. 26 scripted tool-call replies → TurnFinished{Error} after 25 steps (assert provider was called 25 times)
// 5. provider returns Err on first stream item → TurnFinished{Error}, session still loads
```

- [ ] **Step 2: Run and watch fail** — `cargo test -p apatracode-core` → compile error.

- [ ] **Step 3: Implement `run_turn`** as the loop described in the spec §9: build request from the session messages plus `tools.specs()`; stream; forward `TextDelta`; collect text and tool calls; on tool calls emit `ToolCall`, execute with `cwd = session.cwd`, emit `ToolResult`, append tool result messages, loop; else append assistant message, emit `TurnFinished{Completed}`, return. Persist each appended message and the `TurnEnd` record. Map `ToolCall.arguments` from provider's parsed JSON; if an adapter error occurs emit `TurnFinished{Error}`. `TurnId` for the record is a fresh UUID per turn.

- [ ] **Step 4: Run and watch pass** — `cargo test -p apatracode-core` → PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/core
git commit -m "add engine turn loop with tool execution and step cap"
```

---

### Task 6: Cancellation

**Files:**
- Modify: `crates/core/src/engine.rs`, `crates/core/tests/it/engine.rs`

**Interfaces:**
- Consumes: `CancellationToken` parameter of `run_turn`.
- Produces: same signature; behaviour: a cancelled turn ends with `TurnFinished { reason: Cancelled }`, keeps the partial assistant text already appended, and returns `Ok(())`.

- [ ] **Step 1: Write the failing tests**

```rust
// 1. provider sends TextDelta("part") then waits forever; cancel the token after the first event; collect() ends with TurnFinished{Cancelled} within 1s and the loaded session's last assistant message contains "part"
// 2. cancel before calling run_turn: no provider call is made, events = [TurnFinished{Cancelled}]
```

- [ ] **Step 2: Run and watch fail** — `cargo test -p apatracode-core` → the new tests fail (timeout or wrong reason).

- [ ] **Step 3: Implement** by `tokio::select!` between the provider stream item and `cancel.cancelled()` inside the loop, plus an early check before the first provider call. On cancellation, append the partial assistant message (if non-empty) and the `TurnEnd{Cancelled}` record, emit the event, return.

- [ ] **Step 4: Run and watch pass** — `cargo test -p apatracode-core` → PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/core
git commit -m "cancel a running turn and keep the partial reply"
```

---

### Task 7: Stdio JSON-RPC server

**Files:**
- Create: `crates/protocol/src/rpc.rs` (method constants and typed helpers), `crates/core/src/server.rs`
- Modify: `crates/protocol/src/lib.rs`, `crates/core/src/lib.rs`
- Create: `crates/core/tests/it/server.rs`

**Interfaces:**
- Produces in `apatracode_protocol::rpc`: constants `SESSION_NEW = "session/new"`, `SESSION_RESUME = "session/resume"`, `TURN_START = "turn/start"`, `TURN_CANCEL = "turn/cancel"`, `TURN_EVENT = "turn/event"`; helpers `Request { id: u64, method: String, params: Value }`, `Response`, `Notification`, `parse_line(&str) -> Result<ClientMessage, RpcError>` where `ClientMessage { Request(Request), Notification(Notification) }`.
- Produces in `apatracode_core`: `pub async fn serve<R, W>(engine: Engine, input: R, output: W) -> Result<(), ServeError> where R: AsyncBufRead + Unpin + Send + 'static, W: AsyncWrite + Unpin + Send + 'static`.

Wire format: one JSON object per line. Params and results:

| Method | Params | Result |
|---|---|---|
| `session/new` | `{"cwd": "/abs"}` | `{"session_id": "..."}` |
| `session/resume` | `{"session_id": "..."}` | `{"session_id": "...", "cwd": "...", "messages": [...]}` |
| `turn/start` | `{"session_id": "...", "prompt": "..."}` | `{"turn_id": "..."}` |
| `turn/cancel` | `{"session_id": "...", "turn_id": "..."}` | `{}` |
| `turn/event` (notification, engine → client) | `{"session_id": "...", "turn_id": "...", "event": TurnEvent}` | — |

Unknown method or bad params → JSON-RPC error `{code, message}`; the connection stays open.

- [ ] **Step 1: Write the failing tests** using `tokio::io::duplex` and the scripted provider

```rust
// 1. send session/new {"cwd": tempdir} → response has session_id; session file exists
// 2. send turn/start with scripted text reply → collect notifications: TextDelta then TurnFinished; ids match
// 3. send turn/cancel with the turn_id captured from turn/start while a hanging provider runs → TurnFinished{Cancelled}
// 4. send an unknown method → error response, then a valid session/new still works
// 5. send a malformed line → error response mentioning parse failure, connection survives
// 6. after a completed turn, new engine + serve on the same data dir, send session/resume → result messages contain the earlier user and assistant messages (resume end to end)
```

- [ ] **Step 2: Run and watch fail** — `cargo test -p apatracode-core` (and `-p apatracode-protocol`) → compile error.

- [ ] **Step 3: Implement** `serve`: read lines; requests are handled in order; `turn/start` spawns the turn task sharing the writer behind a `tokio::sync::Mutex`, registers its `CancellationToken` in `HashMap<TurnId, CancellationToken>`, returns the turn id immediately; `turn/cancel` cancels and removes the token.

- [ ] **Step 4: Run and watch pass** — `cargo test -p apatracode-core` → PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/protocol crates/core
git commit -m "add line-delimited JSON-RPC stdio server"
```

---

### Task 8: Ratatui client, engine child process, `--version`, README

**Files:**
- Create: `apps/cli/Cargo.toml`, `apps/cli/src/main.rs`, `apps/cli/src/app.rs`, `apps/cli/src/client.rs`
- Create: `apps/cli/tests/it/main.rs`
- Create: `README.md`
- Modify: `.github/workflows/ci.yml`

**Interfaces:**
- Consumes: protocol methods and `TurnEvent`; env `APATRACODE_BASE_URL` (default `https://api.openai.com/v1`), `APATRACODE_API_KEY`, `APATRACODE_MODEL` (required), `APATRACODE_DATA_DIR` (default platform data dir).
- Produces:
  - `App { running: bool, turn_id: Option<String>, transcript: Vec<Block>, input: String }`, `Block { User(String), Assistant(String), ToolCall{tool: String}, ToolResult{ok: bool, content: String}, Notice(String) }`
  - `App::apply(&mut self, event: &TurnEvent)`, `App::submit(&mut self) -> Option<String>`
  - `client::spawn_engine() -> Result<EngineClient, ClientError>` spawning `current_exe() engine --stdio` with piped stdio; `EngineClient::request(method, params) -> Result<Value, ClientError>`, `next_notification() -> Option<Notification>`.
  - Binary `apatracode`: no args = TUI; `--version` prints `apatracode <version>`; `--help` prints usage; `engine --stdio` runs `serve` on stdin/stdout.

- [ ] **Step 1: Write the failing reducer tests** (`apps/cli/tests/it/main.rs` uses `apatracode-cli` as a lib; declare `[lib]` in the CLI manifest)

```rust
// 1. apply(TextDelta("Hi")) then TextDelta("!") → transcript == [Assistant("Hi!")]
// 2. apply(ToolCall{tool:"read_file"}) then ToolResult{ok:false,..} → blocks appended in order
// 3. apply(TurnFinished{Cancelled}) → running == false and last block is Notice containing "Cancelled"
// 4. submit() with non-empty input returns it and clears input; empty input returns None
```

- [ ] **Step 2: Run and watch fail** — `cargo test -p apatracode-cli` → compile error.

- [ ] **Step 3: Implement `App`** (no ratatui dependency needed in tests) and `client.rs` (child process, one writer task, one reader task dispatching responses by id to a `HashMap<u64, oneshot::Sender<Value>>` and notifications to an `mpsc::UnboundedReceiver`).

- [ ] **Step 4: Run and watch pass** — `cargo test -p apatracode-cli` → PASS.

- [ ] **Step 5: Implement the TUI loop in `main.rs`** — draw: header `Apatracode <version> · <model>`, transcript (wrapped, auto-scroll), status line (`running` spinner or `idle`), input box. Keys: Enter submits (or, when no turn is running and no session exists, creates one first via `session/new`); Esc cancels a running turn; Ctrl+Q quits. Update `App` from `turn/event` notifications; `TurnEvent::TurnFinished` clears `running`.

- [ ] **Step 6: Manual check** — build and run `APATRACODE_MODEL=x APATRACODE_BASE_URL=http://127.0.0.1:1 cargo run -p apatracode-cli -- --version` prints the version; `cargo run -p apatracode-cli` opens the TUI and shows an error notice after submitting against the dead endpoint, without crashing. Record what you saw in the PR.

- [ ] **Step 7: Write README** — what it is, build from source (`cargo build --release -p apatracode-cli`), required env vars, Windows needs Windows Terminal for color, MIT license.

- [ ] **Step 8: Add Windows smoke to CI** — after the matrix tests, an `if: runner.os == 'Windows'` step runs `cargo run -p apatracode-cli -- --version` and asserts output contains `apatracode`.

- [ ] **Step 9: Commit**

```bash
git add apps/cli README.md .github/workflows/ci.yml
git commit -m "add ratatui client, engine child process, version flag and README"
```
