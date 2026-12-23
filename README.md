# Apatracode

A coding agent for the terminal and the desktop, written in pure Rust. One engine, one protocol,
two clients: the terminal UI (`apatra`) and the desktop app (`apatra-desktop`).

Status: **M1–M6 complete; post-M5 improvement Phases 1–8 complete; v0.2.0 released (desktop app; terminal UI built from source)**.
Reads, writes and edits files with history/restore, runs shell commands and background jobs with
approval, git and web tools, config.jsonc + credentials, permission presets, MCP, skills,
compaction, providers with fallback/usage/logs, a TUI and an egui desktop client.

## Releases and installation

Releases ship the desktop app (`apatra-desktop`) only. Prebuilt desktop artifacts are attached to
GitHub releases by `.github/workflows/release.yml` (pushed `v*` tags publish a release;
`workflow_dispatch` with `publish=false` is a build-only dry run). Current
release: [v0.2.0](https://github.com/tribeg869-techw/apatracode/releases/tag/v0.2.0).

The terminal UI (`apatra`) is built from source (see below); no prebuilt terminal release
artifacts are published.

Quick install the terminal UI from source (requires Rust/cargo; the helper scripts live in this
repository and are not attached to GitHub releases):

```sh
# Linux
curl -fsSL https://raw.githubusercontent.com/tribeg869-techw/apatracode/main/install.sh | sh
# pin a source tag:
curl -fsSL https://raw.githubusercontent.com/tribeg869-techw/apatracode/main/install.sh | sh -s -- v0.2.0
```

```powershell
# Windows (PowerShell)
irm https://raw.githubusercontent.com/tribeg869-techw/apatracode/main/install.ps1 | iex
# or pinned: powershell -ExecutionPolicy Bypass -File install.ps1 -Version v0.2.0
```

`install.sh` downloads the source archive, runs `cargo build --release --locked -p apatracode-cli`,
installs `apatra` to `~/.local/bin` (or `/usr/local/bin` as root) and runs `apatra --version`.
`install.ps1` does the same on Windows, installing to `%LOCALAPPDATA%\Programs\Apatracode` and
adding that folder to the user `PATH`.

Desktop app (`apatra-desktop`):

- **Windows x86_64**: `apatracode-desktop-<version>-windows-x86_64-setup.exe` (per-user NSIS
  installer: installs to `%LOCALAPPDATA%\Programs\Apatracode Desktop` with a Start Menu shortcut)
  or `apatracode-desktop-<version>-windows-x86_64.zip` (portable `apatra-desktop.exe` + README +
  LICENSE).
- **Linux x86_64**: `apatracode-desktop_<version>_amd64.deb`
  (`sudo apt install ./apatracode-desktop_<version>_amd64.deb`; installs `/usr/bin/apatra-desktop`,
  desktop entry and icon), `apatracode-desktop-<version>-x86_64.AppImage` (`chmod +x` then run), or
  `apatracode-desktop-<version>-linux-x86_64.tar.zst` (`tar --zstd -xf ...`).
- **Checksums**: every release includes `SHA256SUMS` (`sha256sum -c SHA256SUMS`).
- The desktop app is a GUI binary and needs a working X11/Wayland graphics stack on Linux; it
  shares `config.jsonc`, credentials and session data with the terminal UI. GUI visual verification
  on Linux/Windows is still deferred; packaging is build-verified only.

**Unsigned builds:** no artifact is code-signed yet. On Windows, SmartScreen may show
"Windows protected your PC" — choose **More info → Run anyway**. On Linux verify `SHA256SUMS`
before installing.

## Build from source

```sh
cargo build --release -p apatracode-cli      # binary: target/release/apatra (terminal UI)
cargo build --release -p apatra-desktop      # binary: target/release/apatra-desktop
```

Local packaging helpers: `packaging/linux/package-desktop.sh <version> <apatra-desktop> <out-dir>`
builds the Linux desktop artifacts and `packaging/windows/package-desktop.ps1 -Version <version>`
builds the Windows desktop zip and NSIS installer (needs `makensis`).

Agent/build notes and repo guardrails live in [AGENTS.md](AGENTS.md) (`scripts/guardrails.sh`,
optional `.githooks/pre-push`).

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
  "thinking": "medium",                // optional default: off | low | medium | high
  "fallback": [                       // optional, up to 4 targets
    { "provider": "openrouter", "model": "openai/gpt-4o-mini" }
  ],
  "retry": { "maxRetries": 2, "baseDelayMs": 500, "streamStallTimeoutMs": 60000 },
  "proxy": null,                      // optional global proxy URL, per-provider override below
  "requestLog": { "enabled": false, "includeBodies": false, "includeHeaders": false, "keepOnDevice": true, "paused": false, "maxEntries": 200 },
  "oauth": { "redirectPort": 1455 },  // optional fixed MCP OAuth callback port
  "plugins": { "paths": [], "hooksEnabled": false }, // plugin bundles; hooks require hooksEnabled
  "lsp": { "servers": [{ "name": "rust", "command": ["rust-analyzer"], "extensions": ["rs"] }] },
  "providers": {
    "openrouter": {
      "name": "OpenRouter",
      "service": "openrouter",          // anthropic | gemini | openrouter | openai-compatible
      "baseUrl": "https://openrouter.ai/api/v1",
      "headers": {},                  // optional custom headers
      "proxy": null,                  // optional per-provider proxy
      "models": [{
        "id": "openai/gpt-4o-mini",
        "contextWindow": 128000,
        "reasoning": false,
        "vision": false,
        "inputPrice": 0.15,
        "outputPrice": 0.6,
        "thinking": "medium"          // optional per-model override
      }]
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
Named key pools rotate on 401/403/429: `credentials.json` may also hold
`"pools": { "openai": [{ "name": "a", "key": "...", "enabled": true }] }`; `provider/test` accepts
`keyName` to test one key. Configured keys are redacted from provider errors and request logs.
`config/set` accepts `providers.<id>.apiKeys` as a named-key list.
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
Guard/Forge/Blaze · PageUp/PageDown scroll the transcript (new messages reset to the newest line)
· `/compact` compacts the context on demand · `y`/`a`/`n` answer an approval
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
  cards whose text renders Markdown headings, lists, code blocks, tables and links, plus Copy,
  Save answer, step count/elapsed time and a `N changed files` link; collapsible Thinking cards
  for provider reasoning (OpenAI-compatible `reasoning_content`/`reasoning`, Anthropic
  `thinking_delta`, Gemini thought parts), collapsible tool cards with duration that
  show Input/Output tabs when expanded, and notices). Below it
  the composer: rounded card with placeholder `Ask for follow-up changes…`, paperclip attach
  (native file picker; files are sent as `<file>` context blocks), send `↑` / stop `■`, and a
  bottom toolbar with the model, an approval indicator, a Spark/Inferno button, a permission chip
  (click or Ctrl+P to cycle Guard/Forge/Blaze; Blaze shows a warning), a folder chip (click copies
  the cwd) and a git branch chip when inside a repo. Enter sends, Shift+Enter newlines,
  Esc stops.
- **Right side panel** (edge handle in the middle of the right edge, `Ctrl+Shift+B`, resizable
  280–560 px), six tabs (also `Ctrl+1`…`Ctrl+6`): **Changes** (per-file diffs with `+a -r`, an Inline/Side-by-side toggle and **Rewind** to restore the version before the last recorded change), **Terminal** (run_command
  history, exit code or timeout status, output), **Files** (`list_files` as a collapsible folder
  tree; click a file to read it and **Edit** to open it in the **Editor** tab: code editor with a
  dirty marker, **Save** through `file/write` with SHA-256 stale-save refusal, **Revert**; a save
  response only cleans the snapshot that was written, so edits typed while it was in flight stay
  dirty, and responses for another path are ignored; dirty drafts persist in
  `<data_dir>/editor-draft.json` (written through a temp file + rename) across restarts),
  **Context** (session, cwd, model, mode, estimated context and a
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

## Subagents, automations and goals

`subagents` config: `enabled` (master switch; hides `task` tool), `allowActionTools` (default
true = read-only subagents; opt in to action tools), `model` (`provider:model` default override)
and `maxSteps` (1–30). The `task` tool runs 1–8 subagents in parallel with args `prompt` or
`tasks[{prompt, model?}]`; results merge as `Task 1: ...`. Subagents run with the workspace
system prompt, filtered tools (read-only by default), optional per-task model override, and
cancel with the parent turn; action subagents are refused in Spark mode. The engine emits
`Subagent` turn events (running / done / cancelled / error / max-steps with model and detail)
and `subagent/cancel` cancels one task by `call_id` and `index` while the turn keeps running.
The desktop shows a Subagents strip above the composer with status, result preview, Cancel and
dismiss/Clear finished controls; Settings → General has the Allow subagents master switch.

Automations (`automation/list|add|remove|set_enabled|run_due`) store prompt, schedule
(`once` atMinute, `hourly` minute, `daily` hour+minute), optional workspace/model, enabled flag
and `lastRunMinute` in `<data_dir>/automations.json`. Due selection is occurrence-safe (same
minute never runs twice, restart does not duplicate; paused items never run). The server ticks
every 30 seconds and runs due automations in the workspace session (creating/reusing the latest
session; model override temporarily swaps provider/model). `automation/run_due` accepts
`now_minute` for tests/fake clocks. Desktop Settings → **Automations** lists schedules with
Pause/Resume and Remove buttons plus an add form (once/hourly/daily, optional workspace/model).
Automations may set `unmeteredOnly` to skip while the network is metered; metered state comes from
`APATRACODE_METERED` (`1`/`true`/`yes`/`on`) or the `metered` parameter of `automation/run_due`.

Goals (`session/set_goal`, `session/goal`; TUI `/goal <goal> | <check command> [| max=N]`,
`/goal status`, `/goal clear`): after each final answer the engine runs the check command; a
passing check ends the goal, a failing check injects a "continue improving" prompt until
`max_turns` (1–50) or optional `max_budget_tokens` is reached. `GoalStatus` events show status
in TUI notices, the TUI statusline goal indicator and desktop timeline cards; the desktop also
supports `/goal` and shows an active goal banner above the composer.

Auto-continue (`autoContinue {enabled, maxRetries}`) retries a failed provider step (without
partial output) by injecting a continue message, up to `maxRetries` (0–5).

## Config layers, instructions, agents and memory

Configuration layers, lowest to highest priority: global `<data_dir>/config.jsonc` → workspace
`.apatracode/config.jsonc` → `APATRACODE_CONFIG` (workspace-relative file) →
`APATRACODE_CONFIG_CONTENT` (inline JSONC). Objects merge recursively, arrays concatenate,
scalars replace and `null` clears an inherited value; unknown fields are errors and files are
limited to 1 MB. Path fields (`skills.paths`, `instructions`, `references`) resolve relative to
the declaring document: workspace config paths are workspace-relative, global config paths are
relative to the data directory, `APATRACODE_CONFIG` paths are relative to that file's folder and
inline env paths are workspace-relative; `..` is rejected. Absolute normalized paths from global
or env layers are supported for skills, instructions and reference files. Workspace configs
reload at the start of each run and change the engine config/credentials for that run, except
security-sensitive keys: the workspace layer ignores `permission`, `permissionRules`,
`permissions`, `providers`, `proxy`, `webSearch`, `plugins.hooksEnabled` and
`subagents.allowActionTools` so a repository cannot raise its own permissions or redirect
provider credentials.

`instructions` lists workspace-relative files/globs; `AGENTS.md` is always included unless a
`!pattern` excludes it (`!` entries remove matches). Instruction contents are injected into the
provider system prompt (OpenAI system message, Anthropic `system`, Gemini `systemInstruction`)
within 20 files / 40k chars. `references` entries (`{path, description}`; exact file, directory or
glob) form a numbered catalog shown in the prompt and read through the read-only `reference_read`
tool (`index` or `path`, with `offset`/`limit`); reference contents are not injected.

`defaultAgent` selects an entry from `agents.<name>`: `description`, `instructions` (appended to
the system prompt), `readOnly` (hides non-read tools), `model` (`provider:model`, overrides the
primary model target), and `tools.allow` / `tools.deny` patterns (`read`, `write`, `delete`,
`shell`, `network`, exact ids or globs; deny wins). `permissions` categories
(`read`/`edit`/`delete`/`shell`/`network`) refine presets when no `permissionRules` entry matches:
`deny` blocks, `ask` always asks, `allow` preserves the preset's normal checks. A session can
pick its own agent with `session/set_agent` (`agent` name or `null` returns to `defaultAgent`);
the choice persists in the session JSONL, shapes the next run's prompt, model target and tool
filter, and appears in `session/resume`, `session/latest` and `session/list`. TUI
`/agent <name>` / `/agent default` sets it; the desktop composer has an agent picker.

Workspace memory lives in `.apatracode/memory.md` (core, injected into the system prompt when
`memory.enabled` is true, limited by `maxCoreLines`/`maxCoreChars`) and
`.apatracode/memory/<folder>.md` (topic files). Tools: `remember` (content, optional folder,
keywords, `trigger_only`; per-entry 2000 chars, folder/entry limits), `recall` (query/folder,
keyword ranking, trigger-only entries require a keyword match) and `forget` (delete matching
entries). Disabling memory excludes it from prompts and makes the tools unavailable/error.
RPCs `memory/list`, `memory/save` (optional `replace` with the old `folder` and `content` to
edit an entry in place) and `memory/remove` expose the same workspace memory; desktop
Settings → **Memory** lists, filters, adds, edits and removes entries.

Sessions can be pinned (`session/pin`, `session/list` returns `pinned`), renamed
(`session/rename`, title persisted, max 120 chars, blank clears it), archived
(`session/archive`; archived sessions are hidden from `session/list`, `session/latest` and
`session/search` unless listed with `include_archived`), forked with cloned
messages up to a message count (`session/fork`, new session id), searched by title, preview or
message text (`session/search`), and queued while a turn runs
(`queue/add`, `queue/list`, `queue/remove`, `queue/update`, `queue/reorder`, `queue/send_now`).
Queue records persist in the session JSONL and are removed when dispatched. `steering: "steer"`
injects the next queued message after the current step's tools; `"after-task"` waits until the
final answer. TUI/desktop Enter while a turn runs queues the message; the desktop shows the
queue above the composer with edit, reorder, remove and Send now controls. The desktop sidebar
shows session titles with a per-session menu (Pin/Unpin, Rename, Archive/Restore), a
**Search contents** button over `session/search` and a Show archived toggle.

## Tools

`list_files`, `grep` and `codegraph` skip fixed ignored directories (`.git`, `target`,
`node_modules`, `.apatracode`, `.harness`) and honour patterns from the workspace root
`.gitignore` (`*.ext`, `dir/`, `path/glob`, `**` directory wildcards, `!keep` negations and
escaped `\!`/`\#`; `*` never crosses `/`; nested `.gitignore` files are not read). Read tools
never follow symlinks: directory symlinks are skipped, and `grep`, `codegraph` outline and `lsp`
paths must resolve inside the workspace.


Workspace file tools: `read_file`, `write_file` and `edit_file` write atomically (temp file +
rename, preserving permissions), refuse symlinks and non-UTF-8 files. `apply_patch` accepts
unified diffs, validates all hunks before writing and rolls back earlier files on failure;
every file it creates, changes or deletes is recorded in file history (created/deleted files
have one empty side).
`move_file` and `delete_file` protect the workspace root and require `overwrite=true` or
`recursive=true` when needed. `file_history` lists before/after copies recorded for writes under
`<data_dir>/file-history` (32 MB limit per file, gzip-compressed; legacy raw blobs still
restore) and `file_restore` restores `before`/`after` versions, requiring `expected_sha256`
(or `overwrite=true`) when replacing an existing file; its previews decompress recorded blobs.
Lists and grep accept `offset`/`limit` paging with `next_offset`; ignored directories include
`.git`, `target`, `node_modules`, `.apatracode` and `.harness`. Long tool outputs are saved under
`<data_dir>/tool-outputs/<call_id>.txt` and paged with `read_tool_output`.

Git tools (`Risk`: reads auto; mutations follow Execute/Write): `git_status`, `git_diff`,
`git_log`, `git_show`, `git_branch`, `git_commit` (optional `paths`, stages them first),
`git_checkout` (`create`), `git_push`, `git_pull`. Arguments are never passed through a shell;
refs starting with `-` or containing `..`/whitespace are rejected and Git runs with the workspace
as its working directory only. Git runs non-interactively (`GIT_TERMINAL_PROMPT=0`, stdin
closed, ssh `BatchMode=yes` when `GIT_SSH_COMMAND` is unset) so credential prompts fail instead
of hanging, and `git_push`/`git_pull` time out after 120s, killing the process tree.

Web tools require approval under Guard/Forge (Execute): `web_fetch` (public URLs only — loopback,
private, link-local, CGNAT, documentation, `0.0.0.0/8` and IPv4-mapped/compatible, NAT64, 6to4,
Teredo and deprecated site-local IPv6 destinations are refused, and the HTTP client is pinned to
the validated addresses so DNS cannot rebind; no automatic redirects; bodies capped at 20 MB;
readable HTML/plain/JSON text and PDF text extracted from uncompressed or FlateDecode streams
with stream, decoded-byte and token caps — scanned PDFs report a clear error; paging, `find`,
image URL list), `http_request` (GET/POST/PUT/PATCH/DELETE, the same SSRF guard and pinned
client, no redirects, restricted headers, 1 MB body cap, bounded output) and `web_search`
(provider chain from `webSearch.providers` in config, or `TAVILY_API_KEY` /
`BRAVE_SEARCH_API_KEY`; falls through on failures and reports the provider).

Shell: `run_command` output redacts configured API keys and caps captured stdout/stderr at 1 MB\nper stream (keeping the tail), so commands that flood output cannot exhaust memory. Background jobs via
`run_command_background`, `list_background` (status/exit code/log path under the temp dir) and
`kill_background`; job log files are created exclusively with owner-only permissions (`0600`).

Agent coordination: `ask_user` sends a question with 2–4 options and a recommended default.
The TUI shows a question box (`1`–`9` choose, `Enter` recommended, `Esc` skip) and the desktop
replaces the composer with a question card (option buttons, recommended marker, Skip). If no
answer arrives within `askUserTimeoutSecs` (default 300s) the engine continues with the
recommended option; clients only auto-continue when they cannot show the question.
`todo_write` stores a session-scoped todo list (pending / in_progress / completed) retrievable
with `session/todos`; after three tool rounds without an update the tool result includes a
reminder when the list is non-empty. The desktop shows todos in the Context panel and a
`☑ done/total` chip in the composer; the TUI shows `todo done/total` in the statusline.
Completed turns with verification commands (run after the last write) emit a `verification`
turn event showing passed/total; writes clear earlier checks. The desktop lists the latest
verification checks in the Context panel; the TUI prints a notice.

## Skills

Skills are Markdown instruction packs. Apatra ships six bundled skills
(`plan`, `review`, `test-driven-development`, `systematic-debugging`, `git`, `simplify-code`),
loads user skills from `<data_dir>/skills/<name>/SKILL.md`, optional extra directories from
`skills.paths` (relative to the workspace, later entries win) and workspace skills from
`.apatracode/skills/<name>/SKILL.md`. Precedence is bundled < user < extra paths < workspace.
Workspace skills win on name clashes.

`SKILL.md` takes optional frontmatter (`name`, `description`, `topic`); the rest is the skill
body. Supporting `references/`, `scripts/` and `templates/` files are listed with the skill and
can be read by the agent through `skill_read`. Skill bodies may use `$ARGUMENTS`, `{{args}}`,
`$1`–`$9` and validated `@path` markers relative to the workspace.

```jsonc
"skills": {
  "paths": ["shared/skills"],       // extra directories, later wins
  "enable": ["plan", "git"],        // optional allow patterns
  "disable": ["review-*"],          // wins over enable
  "autoLoad": ["plan"]              // must exist and be enabled
}
```

Agents get three read-only skill tools: `skills_list`, `skill_view` and `skill_read`; disabled
skills are hidden from them. In the TUI the welcome panel groups enabled skills by topic;
`/skill <name> [message]` inserts the expanded `<skill name="...">…</skill>` block into the
prompt input. `/skills` lists enabled skills, `/plan` switches to Spark and inserts the plan
skill, `/autocompact <tokens|default>` sets a per-chat compaction threshold, `/cost` shows
estimated context use, `/doctor` runs environment checks and `/init` asks for `/init yes`
before creating `AGENTS.md`.

`/doctor` (TUI, desktop `/doctor` and `doctor/run`) checks config presence, credentials
(including the 0600 file mode on unix), the default model, enabled providers and their endpoint
schemes, tools, MCP connection count, workspace/skills, data-directory writability and compactor
settings. The response carries the check rows plus a plain-text `report` with configured secrets
redacted; paths only appear when the caller passes `include_paths: true`. CLI `/doctor` prints
that report (`/doctor paths` includes paths); desktop `/doctor` shows the checks and copies the
report to the clipboard.

On the desktop, Settings → Skills supports search, enabled/source filters, enable/disable
toggles, multi-select batch enable/disable/delete, preview, raw Markdown editing (editing a
bundled or extra skill saves a copy in the user/workspace directory) and deletion of user or
workspace skills. `Use skill` inserts the expanded block into the composer. The composer also
accepts the slash commands above.

```markdown
---
name: demo
description: Short explanation
topic: Rust
---
Instructions inserted into the prompt. Arguments: $ARGUMENTS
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

## MCP v2

Remote servers support Streamable HTTP (default) and legacy HTTP+SSE (`"transport": "sse"`).
`mcp/import` accepts pasted Claude-style JSON (`mcpServers` or direct map) or CLI text
(`claude mcp add [-e K=V] [--transport sse|http] <name> <url|command...>` / `add-json`), adds the
servers as UI-owned and connects them. Reconnect retries up to 3 times with backoff; statuses
include `source` (`ui`/`config`/`workspace`), `trusted` and `requires_approval` and never panic
on failures.

Placeholders expand only in command args, environment values, URL and header values:
`{env:NAME}`, `{secret:NAME}` (credentials `keys`) and `{file:path}` (relative to workspace or
data dir, no `..`, 1 MB limit). Disabled servers skip expansion; missing placeholders fail only
the enabled server. Expanded values are redacted from errors, statuses and MCP tool results/output.

Config/workspace MCP servers sync at run start: global config entries are trusted `config`
servers, workspace `.apatracode/config.jsonc` entries are `workspace` servers that require
approval bound to workspace + definition hash (`mcp/approve`); changing command/args/env/headers
invalidates approval. UI-owned servers win on name conflicts and UI add/approve implies trust.
Desktop Settings → MCP shows the source and an Approve button for untrusted workspace servers.

OAuth for remote MCP: stored tokens (`credentials.json` `mcpTokens`, 0600) are sent as Bearer;
on 401 with a refresh token both Streamable HTTP and legacy SSE refresh once and save the new
token. `mcp/oauth_begin` discovers endpoints from `WWW-Authenticate` resource metadata / OAuth
server metadata, registers a client dynamically (or uses `oauth.clientId`), runs PKCE S256 on a
localhost callback, exchanges the code, stores the token and reconnects. Desktop Settings → MCP
has a **Sign in** button for remote servers; the browser opens to the authorization URL and the
callback page confirms success. Paste-import JSON/CLI is also available in Settings → MCP.
Set the top-level `oauth.redirectPort` config to bind the loopback callback to a fixed port when
a provider needs an exact redirect URI; otherwise a random port is chosen.

## Models, usage and logs

`provider/models` fetches the live catalog (OpenAI-compatible/OpenRouter `/models`,
Anthropic `/v1/models`, Gemini `/v1beta/models`), falls back to models.dev and caches per provider
under `<data_dir>/model-catalogs` for 24 hours; offline it uses cache or configured models.
Catalog details include context window, reasoning/vision capabilities and optional prices, shown
as tags in the desktop default-model picker after testing a provider.

Requests retry rate limits/temporary failures (`retry.maxRetries` 0–5, exponential backoff) and
switch to `fallback` targets on quota/auth/other failures; a stream with an emitted partial
response is never retried. Streams time out after `retry.streamStallTimeoutMs`.
Context-window rejections learn the provider's real limit (`learnedContextWindows` in config) and
retry compaction up to twice with a smaller keep budget. Thinking levels send `reasoning_effort`
(OpenAI-compatible), `reasoning.effort` (OpenRouter), `thinking.budget_tokens` (Anthropic) or
`generationConfig.thinkingConfig.thinkingBudget` (Gemini).

Usage tokens come from provider streams when reported, otherwise estimated (chars/4). `/cost`,
`session/cost` and the desktop Context panel show context tokens/window, input/output/cached
tokens, cost using configured model prices and a breakdown (messages, tools, summary, cache);
the composer shows a context progress bar. Compaction, fallback and cost events appear as notices.

The redacted provider request log is optional (`requestLog`): when enabled, entries record
session/turn, provider/model, action (`request`, `error`, `retry`, `fallback`), attempt, duration
and redacted error/body in `<data_dir>/provider-log.jsonl` (ring-limited to `maxEntries`).
Headers/secrets are masked and configured API keys redacted. With `includeHeaders`, each entry
also stores the outgoing request headers (configured headers plus the auth header name) with
sensitive header values and configured secrets masked as `***`. Desktop Settings → **Provider logs**
controls capture/include bodies/include headers/keep on device/pause/max entries, clears the log and copies its
export; RPCs `log/get`, `log/clear`, `log/export` expose the same data.

## Backup and restore

Chat backups (`backup/export`, `backup/preview`, `backup/restore`) bundle session JSONL files
and workspace memory files (`.apatracode/memory.md` and `memory/*.md`) as a JSON archive with no
API keys. Restore validates archive version and file names, and takes `mode`: `skip` keeps
existing files, `keep_both` writes new copies with a `-restored` suffix. Settings backups
(`backup/export_settings`, `backup/restore_settings`, `backup/preview_settings`) encrypt
`config.jsonc` (plus credentials and MCP trust when Include secrets is on) with AES-256-GCM
using a PBKDF2-SHA256 password key (minimum 6 characters); wrong passwords fail clearly,
restored credentials keep mode 0600 and the engine reloads config after a restore. Desktop
Settings → **Backup** has the export, preview (chat counts and settings file list), paste and
restore controls for both.

## Plugins

A plugin bundle is a directory with `plugin.json`: `name` (a-z, 0-9, `-`, `_`), optional
`version`, `description`, `enabled` (default true), optional `skills` directory, optional
`instructions` list of relative files and optional `mcp.servers` (same shape as the `mcp`
config block). Bundles are discovered under `<data_dir>/plugins/`, workspace
`.apatracode/plugins/` and `plugins.paths` config entries; workspace bundles override global
bundles with the same name, and plugin MCP servers never override servers already in config.
MCP servers declared by workspace plugins need the same workspace trust approval as servers in
`.apatracode/config.jsonc` before they start.
Enabled bundles contribute their skills directories, instruction files and MCP servers when
config loads; disabled bundles contribute nothing and path escapes/symlinks are rejected.
Manager RPCs `plugins/list`, `plugins/install`, `plugins/update`, `plugins/uninstall` and
`plugins/set_enabled` install from a local folder, a zip/tar/tar.gz archive (single top-level
folder or root `plugin.json`) or an http(s) archive URL into `<data_dir>/plugins/<name>`, keep a
source registry (`plugin-registry.json`) for folder/archive updates, refuse symlinks/path
escapes, cap archives at 20 MB (30 MB extracted), limit tar archives to 10,000 entries with a
30 MB per-entry cap (1 MB for metadata entries), and rewrite the manifest's `enabled` flag.
Desktop Settings → **Plugins** lists bundles with enable, Update, Uninstall and a source/URL
Install field. `plugins/npm_install` (and an `npm:` prefix in the Install field) installs an npm
package from a local package folder, `node_modules/<name>` or `npm pack` tarball, or fetches
`name[@version]` / `@scope/name[@version]` from an npm registry (default
`https://registry.npmjs.org`, override with the `registry` param or `APATRACODE_NPM_REGISTRY`).
Registry metadata selects `latest` or the requested version, downloads the tarball (20 MB limit)
and verifies its `sha512`/`sha256`/`sha1` integrity, falling back to legacy `shasum` when the
integrity string has no supported hash, refusing packages with no integrity hash.

Plugins may also contribute declarative extensions without any executable code: `agents` maps
named agent profiles (same shape as the `agents` config block, parsed and validated with user
config profiles taking precedence) and `commands` declares prompt templates
`{name, description, prompt}` where `$ARGUMENTS` is replaced by the text after the command.
`plugins/commands` lists enabled commands (workspace overrides global by name) and the desktop
composer expands `/name args` into the prompt. A command may instead declare `shell` (`!cmd`
shorthand): `$ARGUMENTS` is substituted into the shell line, it still requires
`plugins.hooksEnabled`, asks for approval (Blaze auto-runs), uses a 30s timeout with scrubbed
environment and output capped at 4000 chars via `plugins/run_command`.

Plugins may declare `hooks`: `[{event: "before_turn" | "after_turn", command, timeoutSeconds?}]`.
Hooks run only when top-level `plugins.hooksEnabled` is true. Without an OS sandbox, isolation is
policy-based: every hook asks for approval (Allow once / Allow session / Deny) unless the session
preset is Blaze, `timeoutSeconds` is 1–120 (default 15), hook output is capped at 4000 chars and
child environments drop variables whose names contain KEY, SECRET, TOKEN, PASS, AUTH, CREDENTIAL
or API plus `APATRACODE_*`. Results appear as `Hook` turn events/notices. Only enable hooks for
plugins you trust.

## LSP tool

Configure language servers under `lsp.servers` (`name`, `command` and `extensions`). When any
server is configured the `lsp` tool becomes available with actions `diagnostics`, `hover`,
`definition` and `references` for a workspace `path` and 1-based `line`/`column` (optional
`server` override). It speaks Content-Length framed JSON-RPC to the server over stdio, applies
the same scrubbed environment, uses 10s initialize/request timeouts and waits up to 2s for
diagnostics, and runs with execute risk so Guard/Forge ask before starting a server. Message
headers are capped (64 lines / 8 KB), server-initiated requests such as
`workspace/configuration` get a reply, JSON-RPC error responses are reported as errors, URIs are
percent-encoded, and an empty server command is refused. A CodeGraph-style symbol index is
available separately through the read-only `codegraph` tool
(`symbols` with optional query, `references` with word-boundary matching, `outline` for one file),
which scans up to 1000 workspace files (512 KB each, 20 MB total) and skips ignored directories.

## Status

Milestones M1–M5 are implemented. Post-M5 improvement phases: Phase 1 (Skills v2), Phase 2
(provider robustness), and Phase 3 (core tools/shell safety incl. 3b) are complete; Phases 4
(layered config, instructions, agent profiles, memory, session pin/fork/queue) and 5
(MCP v2 transports/import/secrets/trust/OAuth incl. interactive sign-in) and Phase 6
(subagents, automations, goals, auto-continue) are complete. Phase 7 (UI polish) is complete:
provider settings forms (fallback chain, thinking levels, named key pools, proxy fields and
redacted request header capture), memory panel, queue edit/reorder/send now, per-session agent
picker, automations panel, goal status bar, `oauth.redirectPort`, session
rename/pin/archive/content search and Markdown rendering with collapsible tool cards (TUI uses
the shared Markdown fallback rendering) and searchable Settings (keyword match over tabs) the file editor (SHA-256 stale-safe save), encrypted backup/restore, roll-up grouping of consecutive tool calls (desktop), side-by-side diff toggle, attachment chips with size/dedupe a localized CLI help text, plugin bundles (skills/instructions/MCP), plugin manager (folder/archive/URL/npm package), policy-gated hooks and `!cmd` commands, the LSP tool and the `codegraph` symbol index, plus remote npm registry install with integrity
checks are in. Phase 7 follow-up gaps closed: Save answer, persisted editor drafts, Changes Rewind,
settings backup preview and /doctor report output. Optional follow-ups done: gzip-compressed
file history blobs (legacy raw still readable), PDF text extraction, automation unmeteredOnly,
and collapsible Thinking cards fed by provider reasoning streams (OpenAI-compatible reasoning
fields, Anthropic thinking_delta, Gemini thought parts); MCP reconnect already retries with
backoff. Provider/engine error prose stays English by request. Audit hardening (round 2): action subagents
follow permissionRules/approval and agent filters (read-only parents cannot request action
subagents); goal checks run through approval under Guard/Forge; permission shortcuts cycle
Guard/Forge per session only (Blaze is an explicit Settings choice that persists); desktop ignores
global shortcuts while a text field has focus and Enter sends only from the composer; events and
approval/question requests are filtered to the active session; archived sessions reload with
`include_archived`; MCP server edits keep `oauth`/`transport`; session JSONL repairs a missing
trailing newline; permission rule prefixes match on path/space boundaries; automation saves are
atomic; goal/autocompact integers reject u32 overflow; compaction never splits tool calls from
their results; OAuth metadata/endpoints are validated against private/loopback targets (loopback
only when the MCP resource itself is loopback). Audit hardening (round 3, Medium): read tools skip
directory symlinks and reject escaping paths; SSRF refuses `0.0.0.0/8` and IPv6 mapped/compatible,
NAT64, 6to4, Teredo and site-local forms and pins validated addresses against DNS rebinding;
web bodies are capped (20 MB fetch, 1 MB http_request) and PDF streams are bounded; git push/pull
time out and never prompt for credentials; background logs are `0600`; file history previews
decompress gzip blobs; relative reference directories keep one prefix; the client tolerates
poisoned locks and times out requests after 120s; LSP headers and server requests are handled;
`file/write` responses only clean the saved snapshot and ignore other paths; TUI transcript
scrolls with PageUp/PageDown; `.gitignore` supports `**`, path-scoped `*` and escaped `\!`/`\#`;
tar archives cap entries and per-entry size; npm integrity accepts `sha1` and falls back to
`shasum`. Audit hardening: workspace plugin MCP
servers need trust approval; workspace config cannot change permission/providers/proxy/webSearch/
hooksEnabled/allowActionTools; mutating tools refuse symlinked parents; workspace root variants
are rejected; plugin names are validated; skill supporting files and MCP `{file:}` stay inside
their root; MCP tools are always execute-risk (server annotations are hints only); MCP child
environments inherit only non-sensitive variables plus explicit env; OAuth uses OS randomness;
proxy URLs are validated at config load. M6 packaging/publishing is complete: release v0.2.0
(https://github.com/tribeg869-techw/apatracode/releases/tag/v0.2.0) ships unsigned artifacts for
the desktop app `apatra-desktop`: Windows NSIS installer + portable zip, Linux
`.deb`/`.AppImage`/`.tar.zst`, and `SHA256SUMS`. Releases are desktop-only; the terminal UI
`apatra` is built from source. Phase 8 (plugins/LSP) is also complete.

Post-M6 OpenCode-inspired work (local plan in `docs/superpowers/plans/2026-12-22-opencode-steal-list.md`):
**Wave 1 complete except E1** (desktop headless snap/tree/script harness, deferred to Wave 2).
**Wave 2 partially complete:** provider policy (`providerPolicy`), prompt-cache pricing, gateway
discovery tests, replay provider cassettes, MCP resources/prompts + server instructions in the
prompt, `apatra plugin check`, `before_tool`/`after_tool` hooks, protocol newtype IDs, TUI/desktop
parity test, guardrails (`scripts/guardrails.sh`, optional `.githooks/pre-push`) and `AGENTS.md`.
Remaining Wave 2 items are tracked in the plan status header.

## License

MIT, except `assets/logo.png` and the fonts (OFL, see `assets/fonts/OFL.txt`).
