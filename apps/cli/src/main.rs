use std::sync::Arc;
use std::time::Duration;

use apatracode_cli::app::{App, Block};
use apatracode_cli::client::{self, EngineClient};
use apatracode_core::{Engine, SessionStore, serve};
use apatracode_protocol::rpc;
use apatracode_protocol::TurnEvent;
use apatracode_providers::{OpenAiCompat, Provider};
use apatracode_tools::{ReadFile, Registry};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::text::{Line, Text};
use ratatui::widgets::{Block as WidgetBlock, Paragraph, Wrap};
use serde_json::json;

const USAGE: &str = "\
apatra — a coding agent for the terminal

USAGE:
    apatra              Open the terminal UI in the current directory
    apatra <path>       Open the terminal UI in <path>
    apatra --version    Print the version

ENVIRONMENT:
    APATRACODE_MODEL        Model name (required)
    APATRACODE_BASE_URL     OpenAI-compatible base URL (default https://api.openai.com/v1)
    APATRACODE_API_KEY      API key for the provider
    APATRACODE_DATA_DIR     Where sessions are stored";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("apatra {}", env!("CARGO_PKG_VERSION"));
        }
        Some("--help") | Some("-h") => {
            println!("{USAGE}");
        }
        Some("--engine-stdio") => {
            if let Err(err) = run_engine() {
                eprintln!("apatra: {err}");
                std::process::exit(1);
            }
        }
        None => launch_tui(None),
        Some(arg) if !arg.starts_with('-') && args.len() == 1 => launch_tui(Some(arg.to_string())),
        Some(other) => {
            eprintln!("apatra: unknown argument `{other}`\n\n{USAGE}");
            std::process::exit(2);
        }
    }
}

fn launch_tui(dir: Option<String>) {
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("apatra: {err}");
            std::process::exit(1);
        }
    };
    if let Err(err) = runtime.block_on(run_tui(dir)) {
        eprintln!("apatra: {err}");
        std::process::exit(1);
    }
}

fn run_engine() -> Result<(), Box<dyn std::error::Error>> {
    let base_url = std::env::var("APATRACODE_BASE_URL")
        .unwrap_or_else(|_| "https://api.openai.com/v1".to_string());
    let api_key = std::env::var("APATRACODE_API_KEY").ok().filter(|key| !key.is_empty());
    let model = std::env::var("APATRACODE_MODEL")
        .map_err(|_| "APATRACODE_MODEL is required to run the engine")?;
    let store = SessionStore::new(client::data_dir().join("sessions"));
    let provider: Arc<dyn Provider> = Arc::new(OpenAiCompat::new(base_url, api_key, model.clone()));
    let mut registry = Registry::new();
    registry.register(Arc::new(ReadFile));
    let engine = Engine::new(provider, Arc::new(registry), store, model);

    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async move {
        let stdin = tokio::io::BufReader::new(tokio::io::stdin());
        let stdout = tokio::io::stdout();
        serve(engine, stdin, stdout).await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    })?;
    Ok(())
}

async fn run_tui(dir: Option<String>) -> Result<(), Box<dyn std::error::Error>> {
    let model = std::env::var("APATRACODE_MODEL")
        .map_err(|_| "APATRACODE_MODEL is required (set it before running apatra)")?;
    let mut engine = client::spawn_engine()?;
    let cwd = match dir {
        Some(dir) => {
            let path = std::path::PathBuf::from(&dir);
            let path = path
                .canonicalize()
                .map_err(|err| format!("cannot open `{dir}`: {err}"))?;
            if !path.is_dir() {
                return Err(format!("`{dir}` is not a directory").into());
            }
            path
        }
        None => std::env::current_dir()?,
    };
    let session = engine.request(rpc::SESSION_NEW, json!({"cwd": cwd})).await?;
    let session_id = session["session_id"]
        .as_str()
        .ok_or("session/new returned no session_id")?
        .to_string();

    let mut app = App::new();
    let mut terminal = ratatui::init();
    let result = tui_loop(&mut terminal, &mut app, &mut engine, &session_id, &model).await;
    ratatui::restore();
    result
}

async fn tui_loop<B: ratatui::backend::Backend>(
    terminal: &mut ratatui::Terminal<B>,
    app: &mut App,
    engine: &mut EngineClient,
    session_id: &str,
    model: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
    std::thread::spawn(move || {
        while let Ok(event) = crossterm::event::read() {
            if event_tx.send(event).is_err() {
                break;
            }
        }
    });

    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut tick_count: u64 = 0;

    loop {
        terminal.draw(|frame| draw(frame, app, model, tick_count))?;
        tokio::select! {
            maybe_event = event_rx.recv() => {
                let Some(event) = maybe_event else { break; };
                let Event::Key(key) = event else { continue; };
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match key.code {
                    KeyCode::Char('q') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
                    KeyCode::Esc => {
                        if app.running
                            && let Some(turn_id) = app.turn_id.clone()
                        {
                            let _ = engine
                                .request(
                                    rpc::TURN_CANCEL,
                                    json!({"session_id": session_id, "turn_id": turn_id}),
                                )
                                .await;
                        }
                    }
                    KeyCode::Enter => {
                        if app.running {
                            app.transcript.push(Block::Notice("a turn is already running".to_string()));
                        } else if let Some(prompt) = app.submit() {
                            match engine
                                .request(
                                    rpc::TURN_START,
                                    json!({"session_id": session_id, "prompt": prompt}),
                                )
                                .await
                            {
                                Ok(result) => {
                                    app.running = true;
                                    app.turn_id = result["turn_id"].as_str().map(str::to_string);
                                    app.transcript.push(Block::User(prompt));
                                }
                                Err(err) => {
                                    app.transcript.push(Block::Notice(format!("error: {err}")));
                                }
                            }
                        }
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        app.input.push(c)
                    }
                    KeyCode::Backspace => {
                        app.input.pop();
                    }
                    _ => {}
                }
            }
            maybe_note = engine.next_notification() => {
                match maybe_note {
                    Some(note) if note.method == rpc::TURN_EVENT => {
                        if let Ok(event) = serde_json::from_value::<TurnEvent>(note.params["event"].clone()) {
                            app.apply(&event);
                        }
                    }
                    Some(_) => {}
                    None => break,
                }
            }
            _ = tick.tick() => {
                tick_count = tick_count.wrapping_add(1);
            }
        }
    }
    Ok(())
}

fn draw(frame: &mut ratatui::Frame, app: &App, model: &str, tick: u64) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(3),
        ])
        .split(frame.area());

    let header = Paragraph::new(Line::from(format!(
        "Apatracode {} · {}",
        env!("CARGO_PKG_VERSION"),
        model
    )));
    frame.render_widget(header, chunks[0]);

    let mut lines: Vec<Line> = Vec::new();
    for block in &app.transcript {
        match block {
            Block::User(text) => lines.push(Line::from(format!("you> {text}"))),
            Block::Assistant(text) => lines.push(Line::from(format!("ai> {text}"))),
            Block::ToolCall { tool } => lines.push(Line::from(format!("tool> {tool}"))),
            Block::ToolResult { ok, content } => {
                let first = content.lines().next().unwrap_or("");
                lines.push(Line::from(format!("{}> {}", if *ok { "ok" } else { "err" }, first)));
            }
            Block::Notice(text) => lines.push(Line::from(format!("· {text}"))),
        }
    }
    let transcript = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .block(WidgetBlock::bordered().title("transcript"));
    frame.render_widget(transcript, chunks[1]);

    let status = if app.running {
        format!("{} running", spinner(tick))
    } else {
        "idle".to_string()
    };
    let input = Paragraph::new(format!("{status}  |  {}", app.input))
        .block(WidgetBlock::bordered().title("input (Enter send · Esc cancel · Ctrl+Q quit)"));
    frame.render_widget(input, chunks[2]);
}

fn spinner(tick: u64) -> &'static str {
    const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    FRAMES[(tick as usize) % FRAMES.len()]
}
