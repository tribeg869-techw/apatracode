# Apatracode — Design

Status: approved by the author (rev 3), planning follows.
Date: 2026-12-17.

## 1. Intent

Apatracode is a coding agent the author uses every day from two places — the terminal and a
desktop window — on Windows 10/11 and on Linux. It is built for one person first, then published
as open source under MIT.

The reason it exists is ownership: one engine the author controls, no dependence on a vendor's
client, and the freedom to change any layer — model provider, tool set, permission model, UI.
(The author has not put this reason in words; this is the reading of the conversation and should
be corrected if wrong.)

Beyond correctness, the author wants it to *look* good: an interactive, animated desktop, and a
terminal UI worth screenshotting. Visual ambition is a stated requirement, not decoration.

## 2. What it is

One engine process per session, and thin frontends that talk to it.

The engine owns the model conversation, the tool calls, the filesystem effects, and the session
record. The terminal UI and the desktop window are clients: they display what the engine emits
and send intents back. Neither frontend contains agent logic, and either one can attach to a
running session.

This is the shape the references converged on, and the shape that avoids the expensive mistake
of two parallel implementations.

## 3. Goals (v1)

- **Terminal agent** that reads and edits a repository, runs commands with the author's approval,
  streams model output, and resumes a previous session.
- **Desktop app** sharing the same engine, adding what a window is good at: file tree, diff review
  before apply, session list, permission prompts, context and cost indicators — with real motion
  (eased transitions, animated diffs and token streams, GPU-drawn accents).
- **Provider breadth**: Anthropic, OpenAI, Gemini, OpenRouter, and any OpenAI-compatible endpoint
  (Ollama, LM Studio, vLLM, llama.cpp). Switching provider and model mid-session from config.
- **Two modes**: plan (read-only inspection, proposes a plan) and build (edits and executes).
- **Approval, not blind execution**: every write and command is shown before it happens, with a
  per-session allowlist so routine work does not prompt forever.
- **MCP client support** so external tools attach without core changes.
- **Headless parity**: every action the desktop offers is reachable from the CLI and protocol, by
  the same tool id. No feature that exists only in the GUI.
- **Release artifacts** for Windows 10/11 x64: `.exe` installer (NSIS) and a portable zip. For Linux x64 (glibc 2.31 floor): `.deb`, `.AppImage`, and `.tar.zst`.
- **Two languages in the UI**: English and Indonesian, switchable in settings. English is the key and the source language; Indonesian ships in the same release.

## 4. Non-goals (v1)

- IDE extensions, a web frontend, or a hosted service.
- Multi-user, organizations, roles, audit for teams.
- macOS and Windows ARM64 (later; the protocol makes them cheap once core is stable).
- Kernel-level sandboxing. v1 uses approval plus a command risk classifier, not namespaces.
- Fine-tuned or self-trained models.
- A plugin marketplace. MCP covers extension for v1.

## 5. Anti-goals

- Two agent implementations, one per frontend.
- A desktop app that needs Node, Electron, or a webview runtime installed.
- Any capability reachable only through the desktop window.
- Tool execution the author cannot see or stop.
- A session that cannot be resumed after a crash or reboot.
- **Claiming Windows support without a Windows run.** The author has no working Windows machine
  right now, so the claim must be earned in CI (see constraints), never asserted.
- Chasing visual polish into a second language or runtime.

## 6. Constraints

- **Built from an Android phone plus CI.** This workspace runs on Android with no Rust toolchain.
  Only a Linux aarch64 build can be produced locally. Windows and glibc-2.31 Linux artifacts must
  come from GitHub Actions from the first milestone, which makes CI part of the first commit and
  forces the engine to be testable headlessly.
- **Windows verification without hardware.** `windows-latest` runners can execute `cargo test` and
  a smoke run (`--version`, `--help`, one scripted engine session against a fake provider). That is
  the evidence Windows carries until the author's machine is back. The desktop window itself stays
  unverified until someone runs it; the README says so plainly.
- **Pure Rust.** No `unsafe`, no JS/TS at runtime. Desktop uses `egui`/`eframe` on `wgpu`;
  terminal UI uses `ratatui`. External processes go through one module so they are auditable and
  mockable.
- **Visuals stay in Rust.** Animation is eased interpolation driven by `request_repaint`, with GPU
  effects through `egui_wgpu` paint callbacks. A webview-based UI is rejected (anti-goal), so motion
  quality comes from custom painting, not from CSS.
- **Reference licensing.** MIT and Apache-2.0 references may be studied. `vastsa/PI-Desktop`
  (LGPL-3.0) and `copse-dev/agent-pane` (AGPL-3.0) are off limits: their source is not read.
- **Publish-ready hygiene** from the start: MIT license file, README, CI, no secrets in history.

## 7. Prior art

| Reference | Lang | License | What it contributes |
|---|---|---|---|
| `anomalyco/opencode-rune` | Rust | MIT, archived | egui desktop split into `apps/desktop`, `desktop-thin`, `desktop-library` with one crate per feature; own `rune-drive`/`rune-parts` design crates; Linux packaging with a glibc 2.31 floor, PGO, mimalloc; `win-install` and `authenticode` crates care about Windows |
| `anomalyco/opencode` (engine behind it) | Go | MIT | One background server shared by terminal, web, and desktop |
| `aaif-goose/goose` | Rust | Apache-2.0 | Core crates plus the `agent-client-protocol` crates and an axum server; MCP through `rmcp` |
| `1jehuang/jcode` | Rust | MIT | ~40-crate workspace with `jcode-protocol`, `jcode-harness-api-server`, `jcode-tui`, `jcode-sdk`; `jcode-command-risk` |
| `nousresearch/hermes-agent` | Python | see repo | TUI as a visual brand: ASCII banner, boxed tool and skill columns, live statusline |
| `aicodeking/pandacode` | TS + Tauri | NOASSERTION | Desktop-first workspace for coding agents; Tauri, not pure Rust |
| `CodebuffAI/freebuff` | TS | Apache-2.0 | One product across desktop, terminal, browser |
| `OpenHands/openhands` | TS | MIT | Long-running session model and agent-server separation |
| `QwenLM/qwen-code` | TS | Apache-2.0 | Terminal-first UX detail worth copying |
| `lthoangg/openagentd` | TS | Apache-2.0 | "Watch every tool call, diff, and terminal command" as the desktop's reason to exist |
| `akemmanuel/OpenGUI` | TS | MIT | First-party host plus harness, durable sessions |
| `vastsa/PI-Desktop`, `copse-dev/agent-pane` | TS | LGPL / AGPL | Not studied; off limits |

**Note on "Rune".** In `opencode-rune`, Rune is the project's internal naming (`rune-drive`,
`rune-parts`) over egui, not a public UI framework. The `rune` crate on crates.io is an unrelated
scripting language. There is therefore no egui-versus-Rune choice to make: egui (32.8k stars,
active in December 2026) is the base.

**Patterns that recur.** (a) A protocol between engine and UI, never direct coupling.
(b) Session state lives in the engine, on disk, resumable. (c) The richest desktop feature is
visibility — every tool call, diff, and command in one place. (d) Approval prompts are a product
surface. (e) MCP is the extension mechanism people actually use. (f) Multi-provider is table
stakes. (g) Big Rust agents organize by crate-per-concern, and one crate per UI feature.

## 8. Approaches considered

**A. Engine from scratch, frontends coupled to it.** Total control, slowest path to daily use;
each frontend risks growing its own loop.

**B. One Rust core, protocol between core and frontends (chosen).** Core owns loop, tools,
sessions. Terminal and desktop are thin clients over one protocol. Matches goose, jcode and
opencode v2. Work is large but concentrated.

**C. Wrap an existing engine through its SDK or as a subprocess.** Fastest to something usable;
the engine's decisions become the ceiling.

The author chose **B**, knowingly over months rather than weeks, because the point is owning the
engine.

**Desktop shell sub-decision:** egui (chosen) versus Tauri. Tauri offers a higher visual ceiling
for free — CSS transitions, blur, spring physics — but adds a webview runtime, a TypeScript
codebase, and a second skill set, against the anti-goal of no webview. egui keeps one language and
one binary, and reaches good motion with eased interpolation plus custom `wgpu` paint callbacks.
Chosen: egui, animation built deliberately.

## 9. Architecture (decided parts)

```
apatracode-cli (ratatui) ─┐
                          ├─ apatracode-protocol ─ apatracode-core ─ apatracode-providers
apatracode-desktop (egui)─┘                              │
                                                         ├─ apatracode-tools
                                                         └─ apatracode-mcp
```

- **`apatracode-core`** — agent loop, conversation state, tool dispatch, session record. No UI
  types. Async, one session per engine instance.
- **`apatracode-protocol`** — the boundary: JSON-RPC over stdio locally, behind a transport trait
  so HTTP/WebSocket can be added. Prefer adopting the `agent-client-protocol` crates (as goose
  does) over inventing a schema; fall back to a small bespoke schema only where ACP lacks approval
  and diff events.
- **`apatracode-providers`** — one trait; adapters for Anthropic, OpenAI, Gemini, OpenRouter, and
  OpenAI-compatible endpoints. Streaming normalized in core, not in adapters.
- **`apatracode-tools`** — every tool is a `ToolSpec`: id, JSON schema, risk class, executor. CLI,
  protocol and desktop dispatch by id, so a new tool is reachable everywhere the moment it is
  registered.
- **`apatracode-mcp`** — MCP client; external tools register into the same registry as built-ins.
- **Sessions on disk** — append-only JSONL per session in the platform data directory
  (`%APPDATA%\Apatracode`, `$XDG_DATA_HOME/apatracode`). Resume is a read. Credentials never in the
  session file: OS keychain or an env-var reference.
- **Permission model** — read automatic; write shows a diff; execute shows the command with a risk
  class. Decisions can be promoted to a per-session allowlist. Plan mode forces read-only.
- **Processes** — one module owns spawn, capture, timeout, kill; nothing else calls `Command`.

**Terminal UI, from the author's reference.** A branded first screen: large ASCII/ANSI banner,
a bordered panel split into labelled columns (tools grouped by area, skills grouped by topic), the
active model, session id and working directory, then a statusline showing model, a context-fill
bar, elapsed time and a spinner. Colour is used to separate label from value, not to decorate.
Everything is `ratatui` + truecolor; the Windows console needs a modern terminal host
(Windows Terminal), which the README states.

**Desktop UI.** Story-first, not panel-first: one scrolling timeline where each step is a card
(reasoning, tool call, diff, command, result), with file tree and session list as rails. Motion
carries meaning: streaming text, diffs that slide in, tool cards that collapse when done, an
approval card that lifts when it needs the author. `egui_wgpu` callbacks supply glow, gradient and
particle accents behind the timeline. Each visible feature is its own crate, as `opencode-rune`
does with `features/*`.

## 10. Left to the builder

- Exact protocol schema where ACP does not cover approval and diff events.
- Provider prompt shaping, context compaction, token accounting.
- Desktop information architecture details: how diff review, session list and approval cards share
  one window without a maze.
- Whether the desktop embeds the engine in-process for the single-author case while keeping the
  protocol boundary for the daemon case. Prototype both behind one trait; decide on evidence.
- Animation budget: target frame time and which effects survive on integrated GPUs.
- CI details: three-target matrix, artifact signing, and the Windows smoke-run script.

## 11. Resolved with the author

- **Name:** Apatracode is the final published name.
- **License:** MIT.
- **Providers:** all of them (Anthropic, OpenAI, Gemini, OpenRouter, OpenAI-compatible), config
  only.
- **Desktop shell:** egui with deliberate animation; Tauri rejected.
- **Windows:** CI-built and CI-smoke-tested now; the GUI stays labeled unverified until the
  author's machine is repaired.
- **Release artifacts:** Windows `.exe` installer (NSIS) plus portable zip; Linux `.deb`,
  `.AppImage`, `.tar.zst`. No `.msi` and no `.rpm` in v1.
- **Signing:** unsigned builds first; the SmartScreen warning is documented in the README; a
  certificate is a later decision.
- **UI/UX timing:** one short UX document with viewable mockups, written before M3 (terminal) and
  updated before M4 (desktop). No pixel decisions before M1.
- **UI language:** English and Indonesian, switchable in settings. English is the key.
- **Release order:** v0.1 ships CLI/TUI; the desktop follows as v0.2.

## 12. Milestones (draft, sizes not dates)

- **M1 — walking skeleton.** Core loop, providers, one tool (`read_file`), protocol, minimal
  ratatui client. CI builds three targets and runs the Windows smoke session. Prove: streaming,
  cancel, resume.
- **M2 — working agent.** Edit and execute tools, approval prompts, diff preview, plan mode,
  session resume from disk.
- **M3 — terminal identity.** Short UX doc with mockups first. Then the branded TUI from the
  reference: banner, grouped tool columns, statusline with context bar. v0.1 tag here.
- **M4 — desktop.** UX doc updated with mockups. egui client over the same protocol: timeline of
  step cards, file tree, session list, approval cards, first animation pass. v0.2 tag here.
- **M5 — breadth.** MCP client, remaining providers, context compaction, config file, Indonesian
  translation pass if not already complete.
- **M6 — publish.** README, docs, `.exe` + portable zip, `.deb` + `.AppImage` + `.tar.zst`,
  unsigned artifacts with SmartScreen note, release workflow.
