# Apatracode

A coding agent for the terminal, written in pure Rust. One engine, a single terminal UI binary:
run `apatra` and the TUI opens.

Status: **M1 walking skeleton**. The engine streams a model reply, executes `read_file`, cancels
a running turn, and resumes a session. The terminal UI is deliberately minimal.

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
```

There are no subcommands: `apatra` opens the TUI, optionally in the directory you pass.
`apatra --version` prints the version.

Sessions are stored as append-only JSONL under the platform data directory
(`%APPDATA%\Apatracode` on Windows, `$XDG_DATA_HOME/apatracode` otherwise), overridable with
`APATRACODE_DATA_DIR`.

## Terminal notes

- **Windows:** use Windows Terminal. The legacy console does not render the interface properly.
- Keys: Enter sends, Esc cancels a running turn, Ctrl+Q quits.

## License

MIT.
