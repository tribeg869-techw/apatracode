use std::sync::Arc;
use std::time::Duration;

use apatracode_cli::app::{App, Block};
use apatracode_cli::client::{self, EngineClient};
use apatracode_core::{Engine, SessionStore, serve};
use apatracode_protocol::rpc;
use apatracode_protocol::{ApprovalRequest, TurnEvent};
use apatracode_providers::{OpenAiCompat, Provider};
use apatracode_tools::{EditFile, ReadFile, Registry, RunCommand, WriteFile};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::Color;
use ratatui::text::{Line, Text};
use ratatui::widgets::{Block as WidgetBlock, Paragraph, Wrap};
use serde_json::json;
use tachyonfx::{EffectManager, Interpolation, fx};

const USAGE: &str = "\
apatra — a coding agent for the terminal

USAGE:
    apatra                        Open the terminal UI in the current directory
    apatra <path>                 Open the terminal UI in <path>
    apatra --continue             Continue the latest session in this directory
    apatra --session <id>         Continue a specific session
    apatra --version              Print the version

KEYS:
    Enter send · Esc cancel · Tab plan/build · y/a/n answer an approval · Ctrl+Q quit

ENVIRONMENT:
    APATRACODE_MODEL        Model name (required)
    APATRACODE_BASE_URL     OpenAI-compatible base URL (default https://api.openai.com/v1)
    APATRACODE_API_KEY      API key for the provider
    APATRACODE_DATA_DIR     Where sessions are stored";

enum Resume {
    New,
    Latest,
    Session(String),
}

#[derive(Default)]
struct Animations {
    header: EffectManager<u8>,
    approval: EffectManager<u8>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut dir: Option<String> = None;
    let mut continue_flag = false;
    let mut session: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--version" => {
                println!("apatra {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return;
            }
            "--engine-stdio" => {
                if let Err(err) = run_engine() {
                    eprintln!("apatra: {err}");
                    std::process::exit(1);
                }
                return;
            }
            "--continue" | "-c" => continue_flag = true,
            "--session" => {
                index += 1;
                match args.get(index) {
                    Some(id) => session = Some(id.clone()),
                    None => {
                        eprintln!("apatra: --session needs a session id\n\n{USAGE}");
                        std::process::exit(2);
                    }
                }
            }
            arg if !arg.starts_with('-') && dir.is_none() => dir = Some(arg.to_string()),
            other => {
                eprintln!("apatra: unknown argument `{other}`\n\n{USAGE}");
                std::process::exit(2);
            }
        }
        index += 1;
    }
    if continue_flag && session.is_some() {
        eprintln!("apatra: use either --continue or --session, not both\n\n{USAGE}");
        std::process::exit(2);
    }
    let resume = match session {
        Some(id) => Resume::Session(id),
        None if continue_flag => Resume::Latest,
        None => Resume::New,
    };
    launch_tui(dir, resume);
}

fn launch_tui(dir: Option<String>, resume: Resume) {
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("apatra: {err}");
            std::process::exit(1);
        }
    };
    if let Err(err) = runtime.block_on(run_tui(dir, resume)) {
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
    registry.register(Arc::new(WriteFile));
    registry.register(Arc::new(EditFile));
    registry.register(Arc::new(RunCommand));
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

async fn run_tui(dir: Option<String>, resume: Resume) -> Result<(), Box<dyn std::error::Error>> {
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

    let mut app = App::new();
    let session_id = match resume {
        Resume::New => {
            let session = engine.request(rpc::SESSION_NEW, json!({"cwd": cwd})).await?;
            session["session_id"]
                .as_str()
                .ok_or("session/new returned no session_id")?
                .to_string()
        }
        Resume::Latest => {
            let latest = engine.request(rpc::SESSION_LATEST, json!({"cwd": cwd})).await?;
            if latest["session"].is_null() {
                let session = engine.request(rpc::SESSION_NEW, json!({"cwd": cwd})).await?;
                session["session_id"]
                    .as_str()
                    .ok_or("session/new returned no session_id")?
                    .to_string()
            } else {
                app.load_history(
                    latest["session"]["messages"]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                );
                latest["session"]["session_id"]
                    .as_str()
                    .ok_or("session/latest returned no session_id")?
                    .to_string()
            }
        }
        Resume::Session(id) => {
            let session = engine.request(rpc::SESSION_RESUME, json!({"session_id": id})).await?;
            app.load_history(
                session["messages"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
            );
            session["session_id"]
                .as_str()
                .ok_or("session/resume returned no session_id")?
                .to_string()
        }
    };

    let mut terminal = ratatui::init();
    let result = tui_loop(&mut terminal, &mut app, &mut engine, &session_id, &model).await;
    ratatui::restore();
    result
}

async fn tui_loop(
    terminal: &mut ratatui::DefaultTerminal,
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

    let mut tick = tokio::time::interval(Duration::from_millis(50));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut tick_count: u64 = 0;
    let mut last_frame = std::time::Instant::now();
    let mut anim = Animations::default();

    loop {
        let delta = last_frame.elapsed();
        last_frame = std::time::Instant::now();
        terminal.draw(|frame| draw(frame, app, model, tick_count, delta, &mut anim))?;
        tokio::select! {
            maybe_event = event_rx.recv() => {
                let Some(event) = maybe_event else { break; };
                let Event::Key(key) = event else { continue; };
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match key.code {
                    KeyCode::Char('q') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
                    _ if app.pending_approval.is_some() => {
                        let choice = match key.code {
                            KeyCode::Char('y') => Some('y'),
                            KeyCode::Char('a') => Some('a'),
                            KeyCode::Char('n') => Some('n'),
                            KeyCode::Esc => Some('n'),
                            _ => None,
                        };
                        if let Some(choice) = choice
                            && let Some((approval_id, decision)) = app.approval_key(choice)
                        {
                            let params = json!({"approval_id": approval_id, "decision": decision});
                            if let Err(err) = engine.request(rpc::APPROVAL_RESPOND, params).await {
                                app.transcript.push(Block::Notice(format!("error: {err}")));
                            }
                        }
                    }
                    KeyCode::Tab if !app.running => {
                        let next = if app.mode == "plan" { "build" } else { "plan" };
                        match engine
                            .request(
                                rpc::SESSION_SET_MODE,
                                json!({"session_id": session_id, "mode": next}),
                            )
                            .await
                        {
                            Ok(_) => {
                                app.mode = next.to_string();
                                app.transcript.push(Block::Notice(format!("mode: {next}")));
                                anim.header.add_effect(fx::fade_from_fg(
                                    Color::Rgb(255, 200, 0),
                                    (300, Interpolation::QuadOut),
                                ));
                            }
                            Err(err) => {
                                app.transcript.push(Block::Notice(format!("error: {err}")));
                            }
                        }
                    }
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
                    Some(note) if note.method == rpc::APPROVAL_REQUEST => {
                        if let Ok(request) = serde_json::from_value::<ApprovalRequest>(note.params) {
                            app.set_pending_approval(request);
                            anim.approval.add_effect(fx::coalesce((
                                320,
                                Interpolation::QuadOut,
                            )));
                            anim.approval.add_effect(fx::fade_from_fg(
                                Color::Rgb(0, 200, 255),
                                (260, Interpolation::QuadOut),
                            ));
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

fn draw(
    frame: &mut ratatui::Frame,
    app: &App,
    model: &str,
    tick: u64,
    delta: Duration,
    anim: &mut Animations,
) {
    let bottom_height = if app.pending_approval.is_some() { 14 } else { 3 };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(bottom_height),
        ])
        .split(frame.area());

    let header = Paragraph::new(Line::from(format!(
        "Apatracode {} · {} · {}",
        env!("CARGO_PKG_VERSION"),
        model,
        app.mode
    )));
    frame.render_widget(header, chunks[0]);
    anim.header.process_effects(delta.into(), frame.buffer_mut(), chunks[0]);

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

    if let Some(request) = &app.pending_approval {
        let mut approval_lines: Vec<Line> =
            vec![Line::from(format!("{} · {}", request.tool, request.summary))];
        let diff = request.diff.as_deref().unwrap_or("(no diff preview)");
        for line in diff.lines().take(10) {
            approval_lines.push(Line::from(line.to_string()));
        }
        approval_lines.push(Line::from("y allow once · a allow session · n deny"));
        let paragraph = Paragraph::new(Text::from(approval_lines))
            .block(WidgetBlock::bordered().title("approval needed"));
        frame.render_widget(paragraph, chunks[2]);
        anim.approval.process_effects(delta.into(), frame.buffer_mut(), chunks[2]);
    } else {
        let status = if app.running {
            format!("{} running", spinner(tick))
        } else {
            "idle".to_string()
        };
        let input = Paragraph::new(format!("{status}  |  {}", app.input))
            .block(WidgetBlock::bordered().title("input (Enter send · Tab mode · Ctrl+Q quit)"));
        frame.render_widget(input, chunks[2]);
    }
}

fn spinner(tick: u64) -> &'static str {
    const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    FRAMES[(tick as usize) % FRAMES.len()]
}
