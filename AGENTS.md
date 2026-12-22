# AGENTS.md — Apatracode agent guide

Solo project (the author is the only maintainer). Do not add CONTRIBUTING.md or SECURITY.md.

## Workspace

Pure Rust workspace, edition 2024:

- `apps/cli` — `apatra` terminal UI (ratatui + tachyonfx).
- `apps/desktop` — `apatra-desktop` GUI (egui 0.38).
- `crates/core` — engine, sessions, JSON-RPC server, hooks, automations, backup.
- `crates/protocol` — RPC constants, events, shared shapes.
- `crates/providers` — Anthropic, Gemini, OpenAI-compatible adapters, catalog, fallback.
- `crates/tools` — file, patch, run_command/background, git, web (SSRF guard), MCP-facing
  helpers, LSP, codegraph, memory, skills, references, todo.
- `crates/config` — layered `config.jsonc`, credentials, plugins, validation.
- `crates/skills`, `crates/mcp`, `crates/client`, `crates/i18n`, `crates/desktop-state`.

UI clients talk to the engine over JSON-RPC (`crates/protocol`); never couple UI widgets directly
to engine internals.

## Commands

```sh
cargo build --release -p apatracode-cli
cargo build --release -p apatra-desktop
cargo test --workspace --locked
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
scripts/guardrails.sh
```

Enable the pre-push guardrail once: `git config core.hooksPath .githooks`.

On a device/Android workspace, source the harness cargo env before running cargo; desktop cannot
be compiled there, rely on CI for desktop builds. CI runs tests + clippy on linux-glibc (ubuntu
20.04 container), windows-msvc, and a cross aarch64 build.

## Rules

- Think before coding, keep changes surgical and simple; add tests for new behavior.
- File budgets are enforced by `scripts/guardrails.sh`; split modules instead of growing
  `apps/desktop/src/main.rs` further past budget.
- Preserve security invariants: workspace path containment and symlink refusal, read tools skip
  symlink directories, SSRF public-address checks with pinned DNS addresses, body/PDF/tar caps,
  git non-interactive timeouts, background logs 0600, MCP tools always execute-risk, plugin hooks
  opt-in and approval-gated, workspace config cannot change permission/providers/proxy/webSearch.
- Providers must stay testable offline: use fake/local servers or recorded cassettes; tool-call
  argument parsing goes through `crates/providers/src/tool_args.rs`.
- Releases ship the desktop app only (`v0.2.0`+); terminal `apatra` is built from source via
  repo-only `install.sh`/`install.ps1`. Keep `.github/workflows/release.yml` desktop-only.
- `docs/` and `.harness/` are local/gitignored. Plans/specs live in `docs/superpowers/`.
- Never commit `.harness/` or ad-hoc zip files; they are in `.gitignore`.
