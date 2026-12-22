use std::path::Path;
use std::time::{Duration, Instant};

use apatracode_cli::app::{App, Block, CliCommand};
use apatracode_client::{EngineClient, engine_from_config};
use apatracode_core::serve;
use apatracode_i18n::{Language as UiLanguage, from_config_language, set_language, t};
use apatracode_protocol::rpc;
use apatracode_protocol::{ApprovalRequest, QuestionRequest, TurnEvent};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block as WidgetBlock, Paragraph, Wrap};
use serde_json::{Value, json};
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
    Enter send · Esc cancel · Tab mode · Ctrl+P permission · /compact · y/a/n answer an approval · Ctrl+Q quit

ENVIRONMENT:
    APATRACODE_MODEL        Model name (required)
    APATRACODE_BASE_URL     OpenAI-compatible base URL (default https://api.openai.com/v1)
    APATRACODE_API_KEY      API key for the provider
    APATRACODE_DATA_DIR     Where sessions are stored";

const USAGE_ID: &str = "\
apatra — agen coding untuk terminal

PENGGUNAAN:
    apatra                        Buka UI terminal di direktori saat ini
    apatra <path>                 Buka UI terminal di <path>
    apatra --continue             Lanjutkan sesi terbaru di direktori ini
    apatra --session <id>         Lanjutkan sesi tertentu
    apatra --version              Cetak versi

TOMBOL:
    Enter kirim · Esc batal · Tab mode · Ctrl+P izin · /compact · y/a/n jawab persetujuan · Ctrl+Q keluar

LINGKUNGAN:
    APATRACODE_MODEL        Nama model (wajib)
    APATRACODE_BASE_URL     Base URL kompatibel OpenAI (bawaan https://api.openai.com/v1)
    APATRACODE_API_KEY      API key penyedia
    APATRACODE_DATA_DIR     Lokasi penyimpanan sesi";

fn help_language() -> UiLanguage {
    apatracode_config::load(&apatracode_client::data_dir())
        .map(|loaded| from_config_language(loaded.config.language))
        .unwrap_or(UiLanguage::En)
}

fn usage_text(language: UiLanguage) -> &'static str {
    match language {
        UiLanguage::Id => USAGE_ID,
        UiLanguage::En => USAGE,
    }
}

const GLYPH_A: [&str; 5] = [" ████ ", "██  ██", "██████", "██  ██", "██  ██"];
const GLYPH_P: [&str; 5] = ["██████", "██  ██", "██████", "██    ", "██    "];
const GLYPH_T: [&str; 5] = ["██████", "  ██  ", "  ██  ", "  ██  ", "  ██  "];
const GLYPH_R: [&str; 5] = ["██████", "██  ██", "██████", "██ ██ ", "██  ██"];

fn banner_rows() -> Vec<String> {
    let glyphs = [GLYPH_A, GLYPH_P, GLYPH_A, GLYPH_T, GLYPH_R, GLYPH_A];
    (0..5)
        .map(|row| {
            glyphs
                .iter()
                .map(|glyph| glyph[row])
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn lerp_color(from: (u8, u8, u8), to: (u8, u8, u8), t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
    Color::Rgb(mix(from.0, to.0), mix(from.1, to.1), mix(from.2, to.2))
}

/// Smooth triangle wave in 0..=1 for a pulsing colour.
fn pulse(tick: u64, period: u64) -> f32 {
    let phase = (tick % period) as f32 / period as f32;
    if phase < 0.5 {
        phase * 2.0
    } else {
        (1.0 - phase) * 2.0
    }
}

fn banner_color(row: usize, tick: u64) -> Color {
    let phase = ((tick as usize + row * 3) % 24) as f32 / 24.0;
    let t = if phase < 0.5 {
        phase * 2.0
    } else {
        (1.0 - phase) * 2.0
    };
    lerp_color((255, 90, 0), (255, 230, 90), t)
}

fn pulse_color(tick: u64) -> Color {
    lerp_color((0, 140, 255), (0, 220, 200), pulse(tick, 20))
}

/// Rough context fill estimate: transcript characters / 4 tokens of a 128k window.
fn context_stats(app: &App) -> (String, u32) {
    let (tokens, window) = match (app.context_tokens, app.context_window) {
        (Some(tokens), Some(window)) if window > 0 => (tokens as usize, window as f32),
        _ => {
            let chars: usize = app
                .transcript
                .iter()
                .map(|block| match block {
                    Block::User(text)
                    | Block::Assistant(text)
                    | Block::Notice(text)
                    | Block::Thinking(text)
                    | Block::ToolResult { content: text, .. } => text.chars().count(),
                    Block::ToolCall { tool } => tool.chars().count(),
                    Block::Diff { diff: text, .. } => text.chars().count(),
                })
                .sum();
            (chars / 4, 128_000.0)
        }
    };
    let ratio = (tokens as f32 / window).clamp(0.0, 1.0);
    let filled = (ratio * 10.0).round() as usize;
    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(10 - filled));
    let pct = (ratio * 100.0).round() as u32;
    let pct = if tokens > 0 { pct.max(1) } else { pct };
    (bar, pct)
}

enum Resume {
    New,
    Latest,
    Session(String),
}

struct ToolsColumn {
    read: Vec<String>,
    write: Vec<String>,
    shell: Vec<String>,
    skills: Vec<(String, String)>,
}

struct ScreenCtx<'a> {
    model: &'a str,
    session_id: &'a str,
    cwd: &'a str,
    read_tools: &'a [String],
    write_tools: &'a [String],
    shell_tools: &'a [String],
    skills: &'a [(String, String)],
}

struct AnimState {
    header: EffectManager<u8>,
    main: EffectManager<u8>,
    approval: EffectManager<u8>,
    tick: u64,
    delta: Duration,
}

impl AnimState {
    fn new() -> Self {
        Self {
            header: EffectManager::default(),
            main: EffectManager::default(),
            approval: EffectManager::default(),
            tick: 0,
            delta: Duration::ZERO,
        }
    }
}

fn plugin_check_command(args: &[String]) -> Result<String, String> {
    if args.first().map(String::as_str) != Some("check") {
        return Err("usage: apatra plugin check <plugin-dir>".into());
    }
    let directory = args
        .get(1)
        .ok_or_else(|| "usage: apatra plugin check <plugin-dir>".to_string())?;
    let bundle = apatracode_config::plugins::check_plugin_dir(Path::new(directory))?;
    Ok(format!(
        "plugin `{}` ok (skills: {}, instructions: {}, commands: {}, hooks: {}, mcp servers: {})",
        bundle.name,
        usize::from(bundle.skills.is_some()),
        bundle.instructions.len(),
        bundle.commands.len(),
        bundle.hooks.len(),
        bundle.mcp.servers.len(),
    ))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let help_language = help_language();
    if args.first().map(String::as_str) == Some("plugin") {
        match plugin_check_command(&args[1..]) {
            Ok(message) => println!("{message}"),
            Err(message) => {
                eprintln!("{message}");
                std::process::exit(1);
            }
        }
        return;
    }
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
                println!("{}", usage_text(help_language));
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
                        let message = match help_language {
                            UiLanguage::Id => "apatra: --session butuh id sesi",
                            UiLanguage::En => "apatra: --session needs a session id",
                        };
                        eprintln!("{message}\n\n{}", usage_text(help_language));
                        std::process::exit(2);
                    }
                }
            }
            arg if !arg.starts_with('-') && dir.is_none() => dir = Some(arg.to_string()),
            other => {
                let message = match help_language {
                    UiLanguage::Id => format!("apatra: argumen tidak dikenal `{other}`"),
                    UiLanguage::En => format!("apatra: unknown argument `{other}`"),
                };
                eprintln!("{message}\n\n{}", usage_text(help_language));
                std::process::exit(2);
            }
        }
        index += 1;
    }
    if continue_flag && session.is_some() {
        let message = match help_language {
            UiLanguage::Id => "apatra: pakai --continue atau --session, bukan keduanya",
            UiLanguage::En => "apatra: use either --continue or --session, not both",
        };
        eprintln!("{message}\n\n{}", usage_text(help_language));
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
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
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
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let engine = engine_from_config().await?;
        let stdin = tokio::io::BufReader::new(tokio::io::stdin());
        let stdout = tokio::io::stdout();
        serve(engine, stdin, stdout).await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    })?;
    Ok(())
}

async fn run_tui(dir: Option<String>, resume: Resume) -> Result<(), Box<dyn std::error::Error>> {
    let mut config_notice: Option<String> = None;
    let (model, ui_language) = match apatracode_config::load(&apatracode_client::data_dir()) {
        Ok(loaded) => {
            let language = from_config_language(loaded.config.language);
            let model = apatracode_config::resolve_model(&loaded.config, &loaded.credentials)
                .map(|resolved| resolved.model)
                .unwrap_or_else(|| t("no model"));
            (model, language)
        }
        Err(error) => {
            config_notice = Some(format!("{}: {error}", t("config error")));
            let _ = UiLanguage::En;
            (
                std::env::var("APATRACODE_MODEL").unwrap_or_else(|_| "no model".to_string()),
                UiLanguage::En,
            )
        }
    };
    set_language(ui_language);
    let mut engine = EngineClient::spawn_engine()?;
    let cwd = match dir {
        Some(dir) => {
            let path = std::path::PathBuf::from(&dir);
            let path = path
                .canonicalize()
                .map_err(|err| format!("{} `{dir}`: {err}", t("cannot open")))?;
            if !path.is_dir() {
                return Err(format!("`{dir}` {}", t("is not a directory")).into());
            }
            path
        }
        None => std::env::current_dir()?,
    };
    let cwd_text = cwd.display().to_string();

    let mut app = App::new();
    if let Some(notice) = config_notice {
        app.transcript.push(Block::Notice(notice));
    }
    let session_result: Result<(String, Option<String>), String> = async {
        match resume {
            Resume::New => {
                let session = engine
                    .request(rpc::SESSION_NEW, json!({"cwd": cwd}))
                    .await
                    .map_err(|err| err.to_string())?;
                let id = session["session_id"]
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| t("session/new returned no session_id"))?;
                Ok((id, None))
            }
            Resume::Latest => {
                let latest = engine
                    .request(rpc::SESSION_LATEST, json!({"cwd": cwd}))
                    .await
                    .map_err(|err| err.to_string())?;
                if latest["session"].is_null() {
                    let session = engine
                        .request(rpc::SESSION_NEW, json!({"cwd": cwd}))
                        .await
                        .map_err(|err| err.to_string())?;
                    let id = session["session_id"]
                        .as_str()
                        .map(str::to_string)
                        .ok_or_else(|| t("session/new returned no session_id"))?;
                    Ok((id, None))
                } else {
                    app.load_history(
                        latest["session"]["messages"]
                            .as_array()
                            .map(Vec::as_slice)
                            .unwrap_or_default(),
                    );
                    let id = latest["session"]["session_id"]
                        .as_str()
                        .map(str::to_string)
                        .ok_or_else(|| t("session/latest returned no session_id"))?;
                    let agent = latest["session"]["agent"].as_str().map(str::to_string);
                    Ok((id, agent))
                }
            }
            Resume::Session(id) => {
                let session = engine
                    .request(rpc::SESSION_RESUME, json!({"session_id": id}))
                    .await
                    .map_err(|err| err.to_string())?;
                app.load_history(
                    session["messages"]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                );
                let id = session["session_id"]
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| t("session/resume returned no session_id"))?;
                let agent = session["agent"].as_str().map(str::to_string);
                Ok((id, agent))
            }
        }
    }
    .await;
    let session_id = match session_result {
        Ok((id, agent)) => {
            app.agent = agent;
            id
        }
        Err(err) => {
            app.transcript
                .push(Block::Notice(format!("{}: {err}", t("error"))));
            String::new()
        }
    };

    let mut read_tools = Vec::new();
    let mut write_tools = Vec::new();
    let mut shell_tools = Vec::new();
    if let Ok(value) = engine.request(rpc::TOOLS_LIST, json!({})).await
        && let Some(tools) = value["tools"].as_array()
    {
        for tool in tools {
            let Some(id) = tool["id"].as_str() else {
                continue;
            };
            match tool["risk"].as_str() {
                Some("read") => read_tools.push(id.to_string()),
                Some("write") => write_tools.push(id.to_string()),
                _ => shell_tools.push(id.to_string()),
            }
        }
    }
    if read_tools.is_empty() && write_tools.is_empty() && shell_tools.is_empty() {
        read_tools = vec!["read_file".into(), "list_files".into(), "grep".into()];
        write_tools = vec!["write_file".into(), "edit_file".into()];
        shell_tools = vec!["run_command".into()];
    }
    let mut skills = Vec::new();
    if let Ok(value) = engine.request(rpc::SKILLS_LIST, json!({"cwd": cwd})).await
        && let Some(items) = value["skills"].as_array()
    {
        for item in items {
            if item["enabled"].as_bool() == Some(false) {
                continue;
            }
            let Some(name) = item["name"].as_str() else {
                continue;
            };
            let topic = item["topic"].as_str().unwrap_or("General");
            skills.push((topic.to_string(), name.to_string()));
        }
    }

    let mut terminal = ratatui::init();
    let result = tui_loop(
        &mut terminal,
        &mut app,
        &mut engine,
        &session_id,
        &model,
        &cwd_text,
        &ToolsColumn {
            read: read_tools,
            write: write_tools,
            shell: shell_tools,
            skills,
        },
    )
    .await;
    ratatui::restore();
    result
}

async fn tui_loop(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    engine: &mut EngineClient,
    session_id: &str,
    model: &str,
    cwd: &str,
    tools: &ToolsColumn,
) -> Result<(), Box<dyn std::error::Error>> {
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
    std::thread::spawn(move || {
        while let Ok(event) = crossterm::event::read() {
            if event_tx.send(event).is_err() {
                break;
            }
        }
    });

    let screen = ScreenCtx {
        model,
        session_id,
        cwd,
        read_tools: &tools.read,
        write_tools: &tools.write,
        shell_tools: &tools.shell,
        skills: &tools.skills,
    };
    let mut state = AnimState::new();
    state
        .main
        .add_effect(fx::coalesce((450, Interpolation::QuadOut)));
    state.main.add_effect(fx::fade_from_fg(
        Color::Rgb(0, 200, 255),
        (450, Interpolation::QuadOut),
    ));

    let mut tick = tokio::time::interval(Duration::from_millis(50));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_frame = Instant::now();

    loop {
        state.delta = last_frame.elapsed();
        last_frame = Instant::now();
        terminal.draw(|frame| draw(frame, app, &screen, &mut state))?;
        tokio::select! {
            maybe_event = event_rx.recv() => {
                let Some(event) = maybe_event else { break; };
                let Event::Key(key) = event else { continue; };
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match key.code {
                    KeyCode::Char('q') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
                    KeyCode::PageUp => app.scroll_transcript_up(10),
                    KeyCode::PageDown => app.scroll_transcript_down(10),
                    _ if app.pending_question.is_some() => {
                        let answer = match key.code {
                            KeyCode::Char(ch) if ch.is_ascii_digit() => {
                                let index = ch.to_digit(10).unwrap_or(1) as usize;
                                app.answer_question(Some(index.saturating_sub(1)))
                            }
                            KeyCode::Enter => {
                                let index = app.recommended_question_index();
                                app.answer_question(index)
                            }
                            KeyCode::Esc => app.answer_question(None),
                            _ => None,
                        };
                        if let Some((question_id, answer)) = answer
                            && let Err(err) = engine
                                .request(
                                    rpc::QUESTION_RESPOND,
                                    json!({"question_id": question_id, "answer": answer}),
                                )
                                .await
                        {
                            app.transcript.push(Block::Notice(format!("{}: {err}", t("error"))));
                        }
                    }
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
                                app.transcript.push(Block::Notice(format!("{}: {err}", t("error"))));
                            }
                        }
                    }
                    KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) && !app.running => {
                        let next = app.cycle_permission();
                        match engine
                            .request(
                                rpc::SESSION_SET_PERMISSION,
                                json!({"session_id": session_id, "permission": next}),
                            )
                            .await
                        {
                            Ok(_) => app.set_permission(&next),
                            Err(err) => {
                                app.transcript.push(Block::Notice(format!("{}: {err}", t("error"))));
                            }
                        }
                    }
                    KeyCode::Tab if !app.running => {
                        let next = if app.mode == "spark" { "inferno" } else { "spark" };
                        match engine
                            .request(
                                rpc::SESSION_SET_MODE,
                                json!({"session_id": session_id, "mode": next}),
                            )
                            .await
                        {
                            Ok(_) => {
                                app.mode = next.to_string();
                                app.transcript.push(Block::Notice(format!("{}: {next}", t("mode"))));
                                state.header.add_effect(fx::fade_from_fg(
                                    Color::Rgb(255, 200, 0),
                                    (300, Interpolation::QuadOut),
                                ));
                            }
                            Err(err) => {
                                app.transcript.push(Block::Notice(format!("{}: {err}", t("error"))));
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
                            if let Some(prompt) = app.submit() {
                                if session_id.is_empty() {
                                    app.transcript
                                        .push(Block::Notice(t("Session is not ready")));
                                } else if let Err(err) = engine
                                    .request(
                                        rpc::QUEUE_ADD,
                                        json!({"session_id": session_id, "content": prompt}),
                                    )
                                    .await
                                {
                                    app.transcript.push(Block::Notice(format!(
                                        "{}: {err}",
                                        t("error")
                                    )));
                                } else {
                                    app.transcript.push(Block::Notice(t("Queued")));
                                }
                            }
                        } else {
                            match app.command() {
                                CliCommand::None => {}
                                CliCommand::Compact => {
                                    match engine
                                        .request(
                                            rpc::SESSION_COMPACT,
                                            json!({"session_id": session_id}),
                                        )
                                        .await
                                    {
                                        Ok(result) => {
                                            let before = result["tokens_before"].as_u64().unwrap_or(0);
                                            let after = result["tokens_after"].as_u64().unwrap_or(0);
                                            app.transcript.push(Block::Notice(format!(
                                                "{}: {before} → {after} tokens",
                                                t("Context compacted")
                                            )));
                                        }
                                        Err(err) => {
                                            app.transcript.push(Block::Notice(format!("{}: {err}", t("error"))));
                                        }
                                    }
                                }
                                CliCommand::Skills => {
                                    match engine
                                        .request(rpc::SKILLS_LIST, json!({"cwd": cwd}))
                                        .await
                                    {
                                        Ok(result) => {
                                            let mut groups: Vec<(String, Vec<String>)> = Vec::new();
                                            if let Some(items) = result["skills"].as_array() {
                                                for item in items {
                                                    if item["enabled"].as_bool() == Some(false) {
                                                        continue;
                                                    }
                                                    let Some(name) = item["name"].as_str() else {
                                                        continue;
                                                    };
                                                    let topic = item["topic"]
                                                        .as_str()
                                                        .unwrap_or("General")
                                                        .to_string();
                                                    match groups
                                                        .iter_mut()
                                                        .find(|(t, _)| *t == topic)
                                                    {
                                                        Some((_, names)) => {
                                                            names.push(name.to_string())
                                                        }
                                                        None => groups
                                                            .push((topic, vec![name.to_string()])),
                                                    }
                                                }
                                            }
                                            if groups.is_empty() {
                                                app.transcript.push(Block::Notice(t("No skills found")));
                                            } else {
                                                for (topic, names) in groups {
                                                    app.transcript.push(Block::Notice(format!(
                                                        "{topic}: {}",
                                                        names.join(", ")
                                                    )));
                                                }
                                            }
                                        }
                                        Err(err) => {
                                            app.transcript.push(Block::Notice(format!(
                                                "{}: {err}",
                                                t("error")
                                            )));
                                        }
                                    }
                                }
                                CliCommand::Skill { name, rest } => {
                                    if name.is_empty() {
                                        app.transcript.push(Block::Notice(t(
                                            "Use: /skill <name> [message]",
                                        )));
                                    } else {
                                        match engine
                                            .request(
                                                rpc::SKILLS_GET,
                                                json!({"cwd": cwd, "name": name}),
                                            )
                                            .await
                                        {
                                            Ok(result) => {
                                                if result["enabled"].as_bool() == Some(false) {
                                                    app.transcript
                                                        .push(Block::Notice(t("Skill is disabled")));
                                                } else {
                                                    let content = result["content"]
                                                        .as_str()
                                                        .unwrap_or_default();
                                                    match apatracode_core::skills::expand_skill_body(
                                                        content,
                                                        &rest,
                                                        Path::new(cwd),
                                                    ) {
                                                        Ok(expanded) => {
                                                            let block = format!(
                                                                "<skill name=\"{name}\">\n{expanded}\n</skill>"
                                                            );
                                                            let append_rest = !rest.is_empty()
                                                                && !apatracode_core::skills::has_arguments(content);
                                                            app.input = if append_rest {
                                                                format!("{block}\n\n{rest}")
                                                            } else {
                                                                format!("{block}\n\n")
                                                            };
                                                        }
                                                        Err(err) => {
                                                            app.transcript.push(Block::Notice(
                                                                format!("{}: {err}", t("error")),
                                                            ));
                                                        }
                                                    }
                                                }
                                            }
                                            Err(err) => {
                                                app.transcript.push(Block::Notice(format!(
                                                    "{}: {err}",
                                                    t("error")
                                                )));
                                            }
                                        }
                                    }
                                }
                                CliCommand::Plan { rest } => {
                                    if session_id.is_empty() {
                                        app.transcript
                                            .push(Block::Notice(t("Session is not ready")));
                                    } else {
                                        match engine
                                            .request(
                                                rpc::SESSION_SET_MODE,
                                                json!({"session_id": session_id, "mode": "spark"}),
                                            )
                                            .await
                                        {
                                            Ok(_) => {
                                                app.mode = "spark".to_string();
                                                match engine
                                                    .request(
                                                        rpc::SKILLS_GET,
                                                        json!({"cwd": cwd, "name": "plan"}),
                                                    )
                                                    .await
                                                {
                                                    Ok(result)
                                                        if result["enabled"].as_bool() != Some(false) =>
                                                    {
                                                        let content = result["content"]
                                                            .as_str()
                                                            .unwrap_or_default();
                                                        let expanded = apatracode_core::skills::expand_skill_body(
                                                            content,
                                                            &rest,
                                                            Path::new(cwd),
                                                        )
                                                        .unwrap_or_else(|_| content.to_string());
                                                        let block = format!(
                                                            "<skill name=\"plan\">\n{expanded}\n</skill>"
                                                        );
                                                        app.input = if rest.is_empty() {
                                                            format!("{block}\n\n")
                                                        } else {
                                                            format!("{block}\n\n{rest}")
                                                        };
                                                        app.transcript.push(Block::Notice(t(
                                                            "Plan mode enabled; plan skill inserted",
                                                        )));
                                                    }
                                                    _ => {
                                                        app.transcript.push(Block::Notice(t(
                                                            "Plan mode enabled; plan skill inserted",
                                                        )));
                                                    }
                                                }
                                            }
                                            Err(err) => {
                                                app.transcript.push(Block::Notice(format!(
                                                    "{}: {err}",
                                                    t("error")
                                                )));
                                            }
                                        }
                                    }
                                }
                                CliCommand::Init { yes } => {
                                    if !yes {
                                        app.transcript.push(Block::Notice(t(
                                            "Run /init yes to create AGENTS.md",
                                        )));
                                    } else {
                                        match engine
                                            .request(
                                                rpc::WORKSPACE_INIT_AGENTS,
                                                json!({"cwd": cwd}),
                                            )
                                            .await
                                        {
                                            Ok(result) => {
                                                let message = if result["created"].as_bool()
                                                    == Some(true)
                                                {
                                                    t("AGENTS.md created")
                                                } else {
                                                    t("AGENTS.md already exists")
                                                };
                                                app.transcript.push(Block::Notice(message));
                                            }
                                            Err(err) => {
                                                app.transcript.push(Block::Notice(format!(
                                                    "{}: {err}",
                                                    t("error")
                                                )));
                                            }
                                        }
                                    }
                                }
                                CliCommand::Autocompact(arg) => {
                                    if session_id.is_empty() {
                                        app.transcript
                                            .push(Block::Notice(t("Session is not ready")));
                                    } else {
                                        let tokens = match arg.as_deref() {
                                            None => {
                                                app.transcript.push(Block::Notice(t(
                                                    "Autocompact usage: /autocompact <tokens|default>",
                                                )));
                                                continue;
                                            }
                                            Some("default") => None,
                                            Some(value) => match parse_context_tokens(value) {
                                                Some(tokens) => Some(tokens),
                                                None => {
                                                    app.transcript.push(Block::Notice(t(
                                                        "Autocompact usage: /autocompact <tokens|default>",
                                                    )));
                                                    continue;
                                                }
                                            },
                                        };
                                        match engine
                                            .request(
                                                rpc::SESSION_SET_AUTOCOMPACT,
                                                json!({"session_id": session_id, "tokens": tokens}),
                                            )
                                            .await
                                        {
                                            Ok(_) => {
                                                let message = match tokens {
                                                    Some(value) => format!(
                                                        "{}: {value} {}",
                                                        t("Autocompact threshold set"),
                                                        t("Tokens")
                                                    ),
                                                    None => t("Autocompact default"),
                                                };
                                                app.transcript.push(Block::Notice(message));
                                            }
                                            Err(err) => {
                                                app.transcript.push(Block::Notice(format!(
                                                    "{}: {err}",
                                                    t("error")
                                                )));
                                            }
                                        }
                                    }
                                }
                                CliCommand::Cost => {
                                    if session_id.is_empty() {
                                        app.transcript
                                            .push(Block::Notice(t("Session is not ready")));
                                    } else {
                                        match engine
                                            .request(
                                                rpc::SESSION_COST,
                                                json!({"session_id": session_id}),
                                            )
                                            .await
                                        {
                                            Ok(result) => {
                                                let tokens =
                                                    result["tokens"].as_u64().unwrap_or(0);
                                                let window = result["context_window"]
                                                    .as_u64()
                                                    .unwrap_or(0);
                                                let messages =
                                                    result["messages"].as_u64().unwrap_or(0);
                                                let input =
                                                    result["input_tokens"].as_u64().unwrap_or(0);
                                                let output =
                                                    result["output_tokens"].as_u64().unwrap_or(0);
                                                let cost = result["cost"]
                                                    .as_f64()
                                                    .map(|value| format!("${value:.4}"))
                                                    .unwrap_or_else(|| "—".to_string());
                                                app.context_tokens = Some(tokens as u32);
                                                if window > 0 {
                                                    app.context_window = Some(window as u32);
                                                }
                                                app.transcript.push(Block::Notice(format!(
                                                    "{}: {tokens} / {window} {} · {input} {} / {output} {} · {} {cost} · {messages} {}",
                                                    t("Context"),
                                                    t("tokens"),
                                                    t("tokens"),
                                                    t("tokens"),
                                                    t("Cost"),
                                                    t("messages")
                                                )));
                                            }
                                            Err(err) => {
                                                app.transcript.push(Block::Notice(format!(
                                                    "{}: {err}",
                                                    t("error")
                                                )));
                                            }
                                        }
                                    }
                                }
                                CliCommand::Doctor { include_paths } => {
                                    match engine
                                        .request(
                                            rpc::DOCTOR_RUN,
                                            json!({"cwd": cwd, "include_paths": include_paths}),
                                        )
                                        .await
                                    {
                                        Ok(result) => {
                                            if let Some(report) = result["report"].as_str() {
                                                for line in report.lines() {
                                                    app.transcript
                                                        .push(Block::Notice(line.to_string()));
                                                }
                                            } else if let Some(checks) =
                                                result["checks"].as_array()
                                            {
                                                for check in checks {
                                                    let name =
                                                        check["name"].as_str().unwrap_or("");
                                                    let ok = check["ok"].as_bool().unwrap_or(false);
                                                    let detail =
                                                        check["detail"].as_str().unwrap_or("");
                                                    app.transcript.push(Block::Notice(format!(
                                                        "{name}: {} — {detail}",
                                                        if ok { t("ok") } else { t("error") }
                                                    )));
                                                }
                                            }
                                        }
                                        Err(err) => {
                                            app.transcript.push(Block::Notice(format!(
                                                "{}: {err}",
                                                t("error")
                                            )));
                                        }
                                    }
                                }
                                CliCommand::Goal { rest } => {
                                    if session_id.is_empty() {
                                        app.transcript
                                            .push(Block::Notice(t("Session is not ready")));
                                    } else if rest.is_empty() || rest == "status" {
                                        match engine
                                            .request(
                                                rpc::SESSION_GOAL,
                                                json!({"session_id": session_id}),
                                            )
                                            .await
                                        {
                                            Ok(result) => {
                                                let message = if result["goal"].is_null() {
                                                    "no active goal".to_string()
                                                } else {
                                                    format!(
                                                        "{} ({}/{})",
                                                        result["goal"]["goal"]
                                                            .as_str()
                                                            .unwrap_or(""),
                                                        result["goal"]["turns"].as_u64().unwrap_or(0),
                                                        result["goal"]["max_turns"]
                                                            .as_u64()
                                                            .unwrap_or(0)
                                                    )
                                                };
                                                app.transcript.push(Block::Notice(format!(
                                                    "{}: {message}",
                                                    t("Goal")
                                                )));
                                            }
                                            Err(err) => {
                                                app.transcript.push(Block::Notice(format!(
                                                    "{}: {err}",
                                                    t("error")
                                                )));
                                            }
                                        }
                                    } else if rest == "clear" || rest == "off" {
                                        match engine
                                            .request(
                                                rpc::SESSION_SET_GOAL,
                                                json!({"session_id": session_id, "goal": null}),
                                            )
                                            .await
                                        {
                                            Ok(_) => app.transcript.push(Block::Notice(t("Goal cleared"))),
                                            Err(err) => app.transcript.push(Block::Notice(format!(
                                                "{}: {err}",
                                                t("error")
                                            ))),
                                        }
                                    } else {
                                        let mut parts = rest.splitn(3, '|').map(str::trim);
                                        let goal = parts.next().unwrap_or("");
                                        let check = parts.next().unwrap_or("");
                                        let third = parts.next().unwrap_or("");
                                        let max_turns = third
                                            .strip_prefix("max=")
                                            .and_then(|value| value.parse::<u32>().ok())
                                            .unwrap_or(5);
                                        if goal.is_empty() || check.is_empty() {
                                            app.transcript.push(Block::Notice(t(
                                                "Use: /goal <goal> | <check command> [| max=N]",
                                            )));
                                        } else {
                                            match engine
                                                .request(
                                                    rpc::SESSION_SET_GOAL,
                                                    json!({
                                                        "session_id": session_id,
                                                        "goal": goal,
                                                        "check_command": check,
                                                        "max_turns": max_turns
                                                    }),
                                                )
                                                .await
                                            {
                                                Ok(_) => app
                                                    .transcript
                                                    .push(Block::Notice(t("Goal set"))),
                                                Err(err) => app.transcript.push(Block::Notice(
                                                    format!("{}: {err}", t("error")),
                                                )),
                                            }
                                        }
                                    }
                                }
                                CliCommand::Agent { rest } => {
                                    if session_id.is_empty() {
                                        app.transcript
                                            .push(Block::Notice(t("Session is not ready")));
                                    } else {
                                        let agent_value =
                                            if rest.is_empty()
                                                || rest == "default"
                                                || rest == "clear"
                                            {
                                                Value::Null
                                            } else {
                                                Value::String(rest.clone())
                                            };
                                        match engine
                                            .request(
                                                rpc::SESSION_SET_AGENT,
                                                json!({
                                                    "session_id": session_id,
                                                    "agent": agent_value
                                                }),
                                            )
                                            .await
                                        {
                                            Ok(result) => {
                                                app.agent = result["agent"]
                                                    .as_str()
                                                    .map(str::to_string);
                                                let label = app
                                                    .agent
                                                    .clone()
                                                    .unwrap_or_else(|| t("default"));
                                                app.transcript.push(Block::Notice(format!(
                                                    "{}: {label}",
                                                    t("Agent")
                                                )));
                                            }
                                            Err(err) => app.transcript.push(Block::Notice(
                                                format!("{}: {err}", t("error")),
                                            )),
                                        }
                                    }
                                }
                                CliCommand::Rename { title } => {
                                    if session_id.is_empty() {
                                        app.transcript
                                            .push(Block::Notice(t("Session is not ready")));
                                    } else {
                                        let title_value = if title.is_empty() {
                                            Value::Null
                                        } else {
                                            Value::String(title.clone())
                                        };
                                        match engine
                                            .request(
                                                rpc::SESSION_RENAME,
                                                json!({
                                                    "session_id": session_id,
                                                    "title": title_value
                                                }),
                                            )
                                            .await
                                        {
                                            Ok(result) => {
                                                let label = result["title"]
                                                    .as_str()
                                                    .unwrap_or_default()
                                                    .to_string();
                                                if label.is_empty() {
                                                    app.transcript.push(Block::Notice(t("Title cleared")));
                                                } else {
                                                    app.transcript.push(Block::Notice(format!(
                                                        "{}: {label}",
                                                        t("Renamed")
                                                    )));
                                                }
                                            }
                                            Err(err) => app.transcript.push(Block::Notice(
                                                format!("{}: {err}", t("error")),
                                            )),
                                        }
                                    }
                                }
                                CliCommand::Pin { pinned } => {
                                    if session_id.is_empty() {
                                        app.transcript
                                            .push(Block::Notice(t("Session is not ready")));
                                    } else {
                                        match engine
                                            .request(
                                                rpc::SESSION_PIN,
                                                json!({
                                                    "session_id": session_id,
                                                    "pinned": pinned
                                                }),
                                            )
                                            .await
                                        {
                                            Ok(_) => app.transcript.push(Block::Notice(
                                                if pinned { t("Pinned") } else { t("Unpinned") },
                                            )),
                                            Err(err) => app.transcript.push(Block::Notice(
                                                format!("{}: {err}", t("error")),
                                            )),
                                        }
                                    }
                                }
                                CliCommand::Archive { archived } => {
                                    if session_id.is_empty() {
                                        app.transcript
                                            .push(Block::Notice(t("Session is not ready")));
                                    } else {
                                        match engine
                                            .request(
                                                rpc::SESSION_ARCHIVE,
                                                json!({
                                                    "session_id": session_id,
                                                    "archived": archived
                                                }),
                                            )
                                            .await
                                        {
                                            Ok(_) => app.transcript.push(Block::Notice(
                                                if archived { t("Archived") } else { t("Restored") },
                                            )),
                                            Err(err) => app.transcript.push(Block::Notice(
                                                format!("{}: {err}", t("error")),
                                            )),
                                        }
                                    }
                                }
                                CliCommand::Usage(text) => {
                                    app.transcript.push(Block::Notice(t(&text)));
                                }
                                CliCommand::Turn(prompt) => {
                            match engine
                                .request(
                                    rpc::TURN_START,
                                    json!({"session_id": session_id, "prompt": prompt}),
                                )
                                .await
                            {
                                Ok(result) => {
                                    let was_empty = app.transcript.is_empty();
                                    app.running = true;
                                    app.turn_started = Some(Instant::now());
                                    app.turn_id = result["turn_id"].as_str().map(str::to_string);
                                    app.transcript_scroll = 0;
                                    app.transcript.push(Block::User(prompt));
                                    if was_empty {
                                        state.main.add_effect(fx::coalesce((
                                            320,
                                            Interpolation::QuadOut,
                                        )));
                                    }
                                    state.main.add_effect(fx::fade_from_fg(
                                        Color::Rgb(90, 140, 255),
                                        (220, Interpolation::QuadOut),
                                    ));
                                }
                                Err(err) => {
                                    app.transcript.push(Block::Notice(format!("{}: {err}", t("error"))));
                                }
                            }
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
                            let animate = !matches!(event, TurnEvent::TextDelta { .. });
                            let finished = matches!(event, TurnEvent::TurnFinished { .. });
                            app.apply(&event);
                            if finished
                                && !session_id.is_empty()
                                && let Ok(cost) = engine
                                    .request(rpc::SESSION_COST, json!({"session_id": session_id}))
                                    .await
                            {
                                if let Some(tokens) = cost["tokens"].as_u64() {
                                    app.context_tokens = Some(tokens as u32);
                                }
                                if let Some(window) = cost["context_window"].as_u64()
                                    && window > 0
                                {
                                    app.context_window = Some(window as u32);
                                }
                            }
                            if matches!(
                                event,
                                TurnEvent::TurnFinished { .. } | TurnEvent::ToolResult { .. }
                            ) && !session_id.is_empty()
                                && let Ok(todos) = engine
                                    .request(rpc::SESSION_TODOS, json!({"session_id": session_id}))
                                    .await
                            {
                                let items = todos["todos"].as_array().cloned().unwrap_or_default();
                                app.todo_total = items.len() as u32;
                                app.todo_done = items
                                    .iter()
                                    .filter(|item| item["status"].as_str() == Some("completed"))
                                    .count() as u32;
                            }
                            if animate {
                                state.main.add_effect(fx::fade_from_fg(
                                    Color::Rgb(140, 140, 200),
                                    (180, Interpolation::QuadOut),
                                ));
                            }
                        }
                    }
                    Some(note) if note.method == rpc::APPROVAL_REQUEST => {
                        if let Ok(request) = serde_json::from_value::<ApprovalRequest>(note.params) {
                            app.set_pending_approval(request);
                            state.approval.add_effect(fx::coalesce((
                                320,
                                Interpolation::QuadOut,
                            )));
                            state.approval.add_effect(fx::fade_from_fg(
                                Color::Rgb(0, 200, 255),
                                (260, Interpolation::QuadOut),
                            ));
                        }
                    }
                    Some(note) if note.method == rpc::QUESTION_REQUEST => {
                        if let Ok(request) =
                            serde_json::from_value::<QuestionRequest>(note.params)
                        {
                            app.set_pending_question(request);
                            state.approval.add_effect(fx::coalesce((
                                320,
                                Interpolation::QuadOut,
                            )));
                            state.approval.add_effect(fx::fade_from_fg(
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
                state.tick = state.tick.wrapping_add(1);
            }
        }
    }
    Ok(())
}

fn draw(frame: &mut ratatui::Frame, app: &App, screen: &ScreenCtx<'_>, state: &mut AnimState) {
    let bottom_height = if app.pending_approval.is_some() {
        14
    } else if app.pending_question.is_some() {
        10
    } else {
        3
    };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(bottom_height),
            Constraint::Length(1),
        ])
        .split(frame.area());

    let header_mode = t(if app.mode == "spark" {
        "Spark"
    } else {
        "Inferno"
    });
    let header = Paragraph::new(Line::from(vec![
        Span::styled(
            " Apatracode ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Rgb(255, 170, 0))
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            " {} · {} · {}",
            env!("CARGO_PKG_VERSION"),
            screen.model,
            header_mode
        )),
    ]));
    frame.render_widget(header, chunks[0]);
    let delta = state.delta;
    state
        .header
        .process_effects(delta.into(), frame.buffer_mut(), chunks[0]);

    if app.transcript.is_empty() {
        draw_welcome(frame, app, screen, state, chunks[1]);
    } else {
        draw_transcript(frame, app, chunks[1]);
    }
    state
        .main
        .process_effects(delta.into(), frame.buffer_mut(), chunks[1]);

    if let Some(request) = &app.pending_question {
        let mut lines: Vec<Line> = vec![Line::from(request.question.clone())];
        for (index, option) in request.options.iter().enumerate() {
            let marker = if request.recommended.as_deref() == Some(option.as_str()) {
                " (recommended)"
            } else {
                ""
            };
            lines.push(Line::from(format!(" {}. {option}{marker}", index + 1)));
        }
        lines.push(Line::from(t("1-9 choose · Enter recommended · Esc skip")));
        let paragraph = Paragraph::new(Text::from(lines)).block(
            WidgetBlock::bordered()
                .title(t("Question"))
                .border_style(Style::default().fg(pulse_color(state.tick))),
        );
        frame.render_widget(paragraph, chunks[2]);
        state
            .approval
            .process_effects(delta.into(), frame.buffer_mut(), chunks[2]);
    } else if let Some(request) = &app.pending_approval {
        let mut approval_lines: Vec<Line> = vec![Line::from(format!(
            "{} · {}",
            request.tool, request.summary
        ))];
        let no_preview = t("(no diff preview)");
        let diff = request.diff.as_deref().unwrap_or(no_preview.as_str());
        approval_lines.extend(styled_diff_lines(diff, 10));
        approval_lines.push(Line::from(t("y allow once · a allow session · n deny")));
        let paragraph = Paragraph::new(Text::from(approval_lines)).block(
            WidgetBlock::bordered()
                .title(t("approval needed"))
                .border_style(Style::default().fg(pulse_color(state.tick))),
        );
        frame.render_widget(paragraph, chunks[2]);
        state
            .approval
            .process_effects(delta.into(), frame.buffer_mut(), chunks[2]);
    } else {
        let cursor = if state.tick % 10 < 5 { "▌" } else { " " };
        let border = if app.running {
            Style::default().fg(pulse_color(state.tick))
        } else {
            Style::default()
        };
        let input = Paragraph::new(format!("{}{cursor}", app.input)).block(
            WidgetBlock::bordered()
                .title(t(
                    "input (Enter send · Tab mode · Esc cancel · Ctrl+Q quit)",
                ))
                .border_style(border),
        );
        frame.render_widget(input, chunks[2]);
    }

    draw_statusline(frame, app, screen, state, chunks[3]);
}

fn draw_welcome(
    frame: &mut ratatui::Frame,
    app: &App,
    screen: &ScreenCtx<'_>,
    state: &AnimState,
    area: Rect,
) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(6), Constraint::Min(1)])
        .split(area);

    let banner: Vec<Line> = banner_rows()
        .into_iter()
        .enumerate()
        .map(|(row, text)| {
            Line::from(Span::styled(
                text,
                Style::default()
                    .fg(banner_color(row, state.tick))
                    .add_modifier(Modifier::BOLD),
            ))
        })
        .collect();
    frame.render_widget(Paragraph::new(Text::from(banner)), rows[0]);

    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(33),
            Constraint::Percentage(34),
            Constraint::Percentage(33),
        ])
        .split(rows[1]);

    let join_tools = |tools: &[String]| {
        if tools.is_empty() {
            "—".to_string()
        } else {
            tools.join(", ")
        }
    };
    let tool_lines = vec![
        Line::from(vec![
            Span::styled(t("read  "), Style::default().fg(Color::Green)),
            Span::raw(join_tools(screen.read_tools)),
        ]),
        Line::from(vec![
            Span::styled(t("write "), Style::default().fg(Color::Yellow)),
            Span::raw(join_tools(screen.write_tools)),
        ]),
        Line::from(vec![
            Span::styled(t("shell "), Style::default().fg(Color::Red)),
            Span::raw(join_tools(screen.shell_tools)),
        ]),
        Line::from(""),
        Line::from(t("Tab switches plan/build; plan hides the write tools.")),
    ];
    frame.render_widget(
        Paragraph::new(Text::from(tool_lines))
            .wrap(Wrap { trim: false })
            .block(WidgetBlock::bordered().title(t("tools"))),
        columns[0],
    );

    let mut skill_lines: Vec<Line> = Vec::new();
    let mut current_topic = "";
    for (topic, name) in screen.skills {
        if topic != current_topic {
            current_topic = topic;
            skill_lines.push(Line::from(Span::styled(
                topic.clone(),
                Style::default().fg(Color::Cyan),
            )));
        }
        skill_lines.push(Line::from(format!("  {name}")));
    }
    if skill_lines.is_empty() {
        skill_lines.push(Line::from("—"));
    }
    skill_lines.push(Line::from(""));
    skill_lines.push(Line::from(t(
        "Skills from .apatracode/skills/<name>/SKILL.md; use /skill <name>.",
    )));
    frame.render_widget(
        Paragraph::new(Text::from(skill_lines))
            .wrap(Wrap { trim: false })
            .block(WidgetBlock::bordered().title(t("Skills"))),
        columns[1],
    );

    let short_session: String = screen.session_id.chars().take(8).collect();
    let info_lines = vec![
        Line::from(vec![
            Span::styled(t("model   "), Style::default().fg(Color::DarkGray)),
            Span::raw(screen.model.to_string()),
        ]),
        Line::from(vec![
            Span::styled(t("mode    "), Style::default().fg(Color::DarkGray)),
            Span::raw(t(if app.mode == "spark" {
                "Spark"
            } else {
                "Inferno"
            })),
        ]),
        Line::from(vec![
            Span::styled(t("session "), Style::default().fg(Color::DarkGray)),
            Span::raw(short_session),
        ]),
        Line::from(vec![
            Span::styled(t("cwd     "), Style::default().fg(Color::DarkGray)),
            Span::raw(screen.cwd.to_string()),
        ]),
        Line::from(""),
        Line::from(t("Type a prompt below and press Enter.")),
    ];
    frame.render_widget(
        Paragraph::new(Text::from(info_lines))
            .wrap(Wrap { trim: false })
            .block(WidgetBlock::bordered().title(t("session"))),
        columns[2],
    );
}

fn markdown_lines(text: &str) -> Vec<String> {
    use apatracode_protocol::markdown::{MdBlock, parse};
    let mut out = Vec::new();
    for block in parse(text) {
        match block {
            MdBlock::Heading { text, .. } => out.push(text),
            MdBlock::Paragraph(text) => out.push(text),
            MdBlock::Bullet(items) => {
                for item in items {
                    out.push(format!("• {item}"));
                }
            }
            MdBlock::Numbered(items) => {
                for (number, item) in items.into_iter().enumerate() {
                    out.push(format!("{}. {item}", number + 1));
                }
            }
            MdBlock::Code { code, .. } => {
                for line in code.lines() {
                    out.push(format!("│ {line}"));
                }
            }
            MdBlock::Table { headers, rows } => {
                out.push(headers.join(" | "));
                for row in rows {
                    out.push(row.join(" | "));
                }
            }
            MdBlock::Quote(text) => out.push(format!("▏ {text}")),
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffLineKind {
    Added,
    Removed,
    Hunk,
    FileHeader,
    Context,
}

fn classify_diff_line(line: &str) -> DiffLineKind {
    if line.starts_with("+++") || line.starts_with("---") {
        DiffLineKind::FileHeader
    } else if line.starts_with("@@") {
        DiffLineKind::Hunk
    } else if line.starts_with('+') {
        DiffLineKind::Added
    } else if line.starts_with('-') {
        DiffLineKind::Removed
    } else {
        DiffLineKind::Context
    }
}

fn diff_line_style(line: &str) -> Style {
    match classify_diff_line(line) {
        DiffLineKind::Added => Style::default().fg(Color::Green),
        DiffLineKind::Removed => Style::default().fg(Color::Red),
        DiffLineKind::Hunk => Style::default().fg(Color::Cyan),
        DiffLineKind::FileHeader => Style::default().fg(Color::DarkGray),
        DiffLineKind::Context => Style::default().fg(Color::Gray),
    }
}

fn styled_diff_lines(diff: &str, max_lines: usize) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = diff
        .lines()
        .take(max_lines)
        .map(|line| Line::from(Span::styled(line.to_string(), diff_line_style(line))))
        .collect();
    let total = diff.lines().count();
    if total > max_lines {
        lines.push(Line::from(Span::styled(
            format!("… {} more lines", total - max_lines),
            Style::default().fg(Color::DarkGray),
        )));
    }
    lines
}

fn draw_transcript(frame: &mut ratatui::Frame, app: &App, area: Rect) {
    let mut lines: Vec<Line> = Vec::new();
    for block in &app.transcript {
        match block {
            Block::User(text) => lines.push(Line::from(format!("{}> {text}", t("you")))),
            Block::Thinking(text) => {
                let preview: String = text
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(80)
                    .collect();
                lines.push(Line::from(format!("{}> {preview}", t("Thinking"))));
            }
            Block::Assistant(text) => {
                for (index, line) in markdown_lines(text).into_iter().enumerate() {
                    if index == 0 {
                        lines.push(Line::from(format!("{}> {line}", t("ai"))));
                    } else {
                        lines.push(Line::from(format!("  {line}")));
                    }
                }
            }
            Block::ToolCall { tool } => lines.push(Line::from(format!("{}> {tool}", t("tool")))),
            Block::ToolResult { ok, content } => {
                let first = content.lines().next().unwrap_or("");
                lines.push(Line::from(format!(
                    "{}> {}",
                    if *ok { t("ok") } else { t("err") },
                    first
                )));
            }
            Block::Diff {
                path,
                diff,
                added,
                removed,
            } => {
                lines.push(Line::from(Span::styled(
                    format!("{}> {path} +{added} -{removed}", t("diff")),
                    Style::default().fg(Color::Cyan),
                )));
                lines.extend(styled_diff_lines(diff, 40));
            }
            Block::Notice(text) => lines.push(Line::from(format!("· {text}"))),
        }
    }
    let transcript = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .block(WidgetBlock::bordered().title("transcript"));
    let inner_width = area.width.saturating_sub(2).max(1);
    let total_lines = transcript.line_count(inner_width);
    let max_scroll = total_lines.saturating_sub(area.height as usize) as u16;
    let offset = max_scroll.saturating_sub(app.transcript_scroll);
    frame.render_widget(transcript.scroll((offset, 0)), area);
}

fn draw_statusline(
    frame: &mut ratatui::Frame,
    app: &App,
    screen: &ScreenCtx<'_>,
    state: &AnimState,
    area: Rect,
) {
    let (bar, pct) = context_stats(app);
    let activity = if app.running {
        let elapsed = app
            .turn_started
            .map(|started| format!(" {:.0}s", started.elapsed().as_secs_f32()))
            .unwrap_or_default();
        format!("{} {}{elapsed}", spinner(state.tick), t("running"))
    } else {
        t("idle")
    };
    let short_session: String = screen.session_id.chars().take(8).collect();
    let mode_label = t(if app.mode == "spark" {
        "Spark"
    } else {
        "Inferno"
    });
    let permission_label = t(match app.permission.as_str() {
        "guard" => "Guard",
        "blaze" => "Blaze",
        _ => "Forge",
    });
    let permission_style = if app.permission == "blaze" {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Magenta)
    };
    let line = Line::from(vec![
        Span::styled("# ", Style::default().fg(Color::DarkGray)),
        Span::styled(screen.model.to_string(), Style::default().fg(Color::Cyan)),
        Span::raw(format!(
            " · {mode_label} · ctx [{bar}] {pct}% · {activity} · {short_session} · "
        )),
        Span::styled(permission_label, permission_style),
        Span::raw(if app.todo_total > 0 {
            format!(" · todo {}/{}", app.todo_done, app.todo_total)
        } else {
            String::new()
        }),
        Span::raw(match &app.agent {
            Some(agent) => format!(" · {} {agent}", t("Agent")),
            None => String::new(),
        }),
        Span::raw(if app.goal_active {
            format!(" · {} {}/{}", t("Goal"), app.goal_turns, app.goal_max_turns)
        } else {
            String::new()
        }),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn spinner(tick: u64) -> &'static str {
    const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    FRAMES[(tick as usize) % FRAMES.len()]
}

fn parse_context_tokens(input: &str) -> Option<u32> {
    let text = input.trim().to_ascii_uppercase();
    let (number, multiplier) = if let Some(number) = text.strip_suffix('K') {
        (number, 1_000u64)
    } else if let Some(number) = text.strip_suffix('M') {
        (number, 1_000_000u64)
    } else {
        (text.as_str(), 1u64)
    };
    let value: u64 = number.trim().parse().ok()?;
    let tokens = value.checked_mul(multiplier)?;
    if tokens == 0 || tokens > u32::MAX as u64 {
        None
    } else {
        Some(tokens as u32)
    }
}

#[cfg(test)]
mod token_tests {
    use super::parse_context_tokens;

    #[test]
    fn parses_token_limits() {
        assert_eq!(parse_context_tokens("350K"), Some(350_000));
        assert_eq!(parse_context_tokens("1m"), Some(1_000_000));
        assert_eq!(parse_context_tokens("4096"), Some(4096));
        assert_eq!(parse_context_tokens("0"), None);
        assert_eq!(parse_context_tokens("abc"), None);
        assert_eq!(parse_context_tokens(""), None);
    }
}

#[cfg(test)]
mod usage_tests {
    use super::{UiLanguage, usage_text};

    #[test]
    fn usage_text_follows_language() {
        assert!(usage_text(UiLanguage::En).contains("USAGE:"));
        assert!(usage_text(UiLanguage::Id).contains("PENGGUNAAN:"));
        assert_ne!(usage_text(UiLanguage::En), usage_text(UiLanguage::Id));
    }
}

#[cfg(test)]
mod diff_tests {
    use super::{DiffLineKind, classify_diff_line, styled_diff_lines};

    #[test]
    fn classifies_unified_diff_lines() {
        assert_eq!(
            classify_diff_line("+++ b/src/lib.rs"),
            DiffLineKind::FileHeader
        );
        assert_eq!(
            classify_diff_line("--- a/src/lib.rs"),
            DiffLineKind::FileHeader
        );
        assert_eq!(classify_diff_line("@@ -1,2 +1,2 @@"), DiffLineKind::Hunk);
        assert_eq!(classify_diff_line("+added"), DiffLineKind::Added);
        assert_eq!(classify_diff_line("-removed"), DiffLineKind::Removed);
        assert_eq!(classify_diff_line(" context"), DiffLineKind::Context);
    }

    #[test]
    fn styled_diff_lines_truncates_long_diffs() {
        let diff = "@@ -1 +1 @@\n-a\n+b\n+c\n+d";
        let lines = styled_diff_lines(diff, 2);
        assert_eq!(lines.len(), 3);
        assert!(lines[2].to_string().contains("3 more lines"));
    }
}

#[cfg(test)]
mod plugin_check_tests {
    use super::plugin_check_command;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn plugin_check_validates_manifest_and_reports_usage() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("apatra-plugin-check-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.json"),
            r#"{"name":"demo","version":"1.0","description":"demo"}"#,
        )
        .unwrap();
        let output =
            plugin_check_command(&[String::from("check"), dir.display().to_string()]).unwrap();
        assert!(output.contains("plugin `demo` ok"), "{output}");

        std::fs::write(dir.join("plugin.json"), "{}").unwrap();
        let error =
            plugin_check_command(&[String::from("check"), dir.display().to_string()]).unwrap_err();
        assert!(
            error.contains("name") || error.contains("manifest"),
            "{error}"
        );
        assert!(plugin_check_command(&[String::from("other")]).is_err());
    }
}
