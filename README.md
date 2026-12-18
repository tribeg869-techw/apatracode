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

Both binaries need the same environment:

```sh
export APATRACODE_MODEL=my-model                 # required
export APATRACODE_BASE_URL=https://api.openai.com/v1   # default; any OpenAI-compatible endpoint
export APATRACODE_API_KEY=...                    # optional for local servers
```

## Terminal UI

```sh
apatra                                           # opens the TUI in the current directory
apatra ~/code/my-project                         # in another directory
apatra --continue                                # continues the latest session here
apatra --session <id>                            # continues a specific session
apatra --version
```

Keys: Enter sends · Esc cancels the running turn · Tab toggles plan/build (button also works in
the desktop) · `y`/`a`/`n` answer an approval (allow once / allow session / deny) · Ctrl+Q quits.
The welcome screen shows the ASCII banner, tool groups and session info; the statusline shows the
model, mode, an estimated context bar, activity and session id. Motion: banner gradient, welcome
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
  bottom toolbar with the model, an approval indicator, a Build/Plan button, a folder chip (click
  copies the cwd) and a git branch chip when inside a repo. Enter sends, Shift+Enter newlines,
  Esc stops.
- **Right side panel** (edge handle in the middle of the right edge, `Ctrl+Shift+B`, resizable
  280–560 px), five tabs: **Changes** (per-file diffs with `+a -r`), **Terminal** (run_command
  history and output), **Files** (`list_files`, click a file to read it), **Context** (session,
  cwd, model, mode, estimated context), **Find** (`grep`, click a hit to read around it).
- Approval requests replace the composer with a pulsing diff card: `y`/`a`/`n` or the buttons.
- Settings (`Ctrl+,`): palette swatches, Reduce motion switch, read-only Environment. Model and
  provider configuration arrives in M5 with the config file.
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
