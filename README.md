# Apatracode

A coding agent for the terminal, written in pure Rust. One engine, a single terminal UI binary:
run `apatra` and the TUI opens.

Status: **M3**. The agent reads, writes and edits files and runs shell commands; every write and
command asks for approval; plan mode explores without editing; sessions can be continued.
The TUI has a branded welcome screen (ASCII banner, tools column, session column), a statusline
with an estimate of the context fill, and animation throughout. Commands run with your own
permissions — there is no OS sandbox.

## Build from source

```sh
cargo build --release -p apatracode-cli
```

The binary is `target/release/apatra` (`.exe` on Windows).

## Run

```sh
export APATRACODE_MODEL=my-model                 # required
export APATRACODE_BASE_URL=https://api.openai.com/v1   # default; any OpenAI-compatible endpoint
export APATRACODE_API_KEY=...                    # optional for local servers
apatra                                           # opens the terminal UI
apatra ~/code/my-project                         # opens it in another directory
apatra --continue                                # continues the latest session in that directory
apatra --session <id>                            # continues a specific session
```

`apatra --version` prints the version.

Shell used by the agent: `sh -c` on Linux and macOS, `powershell -NoProfile -Command` on Windows.

## Keys

- Enter sends the prompt; Ctrl+Q quits.
- Esc cancels the running turn.
- Tab switches between build and plan mode (plan mode hides the file-writing tools; shell commands
  stay available and still ask for approval).
- On an approval prompt: `y` allows once, `a` allows that tool for the session, `n` denies.
- The approval box animates in (a coalesce and a blue flash) and the header flashes when the mode
  changes; both use `tachyonfx` effects over the ratatui buffer.
- More motion: the welcome banner's colour gradient shifts each tick, the welcome screen coalesces
  into the transcript, the main area flashes on submit and on each tool event, borders pulse while
  a turn runs, and the input cursor blinks.

Sessions are stored as append-only JSONL under the platform data directory
(`%APPDATA%\Apatracode` on Windows, `$XDG_DATA_HOME/apatracode` otherwise), overridable with
`APATRACODE_DATA_DIR`.

## Terminal notes

- **Windows:** use Windows Terminal. The legacy console does not render the interface properly.
- Truecolor terminals give the best result.
- The statusline context bar is an estimate: transcript characters / 4 tokens of a 128k window.

## License

MIT.
