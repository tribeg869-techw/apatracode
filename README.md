# Apatracode

A coding agent for the terminal and the desktop, written in pure Rust. One engine, one protocol,
two clients: the terminal UI (`apatra`) and the desktop app (`apatra-desktop`).

Status: **M4**. Reads, writes and edits files, runs shell commands with approval, plan mode,
session resume, a five-tab right side panel on the desktop and animation throughout.

## Build from source

```sh
cargo build --release -p apatracode-cli      # binary: target/release/apatra
cargo build --release -p apatra-desktop      # binary: target/release/apatra-desktop
```

Configuration lives in the data directory (`APATRACODE_DATA_DIR`, else XDG data dir):
`config.jsonc` (comments and trailing commas allowed) and `credentials.json` (mode 0600 on unix).
Environment variables still win over both: `APATRACODE_MODEL` (`provider:model` or a plain model),
`APATRACODE_BASE_URL`, `APATRACODE_API_KEY`, `APATRACODE_DATA_DIR`, plus provider-specific keys
(`ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, `OPENROUTER_API_KEY`, `OPENAI_API_KEY`).

```jsonc
{
  "defaultModel": "openrouter:openai/gpt-4o-mini", // or "anthropic:...", "gemini:...", "openai:..."
  "permission": "forge",                // "guard" | "forge" | "blaze"
  "permissionRules": [                  // optional, last match wins; actions read/edit/shell
    { "action": "edit", "resource": "secrets/*", "effect": "deny" }
  ],
  "language": "en",                     // "en" | "id"
  "theme": "dark",                      // "dark" | "light"
  "contextWindows": { "my-model": 128000 },
  "compaction": { "auto": true, "triggerPercent": 80, "keepTokens": 15000 },
  "providers": {
    "openrouter": {
      "name": "OpenRouter",
      "service": "openrouter",          // anthropic | gemini | openrouter | openai-compatible
      "baseUrl": "https://openrouter.ai/api/v1",
      "models": [{ "id": "openai/gpt-4o-mini" }]
    },
    "local": {
      "name": "Local",
      "service": "openai-compatible",
      "baseUrl": "http://127.0.0.1:8080/v1",
      "models": []
    }
  },
  "mcp": {
    "servers": {
      "docs": { "type": "local", "command": ["npx", "-y", "docs-mcp"], "environment": {}, "disabled": false },
      "remote": { "type": "remote", "url": "https://example.com/mcp", "headers": {}, "disabled": false }
    }
  }
}
```

API keys go in `credentials.json` as `{ "keys": { "openrouter": "..." } }`, never in `config.jsonc`.
Built-in providers: **Anthropic**, **Gemini**, **OpenRouter** and any **OpenAI-compatible** endpoint.
Hosted providers require an API key; a local OpenAI-compatible server may run without one.
MCP servers (stdio and Streamable HTTP) register their tools as `mcp_<server>_<tool>`; read-only
annotated tools need no approval, others follow the preset. `mcp_*` tools also appear in the TUI
tools column and can be edited, removed, reconnected or disabled from desktop Settings → MCP.

Permission presets are approval policies, not sandboxes:

| Preset | Read | Workspace edit | Shell |
| --- | --- | --- | --- |
| Guard | auto | ask | ask |
| Forge (default) | auto | auto | ask |
| Blaze | auto | auto | auto |

Blaze shows a persistent warning in both clients. Spark mode hides write tools in every preset.
Context compaction (automatic above `triggerPercent` of the window, manual `/compact` or the
desktop `Compact now` button) summarizes earlier messages and keeps the last `keepTokens`.

## Terminal UI

```sh
apatra                                           # opens the TUI in the current directory (needs defaultModel or APATRACODE_MODEL)
apatra ~/code/my-project                         # in another directory
apatra --continue                                # continues the latest session here
apatra --session <id>                            # continues a specific session
apatra --version
```

Keys: Enter sends · Esc cancels the running turn · Tab toggles Spark/Inferno mode · Ctrl+P cycles
Guard/Forge/Blaze · `/compact` compacts the context on demand · `y`/`a`/`n` answer an approval
(allow once / allow session / deny) · Ctrl+Q quits. The welcome screen shows the ASCII banner,
tool groups (including MCP tools) and session info; the statusline shows the model, mode, an
estimated context bar, activity with elapsed time while running, session id and the permission
preset (Blaze in a warning colour). Motion: banner gradient, welcome
coalesce, flashes on submit and tool events, pulsing borders, blinking cursor, spinner.

## Desktop app

```sh
apatra-desktop
```

Three columns, all animated:

- **Left sidebar** (edge handle in the middle of the left edge, `Ctrl+B`, resizable 200–420 px):
  logo, New task (`Ctrl+N`), search (`Ctrl+K`), project filter, then sessions grouped into
  **Active** (selected) and **Finished**. Clicking a session resumes it.
- **Centre**: welcome logo with a breathing glow, or the timeline (user bubbles right, assistant
  cards with step count/elapsed time and a `N changed files` link, tool cards, notices). Below it
  the composer: rounded card with placeholder `Ask for follow-up changes…`, paperclip attach
  (native file picker; files are sent as `<file>` context blocks), send `↑` / stop `■`, and a
  bottom toolbar with the model, an approval indicator, a Spark/Inferno button, a permission chip
  (click or Ctrl+P to cycle Guard/Forge/Blaze; Blaze shows a warning), a folder chip (click copies
  the cwd) and a git branch chip when inside a repo. Enter sends, Shift+Enter newlines,
  Esc stops.
- **Right side panel** (edge handle in the middle of the right edge, `Ctrl+Shift+B`, resizable
  280–560 px), five tabs (also `Ctrl+1`…`Ctrl+5`): **Changes** (per-file diffs with `+a -r`), **Terminal** (run_command
  history, exit code or timeout status, output), **Files** (`list_files` as a collapsible folder
  tree; click a file to read it), **Context** (session, cwd, model, mode, estimated context and a
  `Compact now` button), **Find** (`grep` hits grouped by file; click a hit to read around it).
- Approval requests replace the composer with a pulsing diff card: `y`/`a`/`n` or the buttons.
- Settings (`Ctrl+,`): **Models** (default model and test, provider cards with Make default, Test,
  Edit, Remove, Enabled toggle, add provider with ID, name, API format, base URL, API key and
  models; per-model context windows use `id=contextWindow`, e.g. `gpt-5=200000`), **MCP** (server status, reconnect, edit,
  remove, add local/remote server, disabled flag, headers/environment) and **General**
  (Guard/Forge/Blaze, English/Indonesian, Dark/Light theme, compaction auto/trigger/keep with
  Save and Compact now, palette swatches, Reduce motion, read-only Environment). Add/Edit provider
  opens a modal dialog; theme changes apply live and persist to config.
- UI labels and messages use `apatracode-i18n` (English keys, Indonesian translation) selected by
  the `language` config value; `--help` usage text and underlying provider/engine error strings
  remain English.
- Motion: panel slide open/close, card fade+slide, pulsing approval border and running dot,
  logo glow; Reduce motion turns them off.

## Skills

Skills are Markdown instruction packs in `.apatracode/skills/<name>/SKILL.md` inside a workspace
(and `skills/<name>/SKILL.md` in the data directory for user-wide skills; workspace skills win on
name clashes). Optional frontmatter sets `name`, `description` and `topic`; the body is the skill
content. In the TUI, skills appear grouped by topic in the welcome panel and `/skill <name>
[message]` inserts `<skill name="...">…</skill>` followed by your message into the prompt input.
In the desktop, Settings → Skills lists them grouped by topic and `Use skill` inserts the same
block at the start of the composer.

```markdown
---
name: demo
description: Short explanation
topic: Rust
---
Instructions inserted into the prompt.
```

## Assets and fonts

- Font: **Spline Sans Mono** (SIL Open Font License 1.1) in `assets/fonts/` with `OFL.txt`,
  used for all text with slightly tightened letter spacing.
- Logo: `assets/logo.png`, the author's own work, included with permission and excluded from the
  MIT licence — see `assets/README.md`.

## Data and shells

Sessions are stored as append-only JSONL under the platform data directory
(`%APPDATA%\Apatracode` on Windows, `$XDG_DATA_HOME/apatracode` otherwise), overridable with
`APATRACODE_DATA_DIR`. Commands run with your own permissions — there is no OS sandbox; the
guardrails are approval presets, Spark mode and the per-session allowlist. Shell used by the agent:
`sh -c` on Linux and macOS, `powershell -NoProfile -Command` on Windows.

Windows: use Windows Terminal for the TUI. Truecolor terminals give the best result. The context
bar is an estimate (transcript characters / 4 tokens of the configured context window, default
128k).

## Status

Milestones M1–M5 are implemented (walking skeleton, working agent, terminal identity, desktop
client, and config/permissions/providers/MCP/compaction/i18n). M6 (packaging and publishing
unsigned release artifacts with a release workflow) is next.

## License

MIT, except `assets/logo.png` and the fonts (OFL, see `assets/fonts/OFL.txt`).
