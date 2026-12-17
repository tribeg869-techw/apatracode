# Apatracode

A coding agent for the terminal, written in pure Rust. One engine, thin frontends.

Status: **M1 walking skeleton**. The engine streams a model reply, executes `read_file`,
cancels a running turn, and resumes a session. The terminal client is deliberately minimal.

## Build from source

```sh
cargo build --release -p apatracode-cli
```

The binary is `target/release/apatracode` (`.exe` on Windows).

## Run

```sh
export APATRACODE_MODEL=my-model                 # required
export APATRACODE_BASE_URL=https://api.openai.com/v1   # default; any OpenAI-compatible endpoint
export APATRACODE_API_KEY=...                    # optional for local servers
apatracode                                       # terminal UI
```

- `apatracode engine --stdio` runs the JSON-RPC engine on stdio; the terminal UI spawns it for you.
- `apatracode --version`, `apatracode --help`.

Sessions are stored as append-only JSONL under the platform data directory
(`%APPDATA%\Apatracode` on Windows, `$XDG_DATA_HOME/apatracode` otherwise), overridable with
`APATRACODE_DATA_DIR`.

## Terminal notes

- **Windows:** use Windows Terminal. The legacy console does not render the interface properly.
- Keys: Enter sends, Esc cancels a running turn, Ctrl+Q quits.

## License

MIT.
