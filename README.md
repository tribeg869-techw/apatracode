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
MCP servers (stdio and Streamable HTTP) register their tools as `mcp_<server>_<tool>`; read-only
annotated tools need no approval, others follow the preset.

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
tool groups and session info; the statusline shows the model, mode, an estimated context bar,
activity, session id and the permission preset (Blaze in a warning colour). Motion: banner gradient, welcome
coalesce, flashes on submit and tool events, pulsing borders, blinking cursor, spinner.

## Desktop app

```sh
apatra-desktop
```

Three columns, all animated:

- **Left sidebar** (edge handle in the middle of the left edge, `Ctrl+B`, resizable 200–420 px):
  logo, New task (`Ctrl+N`), search (`Ctrl+K`), session list from the engine. Clicking a session
  resumes it.
- **Centre**: welcome logo with a breathing glow, or the timeline (user bubbles right, assistant
  cards with step count/elapsed time and a `N changed files` link, tool cards, notices). Below it
  the composer: rounded card with placeholder `Ask for follow-up changes…`, paperclip attach
  (native file picker; files are sent as `<file>` context blocks), send `↑` / stop `■`, and a
  bottom toolbar with the model, an approval indicator, a Spark/Inferno button, a permission chip
  (click or Ctrl+P to cycle Guard/Forge/Blaze; Blaze shows a warning), a folder chip (click copies
  the cwd) and a git branch chip when inside a repo. Enter sends, Shift+Enter newlines,
  Esc stops.
- **Right side panel** (edge handle in the middle of the right edge, `Ctrl+Shift+B`, resizable
  280–560 px), five tabs: **Changes** (per-file diffs with `+a -r`), **Terminal** (run_command
  history and output), **Files** (`list_files`, click a file to read it), **Context** (session,
  cwd, model, mode, estimated context and a `Compact now` button), **Find** (`grep`, click a hit to read around it).
- Approval requests replace the composer with a pulsing diff card: `y`/`a`/`n` or the buttons.
- Settings (`Ctrl+,`): **Models** (default model, provider list, add provider, test), **MCP**
  (server status, reconnect, add server) and **General** (Guard/Forge/Blaze, English/Indonesian,
  palette swatches, Reduce motion, read-only Environment).
- UI text is English with a complete Indonesian translation via `apatracode-i18n`, selected by the
  `language` config value.
- Motion: panel slide open/close, card fade+slide, pulsing approval border and running dot,
  logo glow; Reduce motion turns them off.

## Assets and fonts

- Font: **Spline Sans Mono** (SIL Open Font License 1.1) in `assets/fonts/` with `OFL.txt`,
  used for all text with slightly tightened letter spacing.
- Logo: `assets/logo.png`, the author's own work, included with permission and excluded from the
  MIT licence — see `assets/README.md`.

## Data and shells

Sessions are stored as append-only JSONL under the platform data directory
(`%APPDATA%\Apatracode` on Windows, `$XDG_DATA_HOME/apatracode` otherwise), overridable with
`APATRACODE_DATA_DIR`. Commands run with your own permissions — there is no OS sandbox; the
guardrails are approval, plan mode and the per-session allowlist. Shell used by the agent:
`sh -c` on Linux and macOS, `powershell -NoProfile -Command` on Windows.

Windows: use Windows Terminal for the TUI. Truecolor terminals give the best result. The context
bar is an estimate (transcript characters / 4 tokens of a 128k window).

## License

MIT, except `assets/logo.png` and the fonts (OFL, see `assets/fonts/OFL.txt`).
