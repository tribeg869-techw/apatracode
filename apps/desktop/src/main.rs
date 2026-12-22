#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod theme;

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use apatracode_client::{EngineClient, engine_from_config};
use apatracode_core::serve;
use apatracode_desktop_state::*;
use apatracode_i18n::{from_config_language, set_language, t as tr};
use apatracode_protocol::rpc;
use apatracode_protocol::{ApprovalRequest, QuestionRequest, TurnEvent};
use eframe::egui;
use egui::{Color32, CornerRadius, Frame, Layout, Margin, Stroke};
use serde_json::{Value, json};

use theme::{
    accent, accent2, bg_base, bg_raised, bg_surface, error, info, success, text_primary,
    text_secondary, thinking, warning,
};

const WINDOW_TOKENS: f32 = 128_000.0;

fn markdown_ui(ui: &mut egui::Ui, text: &str) {
    use apatracode_protocol::markdown::MdBlock;
    for (index, block) in apatracode_protocol::markdown::parse(text)
        .into_iter()
        .enumerate()
    {
        match block {
            MdBlock::Heading { level, text } => {
                let size = match level {
                    1 => 16.0,
                    2 => 14.5,
                    3 => 13.5,
                    _ => 12.5,
                };
                ui.label(theme::bold(text, size, text_primary()));
            }
            MdBlock::Paragraph(text) => {
                let mut job = theme::text(text, 13.0, text_primary());
                job.wrap.max_width = ui.available_width();
                ui.label(job);
            }
            MdBlock::Bullet(items) => {
                for item in items {
                    ui.horizontal(|ui| {
                        ui.label(theme::text("•", 13.0, text_secondary()));
                        let mut job = theme::text(item, 13.0, text_primary());
                        job.wrap.max_width = (ui.available_width() - 14.0).max(80.0);
                        ui.label(job);
                    });
                }
            }
            MdBlock::Numbered(items) => {
                for (number, item) in items.into_iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(theme::mono(
                            (number + 1).to_string(),
                            12.5,
                            text_secondary(),
                        ));
                        let mut job = theme::text(item, 13.0, text_primary());
                        job.wrap.max_width = (ui.available_width() - 22.0).max(80.0);
                        ui.label(job);
                    });
                }
            }
            MdBlock::Code { lang, code } => {
                Frame::new()
                    .fill(bg_raised())
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        if !lang.is_empty() {
                            ui.label(theme::mono(lang, 10.5, text_secondary()));
                        }
                        let mut job = theme::mono(code, 12.0, text_primary());
                        job.wrap.max_width = ui.available_width();
                        ui.label(job);
                    });
            }
            MdBlock::Table { headers, rows } => {
                egui::Grid::new(("md_table", index))
                    .striped(true)
                    .spacing([12.0, 4.0])
                    .show(ui, |ui| {
                        for header in headers {
                            ui.label(theme::bold(header, 12.0, text_primary()));
                        }
                        ui.end_row();
                        for row in rows {
                            for cell in row {
                                ui.label(theme::text(cell, 12.0, text_secondary()));
                            }
                            ui.end_row();
                        }
                    });
            }
            MdBlock::Quote(text) => {
                let mut job = theme::text(format!("▏ {text}"), 12.5, text_secondary());
                job.wrap.max_width = ui.available_width();
                ui.label(job);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RightTab {
    Changes,
    Terminal,
    Files,
    Editor,
    Context,
    Find,
}

impl RightTab {
    const ALL: [RightTab; 6] = [
        RightTab::Changes,
        RightTab::Terminal,
        RightTab::Files,
        RightTab::Editor,
        RightTab::Context,
        RightTab::Find,
    ];

    fn label(self) -> &'static str {
        match self {
            RightTab::Changes => "Changes",
            RightTab::Terminal => "Terminal",
            RightTab::Files => "Files",
            RightTab::Editor => "Editor",
            RightTab::Context => "Context",
            RightTab::Find => "Find",
        }
    }
}

enum RespKind {
    Plain,
    TurnStart,
    NewSession,
    Resumed,
    Sessions,
    FilesList,
    FindResults,
    FilesPreview { path: String },
    FindPreview { path: String },
    Config,
    ConfigSet,
    McpList,
    McpAction,
    ProviderTest { provider_id: String },
    Compact,
    SkillInsert { name: String, rest: String },
    SkillsList,
    SkillPreview { name: String },
    SkillEdit { name: String },
    SkillToggle { name: String, enabled: bool },
    SkillSaved,
    SkillDeleted,
    Cost,
    Doctor,
    WorkspaceInit,
    Autocompact,
    SessionUsage,
    OAuthBegin,
    Logs,
    LogsCleared,
    LogExport,
    Todos,
    MemoryList,
    MemorySaved,
    MemoryRemoved,
    QueueList,
    QueueChanged,
    QueueSent,
    AgentSet,
    Goal,
    AutomationList,
    AutomationChanged,
    SessionAction,
    SessionsSearch,
    FileRead,
    FileSaved,
    FileRewind,
    BackupExport,
    BackupPreview,
    BackupRestore,
    BackupSettingsExport,
    BackupSettingsRestore,
    BackupSettingsPreview,
    PluginList,
    PluginChanged,
    PluginCommands,
    PluginNpmInstall,
    PluginCommandRun,
}

enum Msg {
    Note(apatracode_protocol::rpc::Notification),
    Response {
        kind: RespKind,
        result: Result<Value, String>,
    },
}

fn parse_token_limit(input: &str) -> Option<u32> {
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

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn git_branch(cwd: &Path) -> Option<String> {
    let git = cwd.join(".git");
    if !git.is_dir() {
        return None;
    }
    let head = std::fs::read_to_string(git.join("HEAD")).ok()?;
    let head = head.trim();
    if let Some(name) = head.strip_prefix("ref: refs/heads/") {
        Some(name.to_string())
    } else if head.len() >= 7 {
        Some(head[..7].to_string())
    } else {
        None
    }
}

fn age_label(updated_at: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let secs = now.saturating_sub(updated_at);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86400)
    }
}

fn editor_draft_path(data_dir: &str) -> std::path::PathBuf {
    Path::new(data_dir).join("editor-draft.json")
}

fn save_editor_draft(data_dir: &str, editor: &EditorState) {
    let path = editor_draft_path(data_dir);
    match editor.draft_value() {
        Some(value) => {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(text) = serde_json::to_string_pretty(&value) {
                let temp = path.with_extension(format!("json.tmp-{}", std::process::id()));
                if std::fs::write(&temp, format!("{text}\n")).is_ok()
                    && std::fs::rename(&temp, &path).is_err()
                {
                    let _ = std::fs::remove_file(&temp);
                }
            }
        }
        None => {
            let _ = std::fs::remove_file(path);
        }
    }
}

struct ImagePreview {
    path: String,
    bytes: Arc<[u8]>,
    zoom: f32,
}

fn open_in_external_editor(path: &Path) -> Result<(), String> {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .map_err(|_| "set $EDITOR or $VISUAL to open files externally".to_string())?;
    let mut parts = editor.split_whitespace();
    let program = parts.next().ok_or_else(|| "$EDITOR is empty".to_string())?;
    std::process::Command::new(program)
        .args(parts)
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("cannot open editor `{program}`: {error}"))
}

fn append_quote(input: &mut String, text: &str) {
    let quoted = text
        .lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    if !input.is_empty() {
        input.push_str("\n\n");
    }
    input.push_str(&quoted);
    input.push('\n');
}

struct ApatraApp {
    rt: tokio::runtime::Runtime,
    client: Option<Arc<tokio::sync::Mutex<EngineClient>>>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    ctx: egui::Context,
    engine_error: Option<String>,
    model: String,
    base_url: String,
    data_dir: String,
    cwd: String,
    branch: Option<String>,
    session_id: String,
    mode: String,
    turn_id: Option<String>,
    running: bool,
    started: Instant,
    input: String,
    attached: Vec<String>,
    sidebar: SidebarState,
    timeline: TimelineState,
    changes: ChangesState,
    terminal: TerminalState,
    files: FilesState,
    find: FindState,
    approval: ApprovalState,
    side_tab: RightTab,
    left_open: bool,
    right_open: bool,
    settings_open: bool,
    reduce_motion: bool,
    search_focus: bool,
    settings_swatch: usize,
    permission: String,
    settings: SettingsState,
    usage: UsageState,
    log_entries: Vec<Value>,
    model_choices: Vec<(String, String)>,
    pending_question: Option<QuestionRequest>,
    todos: TodoState,
    verification: VerificationState,
    memory: MemoryState,
    queue: QueueState,
    agents: AgentState,
    automations: AutomationState,
    subagents: SubagentState,
    editor: EditorState,
    backup: BackupState,
    plugins: PluginsState,
    palette: PaletteState,
    image_preview: Option<ImagePreview>,
    goal_active: bool,
    goal_turns: u32,
    goal_max_turns: u32,
    goal_message: String,
}

impl ApatraApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let loaded = apatracode_config::load(&apatracode_client::data_dir()).ok();
        theme::set_mode(match loaded.as_ref().map(|loaded| loaded.config.theme) {
            Some(apatracode_config::Theme::Light) => theme::Mode::Light,
            _ => theme::Mode::Dark,
        });
        theme::install(&cc.egui_ctx);
        egui_extras::install_image_loaders(&cc.egui_ctx);

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let (tx, rx) = std::sync::mpsc::channel();
        if let Some(loaded) = &loaded {
            set_language(from_config_language(loaded.config.language));
        }
        let resolved = loaded.as_ref().and_then(|loaded| {
            apatracode_config::resolve_model(&loaded.config, &loaded.credentials)
        });
        let model = resolved
            .as_ref()
            .map(|resolved| resolved.model.clone())
            .or_else(|| std::env::var("APATRACODE_MODEL").ok())
            .unwrap_or_else(|| "no model".to_string());
        let base_url = resolved
            .as_ref()
            .map(|resolved| resolved.base_url.clone())
            .or_else(|| std::env::var("APATRACODE_BASE_URL").ok())
            .unwrap_or_else(|| "https://api.openai.com/v1".to_string());
        let data_dir = apatracode_client::data_dir().display().to_string();
        let cwd_path = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let cwd = cwd_path.display().to_string();
        let branch = git_branch(&cwd_path);

        let mut app = ApatraApp {
            rt,
            client: None,
            tx,
            rx,
            ctx: cc.egui_ctx.clone(),
            engine_error: None,
            model,
            base_url,
            data_dir,
            cwd: cwd.clone(),
            branch,
            session_id: String::new(),
            mode: "inferno".to_string(),
            turn_id: None,
            running: false,
            started: Instant::now(),
            input: String::new(),
            attached: Vec::new(),
            sidebar: SidebarState::default(),
            timeline: TimelineState::default(),
            changes: ChangesState::default(),
            terminal: TerminalState::default(),
            files: FilesState::default(),
            find: FindState::default(),
            approval: ApprovalState::default(),
            side_tab: RightTab::Changes,
            left_open: true,
            right_open: true,
            settings_open: false,
            reduce_motion: false,
            search_focus: false,
            settings_swatch: 0,
            permission: loaded
                .as_ref()
                .map(|loaded| serde_json::to_value(loaded.config.permission).ok())
                .and_then(|value| value.and_then(|v| v.as_str().map(str::to_string)))
                .unwrap_or_else(|| "forge".to_string()),
            settings: SettingsState::default(),
            usage: UsageState::default(),
            log_entries: Vec::new(),
            model_choices: Vec::new(),
            pending_question: None,
            todos: TodoState::default(),
            verification: VerificationState::default(),
            memory: MemoryState::default(),
            queue: QueueState::default(),
            agents: AgentState::default(),
            automations: AutomationState::default(),
            subagents: SubagentState::default(),
            editor: EditorState::default(),
            backup: BackupState::default(),
            plugins: PluginsState::default(),
            palette: PaletteState::default(),
            image_preview: None,
            goal_active: false,
            goal_turns: 0,
            goal_max_turns: 0,
            goal_message: String::new(),
        };

        let setup = app.rt.block_on(async {
            let engine = engine_from_config().await.map_err(|e| e.to_string())?;
            let (app_side, engine_side) = tokio::io::duplex(64 * 1024);
            let (engine_read, engine_write) = tokio::io::split(engine_side);
            tokio::spawn(async move {
                let _ = serve(engine, tokio::io::BufReader::new(engine_read), engine_write).await;
            });
            let (client_read, client_write) = tokio::io::split(app_side);
            let mut client = EngineClient::from_io(client_read, client_write);
            let session = client
                .request(rpc::SESSION_NEW, json!({"cwd": cwd}))
                .await
                .map_err(|e| e.to_string())?;
            let sessions = client
                .request(rpc::SESSION_LIST, json!({"cwd": cwd}))
                .await
                .map_err(|e| e.to_string())?;
            let config = client.request(rpc::CONFIG_GET, json!({})).await.ok();
            let mcp = client.request(rpc::MCP_LIST, json!({})).await.ok();
            let skills = client
                .request(rpc::SKILLS_LIST, json!({"cwd": cwd}))
                .await
                .ok();
            let session_id = session["session_id"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let usage = client
                .request(rpc::SESSION_COST, json!({"session_id": session_id}))
                .await
                .ok();
            let logs = client.request(rpc::LOG_GET, json!({})).await.ok();
            let todos = client
                .request(rpc::SESSION_TODOS, json!({"session_id": session_id}))
                .await
                .ok();
            Ok::<_, String>((
                client, session, sessions, config, mcp, skills, usage, logs, todos,
            ))
        });

        match setup {
            Ok((mut client, session, sessions, config, mcp, skills, usage, logs, todos)) => {
                app.session_id = session["session_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                app.agents.apply_session(&session);
                app.sidebar.apply_sessions(&sessions);
                app.sidebar.set_active(Some(app.session_id.clone()));
                if let Some(config) = config {
                    app.settings.apply_config(&config);
                    app.agents.apply_config(&config);
                    if let Some(permission) = config["permission"].as_str() {
                        app.permission = permission.to_string();
                    }
                    if let Some(default_model) = config["defaultModel"].as_str()
                        && let Some((provider_id, model)) = default_model.split_once(':')
                    {
                        app.model = model.to_string();
                        if let Some(base) = config["providers"][provider_id]["baseUrl"].as_str() {
                            app.base_url = base.to_string();
                        }
                    }
                }
                if let Some(mcp) = mcp {
                    app.settings.apply_mcp_status(&mcp["servers"]);
                }
                if let Some(skills) = skills {
                    app.settings.apply_skills(&skills);
                }
                if let Some(usage) = usage {
                    app.usage.apply_cost(&usage);
                }
                if let Some(logs) = logs {
                    app.log_entries = logs["entries"].as_array().cloned().unwrap_or_default();
                }
                if let Some(todos) = todos {
                    app.todos.apply_todos(&todos);
                }
                if let Some(mut notes) = client.take_notifications() {
                    let tx = app.tx.clone();
                    let ctx = cc.egui_ctx.clone();
                    app.rt.spawn(async move {
                        while let Some(note) = notes.recv().await {
                            let _ = tx.send(Msg::Note(note));
                            ctx.request_repaint();
                        }
                    });
                }
                app.client = Some(Arc::new(tokio::sync::Mutex::new(client)));
                app.request(
                    RespKind::QueueList,
                    rpc::QUEUE_LIST,
                    json!({"session_id": app.session_id}),
                );
                app.request(RespKind::AutomationList, rpc::AUTOMATION_LIST, json!({}));
                app.request(
                    RespKind::PluginCommands,
                    rpc::PLUGINS_COMMANDS,
                    json!({"cwd": app.cwd}),
                );
            }
            Err(err) => {
                app.engine_error = Some(err);
            }
        }
        if let Ok(text) = std::fs::read_to_string(editor_draft_path(&app.data_dir))
            && let Ok(value) = serde_json::from_str::<Value>(&text)
        {
            app.editor.restore_draft(&value);
        }
        app
    }

    fn request(&self, kind: RespKind, method: &'static str, params: Value) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let result = client
                .lock()
                .await
                .request(method, params)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(Msg::Response { kind, result });
            ctx.request_repaint();
        });
    }

    fn call_read(&self, tool: &'static str, arguments: Value, kind: RespKind) {
        self.request(
            kind,
            rpc::TOOL_CALL,
            json!({"session_id": self.session_id, "tool": tool, "arguments": arguments}),
        );
    }

    fn refresh_sessions(&self) {
        self.request(
            RespKind::Sessions,
            rpc::SESSION_LIST,
            json!({"cwd": self.cwd, "include_archived": self.sidebar.show_archived}),
        );
    }

    fn new_task(&mut self) {
        self.request(
            RespKind::NewSession,
            rpc::SESSION_NEW,
            json!({"cwd": self.cwd}),
        );
    }

    fn resume_session(&mut self, id: String) {
        self.request(
            RespKind::Resumed,
            rpc::SESSION_RESUME,
            json!({"session_id": id}),
        );
    }

    fn toggle_mode(&mut self) {
        if self.session_id.is_empty() {
            return;
        }
        let next = if self.mode == "spark" {
            "inferno"
        } else {
            "spark"
        };
        self.mode = next.to_string();
        let params = json!({"session_id": self.session_id, "mode": next});
        self.request(RespKind::Plain, rpc::SESSION_SET_MODE, params);
    }

    fn cycle_permission(&mut self) {
        let next = if self.permission == "guard" {
            "forge"
        } else {
            "guard"
        };
        self.set_permission(next);
    }

    /// Session-only permission change (shortcuts/chips never persist or jump to Blaze).
    fn set_permission(&mut self, next: &str) {
        self.permission = next.to_string();
        if !self.session_id.is_empty() {
            self.request(
                RespKind::Plain,
                rpc::SESSION_SET_PERMISSION,
                json!({"session_id": self.session_id, "permission": next}),
            );
        }
    }

    /// Explicit Settings selection: applies to the session and persists in config.
    fn persist_permission(&mut self, next: &str) {
        self.set_permission(next);
        self.request(
            RespKind::ConfigSet,
            rpc::CONFIG_SET,
            json!({"permission": next}),
        );
    }

    fn notice(&mut self, text: impl Into<String>) {
        self.timeline.cards.push(Card::Notice { text: text.into() });
    }

    fn insert_skill_block(&mut self, name: &str, content: &str, rest: &str, keep_input: bool) {
        if content.is_empty() {
            self.notice(tr("No skills found"));
            return;
        }
        let expanded = apatracode_core::skills::expand_skill_body(
            content,
            rest,
            std::path::Path::new(&self.cwd),
        )
        .unwrap_or_else(|_| content.to_string());
        let block = format!("<skill name=\"{name}\">\n{expanded}\n</skill>");
        let existing = self.input.trim().to_string();
        let append_rest = !rest.is_empty() && !apatracode_core::skills::has_arguments(content);
        let mut next = block;
        if append_rest {
            next.push_str("\n\n");
            next.push_str(rest);
        }
        if keep_input && !existing.is_empty() {
            next.push_str("\n\n");
            next.push_str(&existing);
        }
        self.input = format!("{next}\n\n");
    }

    fn start_turn_text(&mut self, content: String) {
        if self.client.is_none() || self.session_id.is_empty() || self.running {
            return;
        }
        if content.trim().is_empty() {
            return;
        }
        self.input.clear();
        self.timeline.push_user(content.clone());
        self.timeline.start_running(now_ms());
        self.running = true;
        self.started = Instant::now();
        self.turn_id = None;
        let params = json!({"session_id": self.session_id, "prompt": content});
        self.request(RespKind::TurnStart, rpc::TURN_START, params);
    }

    fn send_prompt(&mut self) {
        if self.running {
            let text = self.input.trim().to_string();
            if text.is_empty() || self.session_id.is_empty() {
                return;
            }
            self.input.clear();
            self.request(
                RespKind::QueueChanged,
                rpc::QUEUE_ADD,
                json!({"session_id": self.session_id, "content": text}),
            );
            return;
        }
        if self.client.is_none() {
            return;
        }
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        if text.starts_with('/') {
            let (cmd, rest) = match text.split_once(char::is_whitespace) {
                Some((cmd, rest)) => (cmd, rest.trim()),
                None => (text.as_str(), ""),
            };
            let session_id = self.session_id.clone();
            match cmd {
                "/compact" => {
                    self.input.clear();
                    self.request(
                        RespKind::Compact,
                        rpc::SESSION_COMPACT,
                        json!({"session_id": session_id}),
                    );
                    return;
                }
                "/skills" => {
                    self.input.clear();
                    self.settings_open = true;
                    self.settings.tab = SettingsTab::Skills;
                    self.request(
                        RespKind::SkillsList,
                        rpc::SKILLS_LIST,
                        json!({"cwd": self.cwd}),
                    );
                    return;
                }
                "/skill" => {
                    self.input.clear();
                    if rest.is_empty() {
                        self.notice(tr("Use: /skill <name> [message]"));
                    } else {
                        let (name, args) = match rest.split_once(char::is_whitespace) {
                            Some((name, args)) => (name.to_string(), args.trim().to_string()),
                            None => (rest.to_string(), String::new()),
                        };
                        self.request(
                            RespKind::SkillInsert {
                                name: name.clone(),
                                rest: args,
                            },
                            rpc::SKILLS_GET,
                            json!({"cwd": self.cwd, "name": name}),
                        );
                    }
                    return;
                }
                "/plan" => {
                    self.input.clear();
                    self.mode = "spark".to_string();
                    self.request(
                        RespKind::Plain,
                        rpc::SESSION_SET_MODE,
                        json!({"session_id": session_id, "mode": "spark"}),
                    );
                    self.request(
                        RespKind::SkillInsert {
                            name: "plan".to_string(),
                            rest: rest.to_string(),
                        },
                        rpc::SKILLS_GET,
                        json!({"cwd": self.cwd, "name": "plan"}),
                    );
                    self.notice(tr("Plan mode enabled; plan skill inserted"));
                    return;
                }
                "/autocompact" => {
                    self.input.clear();
                    let tokens = if rest.is_empty() || rest == "default" {
                        Some(None)
                    } else {
                        parse_token_limit(rest).map(Some)
                    };
                    match tokens {
                        Some(tokens) => {
                            self.request(
                                RespKind::Autocompact,
                                rpc::SESSION_SET_AUTOCOMPACT,
                                json!({"session_id": session_id, "tokens": tokens}),
                            );
                        }
                        None => self.notice(tr("Autocompact usage: /autocompact <tokens|default>")),
                    }
                    return;
                }
                "/cost" => {
                    self.input.clear();
                    self.request(
                        RespKind::Cost,
                        rpc::SESSION_COST,
                        json!({"session_id": session_id}),
                    );
                    return;
                }
                "/doctor" => {
                    self.input.clear();
                    self.request(
                        RespKind::Doctor,
                        rpc::DOCTOR_RUN,
                        json!({"cwd": self.cwd, "include_paths": rest == "paths"}),
                    );
                    return;
                }
                "/init" => {
                    self.input.clear();
                    if rest == "yes" {
                        self.request(
                            RespKind::WorkspaceInit,
                            rpc::WORKSPACE_INIT_AGENTS,
                            json!({"cwd": self.cwd}),
                        );
                    } else {
                        self.notice(tr("Run /init yes to create AGENTS.md"));
                    }
                    return;
                }
                "/goal" => {
                    self.input.clear();
                    if session_id.is_empty() {
                        self.notice(tr("Session is not ready"));
                        return;
                    }
                    if rest.is_empty() || rest == "status" {
                        self.request(
                            RespKind::Goal,
                            rpc::SESSION_GOAL,
                            json!({"session_id": session_id}),
                        );
                        return;
                    }
                    if rest == "clear" || rest == "off" {
                        self.request(
                            RespKind::Goal,
                            rpc::SESSION_SET_GOAL,
                            json!({"session_id": session_id, "goal": null}),
                        );
                        return;
                    }
                    let parts: Vec<&str> = rest.split('|').map(str::trim).collect();
                    if parts.len() < 2 || parts[0].is_empty() || parts[1].is_empty() {
                        self.notice(tr("Use: /goal <goal> | <check command> [| max=N]"));
                        return;
                    }
                    let mut max_turns = 5u32;
                    if let Some(extra) = parts.get(2)
                        && let Some(value) = extra.strip_prefix("max=")
                        && let Ok(parsed) = value.trim().parse::<u32>()
                    {
                        max_turns = parsed;
                    }
                    self.request(
                        RespKind::Goal,
                        rpc::SESSION_SET_GOAL,
                        json!({
                            "session_id": session_id,
                            "goal": parts[0],
                            "check_command": parts[1],
                            "max_turns": max_turns
                        }),
                    );
                    return;
                }
                other => {
                    let name = other.trim_start_matches('/');
                    if let Some(expanded) = self.plugins.expand_command(name, rest) {
                        self.input.clear();
                        self.start_turn_text(expanded);
                        return;
                    }
                    if self.plugins.shell_command(name, rest).is_some() {
                        self.input.clear();
                        self.request(
                            RespKind::PluginCommandRun,
                            rpc::PLUGINS_RUN_COMMAND,
                            json!({
                                "name": name,
                                "cwd": self.cwd,
                                "arguments": rest,
                                "session_id": self.session_id
                            }),
                        );
                        return;
                    }
                }
            }
        }
        let mut prompt = text.clone();
        for path in self.attached.drain(..) {
            if let Ok(content) = std::fs::read_to_string(&path) {
                let chunk: String = content.chars().take(100 * 1024).collect();
                prompt.push_str(&format!("\n\n<file path=\"{path}\">\n{chunk}\n</file>"));
            }
        }
        self.input.clear();
        self.timeline.push_user(text);
        self.timeline.start_running(now_ms());
        self.running = true;
        self.started = Instant::now();
        self.turn_id = None;
        let params = json!({"session_id": self.session_id, "prompt": prompt});
        self.request(RespKind::TurnStart, rpc::TURN_START, params);
    }

    fn stop_turn(&mut self) {
        if let Some(turn_id) = self.turn_id.clone() {
            let params = json!({"session_id": self.session_id, "turn_id": turn_id});
            self.request(RespKind::Plain, rpc::TURN_CANCEL, params);
        }
    }

    fn answer_approval(&mut self, key: char) {
        if let Some((approval_id, decision)) = self.approval.answer_key(key) {
            let params = json!({"approval_id": approval_id, "decision": decision});
            self.request(RespKind::Plain, rpc::APPROVAL_RESPOND, params);
        }
    }

    fn load_history(&mut self, messages: &[Value]) {
        self.timeline = TimelineState::default();
        for message in messages {
            let role = message["role"].as_str().unwrap_or("");
            let content = message["content"].as_str().unwrap_or("").to_string();
            match role {
                "user" => self.timeline.push_user(content),
                "assistant" if !content.is_empty() => {
                    self.timeline.cards.push(Card::Assistant {
                        text: content,
                        steps: 0,
                        elapsed_ms: None,
                    });
                }
                "tool" => self.timeline.cards.push(Card::Notice {
                    text: format!(
                        "{}: {}",
                        tr("tool result"),
                        content.chars().take(80).collect::<String>()
                    ),
                }),
                _ => {}
            }
        }
    }

    fn handle_event(&mut self, event: TurnEvent) {
        let now = now_ms();
        self.verification.record_event(&event);
        if let TurnEvent::GoalStatus {
            active,
            turns,
            max_turns,
            message,
        } = &event
        {
            self.goal_active = *active;
            self.goal_turns = *turns;
            self.goal_max_turns = *max_turns;
            if self.goal_message.is_empty() {
                self.goal_message = message.clone();
            }
        }
        let refresh_todos = matches!(
            &event,
            TurnEvent::ToolResult { .. } | TurnEvent::TurnFinished { .. }
        );
        if let TurnEvent::ContextCompacted {
            tokens_before,
            tokens_after,
            ..
        } = &event
        {
            self.timeline.cards.push(Card::Notice {
                text: format!(
                    "{}: {tokens_before} → {tokens_after} tokens",
                    tr("Context compacted")
                ),
            });
        }
        self.timeline.apply_event(&event, now);
        self.subagents.apply_event(&event);
        self.terminal.apply_event(&event);
        self.changes.apply_event(&event);
        if refresh_todos && !self.session_id.is_empty() {
            self.request(
                RespKind::Todos,
                rpc::SESSION_TODOS,
                json!({"session_id": self.session_id}),
            );
        }
        if let TurnEvent::TurnFinished { .. } = event {
            self.running = false;
            self.turn_id = None;
            self.refresh_sessions();
            if !self.session_id.is_empty() {
                self.request(
                    RespKind::SessionUsage,
                    rpc::SESSION_COST,
                    json!({"session_id": self.session_id}),
                );
                self.request(
                    RespKind::QueueList,
                    rpc::QUEUE_LIST,
                    json!({"session_id": self.session_id}),
                );
            }
        }
    }

    fn drain_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Note(note) => {
                    let note_session = note
                        .params
                        .get("session_id")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    if note.method == rpc::TURN_EVENT
                        && note_session
                            .as_deref()
                            .is_none_or(|id| id == self.session_id)
                        && let Ok(event) =
                            serde_json::from_value::<TurnEvent>(note.params["event"].clone())
                    {
                        self.handle_event(event);
                    } else if note.method == rpc::APPROVAL_REQUEST
                        && let Ok(request) =
                            serde_json::from_value::<ApprovalRequest>(note.params.clone())
                        && request.session_id == self.session_id
                    {
                        self.approval.request(request);
                    } else if note.method == rpc::QUESTION_REQUEST
                        && let Ok(request) = serde_json::from_value::<QuestionRequest>(note.params)
                        && request.session_id == self.session_id
                    {
                        self.pending_question = Some(request);
                    }
                }
                Msg::Response { kind, result } => match (kind, result) {
                    (RespKind::TurnStart, Ok(value)) => {
                        self.turn_id = value["turn_id"].as_str().map(str::to_string);
                    }
                    (RespKind::TurnStart, Err(err)) => {
                        self.running = false;
                        self.timeline.running_since_ms = None;
                        self.timeline.cards.push(Card::Notice {
                            text: format!("error: {err}"),
                        });
                    }
                    (RespKind::NewSession, Ok(value)) => {
                        self.session_id =
                            value["session_id"].as_str().unwrap_or_default().to_string();
                        self.sidebar.set_active(Some(self.session_id.clone()));
                        self.timeline = TimelineState::default();
                        self.changes = ChangesState::default();
                        self.terminal = TerminalState::default();
                        self.approval.pending = None;
                        self.pending_question = None;
                        self.running = false;
                        self.mode = "inferno".to_string();
                        self.agents.apply_session(&value);
                        self.queue.apply(&json!({"queue": []}));
                        self.refresh_sessions();
                    }
                    (RespKind::Resumed, Ok(value)) => {
                        self.session_id =
                            value["session_id"].as_str().unwrap_or_default().to_string();
                        self.sidebar.set_active(Some(self.session_id.clone()));
                        self.load_history(
                            value["messages"]
                                .as_array()
                                .map(Vec::as_slice)
                                .unwrap_or_default(),
                        );
                        self.changes = ChangesState::default();
                        self.terminal = TerminalState::default();
                        self.running = false;
                        self.approval.pending = None;
                        self.pending_question = None;
                        self.mode = "inferno".to_string();
                        self.agents.apply_session(&value);
                        self.request(
                            RespKind::QueueList,
                            rpc::QUEUE_LIST,
                            json!({"session_id": self.session_id}),
                        );
                    }
                    (RespKind::Config, Ok(value)) | (RespKind::ConfigSet, Ok(value)) => {
                        self.settings.apply_config(&value);
                        self.agents.apply_config(&value);
                        if let Some(permission) = value["permission"].as_str() {
                            self.permission = permission.to_string();
                        }
                        if let Some(language) = value["language"].as_str()
                            && let Some(language) = apatracode_i18n::Language::parse(language)
                        {
                            set_language(language);
                        }
                    }
                    (RespKind::ConfigSet, Err(err)) => {
                        self.settings.set_test_result(false, err);
                    }
                    (RespKind::OAuthBegin, Ok(value)) => {
                        let url = value["authorization_url"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string();
                        self.ctx.open_url(egui::OpenUrl::new_tab(url.clone()));
                        self.notice(format!(
                            "{}: {url}",
                            tr("Complete sign-in in your browser then reconnect.")
                        ));
                    }
                    (RespKind::OAuthBegin, Err(err)) => {
                        self.notice(format!("{}: {err}", tr("error")));
                    }
                    (RespKind::McpAction, Ok(value)) => {
                        if !value["server"].is_null() {
                            let statuses = json!([value["server"].clone()]);
                            self.settings.apply_mcp_status(&statuses);
                        }
                        self.request(RespKind::Config, rpc::CONFIG_GET, json!({}));
                        self.request(RespKind::McpList, rpc::MCP_LIST, json!({}));
                    }
                    (RespKind::McpList, Ok(value)) => {
                        self.settings.apply_mcp_status(&value["servers"]);
                    }
                    (RespKind::ProviderTest { provider_id }, Ok(value)) => {
                        if value["ok"] == true {
                            let models = value["models"]
                                .as_array()
                                .map(|items| {
                                    items
                                        .iter()
                                        .filter_map(|item| item.as_str())
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                })
                                .unwrap_or_default();
                            self.model_choices = model_choices(&provider_id, &value["details"]);
                            self.settings.set_test_result(
                                true,
                                format!("{}: {models}", tr("Model test succeeded")),
                            );
                        } else {
                            self.settings.set_test_result(
                                false,
                                format!(
                                    "{}: {}",
                                    tr("Model test failed"),
                                    value["error"].as_str().unwrap_or("error")
                                ),
                            );
                        }
                    }
                    (RespKind::ProviderTest { .. }, Err(err)) => {
                        self.settings.set_test_result(false, err);
                    }
                    (RespKind::Compact, Ok(value)) => {
                        self.timeline.cards.push(Card::Notice {
                            text: format!(
                                "{}: {} → {} tokens",
                                tr("Context compacted"),
                                value["tokens_before"].as_u64().unwrap_or(0),
                                value["tokens_after"].as_u64().unwrap_or(0)
                            ),
                        });
                    }
                    (RespKind::Compact, Err(err)) => {
                        self.timeline.cards.push(Card::Notice {
                            text: format!("error: {err}"),
                        });
                    }
                    (RespKind::McpAction, Err(err)) => {
                        self.settings.set_test_result(false, err);
                    }
                    (RespKind::SkillInsert { name, rest }, Ok(value)) => {
                        if value["enabled"].as_bool() == Some(false) {
                            self.notice(tr("Skill is disabled"));
                        } else {
                            self.insert_skill_block(
                                &name,
                                value["content"].as_str().unwrap_or_default(),
                                &rest,
                                false,
                            );
                        }
                    }
                    (RespKind::SkillsList, Ok(value)) => {
                        self.settings.apply_skills(&value);
                    }
                    (RespKind::SkillPreview { name }, Ok(value)) => {
                        let content = value["content"].as_str().unwrap_or_default().to_string();
                        self.settings.skill_preview = Some((name, content));
                    }
                    (RespKind::SkillEdit { name }, Ok(value)) => {
                        self.settings.open_skill_editor(
                            &name,
                            value["source"].as_str().unwrap_or("user"),
                            value["content"].as_str().unwrap_or_default(),
                        );
                    }
                    (RespKind::SkillToggle { name, enabled }, Ok(_)) => {
                        self.settings.set_skill_enabled_local(&name, enabled);
                        self.request(
                            RespKind::SkillsList,
                            rpc::SKILLS_LIST,
                            json!({"cwd": self.cwd}),
                        );
                    }
                    (RespKind::SkillSaved, Ok(_)) => {
                        self.request(
                            RespKind::SkillsList,
                            rpc::SKILLS_LIST,
                            json!({"cwd": self.cwd}),
                        );
                    }
                    (RespKind::SkillDeleted, Ok(_)) => {
                        self.request(
                            RespKind::SkillsList,
                            rpc::SKILLS_LIST,
                            json!({"cwd": self.cwd}),
                        );
                    }
                    (RespKind::SkillInsert { .. }, Err(err))
                    | (RespKind::SkillsList, Err(err))
                    | (RespKind::SkillPreview { .. }, Err(err))
                    | (RespKind::SkillEdit { .. }, Err(err))
                    | (RespKind::SkillToggle { .. }, Err(err))
                    | (RespKind::SkillSaved, Err(err))
                    | (RespKind::SkillDeleted, Err(err)) => {
                        self.notice(format!("{}: {err}", tr("error")));
                    }
                    (RespKind::Cost, Ok(value)) => {
                        let tokens = value["tokens"].as_u64().unwrap_or(0);
                        let window = value["context_window"].as_u64().unwrap_or(0);
                        let messages = value["messages"].as_u64().unwrap_or(0);
                        self.notice(format!(
                            "{}: {tokens} / {window} {} · {messages} {}",
                            tr("Context"),
                            tr("tokens"),
                            tr("messages")
                        ));
                    }
                    (RespKind::Doctor, Ok(value)) => {
                        if let Some(checks) = value["checks"].as_array() {
                            for check in checks {
                                let name = check["name"].as_str().unwrap_or("");
                                let ok = check["ok"].as_bool().unwrap_or(false);
                                let detail = check["detail"].as_str().unwrap_or("");
                                self.notice(format!(
                                    "{name}: {} — {detail}",
                                    if ok { tr("ok") } else { tr("error") }
                                ));
                            }
                        }
                        if let Some(report) = value["report"].as_str() {
                            self.ctx.copy_text(report.to_string());
                            self.notice(tr("Report copied to clipboard"));
                        }
                    }
                    (RespKind::WorkspaceInit, Ok(value)) => {
                        let text = if value["created"].as_bool() == Some(true) {
                            tr("AGENTS.md created")
                        } else {
                            tr("AGENTS.md already exists")
                        };
                        self.notice(text);
                    }
                    (RespKind::Autocompact, Ok(_)) => {
                        self.notice(tr("Autocompact threshold set"));
                    }
                    (RespKind::Cost, Err(err))
                    | (RespKind::Doctor, Err(err))
                    | (RespKind::WorkspaceInit, Err(err))
                    | (RespKind::Autocompact, Err(err)) => {
                        self.notice(format!("{}: {err}", tr("error")));
                    }
                    (RespKind::SessionUsage, Ok(value)) => {
                        self.usage.apply_cost(&value);
                    }
                    (RespKind::Logs, Ok(value)) => {
                        self.log_entries = value["entries"].as_array().cloned().unwrap_or_default();
                    }
                    (RespKind::LogsCleared, Ok(_)) => {
                        self.log_entries.clear();
                    }
                    (RespKind::LogExport, Ok(value)) => {
                        let text = value["text"].as_str().unwrap_or_default().to_string();
                        self.ctx.copy_text(text);
                        self.notice(tr("Copied"));
                    }
                    (RespKind::SessionUsage, Err(_)) | (RespKind::Logs, Err(_)) => {}
                    (RespKind::LogsCleared, Err(err)) | (RespKind::LogExport, Err(err)) => {
                        self.notice(format!("{}: {err}", tr("error")));
                    }
                    (RespKind::Todos, Ok(value)) => {
                        self.todos.apply_todos(&value);
                    }
                    (RespKind::Todos, Err(_)) => {}
                    (RespKind::MemoryList, Ok(value)) => self.memory.apply(&value),
                    (RespKind::MemorySaved, Ok(_)) => {
                        self.memory.save_error = None;
                        self.notice(tr("Memory saved"));
                        self.request(
                            RespKind::MemoryList,
                            rpc::MEMORY_LIST,
                            json!({"cwd": self.cwd}),
                        );
                    }
                    (RespKind::MemorySaved, Err(err)) => self.memory.save_error = Some(err),
                    (RespKind::MemoryRemoved, Ok(_)) => {
                        self.request(
                            RespKind::MemoryList,
                            rpc::MEMORY_LIST,
                            json!({"cwd": self.cwd}),
                        );
                    }
                    (RespKind::QueueList, Ok(value)) => self.queue.apply(&value),
                    (RespKind::QueueChanged, Ok(_)) => {
                        if !self.session_id.is_empty() {
                            self.request(
                                RespKind::QueueList,
                                rpc::QUEUE_LIST,
                                json!({"session_id": self.session_id}),
                            );
                        }
                    }
                    (RespKind::QueueSent, Ok(value)) => {
                        if let Some(content) = self.queue.apply_sent(&value) {
                            self.start_turn_text(content);
                        }
                    }
                    (RespKind::AgentSet, Ok(value)) => self.agents.apply_session(&value),
                    (RespKind::Goal, Ok(value)) => {
                        let goal = &value["goal"];
                        if goal.is_null() {
                            self.goal_active = false;
                            self.goal_turns = 0;
                            self.goal_max_turns = 0;
                            self.goal_message.clear();
                            self.notice(tr("Goal cleared"));
                        } else {
                            self.goal_active = goal["active"].as_bool().unwrap_or(false);
                            self.goal_turns = goal["turns"].as_u64().unwrap_or(0) as u32;
                            self.goal_max_turns = goal["max_turns"].as_u64().unwrap_or(0) as u32;
                            self.goal_message =
                                goal["goal"].as_str().unwrap_or_default().to_string();
                            self.notice(format!("{}: {}", tr("Goal"), self.goal_message));
                        }
                    }
                    (RespKind::AutomationList, Ok(value)) => self.automations.apply(&value),
                    (RespKind::AutomationChanged, Ok(value)) => {
                        self.automations.error = None;
                        if value["automation"].is_null() {
                            self.request(RespKind::AutomationList, rpc::AUTOMATION_LIST, json!({}));
                        } else {
                            self.automations.apply_one(&value);
                        }
                    }
                    (RespKind::AutomationList, Err(err))
                    | (RespKind::AutomationChanged, Err(err)) => {
                        self.automations.error = Some(err.clone());
                        self.notice(format!("{}: {err}", tr("error")));
                    }
                    (RespKind::SessionsSearch, Ok(value)) => self.sidebar.apply_search(&value),
                    (RespKind::SessionAction, Ok(_)) => self.refresh_sessions(),
                    (RespKind::SessionAction, Err(err)) => {
                        self.notice(format!("{}: {err}", tr("error")));
                        self.refresh_sessions();
                    }
                    (RespKind::SessionsSearch, Err(err)) => {
                        self.notice(format!("{}: {err}", tr("error")));
                        self.sidebar.clear_search();
                    }
                    (RespKind::FileRead, Ok(value)) => {
                        let path = value["path"].as_str().unwrap_or_default().to_string();
                        self.editor.open_file(&path, &value);
                        self.side_tab = RightTab::Editor;
                        self.right_open = true;
                    }
                    (RespKind::FileSaved, Ok(value)) => {
                        self.editor.apply_save(&value);
                        save_editor_draft(&self.data_dir, &self.editor);
                    }
                    (RespKind::FileRead, Err(err)) | (RespKind::FileSaved, Err(err)) => {
                        self.editor.set_error(err);
                    }
                    (RespKind::FileRewind, Ok(value)) => {
                        let path = value["path"].as_str().unwrap_or_default().to_string();
                        self.changes.remove(&path);
                        self.notice(format!("{}: {path}", tr("Restored")));
                    }
                    (RespKind::FileRewind, Err(err)) => {
                        self.notice(format!("{}: {err}", tr("error")));
                    }
                    (RespKind::BackupExport, Ok(value)) => self.backup.apply_export(&value),
                    (RespKind::BackupPreview, Ok(value)) => self.backup.apply_preview(&value),
                    (RespKind::BackupRestore, Ok(value)) => {
                        self.backup.apply_report(&value);
                        self.refresh_sessions();
                    }
                    (RespKind::BackupSettingsExport, Ok(value)) => {
                        self.backup.apply_settings_export(&value);
                    }
                    (RespKind::BackupSettingsRestore, Ok(value)) => {
                        self.backup.apply_report(&value);
                        self.request(RespKind::Config, rpc::CONFIG_GET, json!({}));
                    }
                    (RespKind::BackupSettingsPreview, Ok(value)) => {
                        self.backup.apply_settings_preview(&value);
                    }
                    (RespKind::BackupExport, Err(err))
                    | (RespKind::BackupPreview, Err(err))
                    | (RespKind::BackupRestore, Err(err))
                    | (RespKind::BackupSettingsExport, Err(err))
                    | (RespKind::BackupSettingsRestore, Err(err))
                    | (RespKind::BackupSettingsPreview, Err(err)) => {
                        self.backup.set_error(err);
                    }
                    (RespKind::MemoryList, Err(err))
                    | (RespKind::MemoryRemoved, Err(err))
                    | (RespKind::QueueList, Err(err))
                    | (RespKind::QueueChanged, Err(err))
                    | (RespKind::QueueSent, Err(err))
                    | (RespKind::AgentSet, Err(err))
                    | (RespKind::Goal, Err(err)) => {
                        self.notice(format!("{}: {err}", tr("error")));
                    }
                    (RespKind::Sessions, Ok(value)) => self.sidebar.apply_sessions(&value),
                    (RespKind::FilesList, Ok(value)) => {
                        if value["ok"] == true {
                            self.files
                                .set_listing(value["content"].as_str().unwrap_or_default());
                        }
                    }
                    (RespKind::FindResults, Ok(value)) => {
                        if value["ok"] == true {
                            self.find
                                .set_results(value["content"].as_str().unwrap_or_default());
                        }
                    }
                    (RespKind::FilesPreview { path }, Ok(value)) => {
                        if value["ok"] == true {
                            self.files
                                .set_preview(&path, value["content"].as_str().unwrap_or_default());
                        }
                    }
                    (RespKind::FindPreview { path }, Ok(value)) => {
                        if value["ok"] == true {
                            self.find
                                .set_preview(&path, value["content"].as_str().unwrap_or_default());
                        }
                    }
                    (RespKind::PluginList, Ok(value)) => self.plugins.apply_list(&value),
                    (RespKind::PluginChanged, Ok(value)) => {
                        let name = value["name"]
                            .as_str()
                            .or_else(|| value["plugin"]["name"].as_str())
                            .unwrap_or_default();
                        let message = format!("{}: {name}", tr("ok"));
                        self.plugins.apply_report(message);
                        self.request(
                            RespKind::PluginList,
                            rpc::PLUGINS_LIST,
                            json!({"cwd": self.cwd}),
                        );
                        self.request(RespKind::Config, rpc::CONFIG_GET, json!({}));
                        self.request(
                            RespKind::PluginCommands,
                            rpc::PLUGINS_COMMANDS,
                            json!({"cwd": self.cwd}),
                        );
                    }
                    (RespKind::PluginList, Err(err)) | (RespKind::PluginChanged, Err(err)) => {
                        self.plugins.set_error(err);
                    }
                    (RespKind::PluginCommands, Ok(value)) => self.plugins.apply_commands(&value),
                    (RespKind::PluginCommands, Err(err)) => self.plugins.set_error(err),
                    (RespKind::PluginNpmInstall, Ok(value)) => {
                        let name = value["name"].as_str().unwrap_or_default();
                        let message = format!("{}: {name}", tr("Installed"));
                        self.plugins.apply_report(message);
                        self.request(
                            RespKind::PluginList,
                            rpc::PLUGINS_LIST,
                            json!({"cwd": self.cwd}),
                        );
                        self.request(
                            RespKind::PluginCommands,
                            rpc::PLUGINS_COMMANDS,
                            json!({"cwd": self.cwd}),
                        );
                    }
                    (RespKind::PluginNpmInstall, Err(err)) => self.plugins.set_error(err),
                    (RespKind::PluginCommandRun, Ok(value)) => {
                        let ok = value["ok"].as_bool().unwrap_or(false);
                        let output = value["output"].as_str().unwrap_or_default();
                        self.notice(format!(
                            "{}: {output}",
                            if ok { tr("ok") } else { tr("error") }
                        ));
                    }
                    (RespKind::PluginCommandRun, Err(err)) => {
                        self.notice(format!("{}: {err}", tr("error")));
                    }
                    (_, Err(err)) => {
                        self.timeline.cards.push(Card::Notice {
                            text: format!("error: {err}"),
                        });
                    }
                    _ => {}
                },
            }
        }
    }

    fn context_percent(&self) -> u32 {
        if self.usage.available && self.usage.context_window > 0 {
            return self.usage.context_percent();
        }
        let chars: usize = self
            .timeline
            .cards
            .iter()
            .map(|card| match card {
                Card::User { text }
                | Card::Assistant { text, .. }
                | Card::Notice { text }
                | Card::Thinking { text, .. } => text.chars().count(),
                Card::Tool {
                    preview, output, ..
                } => preview.chars().count() + output.as_deref().unwrap_or("").chars().count(),
            })
            .sum();
        let tokens = chars / 4;
        ((tokens as f32 / WINDOW_TOKENS) * 100.0).round().min(100.0) as u32
    }

    fn pulse_color(&self) -> Color32 {
        if self.reduce_motion {
            return accent();
        }
        let secs = self.started.elapsed().as_secs_f32();
        theme::lerp_color(accent(), accent2(), theme::pulse(secs / 0.9))
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        if let Some(request) = self.pending_question.clone() {
            let recommended = request
                .recommended
                .clone()
                .or_else(|| request.options.first().cloned());
            let choice = ctx.input(|input| {
                if input.key_pressed(egui::Key::Escape) {
                    Some(None)
                } else if input.key_pressed(egui::Key::Enter) {
                    Some(recommended)
                } else {
                    None
                }
            });
            if let Some(answer) = choice {
                self.answer_question(answer);
                return;
            }
        }
        let (ctrl, shift, b, n, k, comma, p, num1, num2, num3, num4, num5) = ctx.input(|i| {
            (
                i.modifiers.ctrl,
                i.modifiers.shift,
                i.key_pressed(egui::Key::B),
                i.key_pressed(egui::Key::N),
                i.key_pressed(egui::Key::K),
                i.key_pressed(egui::Key::Comma),
                i.key_pressed(egui::Key::P),
                i.key_pressed(egui::Key::Num1),
                i.key_pressed(egui::Key::Num2),
                i.key_pressed(egui::Key::Num3),
                i.key_pressed(egui::Key::Num4),
                i.key_pressed(egui::Key::Num5),
            )
        });
        if ctrl && shift && b {
            self.right_open = !self.right_open;
        } else if ctrl && b {
            self.left_open = !self.left_open;
        } else if ctrl && n {
            self.new_task();
        } else if ctrl && k {
            self.left_open = true;
            self.search_focus = true;
        } else if ctrl && shift && p {
            let items = self.palette_items();
            self.palette.open_with(items);
        } else if ctrl && comma {
            self.settings_open = true;
        } else if ctrl && p {
            self.cycle_permission();
        } else if ctrl && num1 {
            self.side_tab = RightTab::Changes;
        } else if ctrl && num2 {
            self.side_tab = RightTab::Terminal;
        } else if ctrl && num3 {
            self.side_tab = RightTab::Files;
        } else if ctrl && num4 {
            self.side_tab = RightTab::Context;
        } else if ctrl && num5 {
            self.side_tab = RightTab::Find;
        }
        if self.approval.pending.is_some() {
            let choice = ctx.input(|i| {
                if i.key_pressed(egui::Key::Y) {
                    Some('y')
                } else if i.key_pressed(egui::Key::A) {
                    Some('a')
                } else if i.key_pressed(egui::Key::N) || i.key_pressed(egui::Key::Escape) {
                    Some('n')
                } else {
                    None
                }
            });
            if let Some(choice) = choice {
                self.answer_approval(choice);
            }
        } else if self.running && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.stop_turn();
        }
    }

    fn top_bar(&mut self, root: &mut egui::Ui) {
        egui::Panel::top("top")
            .exact_size(36.0)
            .frame(
                Frame::new()
                    .fill(bg_surface())
                    .inner_margin(Margin::symmetric(8, 6)),
            )
            .show(root, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Image::new(egui::include_image!("../../../assets/logo.png"))
                            .fit_to_exact_size(egui::vec2(22.0, 22.0)),
                    );
                    ui.label(theme::bold("Apatra", 14.0, text_primary()));
                    ui.separator();
                    let title = self
                        .sidebar
                        .sessions
                        .iter()
                        .find(|s| s.id == self.session_id)
                        .map(|s| s.preview.clone())
                        .filter(|p| !p.is_empty())
                        .unwrap_or_else(|| tr("New task"));
                    ui.label(theme::text(
                        title.chars().take(60).collect::<String>(),
                        13.0,
                        text_secondary(),
                    ));

                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button("⚙")
                            .on_hover_text(tr("Settings (Ctrl+,)"))
                            .clicked()
                        {
                            self.settings_open = true;
                        }
                        let mode_label = if self.mode == "spark" {
                            tr("Spark")
                        } else {
                            tr("Inferno")
                        };
                        if ui
                            .small_button(mode_label)
                            .on_hover_text(tr("Toggle spark/inferno mode"))
                            .clicked()
                        {
                            self.toggle_mode();
                        }
                        let permission_label = tr(match self.permission.as_str() {
                            "guard" => "Guard",
                            "blaze" => "Blaze",
                            _ => "Forge",
                        });
                        let chip = ui.small_button(format!("🛡 {permission_label}"));
                        if chip.on_hover_text(tr("Permission preset")).clicked() {
                            self.cycle_permission();
                        }
                        if self.permission == "blaze" {
                            ui.label(theme::text(
                                format!("⚠ {}", tr("Blaze — all tools run without asking")),
                                10.0,
                                warning(),
                            ));
                        }
                    });
                });
            });
    }

    fn sidebar_ui(&mut self, root: &mut egui::Ui) {
        let mut search_contents = false;
        let mut pin_session: Option<String> = None;
        let mut archive_session: Option<String> = None;
        let mut begin_rename: Option<String> = None;
        let mut rename_commit = false;
        let mut rename_cancel = false;
        let collapsed = egui::Panel::left("sidebar_collapsed")
            .exact_size(0.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new());
        let expanded_panel = egui::Panel::left("sidebar")
            .resizable(true)
            .default_size(260.0)
            .size_range(200.0..=420.0)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(bg_surface())
                    .inner_margin(Margin::same(10)),
            );
        let mut open = self.left_open;
        egui::Panel::show_switched(
            root,
            &mut open,
            collapsed,
            expanded_panel,
            |ui, expanded| {
                if !expanded {
                    return;
                }
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Image::new(egui::include_image!("../../../assets/logo.png"))
                            .fit_to_exact_size(egui::vec2(28.0, 28.0)),
                    );
                    ui.label(theme::bold("Apatra", 15.0, text_primary()));
                });
                ui.add_space(8.0);
                if ui
                    .add_sized(
                        [ui.available_width(), 30.0],
                        egui::Button::new(theme::bold(tr("＋ New task"), 13.0, bg_base()))
                            .fill(accent()),
                    )
                    .clicked()
                {
                    self.new_task();
                }
                ui.add_space(6.0);
                let search = ui.add(
                    egui::TextEdit::singleline(&mut self.sidebar.filter)
                        .hint_text(tr("Search sessions"))
                        .desired_width(f32::INFINITY),
                );
                if self.search_focus {
                    search.request_focus();
                    self.search_focus = false;
                }
                if search.changed() {
                    self.sidebar.clear_search();
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.sidebar.filter.trim().is_empty(),
                            egui::Button::new(theme::text(
                                tr("Search contents"),
                                11.0,
                                text_secondary(),
                            )),
                        )
                        .clicked()
                    {
                        search_contents = true;
                    }
                    if ui
                        .checkbox(&mut self.sidebar.show_archived, tr("Show archived"))
                        .changed()
                    {
                        self.refresh_sessions();
                    }
                });
                ui.add_space(6.0);
                let projects = self.sidebar.projects();
                egui::ComboBox::from_id_salt("project_filter")
                    .selected_text(
                        self.sidebar
                            .project_filter
                            .clone()
                            .unwrap_or_else(|| tr("All projects")),
                    )
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.sidebar.project_filter,
                            None,
                            tr("All projects"),
                        );
                        for project in projects {
                            ui.selectable_value(
                                &mut self.sidebar.project_filter,
                                Some(project.clone()),
                                project,
                            );
                        }
                    });
                ui.add_space(6.0);
                let active_entries: Vec<SessionEntry> =
                    self.sidebar.groups().0.into_iter().cloned().collect();
                let finished_entries: Vec<SessionEntry> =
                    self.sidebar.groups().1.into_iter().cloned().collect();
                egui::ScrollArea::vertical()
                    .id_salt("sessions")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let active_id = self.sidebar.active_id.clone();
                        for (label, entries) in
                            [("Active", active_entries), ("Finished", finished_entries)]
                        {
                            if entries.is_empty() {
                                continue;
                            }
                            ui.label(theme::text(
                                format!("{}  ·  {}", tr(label), entries.len()),
                                12.0,
                                text_secondary(),
                            ));
                            for entry in entries {
                                let label_text = entry.label();
                                let title = if label_text.is_empty() {
                                    entry.id.clone()
                                } else {
                                    label_text.chars().take(28).collect::<String>()
                                };
                                let selected = active_id.as_deref() == Some(entry.id.as_str());
                                let renaming = self.sidebar.rename_target.as_deref()
                                    == Some(entry.id.as_str());
                                ui.horizontal(|ui| {
                                    if renaming {
                                        ui.add(
                                            egui::TextEdit::singleline(
                                                &mut self.sidebar.rename_text,
                                            )
                                            .desired_width(140.0),
                                        );
                                        if ui.small_button(tr("Save")).clicked() {
                                            rename_commit = true;
                                        }
                                        if ui.small_button(tr("Cancel")).clicked() {
                                            rename_cancel = true;
                                        }
                                    } else {
                                        let pin_mark = if entry.pinned { "📌 " } else { "" };
                                        let label = format!(
                                            "{pin_mark}{title}  ·  {}",
                                            age_label(entry.updated_at)
                                        );
                                        if ui.selectable_label(selected, label).clicked() {
                                            self.resume_session(entry.id.clone());
                                        }
                                        ui.menu_button("⋯", |ui| {
                                            if ui
                                                .button(if entry.pinned {
                                                    tr("Unpin")
                                                } else {
                                                    tr("Pin")
                                                })
                                                .clicked()
                                            {
                                                pin_session = Some(entry.id.clone());
                                                ui.close();
                                            }
                                            if ui.button(tr("Rename")).clicked() {
                                                begin_rename = Some(entry.id.clone());
                                                ui.close();
                                            }
                                            if ui
                                                .button(if entry.archived {
                                                    tr("Restore")
                                                } else {
                                                    tr("Archive")
                                                })
                                                .clicked()
                                            {
                                                archive_session = Some(entry.id.clone());
                                                ui.close();
                                            }
                                        });
                                    }
                                });
                            }
                        }
                    });
                ui.with_layout(Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.label(theme::text(
                        format!("{} · v{}", tr("this computer"), env!("CARGO_PKG_VERSION")),
                        11.0,
                        text_secondary(),
                    ));
                });
            },
        );
        self.left_open = open;
        if search_contents && !self.sidebar.filter.trim().is_empty() {
            self.request(
                RespKind::SessionsSearch,
                rpc::SESSION_SEARCH,
                json!({"cwd": self.cwd, "query": self.sidebar.filter.trim()}),
            );
        }
        if let Some(id) = begin_rename {
            self.sidebar.begin_rename(&id);
        }
        if rename_cancel {
            self.sidebar.cancel_rename();
        }
        if rename_commit && let Some(params) = self.sidebar.commit_rename() {
            self.request(RespKind::SessionAction, rpc::SESSION_RENAME, params);
        }
        if let Some(id) = pin_session
            && let Some(params) = self.sidebar.toggle_pin_patch(&id)
        {
            self.request(RespKind::SessionAction, rpc::SESSION_PIN, params);
        }
        if let Some(id) = archive_session
            && let Some(params) = self.sidebar.toggle_archive_patch(&id)
        {
            self.request(RespKind::SessionAction, rpc::SESSION_ARCHIVE, params);
        }
    }

    fn right_panel_ui(&mut self, root: &mut egui::Ui) {
        let collapsed = egui::Panel::right("panel_collapsed")
            .exact_size(0.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new());
        let expanded_panel = egui::Panel::right("panel")
            .resizable(true)
            .default_size(340.0)
            .size_range(280.0..=560.0)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(bg_surface())
                    .inner_margin(Margin::same(10)),
            );
        let mut open = self.right_open;
        egui::Panel::show_switched(
            root,
            &mut open,
            collapsed,
            expanded_panel,
            |ui, expanded| {
                if !expanded {
                    return;
                }
                let changes_count = self.changes.files.len();
                ui.horizontal(|ui| {
                    for tab in RightTab::ALL {
                        let label = if tab == RightTab::Changes {
                            format!("{} {changes_count}", tr("Changes"))
                        } else {
                            tab.label().to_string()
                        };
                        if ui.selectable_label(self.side_tab == tab, label).clicked() {
                            self.side_tab = tab;
                        }
                    }
                });
                ui.separator();
                match self.side_tab {
                    RightTab::Changes => self.changes_ui(ui),
                    RightTab::Terminal => self.terminal_ui(ui),
                    RightTab::Files => self.files_ui(ui),
                    RightTab::Editor => self.editor_ui(ui),
                    RightTab::Context => self.context_ui(ui),
                    RightTab::Find => self.find_ui(ui),
                }
            },
        );
        self.right_open = open;
    }

    fn changes_ui(&mut self, ui: &mut egui::Ui) {
        let (added, removed) = self.changes.totals();
        let side_by_side = self.changes.side_by_side;
        ui.horizontal(|ui| {
            ui.label(theme::text(
                format!(
                    "{} · {} {}  +{added} -{removed}",
                    tr("All changes"),
                    self.changes.files.len(),
                    tr("files")
                ),
                12.0,
                text_secondary(),
            ));
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button(if side_by_side {
                        tr("Inline")
                    } else {
                        tr("Side-by-side")
                    })
                    .clicked()
                {
                    self.changes.toggle_layout();
                }
            });
        });
        if self.changes.files.is_empty() {
            ui.add_space(12.0);
            ui.label(theme::text(
                tr("No changes yet. Writes and edits land here."),
                12.0,
                text_secondary(),
            ));
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("changes")
            .show(ui, |ui| {
                let files: Vec<FileChange> = self.changes.files.clone();
                for file in files {
                    let anim_id = egui::Id::unique(("change-card", file.path.clone()));
                    let t = if self.reduce_motion {
                        1.0
                    } else {
                        ui.ctx().animate_bool_with_time(anim_id, true, 0.18)
                    };
                    if t < 1.0 {
                        ui.ctx().request_repaint_after(Duration::from_millis(16));
                    }
                    ui.scope(|ui| {
                        ui.set_opacity(t.clamp(0.0, 1.0));
                        ui.add_space((1.0 - t) * 6.0);
                        Frame::new()
                            .fill(bg_raised())
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let arrow = if file.expanded { "▾" } else { "▸" };
                                    if ui.small_button(arrow).clicked() {
                                        self.changes.toggle(&file.path);
                                    }
                                    ui.label(theme::mono(file.path.clone(), 12.5, text_primary()));
                                    if ui
                                        .small_button(tr("Rewind"))
                                        .on_hover_text(tr(
                                            "Restore the version before the last recorded change",
                                        ))
                                        .clicked()
                                    {
                                        let path = file.path.clone();
                                        self.request(
                                            RespKind::FileRewind,
                                            rpc::FILE_REWIND,
                                            json!({"cwd": self.cwd, "path": path}),
                                        );
                                    }
                                    if ui.small_button(tr("Quote")).clicked() {
                                        let snippet = file
                                            .diff
                                            .lines()
                                            .take(80)
                                            .collect::<Vec<_>>()
                                            .join("\n");
                                        append_quote(
                                            &mut self.input,
                                            &format!("```diff\n{snippet}\n```"),
                                        );
                                    }
                                    ui.with_layout(
                                        Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(theme::mono(
                                                format!("-{}", file.removed),
                                                12.0,
                                                error(),
                                            ));
                                            ui.label(theme::mono(
                                                format!("+{}", file.added),
                                                12.0,
                                                success(),
                                            ));
                                        },
                                    );
                                });
                                if file.expanded {
                                    if side_by_side {
                                        let mut left: Vec<(String, Color32)> = Vec::new();
                                        let mut right: Vec<(String, Color32)> = Vec::new();
                                        for line in file.diff.lines() {
                                            if line.starts_with("--- ") || line.starts_with("+++ ")
                                            {
                                                continue;
                                            }
                                            if line.starts_with('-') {
                                                left.push((line.to_string(), error()));
                                            } else if line.starts_with('+') {
                                                right.push((line.to_string(), success()));
                                            } else {
                                                left.push((line.to_string(), text_secondary()));
                                                right.push((line.to_string(), text_secondary()));
                                            }
                                            if left.len() > 200 && right.len() > 200 {
                                                break;
                                            }
                                        }
                                        ui.columns(2, |columns| {
                                            for row in 0..left.len().max(right.len()).min(200) {
                                                if let Some((line, color)) = left.get(row) {
                                                    columns[0].label(theme::mono(
                                                        line.clone(),
                                                        11.5,
                                                        *color,
                                                    ));
                                                }
                                                if let Some((line, color)) = right.get(row) {
                                                    columns[1].label(theme::mono(
                                                        line.clone(),
                                                        11.5,
                                                        *color,
                                                    ));
                                                }
                                            }
                                        });
                                    } else {
                                        let mut shown = 0;
                                        for line in file.diff.lines() {
                                            if line.starts_with("--- ") || line.starts_with("+++ ")
                                            {
                                                continue;
                                            }
                                            shown += 1;
                                            if shown > 200 {
                                                ui.label(theme::text(
                                                    tr("… more diff lines"),
                                                    11.0,
                                                    text_secondary(),
                                                ));
                                                break;
                                            }
                                            let color = if line.starts_with('+') {
                                                success()
                                            } else if line.starts_with('-') {
                                                error()
                                            } else if line.starts_with("@@") {
                                                info()
                                            } else {
                                                text_secondary()
                                            };
                                            ui.label(theme::mono(line.to_string(), 12.0, color));
                                        }
                                    }
                                }
                            });
                    });
                    ui.add_space(6.0);
                }
            });
    }

    fn terminal_ui(&mut self, ui: &mut egui::Ui) {
        if self.terminal.entries.is_empty() {
            ui.add_space(12.0);
            ui.label(theme::text(
                tr("No commands yet. run_command output lands here."),
                12.0,
                text_secondary(),
            ));
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("terminal")
            .show(ui, |ui| {
                for entry in &self.terminal.entries {
                    Frame::new()
                        .fill(bg_raised())
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.label(theme::mono(
                                format!("$ {}", entry.command),
                                12.5,
                                text_primary(),
                            ));
                            match entry.status_label() {
                                None => {
                                    ui.label(theme::text(tr("running…"), 12.0, warning()));
                                }
                                Some(label) => {
                                    let color = if entry.ok == Some(true) {
                                        success()
                                    } else {
                                        error()
                                    };
                                    ui.label(theme::text(label, 12.0, color));
                                }
                            }
                            if let Some(output) = &entry.output {
                                let mut job = theme::mono(output.clone(), 12.0, text_secondary());
                                job.wrap.max_width = ui.available_width();
                                ui.label(job);
                            }
                        });
                    ui.add_space(6.0);
                }
            });
    }

    fn files_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button(tr("Refresh")).clicked() {
                self.call_read("list_files", json!({"depth": 3}), RespKind::FilesList);
            }
            ui.label(theme::text(
                format!("{} files", self.files.entries.len()),
                12.0,
                text_secondary(),
            ));
        });
        if let Some(preview) = self.files.preview.clone() {
            let mut open_editor = false;
            Frame::new()
                .fill(bg_raised())
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(theme::mono(preview.path.clone(), 12.0, accent2()));
                        if ui.small_button(tr("Edit")).clicked() {
                            open_editor = true;
                        }
                    });
                    let mut job = theme::mono(preview.content.clone(), 12.0, text_primary());
                    job.wrap.max_width = ui.available_width();
                    ui.label(job);
                });
            if open_editor {
                let path = preview.path.clone();
                self.request(
                    RespKind::FileRead,
                    rpc::FILE_READ,
                    json!({"cwd": self.cwd, "path": path}),
                );
                self.side_tab = RightTab::Editor;
                self.right_open = true;
            }
            ui.add_space(6.0);
        }
        if self.files.entries.is_empty() {
            ui.label(theme::text(
                tr("Press Refresh to list the workspace."),
                12.0,
                text_secondary(),
            ));
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("files")
            .show(ui, |ui| {
                let rows = self.files.visible_rows();
                for row in rows {
                    match row {
                        TreeRow::Dir {
                            path,
                            name,
                            depth,
                            expanded,
                        } => {
                            let label = format!(
                                "{}{} {name}",
                                "  ".repeat(depth),
                                if expanded { "▾" } else { "▸" }
                            );
                            if ui
                                .selectable_label(false, theme::mono(label, 12.0, accent2()))
                                .clicked()
                            {
                                self.files.toggle_dir(&path);
                            }
                        }
                        TreeRow::File { path, name, depth } => {
                            let label = format!("{}{name}", "  ".repeat(depth));
                            if ui
                                .selectable_label(false, theme::mono(label, 12.0, text_primary()))
                                .clicked()
                            {
                                self.call_read(
                                    "read_file",
                                    json!({"path": path, "start_line": 1, "limit": 200}),
                                    RespKind::FilesPreview { path },
                                );
                            }
                        }
                    }
                }
            });
    }

    fn editor_ui(&mut self, ui: &mut egui::Ui) {
        let Some(file) = self.editor.open.clone() else {
            ui.label(theme::text(
                tr("Open a file from the Files panel."),
                12.0,
                text_secondary(),
            ));
            return;
        };
        ui.horizontal(|ui| {
            ui.label(theme::mono(file.path.clone(), 12.5, accent2()));
            if self.editor.dirty() {
                ui.label(theme::text("●", 11.0, warning()));
            }
        });
        ui.horizontal(|ui| {
            if ui.button(tr("Save")).clicked()
                && let Some(params) = self.editor.begin_save(&self.cwd)
            {
                self.request(RespKind::FileSaved, rpc::FILE_WRITE, params);
            }
            if ui.button(tr("Open in editor")).clicked() {
                let path = Path::new(&self.cwd).join(&file.path);
                match open_in_external_editor(&path) {
                    Ok(()) => self.notice(tr("Opened in editor")),
                    Err(error) => self.editor.set_error(error),
                }
            }
            if ui.button(tr("Revert")).clicked() {
                self.editor.revert();
                save_editor_draft(&self.data_dir, &self.editor);
            }
        });
        if let Some(err) = &self.editor.error {
            ui.label(theme::text(err.clone(), 11.0, error()));
        }
        let mut draft = file.draft.clone();
        let response = ui.add(
            egui::TextEdit::multiline(&mut draft)
                .code_editor()
                .desired_rows(24)
                .desired_width(f32::INFINITY),
        );
        let changed = response.changed();
        if changed && let Some(open) = self.editor.open.as_mut() {
            open.draft = draft;
        }
        if changed {
            save_editor_draft(&self.data_dir, &self.editor);
        }
        ui.label(theme::text(
            tr("Save checks the file's SHA-256 and refuses stale overwrites."),
            10.5,
            text_secondary(),
        ));
    }

    fn context_ui(&mut self, ui: &mut egui::Ui) {
        let (added, removed) = self.changes.totals();
        let rows = [
            (tr("session"), self.session_id.clone()),
            (tr("cwd"), self.cwd.clone()),
            (tr("model"), self.model.clone()),
            (tr("mode"), self.mode.clone()),
            (tr("context"), format!("~{}%", self.context_percent())),
            (
                tr("changes"),
                format!(
                    "{} {} +{added} -{removed}",
                    self.changes.files.len(),
                    tr("files")
                ),
            ),
        ];
        for (label, value) in rows {
            ui.horizontal(|ui| {
                ui.label(theme::text(format!("{label:<8}"), 12.0, text_secondary()));
                ui.label(theme::mono(value, 12.0, text_primary()));
            });
        }
        if self.usage.available {
            ui.add_space(6.0);
            ui.label(theme::bold(tr("Context breakdown"), 12.0, text_primary()));
            let cost = self
                .usage
                .cost
                .map(|cost| format!("${cost:.4}"))
                .unwrap_or_else(|| "—".to_string());
            for (label, value) in [
                (tr("Input"), self.usage.input_tokens.to_string()),
                (tr("Output"), self.usage.output_tokens.to_string()),
                (tr("Cached"), self.usage.cached_tokens.to_string()),
                (tr("Cost"), cost),
                (tr("Tools"), self.usage.tools_tokens.to_string()),
                (tr("Summary"), self.usage.summary_tokens.to_string()),
                (tr("messages"), self.usage.messages.to_string()),
            ] {
                ui.horizontal(|ui| {
                    ui.label(theme::text(format!("{label:<8}"), 12.0, text_secondary()));
                    ui.label(theme::mono(value, 12.0, text_primary()));
                });
            }
        }
        if self.todos.total() > 0 {
            ui.add_space(6.0);
            ui.label(theme::bold(tr("Todos"), 12.0, text_primary()));
            for item in &self.todos.items {
                let mark = match item.status.as_str() {
                    "completed" => "☑",
                    "in_progress" => "◐",
                    _ => "☐",
                };
                ui.label(theme::text(
                    format!("{mark} {}", item.content),
                    12.0,
                    if item.status == "completed" {
                        text_secondary()
                    } else {
                        text_primary()
                    },
                ));
            }
        }
        if self.verification.total() > 0 {
            ui.add_space(6.0);
            ui.label(theme::bold(tr("Verification"), 12.0, text_primary()));
            for (command, ok) in &self.verification.checks {
                ui.label(theme::mono(
                    format!(
                        "{} {} · {command}",
                        if *ok { "✓" } else { "✗" },
                        if *ok { tr("passed") } else { tr("failed") }
                    ),
                    11.5,
                    if *ok { success() } else { error() },
                ));
            }
        }
        ui.add_space(6.0);
        if ui.button(tr("Compact now")).clicked() && !self.session_id.is_empty() {
            self.request(
                RespKind::Compact,
                rpc::SESSION_COMPACT,
                json!({"session_id": self.session_id}),
            );
        }
    }

    fn find_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.find.query)
                    .hint_text(tr("Search files"))
                    .desired_width(160.0),
            );
            if ui.button("Find").clicked() && !self.find.query.trim().is_empty() {
                let query = self.find.query.trim().to_string();
                self.call_read("grep", json!({"query": query}), RespKind::FindResults);
            }
        });
        if let Some(preview) = &self.find.preview {
            Frame::new()
                .fill(bg_raised())
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.label(theme::mono(preview.path.clone(), 12.0, accent2()));
                    let mut job = theme::mono(preview.content.clone(), 12.0, text_primary());
                    job.wrap.max_width = ui.available_width();
                    ui.label(job);
                });
            ui.add_space(6.0);
        }
        if self.find.hits.is_empty() {
            ui.label(theme::text(
                tr("Type a word and press Find."),
                12.0,
                text_secondary(),
            ));
            return;
        }
        egui::ScrollArea::vertical().id_salt("find").show(ui, |ui| {
            let groups: Vec<(String, Vec<FindHit>)> = self
                .find
                .grouped()
                .into_iter()
                .map(|(path, hits)| (path.to_string(), hits.into_iter().cloned().collect()))
                .collect();
            for (path, hits) in groups {
                ui.label(theme::bold(path.clone(), 12.0, accent2()));
                for hit in hits {
                    let label = format!("{:>4}  {}", hit.line, hit.text);
                    if ui
                        .selectable_label(false, theme::mono(label, 12.0, text_primary()))
                        .clicked()
                    {
                        let start = hit.line.saturating_sub(6).max(1);
                        self.call_read(
                            "read_file",
                            json!({"path": hit.path, "start_line": start, "limit": 24}),
                            RespKind::FindPreview { path: hit.path },
                        );
                    }
                }
                ui.add_space(4.0);
            }
        });
    }

    fn tool_card_ui(&mut self, ui: &mut egui::Ui, card: &Card) {
        let Card::Tool {
            call_id,
            tool,
            preview,
            input,
            ok,
            output,
            full_output,
            duration_ms,
        } = card
        else {
            return;
        };
        let expanded = self.timeline.tool_expanded(call_id);
        let shows_output = self.timeline.tool_shows_output(call_id);
        Frame::new()
            .fill(bg_surface())
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let dot_color = match ok {
                        Some(true) => success(),
                        Some(false) => error(),
                        None => self.pulse_color(),
                    };
                    ui.label(theme::text("●", 12.0, dot_color));
                    ui.label(theme::mono(tool.clone(), 12.0, text_primary()));
                    ui.label(theme::mono(preview.clone(), 12.0, text_secondary()));
                    if let Some(ms) = duration_ms {
                        ui.label(theme::mono(format!("{ms} ms"), 10.5, text_secondary()));
                    }
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button(if expanded { "▾" } else { "▸" }).clicked() {
                            self.timeline.toggle_tool(call_id);
                        }
                    });
                });
                if expanded {
                    ui.horizontal(|ui| {
                        if ui.selectable_label(shows_output, tr("Output")).clicked() {
                            self.timeline.set_tool_view(call_id, true);
                        }
                        if ui.selectable_label(!shows_output, tr("Input")).clicked() {
                            self.timeline.set_tool_view(call_id, false);
                        }
                    });
                    let body = if shows_output {
                        full_output
                            .clone()
                            .or_else(|| output.clone())
                            .unwrap_or_default()
                    } else {
                        input.clone()
                    };
                    let mut job = theme::mono(body, 11.5, text_secondary());
                    job.wrap.max_width = ui.available_width();
                    ui.label(job);
                } else if let Some(line) = output
                    && !line.is_empty()
                {
                    ui.label(theme::mono(line.clone(), 11.5, text_secondary()));
                }
            });
        ui.add_space(4.0);
    }

    fn timeline_ui(&mut self, ui: &mut egui::Ui) {
        if self.timeline.cards.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(40.0);
                let (glow_rect, _) =
                    ui.allocate_exact_size(egui::vec2(120.0, 120.0), egui::Sense::hover());
                let t = if self.reduce_motion {
                    0.4
                } else {
                    theme::pulse(self.started.elapsed().as_secs_f32() / 1.4)
                };
                let alpha = 14 + (t * 34.0) as u8;
                ui.painter().circle_filled(
                    glow_rect.center(),
                    54.0 + 6.0 * t,
                    Color32::from_rgba_unmultiplied(0xE8, 0x77, 0x22, alpha),
                );
                ui.put(
                    glow_rect.shrink(12.0),
                    egui::Image::new(egui::include_image!("../../../assets/logo.png"))
                        .fit_to_exact_size(egui::vec2(96.0, 96.0)),
                );
                ui.add_space(8.0);
                ui.label(theme::bold("Apatra", 22.0, accent()));
                ui.label(theme::text(
                    tr("Ask for follow-up changes…  Type below and press Enter."),
                    13.0,
                    text_secondary(),
                ));
                ui.add_space(8.0);
                if ui.button(tr("New task")).clicked() {
                    self.new_task();
                }
            });
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("timeline")
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let cards = self.timeline.cards.clone();
                let last_user_index = cards
                    .iter()
                    .rposition(|card| matches!(card, Card::User { .. }));
                let (added, removed) = self.changes.totals();
                let first_change = self.changes.files.first().map(|f| f.path.clone());
                let mut index = 0;
                while index < cards.len() {
                    let card = &cards[index];
                    if let Some((_, end)) = tool_runs(&cards)
                        .into_iter()
                        .find(|(start, _)| *start == index)
                    {
                        let run_len = end - index;
                        let anim_id = egui::Id::unique(("timeline-card", index, "tool"));
                        let t = if self.reduce_motion {
                            1.0
                        } else {
                            ui.ctx().animate_bool_with_time(anim_id, true, 0.18)
                        };
                        if t < 1.0 {
                            ui.ctx().request_repaint_after(Duration::from_millis(16));
                        }
                        ui.scope(|ui| {
                            ui.set_opacity(t.clamp(0.0, 1.0));
                            ui.add_space((1.0 - t) * 8.0);
                            if run_len > 1 {
                                Frame::new()
                                    .fill(bg_surface())
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::same(8))
                                    .show(ui, |ui| {
                                        ui.label(theme::text(
                                            format!("{run_len} {}", tr("tool calls")),
                                            11.0,
                                            text_secondary(),
                                        ));
                                        for tool_card in cards.iter().take(end).skip(index) {
                                            self.tool_card_ui(ui, tool_card);
                                        }
                                    });
                                ui.add_space(4.0);
                            } else {
                                self.tool_card_ui(ui, card);
                            }
                        });
                        index = end;
                        continue;
                    }
                    let kind = match card {
                        Card::User { .. } => "user",
                        Card::Assistant { .. } => "assistant",
                        Card::Tool { .. } => "tool",
                        Card::Notice { .. } => "notice",
                        Card::Thinking { .. } => "thinking",
                    };
                    let anim_id = egui::Id::unique(("timeline-card", index, kind));
                    let t = if self.reduce_motion {
                        1.0
                    } else {
                        ui.ctx().animate_bool_with_time(anim_id, true, 0.18)
                    };
                    if t < 1.0 {
                        ui.ctx().request_repaint_after(Duration::from_millis(16));
                    }
                    ui.scope(|ui| {
                        ui.set_opacity(t.clamp(0.0, 1.0));
                        ui.add_space((1.0 - t) * 8.0);
                        match card {
                            Card::User { text } => {
                                ui.with_layout(Layout::right_to_left(egui::Align::TOP), |ui| {
                                    Frame::new()
                                        .fill(bg_raised())
                                        .corner_radius(CornerRadius::same(12))
                                        .inner_margin(Margin::same(10))
                                        .show(ui, |ui| {
                                            let mut job =
                                                theme::text(text.clone(), 13.0, text_primary());
                                            job.wrap.max_width = 460.0;
                                            ui.label(job);
                                            ui.horizontal(|ui| {
                                                if ui.small_button(tr("Copy")).clicked() {
                                                    ui.ctx().copy_text(text.clone());
                                                }
                                                if ui.small_button(tr("Quote")).clicked() {
                                                    append_quote(&mut self.input, text);
                                                }
                                                if last_user_index == Some(index) && !self.running {
                                                    if ui.small_button(tr("Retry")).clicked() {
                                                        self.start_turn_text(text.clone());
                                                    }
                                                    if ui.small_button(tr("Edit")).clicked() {
                                                        self.input = text.clone();
                                                    }
                                                }
                                            });
                                        });
                                });
                            }
                            Card::Assistant {
                                text,
                                steps,
                                elapsed_ms,
                            } => {
                                Frame::new()
                                    .fill(bg_surface())
                                    .stroke(Stroke::new(1.0, bg_raised()))
                                    .corner_radius(CornerRadius::same(12))
                                    .inner_margin(Margin::same(12))
                                    .show(ui, |ui| {
                                        let header = match elapsed_ms {
                                            Some(ms) => format!(
                                                "{} {steps} {} · {:.1}s",
                                                tr("Ran"),
                                                tr("steps"),
                                                *ms as f32 / 1000.0
                                            ),
                                            None => {
                                                format!("{} {steps} {}", tr("Ran"), tr("steps"))
                                            }
                                        };
                                        ui.label(theme::text(header, 11.5, text_secondary()));
                                        markdown_ui(ui, text);
                                        ui.horizontal(|ui| {
                                            if ui.small_button(tr("Copy")).clicked() {
                                                ui.ctx().copy_text(text.clone());
                                            }
                                            if ui.small_button(tr("Quote")).clicked() {
                                                append_quote(&mut self.input, text);
                                            }
                                            if ui.small_button(tr("Save answer")).clicked()
                                                && let Some(path) = rfd::FileDialog::new()
                                                    .set_file_name("answer.md")
                                                    .save_file()
                                            {
                                                let _ = std::fs::write(path, text.as_bytes());
                                            }
                                        });
                                        if !self.changes.files.is_empty() {
                                            let label = format!(
                                                "{} {}  +{added} -{removed}  ›",
                                                self.changes.files.len(),
                                                tr("changed files")
                                            );
                                            if ui.link(label).clicked() {
                                                self.side_tab = RightTab::Changes;
                                                self.right_open = true;
                                                if let Some(path) = first_change.clone() {
                                                    self.changes.focus(path);
                                                }
                                            }
                                        }
                                    });
                                ui.add_space(8.0);
                            }
                            Card::Tool { .. } => {}
                            Card::Notice { text } => {
                                ui.label(theme::text(format!("· {text}"), 12.0, text_secondary()));
                            }
                            Card::Thinking { text, expanded } => {
                                Frame::new()
                                    .fill(bg_surface())
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::same(8))
                                    .show(ui, |ui| {
                                        let label = format!(
                                            "{} {}",
                                            tr("Thinking"),
                                            if *expanded { "▾" } else { "▸" }
                                        );
                                        if ui.small_button(label).clicked() {
                                            self.timeline.toggle_thinking(index);
                                        }
                                        if *expanded {
                                            let mut job =
                                                theme::text(text.clone(), 12.0, text_secondary());
                                            job.wrap.max_width = ui.available_width();
                                            ui.label(job);
                                        } else {
                                            let preview: String = text
                                                .split_whitespace()
                                                .collect::<Vec<_>>()
                                                .join(" ")
                                                .chars()
                                                .take(90)
                                                .collect();
                                            ui.label(theme::text(preview, 11.5, text_secondary()));
                                        }
                                    });
                                ui.add_space(4.0);
                            }
                        }
                    });
                    index += 1;
                }
            });
    }

    fn approval_ui(&mut self, ui: &mut egui::Ui, request: &ApprovalRequest) {
        Frame::new()
            .fill(bg_surface())
            .stroke(Stroke::new(1.5, self.pulse_color()))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.label(theme::bold(
                    format!("{} · {}", tr("approval needed"), request.tool),
                    13.0,
                    accent2(),
                ));
                ui.label(theme::text(request.summary.clone(), 12.5, text_primary()));
                if let Some(diff) = &request.diff {
                    let mut shown = 0;
                    for line in diff.lines() {
                        if line.starts_with("--- ") || line.starts_with("+++ ") {
                            continue;
                        }
                        shown += 1;
                        if shown > 12 {
                            break;
                        }
                        let color = if line.starts_with('+') {
                            success()
                        } else if line.starts_with('-') {
                            error()
                        } else {
                            text_secondary()
                        };
                        let mut job = theme::mono(line.to_string(), 12.0, color);
                        job.wrap.max_width = ui.available_width();
                        ui.label(job);
                    }
                }
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::Button::new(theme::bold(
                                format!("{} (y)", tr("Allow once")),
                                12.0,
                                bg_base(),
                            ))
                            .fill(accent()),
                        )
                        .clicked()
                    {
                        self.answer_approval('y');
                    }
                    if ui.button(format!("{} (a)", tr("Allow session"))).clicked() {
                        self.answer_approval('a');
                    }
                    if ui.button(format!("{} (n)", tr("Deny"))).clicked() {
                        self.answer_approval('n');
                    }
                });
            });
    }

    fn question_ui(&mut self, ui: &mut egui::Ui, request: &QuestionRequest) {
        Frame::new()
            .fill(bg_surface())
            .stroke(Stroke::new(1.0, warning()))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.label(theme::bold(tr("Question"), 13.0, warning()));
                ui.label(theme::text(request.question.clone(), 13.0, text_primary()));
                ui.add_space(6.0);
                let mut chosen: Option<Option<String>> = None;
                for option in &request.options {
                    let recommended = request.recommended.as_deref() == Some(option.as_str());
                    let label = if recommended {
                        format!("{option} · {}", tr("recommended"))
                    } else {
                        option.clone()
                    };
                    if ui.button(label).clicked() {
                        chosen = Some(Some(option.clone()));
                    }
                }
                if ui.button(tr("Skip")).clicked() {
                    chosen = Some(None);
                }
                if let Some(answer) = chosen {
                    self.answer_question(answer);
                }
            });
    }

    fn answer_question(&mut self, answer: Option<String>) {
        if let Some(request) = self.pending_question.take() {
            self.request(
                RespKind::Plain,
                rpc::QUESTION_RESPOND,
                json!({"question_id": request.question_id, "answer": answer}),
            );
        }
    }

    fn composer_ui(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        if !self.subagents.cards.is_empty() {
            let cards = self.subagents.cards.clone();
            let mut clear_finished = false;
            let mut cancel_subagent: Option<(String, u32)> = None;
            let mut dismiss_subagent: Option<(String, u32)> = None;
            Frame::new()
                .fill(bg_surface())
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(theme::text(tr("Subagents"), 11.0, text_secondary()));
                        if cards.iter().any(|card| !card.running())
                            && ui.small_button(tr("Clear finished")).clicked()
                        {
                            clear_finished = true;
                        }
                    });
                    for card in &cards {
                        ui.horizontal_wrapped(|ui| {
                            let status_color = if card.running() {
                                accent()
                            } else if card.status == "error" || card.status == "cancelled" {
                                warning()
                            } else {
                                success()
                            };
                            ui.label(theme::mono(card.label(), 11.5, text_secondary()));
                            ui.label(theme::mono(card.model.clone(), 11.5, text_secondary()));
                            ui.label(theme::text(tr(&card.status), 11.5, status_color));
                            if card.running() {
                                if ui.small_button(tr("Cancel")).clicked() {
                                    cancel_subagent = Some((card.call_id.clone(), card.index));
                                }
                            } else {
                                if !card.detail.is_empty() {
                                    let preview: String = card.detail.chars().take(80).collect();
                                    ui.label(theme::text(preview, 11.0, text_primary()));
                                }
                                if ui.small_button("✕").clicked() {
                                    dismiss_subagent = Some((card.call_id.clone(), card.index));
                                }
                            }
                        });
                    }
                    if clear_finished {
                        self.subagents.clear_finished();
                    }
                    if let Some((call_id, index)) = dismiss_subagent {
                        self.subagents.dismiss(&call_id, index);
                    }
                    if let Some((call_id, index)) = cancel_subagent {
                        self.request(
                            RespKind::Plain,
                            rpc::SUBAGENT_CANCEL,
                            json!({"call_id": call_id, "index": index}),
                        );
                    }
                });
            ui.add_space(4.0);
        }
        if self.goal_active && !self.goal_message.is_empty() {
            Frame::new()
                .fill(theme::accent_soft())
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(theme::text(format!("🎯 {}", tr("Goal")), 11.5, accent()));
                        ui.label(theme::text(
                            self.goal_message.chars().take(70).collect::<String>(),
                            11.5,
                            text_primary(),
                        ));
                        ui.label(theme::mono(
                            format!("{}/{}", self.goal_turns, self.goal_max_turns),
                            11.0,
                            text_secondary(),
                        ));
                    });
                });
            ui.add_space(4.0);
        }
        if !self.queue.items.is_empty() {
            let items = self.queue.items.clone();
            let editing = self.queue.editing_id.clone();
            let running = self.running;
            let session_id = self.session_id.clone();
            Frame::new()
                .fill(bg_surface())
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.label(theme::text(
                        format!("{} ({})", tr("Queued"), items.len()),
                        11.0,
                        text_secondary(),
                    ));
                    let mut move_item: Option<(String, i32)> = None;
                    let mut edit_item: Option<String> = None;
                    let mut commit_edit = false;
                    let mut cancel_edit = false;
                    let mut remove_item: Option<String> = None;
                    let mut send_item: Option<String> = None;
                    let count = items.len();
                    for (index, item) in items.iter().enumerate() {
                        let is_editing = editing.as_deref() == Some(item.id.as_str());
                        ui.horizontal(|ui| {
                            if is_editing {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.queue.draft)
                                        .desired_width(240.0),
                                );
                                if ui.small_button(tr("Save")).clicked() {
                                    commit_edit = true;
                                }
                                if ui.small_button(tr("Cancel")).clicked() {
                                    cancel_edit = true;
                                }
                            } else {
                                ui.label(theme::text(
                                    item.content.chars().take(70).collect::<String>(),
                                    12.0,
                                    text_primary(),
                                ));
                                if index > 0 && ui.small_button("↑").clicked() {
                                    move_item = Some((item.id.clone(), -1));
                                }
                                if index + 1 < count && ui.small_button("↓").clicked() {
                                    move_item = Some((item.id.clone(), 1));
                                }
                                if ui.small_button(tr("Edit")).clicked() {
                                    edit_item = Some(item.id.clone());
                                }
                                if !running && ui.small_button(tr("Send now")).clicked() {
                                    send_item = Some(item.id.clone());
                                }
                                if ui.small_button(tr("Remove")).clicked() {
                                    remove_item = Some(item.id.clone());
                                }
                            }
                        });
                    }
                    if session_id.is_empty() {
                        return;
                    }
                    if let Some(id) = edit_item {
                        self.queue.begin_edit(&id);
                    }
                    if cancel_edit {
                        self.queue.cancel_edit();
                    }
                    if commit_edit && let Some(params) = self.queue.edit_patch(&session_id) {
                        self.request(RespKind::QueueChanged, rpc::QUEUE_UPDATE, params);
                    }
                    if let Some((id, delta)) = move_item
                        && let Some(params) = self.queue.move_patch(&session_id, &id, delta)
                    {
                        self.request(RespKind::QueueChanged, rpc::QUEUE_REORDER, params);
                    }
                    if let Some(id) = remove_item {
                        let params = self.queue.remove_params(&session_id, &id);
                        self.request(RespKind::QueueChanged, rpc::QUEUE_REMOVE, params);
                    }
                    if let Some(id) = send_item {
                        let params = self.queue.send_now_params(&session_id, &id);
                        self.request(RespKind::QueueSent, rpc::QUEUE_SEND_NOW, params);
                    }
                });
            ui.add_space(4.0);
        }
        if !self.attached.is_empty() {
            ui.horizontal_wrapped(|ui| {
                let mut remove = None;
                let mut open_preview = None;
                for (index, path) in self.attached.iter().enumerate() {
                    let name = Path::new(path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(path)
                        .to_string();
                    let shown: String = if name.chars().count() > 24 {
                        format!("{}…", name.chars().take(23).collect::<String>())
                    } else {
                        name
                    };
                    let size = std::fs::metadata(path).ok().map(|meta| meta.len());
                    let label = match size {
                        Some(bytes) if bytes >= 1024 => {
                            format!("{shown} · {:.1} KB", bytes as f64 / 1024.0)
                        }
                        Some(bytes) => format!("{shown} · {bytes} B"),
                        None => shown,
                    };
                    let is_png = path.to_ascii_lowercase().ends_with(".png");
                    if ui.small_button(label).on_hover_text(path.clone()).clicked() && is_png {
                        open_preview = Some(path.clone());
                    }
                    if ui.small_button("✕").on_hover_text(tr("Remove")).clicked() {
                        remove = Some(index);
                    }
                }
                if let Some(index) = remove {
                    self.attached.remove(index);
                }
                if let Some(path) = open_preview {
                    match std::fs::read(&path) {
                        Ok(bytes) => {
                            self.image_preview = Some(ImagePreview {
                                path,
                                bytes: Arc::from(bytes),
                                zoom: 1.0,
                            });
                        }
                        Err(error) => self.notice(format!("{}: {error}", tr("error"))),
                    }
                }
            });
        }
        let mut composer_focused = false;
        Frame::new()
            .fill(bg_surface())
            .stroke(Stroke::new(1.0, bg_raised()))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let composer_input = ui.add(
                        egui::TextEdit::multiline(&mut self.input)
                            .hint_text(tr("Ask for follow-up changes…"))
                            .desired_rows(2)
                            .desired_width((ui.available_width() - 70.0).max(120.0))
                            .frame(Frame::new()),
                    );
                    composer_focused = composer_input.has_focus();
                    ui.vertical(|ui| {
                        if ui
                            .small_button("📎")
                            .on_hover_text(tr("Attach a file"))
                            .clicked()
                            && let Some(paths) = rfd::FileDialog::new().pick_files()
                        {
                            for path in paths {
                                let path = path.display().to_string();
                                if !self.attached.contains(&path) {
                                    self.attached.push(path);
                                }
                            }
                        }
                        if self.running {
                            if ui
                                .add(
                                    egui::Button::new(theme::bold("■", 15.0, bg_base()))
                                        .fill(error()),
                                )
                                .on_hover_text(tr("Stop (Esc)"))
                                .clicked()
                            {
                                self.stop_turn();
                            }
                        } else if ui
                            .add(
                                egui::Button::new(theme::bold("↑", 15.0, bg_base())).fill(accent()),
                            )
                            .on_hover_text(tr("Send (Enter)"))
                            .clicked()
                        {
                            self.send_prompt();
                        }
                    });
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(theme::text("✦", 12.0, accent2()));
                    ui.label(theme::mono(self.model.clone(), 12.0, text_primary()))
                        .on_hover_text(tr("Model (APATRACODE_MODEL)"));
                    ui.add(
                        egui::ProgressBar::new(self.context_percent() as f32 / 100.0)
                            .desired_width(72.0),
                    );
                    if self.todos.total() > 0 {
                        ui.label(theme::text(
                            format!("☑ {}/{}", self.todos.completed(), self.todos.total()),
                            11.5,
                            text_secondary(),
                        ));
                    }
                    let permission_label = tr(match self.permission.as_str() {
                        "guard" => "Guard",
                        "blaze" => "Blaze",
                        _ => "Forge",
                    });
                    let permission_color = if self.permission == "blaze" {
                        warning()
                    } else {
                        text_secondary()
                    };
                    if ui
                        .add(egui::Button::new(theme::text(
                            format!("🛡 {permission_label}"),
                            12.0,
                            permission_color,
                        )))
                        .on_hover_text(tr("Permission preset"))
                        .clicked()
                    {
                        self.cycle_permission();
                    }
                    if self.permission == "blaze" {
                        ui.label(theme::text(
                            format!("⚠ {}", tr("Blaze — all tools run without asking")),
                            10.0,
                            warning(),
                        ));
                    }
                    let mode_label = if self.mode == "spark" {
                        format!("⚖ {}", tr("Spark"))
                    } else {
                        format!("⚖ {}", tr("Inferno"))
                    };
                    if ui
                        .add(
                            egui::Button::new(theme::mono(mode_label, 12.0, accent()))
                                .fill(theme::accent_soft()),
                        )
                        .clicked()
                    {
                        self.toggle_mode();
                    }
                    let current_agent = self.agents.current.clone();
                    let available_agents = self.agents.available.clone();
                    let agent_label = current_agent.clone().unwrap_or_else(|| tr("Default agent"));
                    let mut chosen_agent: Option<Option<String>> = None;
                    egui::ComboBox::from_id_salt("composer_agent")
                        .selected_text(theme::mono(
                            format!("👤 {agent_label}"),
                            12.0,
                            text_secondary(),
                        ))
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(current_agent.is_none(), tr("Default agent"))
                                .clicked()
                            {
                                chosen_agent = Some(None);
                            }
                            for name in &available_agents {
                                if ui
                                    .selectable_label(
                                        current_agent.as_deref() == Some(name.as_str()),
                                        name.clone(),
                                    )
                                    .clicked()
                                {
                                    chosen_agent = Some(Some(name.clone()));
                                }
                            }
                        });
                    if let Some(agent) = chosen_agent
                        && !self.session_id.is_empty()
                    {
                        let params = self.agents.set_params(&self.session_id, agent.as_deref());
                        self.request(RespKind::AgentSet, rpc::SESSION_SET_AGENT, params);
                    }
                    if ui
                        .small_button("📁")
                        .on_hover_text(self.cwd.clone())
                        .clicked()
                    {
                        ctx.copy_text(self.cwd.clone());
                    }
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(branch) = self.branch.clone() {
                            ui.label(theme::mono(format!("⑂ {branch}"), 12.0, text_secondary()));
                        }
                    });
                });
            });
        let (enter, shift) = ctx.input(|i| (i.key_pressed(egui::Key::Enter), i.modifiers.shift));
        if enter && !shift && composer_focused {
            self.send_prompt();
        }
    }

    fn provider_modal(&mut self, ctx: &egui::Context) {
        if self.settings.provider_form.is_none() {
            return;
        }
        let form_title = if self
            .settings
            .provider_form
            .as_ref()
            .is_some_and(|form| form.original_id.is_some())
        {
            tr("Edit")
        } else {
            tr("Add provider")
        };
        let mut save = false;
        let mut cancel = false;
        egui::Window::new(form_title)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                if let Some(form) = &mut self.settings.provider_form {
                    ui.horizontal(|ui| {
                        ui.label(tr("ID"));
                        ui.text_edit_singleline(&mut form.id);
                    });
                    ui.horizontal(|ui| {
                        ui.label(tr("Name"));
                        ui.text_edit_singleline(&mut form.name);
                    });
                    ui.horizontal(|ui| {
                        ui.label(tr("API format"));
                        let selected = if form.service.is_empty() {
                            "openai-compatible".to_string()
                        } else {
                            form.service.clone()
                        };
                        egui::ComboBox::from_id_salt("provider_service_modal")
                            .selected_text(selected)
                            .show_ui(ui, |ui| {
                                for service in
                                    ["anthropic", "gemini", "openrouter", "openai-compatible"]
                                {
                                    ui.selectable_value(
                                        &mut form.service,
                                        service.to_string(),
                                        service,
                                    );
                                }
                            });
                    });
                    ui.horizontal(|ui| {
                        ui.label(tr("Base URL"));
                        ui.text_edit_singleline(&mut form.base_url);
                    });
                    ui.horizontal(|ui| {
                        ui.label(tr("API key"));
                        ui.add(
                            egui::TextEdit::singleline(&mut form.api_key)
                                .password(true)
                                .hint_text(tr("Leave blank to keep existing key")),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label(tr("Proxy"));
                        ui.add(
                            egui::TextEdit::singleline(&mut form.proxy)
                                .hint_text("http://host:port"),
                        );
                    });
                    ui.checkbox(&mut form.enabled, tr("Enabled"));
                    ui.horizontal(|ui| {
                        ui.label(tr("Models (id or id=contextWindow)"));
                        ui.text_edit_singleline(&mut form.models);
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        save = ui.button(tr("Save")).clicked();
                        cancel = ui.button(tr("Cancel")).clicked();
                    });
                }
            });
        if save && let Some(patch) = self.settings.save_provider_form() {
            self.request(RespKind::ConfigSet, rpc::CONFIG_SET, patch);
        }
        if cancel {
            self.settings.provider_form = None;
        }
    }

    fn skill_preview_modal(&mut self, ctx: &egui::Context) {
        let Some((name, content)) = self.settings.skill_preview.clone() else {
            return;
        };
        egui::Window::new(format!("{} · {name}", tr("Preview")))
            .collapsible(false)
            .resizable(true)
            .default_width(560.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(420.0)
                    .show(ui, |ui| {
                        let mut text = theme::mono(content, 12.0, text_primary());
                        text.wrap.max_width = ui.available_width();
                        ui.label(text);
                    });
                ui.separator();
                if ui.button(tr("Close")).clicked() {
                    self.settings.skill_preview = None;
                }
            });
    }

    fn skill_edit_modal(&mut self, ctx: &egui::Context) {
        if self.settings.skill_editor.is_none() {
            return;
        }
        let mut save = false;
        let mut cancel = false;
        egui::Window::new(tr("Edit skill"))
            .collapsible(false)
            .resizable(true)
            .default_width(640.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                if let Some(editor) = &mut self.settings.skill_editor {
                    ui.label(theme::text(
                        format!("{} · {}", editor.name, editor.source),
                        11.0,
                        text_secondary(),
                    ));
                    ui.add(
                        egui::TextEdit::multiline(&mut editor.content)
                            .code_editor()
                            .desired_rows(18)
                            .desired_width(610.0),
                    );
                    ui.separator();
                    ui.horizontal(|ui| {
                        save = ui.button(tr("Save")).clicked();
                        cancel = ui.button(tr("Cancel")).clicked();
                    });
                }
            });
        if save && let Some((name, content)) = self.settings.save_skill_editor() {
            self.request(
                RespKind::SkillSaved,
                rpc::SKILLS_SAVE,
                json!({"cwd": self.cwd, "name": name, "content": content}),
            );
        }
        if cancel {
            self.settings.skill_editor = None;
        }
    }

    fn skill_delete_modal(&mut self, ctx: &egui::Context) {
        if let Some(name) = self.settings.skill_delete_confirm.clone() {
            let mut confirm = false;
            let mut cancel = false;
            egui::Window::new(tr("Delete skill"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(theme::text(
                        format!("{}: {name}", tr("This removes the skill from disk.")),
                        12.0,
                        text_primary(),
                    ));
                    ui.horizontal(|ui| {
                        confirm = ui.button(tr("Delete")).clicked();
                        cancel = ui.button(tr("Cancel")).clicked();
                    });
                });
            if confirm {
                self.settings.skill_delete_confirm = None;
                self.request(
                    RespKind::SkillDeleted,
                    rpc::SKILLS_DELETE,
                    json!({"cwd": self.cwd, "name": name}),
                );
            }
            if cancel {
                self.settings.skill_delete_confirm = None;
            }
        }
        if self.settings.skills_batch_delete_confirm {
            let names = self.settings.selected_skills();
            let mut confirm = false;
            let mut cancel = false;
            egui::Window::new(tr("Delete selected skills?"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(theme::text(
                        format!("{} {}", names.len(), tr("selected")),
                        12.0,
                        text_primary(),
                    ));
                    ui.horizontal(|ui| {
                        confirm = ui.button(tr("Delete")).clicked();
                        cancel = ui.button(tr("Cancel")).clicked();
                    });
                });
            if confirm {
                self.settings.skills_batch_delete_confirm = false;
                for name in names {
                    self.request(
                        RespKind::SkillDeleted,
                        rpc::SKILLS_DELETE,
                        json!({"cwd": self.cwd, "name": name}),
                    );
                }
                self.settings.skill_selected.clear();
            }
            if cancel {
                self.settings.skills_batch_delete_confirm = false;
            }
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.settings_open;
        let mut server_save: Option<(String, Value)> = None;
        let mut provider_test = false;
        let mut reconnect: Option<String> = None;
        let mut approve_server: Option<String> = None;
        let mut edit_server: Option<String> = None;
        let mut remove_server: Option<String> = None;
        let mut sign_in_server: Option<String> = None;
        let mut import_mcp: Option<String> = None;
        let mut edit_provider: Option<String> = None;
        let mut toggle_provider: Option<String> = None;
        let mut make_default: Option<String> = None;
        let mut test_provider: Option<String> = None;
        let mut remove_provider: Option<String> = None;
        let mut save_compaction = false;
        let mut compact_now = false;
        let mut use_skill: Option<String> = None;
        let mut preview_skill: Option<String> = None;
        let mut edit_skill: Option<String> = None;
        let mut toggle_skill: Option<(String, bool)> = None;
        let mut delete_skill: Option<String> = None;
        let mut batch_enable: Option<bool> = None;
        let mut new_theme: Option<&'static str> = None;
        let mut save_log_settings = false;
        let mut clear_log = false;
        let mut export_log = false;
        let mut chosen_model: Option<String> = None;
        let mut new_permission: Option<String> = None;
        let mut new_language: Option<&'static str> = None;
        let mut add_fallback_row = false;
        let mut remove_fallback: Option<usize> = None;
        let mut save_fallback = false;
        let mut save_thinking = false;
        let mut model_thinking_apply: Option<(String, String, String)> = None;
        let mut save_proxy = false;
        let mut add_key_pool = false;
        let mut toggle_key_pool: Option<(String, String)> = None;
        let mut remove_key_pool: Option<(String, String)> = None;
        let mut test_key_pool: Option<(String, String)> = None;
        let mut load_memory = false;
        let mut save_memory = false;
        let mut cancel_memory_edit = false;
        let mut memory_remove: Option<(String, String)> = None;
        let mut toggle_subagents = false;
        let mut load_plugins = false;
        let mut load_automations = false;
        let mut add_automation = false;
        let mut toggle_automation: Option<(String, bool)> = None;
        let mut remove_automation: Option<String> = None;
        egui::Window::new(tr("Settings"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(tr("Search settings"));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.search)
                            .hint_text(tr("proxy, memory, thinking…"))
                            .desired_width(200.0),
                    );
                });
                let searching = !self.settings.search.trim().is_empty();
                let tabs: Vec<SettingsTab> = if searching {
                    self.settings.matching_tabs()
                } else {
                    vec![
                        SettingsTab::Models,
                        SettingsTab::Mcp,
                        SettingsTab::Skills,
                        SettingsTab::General,
                        SettingsTab::Memory,
                        SettingsTab::Automations,
                        SettingsTab::Backup,
                        SettingsTab::Plugins,
                        SettingsTab::Logs,
                    ]
                };
                if searching && tabs.is_empty() {
                    ui.label(theme::text(
                        tr("No matching settings"),
                        11.5,
                        text_secondary(),
                    ));
                }
                ui.horizontal_wrapped(|ui| {
                    for tab in tabs {
                        let label = match tab {
                            SettingsTab::Models => tr("Models"),
                            SettingsTab::Mcp => "MCP".to_string(),
                            SettingsTab::Skills => tr("Skills"),
                            SettingsTab::General => tr("General"),
                            SettingsTab::Memory => tr("Memory"),
                            SettingsTab::Automations => tr("Automations"),
                            SettingsTab::Backup => tr("Backup"),
                            SettingsTab::Plugins => tr("Plugins"),
                            SettingsTab::Logs => tr("Provider logs"),
                        };
                        if ui
                            .selectable_label(self.settings.tab == tab, label)
                            .clicked()
                        {
                            self.settings.tab = tab;
                            if tab == SettingsTab::Memory {
                                load_memory = true;
                            }
                            if tab == SettingsTab::Automations {
                                load_automations = true;
                            }
                            if tab == SettingsTab::Plugins {
                                load_plugins = true;
                            }
                        }
                    }
                });
                ui.separator();
                match self.settings.tab {
                    SettingsTab::Models => {
                        ui.label(theme::bold(tr("Default model"), 13.0, text_primary()));
                        ui.label(theme::mono(
                            self.settings.default_model.clone(),
                            12.0,
                            text_primary(),
                        ));
                        if !self.model_choices.is_empty() {
                            egui::ComboBox::from_id_salt("default_model_picker")
                                .selected_text(self.settings.default_model.clone())
                                .show_ui(ui, |ui| {
                                    for (value, label) in self.model_choices.clone() {
                                        if ui
                                            .selectable_label(
                                                self.settings.default_model == value,
                                                label,
                                            )
                                            .clicked()
                                        {
                                            self.settings.default_model = value.clone();
                                            chosen_model = Some(value);
                                        }
                                    }
                                });
                        }
                        if ui.button(tr("Test")).clicked() {
                            provider_test = true;
                        }
                        if let Some(result) = &self.settings.test_result {
                            let color = if result.ok { success() } else { error() };
                            ui.label(theme::text(result.message.clone(), 12.0, color));
                        }
                        ui.separator();
                        ui.label(theme::bold(tr("Providers"), 13.0, text_primary()));
                        let rows = self.settings.providers.clone();
                        for row in rows {
                            ui.horizontal(|ui| {
                                ui.label(theme::bold(row.name.clone(), 12.0, text_primary()));
                                ui.label(theme::mono(row.id.clone(), 11.0, text_secondary()));
                                ui.label(theme::text(row.service.clone(), 11.0, text_secondary()));
                                let enabled_label = if row.enabled {
                                    tr("Enabled")
                                } else {
                                    tr("Disabled")
                                };
                                if ui.selectable_label(row.enabled, enabled_label).clicked() {
                                    toggle_provider = Some(row.id.clone());
                                }
                                if row.has_key {
                                    ui.label(theme::text(
                                        format!("{} ✓", tr("API key")),
                                        11.0,
                                        success(),
                                    ));
                                }
                            });
                            ui.label(theme::mono(row.base_url.clone(), 11.0, text_secondary()));
                            if !row.models.is_empty() {
                                ui.label(theme::text(
                                    row.models.join(", "),
                                    11.0,
                                    text_secondary(),
                                ));
                            }
                            ui.horizontal(|ui| {
                                if ui.button(tr("Make default")).clicked() {
                                    make_default = Some(row.id.clone());
                                }
                                if ui.button(tr("Test")).clicked() {
                                    test_provider = Some(row.id.clone());
                                }
                                if ui.button(tr("Edit")).clicked() {
                                    edit_provider = Some(row.id.clone());
                                }
                                if ui.button(tr("Remove")).clicked() {
                                    remove_provider = Some(row.id.clone());
                                }
                            });
                        }
                        if ui.button(tr("Add provider")).clicked() {
                            self.settings.open_provider_form();
                        }
                        ui.separator();
                        ui.label(theme::bold(tr("Fallback chain"), 13.0, text_primary()));
                        ui.label(theme::text(
                            tr("Tried in order when the main model fails (max 4)."),
                            11.0,
                            text_secondary(),
                        ));
                        let fallback_providers: Vec<String> = self
                            .settings
                            .providers
                            .iter()
                            .map(|row| row.id.clone())
                            .collect();
                        for index in 0..self.settings.fallback.len() {
                            ui.horizontal(|ui| {
                                let current = self.settings.fallback[index].provider.clone();
                                egui::ComboBox::from_id_salt(("fallback_provider", index))
                                    .selected_text(if current.is_empty() {
                                        tr("Choose provider")
                                    } else {
                                        current
                                    })
                                    .show_ui(ui, |ui| {
                                        for id in &fallback_providers {
                                            ui.selectable_value(
                                                &mut self.settings.fallback[index].provider,
                                                id.clone(),
                                                id.clone(),
                                            );
                                        }
                                    });
                                ui.add(
                                    egui::TextEdit::singleline(
                                        &mut self.settings.fallback[index].model,
                                    )
                                    .hint_text(tr("Model"))
                                    .desired_width(130.0),
                                );
                                if ui.button(tr("Remove")).clicked() {
                                    remove_fallback = Some(index);
                                }
                            });
                        }
                        ui.horizontal(|ui| {
                            if self.settings.fallback.len() < SettingsState::MAX_FALLBACK
                                && ui.button(tr("Add fallback")).clicked()
                            {
                                add_fallback_row = true;
                            }
                            if ui.button(tr("Save fallback")).clicked() {
                                save_fallback = true;
                            }
                        });
                        ui.separator();
                        ui.label(theme::bold(tr("Thinking"), 13.0, text_primary()));
                        ui.horizontal_wrapped(|ui| {
                            let current = self.settings.thinking.clone().unwrap_or_default();
                            let options = [
                                ("", tr("Inherit")),
                                ("off", tr("Off")),
                                ("low", tr("Low")),
                                ("medium", tr("Medium")),
                                ("high", tr("High")),
                            ];
                            for (value, label) in options {
                                if ui.selectable_label(current == value, label).clicked() {
                                    self.settings.thinking = if value.is_empty() {
                                        None
                                    } else {
                                        Some(value.to_string())
                                    };
                                }
                            }
                        });
                        if ui.button(tr("Save thinking")).clicked() {
                            save_thinking = true;
                        }
                        ui.label(theme::text(
                            tr("Per-model thinking"),
                            12.0,
                            text_secondary(),
                        ));
                        ui.horizontal_wrapped(|ui| {
                            let providers: Vec<String> = self
                                .settings
                                .providers
                                .iter()
                                .map(|row| row.id.clone())
                                .collect();
                            egui::ComboBox::from_id_salt("model_thinking_provider")
                                .selected_text(self.settings.model_thinking_provider.clone())
                                .show_ui(ui, |ui| {
                                    for id in &providers {
                                        ui.selectable_value(
                                            &mut self.settings.model_thinking_provider,
                                            id.clone(),
                                            id.clone(),
                                        );
                                    }
                                });
                            ui.add(
                                egui::TextEdit::singleline(
                                    &mut self.settings.model_thinking_model,
                                )
                                .hint_text(tr("Model"))
                                .desired_width(110.0),
                            );
                            let level_label = if self.settings.model_thinking_level.is_empty() {
                                tr("Inherit")
                            } else {
                                self.settings.model_thinking_level.clone()
                            };
                            egui::ComboBox::from_id_salt("model_thinking_level")
                                .selected_text(level_label)
                                .show_ui(ui, |ui| {
                                    let options = [
                                        ("", tr("Inherit")),
                                        ("off", tr("Off")),
                                        ("low", tr("Low")),
                                        ("medium", tr("Medium")),
                                        ("high", tr("High")),
                                    ];
                                    for (value, label) in options {
                                        ui.selectable_value(
                                            &mut self.settings.model_thinking_level,
                                            value.to_string(),
                                            label,
                                        );
                                    }
                                });
                            if ui.button(tr("Set")).clicked() {
                                let provider =
                                    self.settings.model_thinking_provider.trim().to_string();
                                let model = self.settings.model_thinking_model.trim().to_string();
                                if !provider.is_empty() && !model.is_empty() {
                                    model_thinking_apply = Some((
                                        provider,
                                        model,
                                        self.settings.model_thinking_level.clone(),
                                    ));
                                }
                            }
                        });
                        ui.separator();
                        ui.label(theme::bold(tr("Key pools"), 13.0, text_primary()));
                        ui.label(theme::text(
                            tr("Stored keys are never shown. Entries rotate on auth or rate-limit errors."),
                            11.0,
                            text_secondary(),
                        ));
                        let pools = self.settings.key_pools.clone();
                        for row in pools {
                            ui.horizontal(|ui| {
                                ui.label(theme::bold(row.name.clone(), 12.0, text_primary()));
                                ui.label(theme::mono(
                                    row.provider_id.clone(),
                                    11.0,
                                    text_secondary(),
                                ));
                                ui.label(theme::mono(
                                    row.masked.clone(),
                                    11.0,
                                    text_secondary(),
                                ));
                                if ui
                                    .button(if row.enabled {
                                        tr("Disable")
                                    } else {
                                        tr("Enable")
                                    })
                                    .clicked()
                                {
                                    toggle_key_pool =
                                        Some((row.provider_id.clone(), row.name.clone()));
                                }
                                if ui.button(tr("Test")).clicked() {
                                    test_key_pool =
                                        Some((row.provider_id.clone(), row.name.clone()));
                                }
                                if ui.button(tr("Remove")).clicked() {
                                    remove_key_pool =
                                        Some((row.provider_id.clone(), row.name.clone()));
                                }
                            });
                        }
                        ui.horizontal_wrapped(|ui| {
                            let providers: Vec<String> = self
                                .settings
                                .providers
                                .iter()
                                .map(|row| row.id.clone())
                                .collect();
                            egui::ComboBox::from_id_salt("key_pool_provider")
                                .selected_text(if self.settings.key_pool_provider.is_empty() {
                                    tr("Provider")
                                } else {
                                    self.settings.key_pool_provider.clone()
                                })
                                .show_ui(ui, |ui| {
                                    for id in &providers {
                                        ui.selectable_value(
                                            &mut self.settings.key_pool_provider,
                                            id.clone(),
                                            id.clone(),
                                        );
                                    }
                                });
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.key_pool_name)
                                    .hint_text(tr("Key name"))
                                    .desired_width(90.0),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.key_pool_key)
                                    .password(true)
                                    .hint_text(tr("Secret key"))
                                    .desired_width(120.0),
                            );
                            if ui.button(tr("Add key")).clicked() {
                                add_key_pool = true;
                            }
                        });
                    }
                    SettingsTab::Mcp => {
                        ui.label(theme::bold("MCP".to_string(), 13.0, text_primary()));
                        let rows = self.settings.servers.clone();
                        for row in rows {
                            ui.horizontal(|ui| {
                                ui.label(theme::bold(row.name.clone(), 12.0, text_primary()));
                                ui.label(theme::text(row.kind.clone(), 11.0, text_secondary()));
                                if row.disabled {
                                    ui.label(theme::text(tr("Disabled"), 11.0, text_secondary()));
                                } else if row.connected {
                                    ui.label(theme::text(
                                        format!("{} · {}", tr("Connected"), row.tool_count),
                                        11.0,
                                        success(),
                                    ));
                                } else {
                                    ui.label(theme::text(
                                        row.error.clone().unwrap_or_else(|| tr("Disconnected")),
                                        11.0,
                                        error(),
                                    ));
                                }
                                ui.label(theme::text(row.source.clone(), 10.5, text_secondary()));
                                if row.requires_approval {
                                    ui.label(theme::text("needs approval", 10.5, warning()));
                                    if ui.button(tr("Approve")).clicked() {
                                        approve_server = Some(row.name.clone());
                                    }
                                }
                                if ui.button(tr("Reconnect")).clicked() {
                                    reconnect = Some(row.name.clone());
                                }
                                if ui.button(tr("Edit")).clicked() {
                                    edit_server = Some(row.name.clone());
                                }
                                if row.kind == "remote" && !row.connected && ui.button(tr("Sign in")).clicked() {
                                    sign_in_server = Some(row.name.clone());
                                }
                                if ui.button(tr("Remove")).clicked() {
                                    remove_server = Some(row.name.clone());
                                }
                            });
                            ui.label(theme::mono(row.target.clone(), 11.0, text_secondary()));
                        }
                        if ui.button(tr("Add server")).clicked() {
                            self.settings.open_server_form();
                        }
                        ui.separator();
                        ui.label(theme::bold(tr("Import MCP"), 12.0, text_primary()));
                        ui.add(
                            egui::TextEdit::multiline(&mut self.settings.mcp_import_text)
                                .hint_text(tr("Paste MCP JSON or CLI…"))
                                .desired_rows(4)
                                .desired_width(f32::INFINITY),
                        );
                        if ui.button(tr("Import")).clicked() {
                            import_mcp = Some(std::mem::take(&mut self.settings.mcp_import_text));
                        }
                        if self.settings.server_form.is_some() {
                            ui.separator();
                            ui.label(theme::bold(tr("Add server"), 12.0, text_primary()));
                            let mut save = false;
                            let mut cancel = false;
                            if let Some(form) = &mut self.settings.server_form {
                                ui.horizontal(|ui| {
                                    ui.label(tr("Name"));
                                    ui.text_edit_singleline(&mut form.name);
                                });
                                ui.checkbox(&mut form.local, tr("Local"));
                                ui.checkbox(&mut form.disabled, tr("Disabled"));
                                if form.local {
                                    ui.horizontal(|ui| {
                                        ui.label(tr("Command"));
                                        ui.text_edit_singleline(&mut form.command);
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label(tr("Environment variables"));
                                        ui.text_edit_singleline(&mut form.environment);
                                    });
                                } else {
                                    ui.horizontal(|ui| {
                                        ui.label(tr("URL"));
                                        ui.text_edit_singleline(&mut form.url);
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label(tr("Headers"));
                                        ui.text_edit_singleline(&mut form.headers);
                                    });
                                }
                                ui.horizontal(|ui| {
                                    save = ui.button(tr("Save")).clicked();
                                    cancel = ui.button(tr("Cancel")).clicked();
                                });
                            }
                            if save {
                                server_save = self.settings.save_server_form();
                            }
                            if cancel {
                                self.settings.server_form = None;
                            }
                        }
                    }
                    SettingsTab::Skills => {
                        ui.label(theme::bold(tr("Skills"), 13.0, text_primary()));
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.skills_search)
                                    .hint_text(tr("Search skills"))
                                    .desired_width(170.0),
                            );
                            egui::ComboBox::from_id_salt("skills_enabled_filter")
                                .selected_text(match self.settings.skills_enabled_filter {
                                    SkillEnabledFilter::All => tr("All"),
                                    SkillEnabledFilter::Enabled => tr("Enabled"),
                                    SkillEnabledFilter::Disabled => tr("Disabled"),
                                })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.settings.skills_enabled_filter,
                                        SkillEnabledFilter::All,
                                        tr("All"),
                                    );
                                    ui.selectable_value(
                                        &mut self.settings.skills_enabled_filter,
                                        SkillEnabledFilter::Enabled,
                                        tr("Enabled"),
                                    );
                                    ui.selectable_value(
                                        &mut self.settings.skills_enabled_filter,
                                        SkillEnabledFilter::Disabled,
                                        tr("Disabled"),
                                    );
                                });
                            let source_label = self
                                .settings
                                .skills_source_filter
                                .clone()
                                .unwrap_or_else(|| tr("All"));
                            egui::ComboBox::from_id_salt("skills_source_filter")
                                .selected_text(source_label)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.settings.skills_source_filter,
                                        None,
                                        tr("All"),
                                    );
                                    for source in ["bundled", "user", "workspace", "extra"] {
                                        let label = tr(match source {
                                            "bundled" => "Bundled",
                                            "user" => "User",
                                            "workspace" => "Workspace",
                                            _ => "Extra",
                                        });
                                        ui.selectable_value(
                                            &mut self.settings.skills_source_filter,
                                            Some(source.to_string()),
                                            label,
                                        );
                                    }
                                });
                        });
                        ui.horizontal(|ui| {
                            if ui.button(tr("Select all")).clicked() {
                                self.settings.select_all_visible_skills(true);
                            }
                            if ui.button(tr("Clear")).clicked() {
                                self.settings.select_all_visible_skills(false);
                            }
                            let selected_count = self.settings.skill_selected.len();
                            if selected_count > 0 {
                                ui.label(theme::text(
                                    format!("{selected_count} {}", tr("selected")),
                                    11.0,
                                    text_secondary(),
                                ));
                                if ui.button(tr("Enable selected")).clicked() {
                                    batch_enable = Some(true);
                                }
                                if ui.button(tr("Disable selected")).clicked() {
                                    batch_enable = Some(false);
                                }
                                if ui.button(tr("Delete selected")).clicked() {
                                    self.settings.skills_batch_delete_confirm = true;
                                }
                            }
                        });
                        ui.separator();
                        let groups = self.settings.visible_skills_by_topic();
                        if groups.is_empty() {
                            ui.label(theme::text(
                                tr("No skills found"),
                                12.0,
                                text_secondary(),
                            ));
                        }
                        for (topic, skills) in groups {
                            ui.label(theme::bold(topic, 12.0, accent2()));
                            for skill in skills {
                                let selected = self.settings.skill_selected.contains(&skill.name);
                                ui.horizontal(|ui| {
                                    if ui
                                        .small_button(if selected { "☑" } else { "☐" })
                                        .clicked()
                                    {
                                        self.settings.toggle_skill_selected(&skill.name);
                                    }
                                    ui.label(theme::mono(
                                        skill.name.clone(),
                                        12.0,
                                        text_primary(),
                                    ));
                                    let enabled_label = if skill.enabled {
                                        tr("Enabled")
                                    } else {
                                        tr("Disabled")
                                    };
                                    if ui
                                        .selectable_label(skill.enabled, enabled_label)
                                        .clicked()
                                    {
                                        toggle_skill =
                                            Some((skill.name.clone(), !skill.enabled));
                                    }
                                    ui.label(theme::text(
                                        skill.source.clone(),
                                        11.0,
                                        text_secondary(),
                                    ));
                                    if !skill.description.is_empty() {
                                        ui.label(theme::text(
                                            skill.description.clone(),
                                            11.0,
                                            text_secondary(),
                                        ));
                                    }
                                    if ui.button(tr("Preview")).clicked() {
                                        preview_skill = Some(skill.name.clone());
                                    }
                                    if ui.button(tr("Edit")).clicked() {
                                        edit_skill = Some(skill.name.clone());
                                    }
                                    if skill.enabled && ui.button(tr("Use skill")).clicked() {
                                        use_skill = Some(skill.name.clone());
                                    }
                                    if (skill.source == "user" || skill.source == "workspace")
                                        && ui.button(tr("Delete")).clicked()
                                    {
                                        delete_skill = Some(skill.name.clone());
                                    }
                                });
                                if !skill.files.is_empty() {
                                    ui.label(theme::text(
                                        format!("  files: {}", skill.files.join(", ")),
                                        10.5,
                                        text_secondary(),
                                    ));
                                }
                            }
                        }
                        ui.add_space(6.0);
                        ui.label(theme::text(
                            tr("Skills from .apatracode/skills/<name>/SKILL.md; use /skill <name>."),
                            11.0,
                            text_secondary(),
                        ));
                    }
                    SettingsTab::Memory => {
                        ui.label(theme::bold(tr("Memory"), 13.0, text_primary()));
                        ui.horizontal_wrapped(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.memory.filter)
                                    .hint_text(tr("Filter memory"))
                                    .desired_width(140.0),
                            );
                            let folders = self.memory.folders();
                            let selected = self
                                .memory
                                .folder
                                .clone()
                                .unwrap_or_else(|| tr("All folders"));
                            egui::ComboBox::from_id_salt("memory_folder_filter")
                                .selected_text(selected)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.memory.folder,
                                        None,
                                        tr("All folders"),
                                    );
                                    for folder in &folders {
                                        ui.selectable_value(
                                            &mut self.memory.folder,
                                            Some(folder.clone()),
                                            folder.clone(),
                                        );
                                    }
                                });
                        });
                        let rows: Vec<MemoryRow> = self
                            .memory
                            .visible()
                            .into_iter()
                            .cloned()
                            .collect();
                        let mut edit_row: Option<(String, String)> = None;
                        for row in rows {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(theme::mono(
                                    format!("[{}]", row.folder),
                                    11.0,
                                    text_secondary(),
                                ));
                                if row.trigger_only {
                                    ui.label(theme::text(tr("trigger"), 10.5, text_secondary()));
                                }
                                if !row.keywords.is_empty() {
                                    ui.label(theme::mono(
                                        row.keywords.join(", "),
                                        10.5,
                                        text_secondary(),
                                    ));
                                }
                                let mut job = theme::text(row.content.clone(), 12.0, text_primary());
                                job.wrap.max_width = ui.available_width();
                                ui.label(job);
                                if ui.small_button(tr("Edit")).clicked() {
                                    edit_row = Some((row.folder.clone(), row.content.clone()));
                                }
                                if ui.small_button(tr("Remove")).clicked() {
                                    memory_remove =
                                        Some((row.folder.clone(), row.content.clone()));
                                }
                            });
                        }
                        if let Some((folder, content)) = edit_row {
                            self.memory.begin_edit(&folder, &content);
                        }
                        ui.separator();
                        if let Some(edit) = &self.memory.editing {
                            ui.label(theme::text(
                                format!(
                                    "{}: {}",
                                    tr("Editing"),
                                    edit.content.chars().take(50).collect::<String>()
                                ),
                                11.0,
                                text_secondary(),
                            ));
                        }
                        ui.horizontal(|ui| {
                            ui.label(tr("Folder"));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.memory.draft.folder)
                                    .hint_text("general")
                                    .desired_width(90.0),
                            );
                            ui.checkbox(&mut self.memory.draft.trigger_only, tr("Trigger only"));
                        });
                        ui.add(
                            egui::TextEdit::multiline(&mut self.memory.draft.content)
                                .hint_text(tr("Memory text"))
                                .desired_rows(2)
                                .desired_width(380.0),
                        );
                        ui.horizontal(|ui| {
                            ui.label(tr("Keywords"));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.memory.draft.keywords)
                                    .hint_text("comma separated")
                                    .desired_width(180.0),
                            );
                        });
                        if let Some(err) = &self.memory.save_error {
                            ui.label(theme::text(err.clone(), 11.0, error()));
                        }
                        ui.horizontal(|ui| {
                            if ui.button(tr("Save memory")).clicked() {
                                save_memory = true;
                            }
                            if self.memory.editing.is_some() && ui.button(tr("Cancel")).clicked() {
                                cancel_memory_edit = true;
                            }
                        });
                    }
                    SettingsTab::Automations => {
                        ui.label(theme::bold(tr("Automations"), 13.0, text_primary()));
                        ui.label(theme::text(
                            tr("Scheduled prompts that run in the workspace session."),
                            11.0,
                            text_secondary(),
                        ));
                        let rows = self.automations.items.clone();
                        let mut toggle_row: Option<(String, bool)> = None;
                        let mut remove_row: Option<String> = None;
                        for row in rows {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(theme::bold(
                                    if row.enabled { "●" } else { "○" }.to_string(),
                                    12.0,
                                    if row.enabled { success() } else { text_secondary() },
                                ));
                                ui.label(theme::mono(
                                    row.schedule_label.clone(),
                                    11.0,
                                    text_secondary(),
                                ));
                                let mut job = theme::text(
                                    row.prompt.chars().take(60).collect::<String>(),
                                    12.0,
                                    text_primary(),
                                );
                                job.wrap.max_width = ui.available_width();
                                ui.label(job);
                                if ui
                                    .small_button(if row.enabled {
                                        tr("Pause")
                                    } else {
                                        tr("Resume")
                                    })
                                    .clicked()
                                {
                                    toggle_row = Some((row.id.clone(), !row.enabled));
                                }
                                if ui.small_button(tr("Remove")).clicked() {
                                    remove_row = Some(row.id.clone());
                                }
                            });
                        }
                        if let Some((id, enabled)) = toggle_row {
                            toggle_automation = Some((id, enabled));
                        }
                        if let Some(id) = remove_row {
                            remove_automation = Some(id);
                        }
                        ui.separator();
                        ui.label(theme::bold(tr("Add automation"), 12.0, text_primary()));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.automations.draft.prompt)
                                .hint_text(tr("Prompt"))
                                .desired_width(360.0),
                        );
                        ui.horizontal_wrapped(|ui| {
                            for (kind, label) in [
                                ("once", tr("Once")),
                                ("hourly", tr("Hourly")),
                                ("daily", tr("Daily")),
                            ] {
                                if ui
                                    .selectable_label(
                                        self.automations.draft.kind == kind,
                                        label,
                                    )
                                    .clicked()
                                {
                                    self.automations.draft.kind = kind.to_string();
                                }
                            }
                        });
                        ui.horizontal_wrapped(|ui| match self.automations.draft.kind.as_str() {
                            "once" => {
                                ui.label(tr("Minute"));
                                ui.add(
                                    egui::TextEdit::singleline(
                                        &mut self.automations.draft.at_minute,
                                    )
                                    .desired_width(70.0),
                                );
                            }
                            "hourly" => {
                                ui.label(tr("Minute"));
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.automations.draft.minute)
                                        .desired_width(70.0),
                                );
                            }
                            _ => {
                                ui.label(tr("Hour"));
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.automations.draft.hour)
                                        .desired_width(50.0),
                                );
                                ui.label(tr("Minute"));
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.automations.draft.minute)
                                        .desired_width(50.0),
                                );
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label(tr("Workspace"));
                            ui.add(
                                egui::TextEdit::singleline(
                                    &mut self.automations.draft.workspace,
                                )
                                .hint_text(self.cwd.clone())
                                .desired_width(150.0),
                            );
                            ui.label(tr("Model"));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.automations.draft.model)
                                    .desired_width(120.0),
                            );
                        });
                        ui.checkbox(
                            &mut self.automations.draft.unmetered_only,
                            tr("Unmetered connections only"),
                        );
                        if let Some(err) = &self.automations.error {
                            ui.label(theme::text(err.clone(), 11.0, error()));
                        }
                        if ui.button(tr("Add automation")).clicked() {
                            add_automation = true;
                        }
                    }
                    SettingsTab::Backup => {
                        ui.label(theme::bold(tr("Chat backup"), 13.0, text_primary()));
                        ui.horizontal(|ui| {
                            if ui.button(tr("Export chat")).clicked() {
                                let params = self.backup.export_chat_params(&self.cwd);
                                self.request(RespKind::BackupExport, rpc::BACKUP_EXPORT, params);
                            }
                            if ui.button(tr("Preview")).clicked()
                                && let Some(params) = self.backup.preview_params()
                            {
                                self.request(RespKind::BackupPreview, rpc::BACKUP_PREVIEW, params);
                            }
                        });
                        ui.add(
                            egui::TextEdit::multiline(&mut self.backup.chat_archive)
                                .hint_text(tr("Backup JSON"))
                                .desired_rows(4)
                                .desired_width(380.0),
                        );
                        if let Some(preview) = &self.backup.chat_preview {
                            ui.label(theme::text(
                                format!(
                                    "{} {} · {} {}",
                                    preview.sessions,
                                    tr("sessions"),
                                    preview.memories,
                                    tr("memory files")
                                ),
                                11.0,
                                text_secondary(),
                            ));
                        }
                        ui.horizontal_wrapped(|ui| {
                            if ui.button(tr("Restore (skip existing)")).clicked()
                                && let Some(params) =
                                    self.backup.restore_chat_params(&self.cwd, "skip")
                            {
                                self.request(RespKind::BackupRestore, rpc::BACKUP_RESTORE, params);
                            }
                            if ui.button(tr("Restore (keep both)")).clicked()
                                && let Some(params) =
                                    self.backup.restore_chat_params(&self.cwd, "keep_both")
                            {
                                self.request(RespKind::BackupRestore, rpc::BACKUP_RESTORE, params);
                            }
                        });
                        ui.separator();
                        ui.label(theme::bold(tr("Settings backup"), 13.0, text_primary()));
                        ui.horizontal(|ui| {
                            ui.label(tr("Password"));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.backup.password)
                                    .password(true)
                                    .desired_width(140.0),
                            );
                            ui.checkbox(&mut self.backup.include_secrets, tr("Include secrets"));
                        });
                        ui.horizontal_wrapped(|ui| {
                            if ui.button(tr("Export settings")).clicked()
                                && let Some(params) = self.backup.export_settings_params()
                            {
                                self.request(
                                    RespKind::BackupSettingsExport,
                                    rpc::BACKUP_EXPORT_SETTINGS,
                                    params,
                                );
                            }
                            if ui.button(tr("Preview settings")).clicked()
                                && let Some(params) = self.backup.preview_settings_params()
                            {
                                self.request(
                                    RespKind::BackupSettingsPreview,
                                    rpc::BACKUP_PREVIEW_SETTINGS,
                                    params,
                                );
                            }
                            if ui.button(tr("Restore settings (skip existing)")).clicked()
                                && let Some(params) = self.backup.restore_settings_params("skip")
                            {
                                self.request(
                                    RespKind::BackupSettingsRestore,
                                    rpc::BACKUP_RESTORE_SETTINGS,
                                    params,
                                );
                            }
                        });
                        ui.add(
                            egui::TextEdit::multiline(&mut self.backup.settings_archive)
                                .hint_text(tr("Encrypted settings backup"))
                                .desired_rows(3)
                                .desired_width(380.0),
                        );
                        if let Some(files) = &self.backup.settings_files {
                            ui.label(theme::text(
                                format!("{}: {}", tr("Settings files"), files.join(", ")),
                                11.0,
                                text_secondary(),
                            ));
                        }
                        if let Some(report) = &self.backup.report {
                            ui.label(theme::text(report.clone(), 11.5, success()));
                        }
                        if let Some(err) = &self.backup.error {
                            ui.label(theme::text(err.clone(), 11.5, error()));
                        }
                    }
                    SettingsTab::Plugins => {
                        ui.label(theme::bold(tr("Plugins"), 13.0, text_primary()));
                        if self.plugins.items.is_empty() {
                            ui.label(theme::text(
                                tr("No plugins installed."),
                                11.5,
                                text_secondary(),
                            ));
                        }
                        let rows = self.plugins.items.clone();
                        let mut toggle_plugin: Option<(String, bool)> = None;
                        let mut update_plugin: Option<String> = None;
                        let mut uninstall_plugin: Option<String> = None;
                        for row in rows {
                            ui.horizontal_wrapped(|ui| {
                                let mut enabled = row.enabled;
                                if ui.checkbox(&mut enabled, "").changed() {
                                    toggle_plugin = Some((row.name.clone(), enabled));
                                }
                                ui.label(theme::bold(row.name.clone(), 12.0, text_primary()));
                                if let Some(version) = &row.version {
                                    ui.label(theme::mono(
                                        format!("v{version}"),
                                        11.0,
                                        text_secondary(),
                                    ));
                                }
                                ui.label(theme::text(row.scope.clone(), 11.0, text_secondary()));
                                if row.skills {
                                    ui.label(theme::text(tr("Skills"), 10.5, text_secondary()));
                                }
                                if row.instructions > 0 {
                                    ui.label(theme::text(
                                        format!("{} {}", row.instructions, tr("Instructions")),
                                        10.5,
                                        text_secondary(),
                                    ));
                                }
                                if ui.small_button(tr("Update")).clicked() {
                                    update_plugin = Some(row.name.clone());
                                }
                                if ui.small_button(tr("Uninstall")).clicked() {
                                    uninstall_plugin = Some(row.name.clone());
                                }
                            });
                            if !row.description.is_empty() {
                                let mut job =
                                    theme::text(row.description.clone(), 11.5, text_secondary());
                                job.wrap.max_width = ui.available_width();
                                ui.label(job);
                            }
                        }
                        if let Some((name, enabled)) = toggle_plugin {
                            let params = self.plugins.toggle_params(&name, enabled);
                            self.request(RespKind::PluginChanged, rpc::PLUGINS_SET_ENABLED, params);
                        }
                        if let Some(name) = update_plugin {
                            let params = self.plugins.update_params(&name);
                            self.request(RespKind::PluginChanged, rpc::PLUGINS_UPDATE, params);
                        }
                        if let Some(name) = uninstall_plugin {
                            let params = self.plugins.uninstall_params(&name);
                            self.request(RespKind::PluginChanged, rpc::PLUGINS_UNINSTALL, params);
                        }
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.plugins.install_source)
                                    .hint_text(tr("Plugin source folder"))
                                    .desired_width(240.0),
                            );
                            if ui.button(tr("Install")).clicked()
                                && let Some(params) = self.plugins.install_params()
                            {
                                let method = if params.get("package").is_some() {
                                    rpc::PLUGINS_NPM_INSTALL
                                } else {
                                    rpc::PLUGINS_INSTALL
                                };
                                self.request(RespKind::PluginNpmInstall, method, params);
                            }
                        });
                        if let Some(report) = &self.plugins.report {
                            ui.label(theme::text(report.clone(), 11.5, success()));
                        }
                        if let Some(err) = &self.plugins.error {
                            ui.label(theme::text(err.clone(), 11.5, error()));
                        }
                    }
                    SettingsTab::Logs => {
                        ui.label(theme::bold(tr("Provider logs"), 13.0, text_primary()));
                        ui.checkbox(
                            &mut self.settings.request_log_enabled,
                            tr("Request log"),
                        );
                        ui.checkbox(
                            &mut self.settings.request_log_include_bodies,
                            tr("Include bodies"),
                        );
                        ui.checkbox(
                            &mut self.settings.request_log_include_headers,
                            tr("Include headers (redacted)"),
                        );
                        ui.checkbox(
                            &mut self.settings.request_log_keep_on_device,
                            tr("Keep on device"),
                        );
                        ui.checkbox(&mut self.settings.request_log_paused, tr("Pause logging"));
                        ui.horizontal(|ui| {
                            ui.label(tr("Max entries"));
                            let mut max = self.settings.request_log_max_entries as u32;
                            ui.add(egui::Slider::new(&mut max, 1..=2000));
                            self.settings.request_log_max_entries = max as usize;
                        });
                        ui.horizontal(|ui| {
                            if ui.button(tr("Save log settings")).clicked() {
                                save_log_settings = true;
                            }
                            if ui.button(tr("Clear log")).clicked() {
                                clear_log = true;
                            }
                            if ui.button(tr("Copy log")).clicked() {
                                export_log = true;
                            }
                        });
                        ui.separator();
                        if self.log_entries.is_empty() {
                            ui.label(theme::text(tr("No log entries"), 12.0, text_secondary()));
                        }
                        egui::ScrollArea::vertical()
                            .id_salt("provider_logs")
                            .max_height(260.0)
                            .show(ui, |ui| {
                                for entry in self.log_entries.clone() {
                                    let action = entry["action"].as_str().unwrap_or("");
                                    let provider = entry["provider_id"].as_str().unwrap_or("");
                                    let model = entry["model"].as_str().unwrap_or("");
                                    let attempt = entry["attempt"].as_u64().unwrap_or(0);
                                    let line = format!("{action} · {provider}:{model} · #{attempt}");
                                    ui.label(theme::mono(line, 11.5, text_primary()));
                                    if let Some(error_text) = entry["error"].as_str() {
                                        let mut job =
                                            theme::text(error_text.to_string(), 11.0, error());
                                        job.wrap.max_width = ui.available_width();
                                        ui.label(job);
                                    }
                                }
                            });
                    }
                    SettingsTab::General => {
                        ui.label(theme::bold(tr("Permission preset"), 13.0, text_primary()));
                        ui.horizontal(|ui| {
                            for preset in ["guard", "forge", "blaze"] {
                                let label = tr(match preset {
                                    "guard" => "Guard",
                                    "blaze" => "Blaze",
                                    _ => "Forge",
                                });
                                if ui
                                    .selectable_label(self.settings.permission == preset, label)
                                    .clicked()
                                {
                                    new_permission = Some(preset.to_string());
                                }
                            }
                        });
                        ui.label(theme::text(
                            tr("Guard: read auto, write and shell ask"),
                            11.0,
                            text_secondary(),
                        ));
                        ui.label(theme::text(
                            tr("Forge: workspace write auto, shell asks"),
                            11.0,
                            text_secondary(),
                        ));
                        ui.label(theme::text(
                            tr("Blaze: nothing asks, tools run automatically"),
                            11.0,
                            warning(),
                        ));
                        ui.separator();
                        ui.label(theme::bold(tr("Language"), 13.0, text_primary()));
                        ui.horizontal(|ui| {
                            let current = apatracode_i18n::language();
                            if ui
                                .selectable_label(
                                    current == apatracode_i18n::Language::En,
                                    tr("English"),
                                )
                                .clicked()
                            {
                                new_language = Some("en");
                            }
                            if ui
                                .selectable_label(
                                    current == apatracode_i18n::Language::Id,
                                    tr("Indonesian"),
                                )
                                .clicked()
                            {
                                new_language = Some("id");
                            }
                        });
                        ui.separator();
                        ui.label(theme::bold(tr("Subagents"), 13.0, text_primary()));
                        if ui
                            .checkbox(&mut self.settings.subagents_enabled, tr("Allow subagents"))
                            .changed()
                        {
                            toggle_subagents = true;
                        }
                        ui.label(theme::bold(tr("Proxy"), 13.0, text_primary()));
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.proxy)
                                    .hint_text("http://host:port")
                                    .desired_width(220.0),
                            );
                            if ui.button(tr("Save proxy")).clicked() {
                                save_proxy = true;
                            }
                        });
                        ui.separator();
                        ui.label(theme::bold(tr("Compaction"), 13.0, text_primary()));
                        ui.checkbox(&mut self.settings.compact_auto, tr("Automatic compaction"));
                        ui.horizontal(|ui| {
                            ui.label(tr("Trigger at %"));
                            ui.add(egui::Slider::new(
                                &mut self.settings.trigger_percent,
                                1..=99,
                            ));
                        });
                        ui.horizontal(|ui| {
                            ui.label(tr("Keep tokens"));
                            ui.add(egui::Slider::new(
                                &mut self.settings.keep_tokens,
                                1_000..=200_000,
                            ));
                        });
                        ui.horizontal(|ui| {
                            if ui.button(tr("Save")).clicked() {
                                save_compaction = true;
                            }
                            if ui.button(tr("Compact now")).clicked() {
                                compact_now = true;
                            }
                        });
                        ui.separator();
                        ui.label(theme::bold(tr("Theme"), 13.0, text_primary()));
                        ui.horizontal(|ui| {
                            if ui
                                .selectable_label(theme::mode() == theme::Mode::Dark, tr("Dark"))
                                .clicked()
                            {
                                new_theme = Some("dark");
                            }
                            if ui
                                .selectable_label(theme::mode() == theme::Mode::Light, tr("Light"))
                                .clicked()
                            {
                                new_theme = Some("light");
                            }
                        });
                        ui.separator();
                        ui.label(theme::bold(tr("Appearance"), 13.0, text_primary()));
                        ui.horizontal_wrapped(|ui| {
                            let swatches = [
                                ("bg", bg_base()),
                                ("surface", bg_surface()),
                                ("raised", bg_raised()),
                                ("text", text_primary()),
                                ("muted", text_secondary()),
                                ("accent", accent()),
                                ("gold", accent2()),
                                ("ok", success()),
                                ("warn", warning()),
                                ("err", error()),
                                ("info", info()),
                                ("think", thinking()),
                            ];
                            for (index, (name, color)) in swatches.into_iter().enumerate() {
                                let selected = self.settings_swatch == index;
                                if ui
                                    .add(
                                        egui::Button::new(theme::text(
                                            name,
                                            11.0,
                                            if selected { bg_base() } else { text_primary() },
                                        ))
                                        .fill(color),
                                    )
                                    .clicked()
                                {
                                    self.settings_swatch = index;
                                }
                            }
                        });
                        ui.checkbox(&mut self.reduce_motion, tr("Reduce motion"));
                        ui.separator();
                        ui.label(theme::bold(
                            tr("Environment (read-only)"),
                            13.0,
                            text_primary(),
                        ));
                        for (label, value) in [
                            (tr("model"), self.model.clone()),
                            (tr("base URL"), self.base_url.clone()),
                            (tr("data dir"), self.data_dir.clone()),
                            (tr("cwd"), self.cwd.clone()),
                        ] {
                            ui.horizontal(|ui| {
                                ui.label(theme::text(label, 12.0, text_secondary()));
                                ui.label(theme::mono(value, 12.0, text_primary()));
                            });
                        }
                        ui.label(theme::text(
                            tr("Font: Spline Sans Mono (OFL) · letter spacing -0.25"),
                            11.0,
                            text_secondary(),
                        ));
                    }
                }
            });
        self.settings_open = open;
        if let Some(value) = chosen_model {
            self.request(
                RespKind::ConfigSet,
                rpc::CONFIG_SET,
                json!({"defaultModel": value}),
            );
        }
        if provider_test
            && let Some((provider_id, model)) = self
                .settings
                .default_model
                .split_once(':')
                .map(|(p, m)| (p.to_string(), m.to_string()))
        {
            self.request(
                RespKind::ProviderTest {
                    provider_id: provider_id.clone(),
                },
                rpc::PROVIDER_TEST,
                json!({"providerId": provider_id, "model": model}),
            );
        }
        if let Some(id) = edit_provider {
            self.settings.edit_provider(&id);
        }
        if let Some(id) = toggle_provider
            && let Some(patch) = self.settings.toggle_provider_patch(&id)
        {
            self.request(RespKind::ConfigSet, rpc::CONFIG_SET, patch);
        }
        if let Some(id) = make_default {
            if let Some(patch) = self.settings.set_default_patch(&id) {
                self.request(RespKind::ConfigSet, rpc::CONFIG_SET, patch);
            } else {
                self.settings
                    .set_test_result(false, tr("No models configured"));
            }
        }
        if let Some(id) = test_provider {
            if let Some((provider_id, model)) = self.settings.test_target(&id) {
                self.request(
                    RespKind::ProviderTest {
                        provider_id: provider_id.clone(),
                    },
                    rpc::PROVIDER_TEST,
                    json!({"providerId": provider_id, "model": model}),
                );
            } else {
                self.settings
                    .set_test_result(false, tr("No models configured"));
            }
        }
        if let Some(id) = remove_provider {
            let patch = self.settings.remove_provider_patch(&id);
            self.request(RespKind::ConfigSet, rpc::CONFIG_SET, patch);
        }
        if save_compaction {
            let patch = self.settings.compaction_patch();
            self.request(RespKind::ConfigSet, rpc::CONFIG_SET, patch);
        }
        if compact_now && !self.session_id.is_empty() {
            self.request(
                RespKind::Compact,
                rpc::SESSION_COMPACT,
                json!({"session_id": self.session_id}),
            );
        }
        if let Some((name, config)) = server_save {
            self.request(
                RespKind::McpAction,
                rpc::MCP_SET_SERVER,
                json!({"name": name, "config": config}),
            );
        }
        if let Some(name) = edit_server {
            self.settings.edit_server(&name);
        }
        if let Some(name) = approve_server {
            self.request(RespKind::McpAction, rpc::MCP_APPROVE, json!({"name": name}));
        }
        if let Some(name) = reconnect {
            self.request(
                RespKind::McpAction,
                rpc::MCP_RECONNECT,
                json!({"name": name}),
            );
        }
        if let Some(name) = remove_server {
            self.request(
                RespKind::McpAction,
                rpc::MCP_REMOVE_SERVER,
                json!({"name": name}),
            );
        }
        if let Some(name) = sign_in_server {
            self.request(
                RespKind::OAuthBegin,
                rpc::MCP_OAUTH_BEGIN,
                json!({"name": name}),
            );
        }
        if let Some(text) = import_mcp {
            self.request(RespKind::McpAction, rpc::MCP_IMPORT, json!({"text": text}));
        }
        if let Some(name) = preview_skill {
            self.request(
                RespKind::SkillPreview { name: name.clone() },
                rpc::SKILLS_GET,
                json!({"cwd": self.cwd, "name": name}),
            );
        }
        if let Some(name) = edit_skill {
            self.request(
                RespKind::SkillEdit { name: name.clone() },
                rpc::SKILLS_GET,
                json!({"cwd": self.cwd, "name": name}),
            );
        }
        if let Some((name, enabled)) = toggle_skill {
            self.request(
                RespKind::SkillToggle {
                    name: name.clone(),
                    enabled,
                },
                rpc::SKILLS_SET_ENABLED,
                json!({"name": name, "enabled": enabled}),
            );
        }
        if let Some(name) = delete_skill {
            self.settings.skill_delete_confirm = Some(name);
        }
        if let Some(enabled) = batch_enable {
            for name in self.settings.selected_skills() {
                self.request(
                    RespKind::SkillToggle {
                        name: name.clone(),
                        enabled,
                    },
                    rpc::SKILLS_SET_ENABLED,
                    json!({"name": name, "enabled": enabled}),
                );
            }
        }
        if save_log_settings {
            self.request(
                RespKind::Plain,
                rpc::CONFIG_SET,
                self.settings.request_log_patch(),
            );
            self.request(RespKind::Logs, rpc::LOG_GET, json!({}));
        }
        if clear_log {
            self.request(RespKind::LogsCleared, rpc::LOG_CLEAR, json!({}));
        }
        if export_log {
            self.request(RespKind::LogExport, rpc::LOG_EXPORT, json!({}));
        }
        if let Some(name) = use_skill {
            self.request(
                RespKind::SkillInsert {
                    name: name.clone(),
                    rest: String::new(),
                },
                rpc::SKILLS_GET,
                json!({"cwd": self.cwd, "name": name}),
            );
        }
        if let Some(preset) = new_permission {
            self.persist_permission(&preset);
        }
        if let Some(code) = new_theme {
            theme::set_mode(if code == "light" {
                theme::Mode::Light
            } else {
                theme::Mode::Dark
            });
            theme::apply_visuals(ctx);
            self.settings.theme = code.to_string();
            self.request(RespKind::ConfigSet, rpc::CONFIG_SET, json!({"theme": code}));
        }
        if let Some(code) = new_language {
            if let Some(language) = apatracode_i18n::Language::parse(code) {
                set_language(language);
            }
            self.request(
                RespKind::ConfigSet,
                rpc::CONFIG_SET,
                json!({"language": code}),
            );
        }
        if add_fallback_row {
            self.settings.add_fallback_row();
        }
        if let Some(index) = remove_fallback {
            self.settings.remove_fallback_row(index);
        }
        if save_fallback {
            self.request(
                RespKind::ConfigSet,
                rpc::CONFIG_SET,
                self.settings.fallback_patch(),
            );
        }
        if save_thinking {
            let level = self.settings.thinking.clone().unwrap_or_default();
            let patch = self.settings.set_thinking_patch(&level);
            self.request(RespKind::ConfigSet, rpc::CONFIG_SET, patch);
        }
        if let Some((provider_id, model, level)) = model_thinking_apply {
            let level = (!level.trim().is_empty()).then_some(level.trim());
            if let Some(patch) = self
                .settings
                .model_thinking_patch(&provider_id, &model, level)
            {
                self.request(RespKind::ConfigSet, rpc::CONFIG_SET, patch);
            }
        }
        if save_proxy {
            self.request(
                RespKind::ConfigSet,
                rpc::CONFIG_SET,
                self.settings.proxy_patch(),
            );
        }
        if add_key_pool {
            if let Some(patch) = self.settings.add_key_pool_patch() {
                self.request(RespKind::ConfigSet, rpc::CONFIG_SET, patch);
            } else {
                self.settings
                    .set_test_result(false, tr("Provider, key name and key value are required"));
            }
        }
        if let Some((provider_id, name)) = toggle_key_pool
            && let Some(patch) = self.settings.toggle_key_pool_patch(&provider_id, &name)
        {
            self.request(RespKind::ConfigSet, rpc::CONFIG_SET, patch);
        }
        if let Some((provider_id, name)) = remove_key_pool
            && let Some(patch) = self.settings.remove_key_pool_patch(&provider_id, &name)
        {
            self.request(RespKind::ConfigSet, rpc::CONFIG_SET, patch);
        }
        if let Some((provider_id, name)) = test_key_pool {
            if let Some((provider_id, model, key_name)) =
                self.settings.test_target_with_key(&provider_id, &name)
            {
                self.request(
                    RespKind::ProviderTest {
                        provider_id: provider_id.clone(),
                    },
                    rpc::PROVIDER_TEST,
                    json!({
                        "providerId": provider_id,
                        "model": model,
                        "keyName": key_name,
                    }),
                );
            } else {
                self.settings
                    .set_test_result(false, tr("No models configured"));
            }
        }
        if load_memory {
            self.request(
                RespKind::MemoryList,
                rpc::MEMORY_LIST,
                json!({"cwd": self.cwd}),
            );
        }
        if cancel_memory_edit {
            self.memory.cancel_edit();
        }
        if save_memory && let Some(params) = self.memory.save_params(&self.cwd) {
            self.request(RespKind::MemorySaved, rpc::MEMORY_SAVE, params);
        }
        if let Some((folder, content)) = memory_remove {
            let params = self.memory.remove_params(&self.cwd, &folder, &content);
            self.request(RespKind::MemoryRemoved, rpc::MEMORY_REMOVE, params);
        }
        if load_plugins {
            self.request(
                RespKind::PluginList,
                rpc::PLUGINS_LIST,
                json!({"cwd": self.cwd}),
            );
        }
        if toggle_subagents {
            self.request(
                RespKind::ConfigSet,
                rpc::CONFIG_SET,
                self.settings.subagents_patch(),
            );
        }
        if load_automations {
            self.request(RespKind::AutomationList, rpc::AUTOMATION_LIST, json!({}));
        }
        if add_automation && let Some(params) = self.automations.add_params() {
            self.request(RespKind::AutomationChanged, rpc::AUTOMATION_ADD, params);
        }
        if let Some((id, enabled)) = toggle_automation {
            let params = self.automations.toggle_params(&id, enabled);
            self.request(
                RespKind::AutomationChanged,
                rpc::AUTOMATION_SET_ENABLED,
                params,
            );
        }
        if let Some(id) = remove_automation {
            let params = self.automations.remove_params(&id);
            self.request(RespKind::AutomationChanged, rpc::AUTOMATION_REMOVE, params);
        }
        self.provider_modal(ctx);
        self.skill_preview_modal(ctx);
        self.skill_edit_modal(ctx);
        self.skill_delete_modal(ctx);
    }
}

impl eframe::App for ApatraApp {
    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = root.ctx().clone();
        self.drain_messages();
        self.handle_shortcuts(&ctx);
        if self.running
            || self.approval.pending.is_some()
            || self.pending_question.is_some()
            || (self.timeline.cards.is_empty() && !self.reduce_motion)
        {
            ctx.request_repaint_after(Duration::from_millis(50));
        }

        self.top_bar(root);
        self.sidebar_ui(root);
        self.right_panel_ui(root);
        egui::CentralPanel::default()
            .frame(Frame::new().fill(bg_base()).inner_margin(Margin::same(12)))
            .show(root, |ui| {
                if let Some(err) = &self.engine_error {
                    Frame::new()
                        .fill(bg_surface())
                        .stroke(Stroke::new(1.0, error()))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.label(theme::bold(tr("The engine could not start"), 13.0, error()));
                            ui.label(theme::mono(err.clone(), 12.0, text_primary()));
                            ui.label(theme::text(
                                tr("Set APATRACODE_MODEL and restart Apatra."),
                                12.0,
                                text_secondary(),
                            ));
                        });
                    return;
                }
                let pending = self.approval.pending.clone();
                let question = self.pending_question.clone();
                self.timeline_ui(ui);
                ui.add_space(8.0);
                if let Some(request) = &question {
                    self.question_ui(ui, request);
                } else if let Some(request) = &pending {
                    self.approval_ui(ui, request);
                } else {
                    self.composer_ui(&ctx, ui);
                }
                if self.running && !self.reduce_motion {
                    ui.ctx().request_repaint_after(Duration::from_millis(50));
                }
            });
        self.edge_handles(&ctx);
        if self.settings_open {
            self.settings_window(&ctx);
        }
        if self.palette.open {
            self.palette_window(&ctx);
        }
        if self.image_preview.is_some() {
            self.image_preview_window(&ctx);
        }
    }
}

impl ApatraApp {
    fn edge_handles(&mut self, ctx: &egui::Context) {
        egui::Area::new(egui::Id::unique("left_edge_handle"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::LEFT_CENTER, [4.0, 0.0])
            .show(ctx, |ui| {
                let label = if self.left_open { "<" } else { ">" };
                if ui
                    .add(
                        egui::Button::new(theme::bold(label, 14.0, text_primary()))
                            .fill(bg_raised()),
                    )
                    .on_hover_text(tr("Toggle sidebar (Ctrl+B)"))
                    .clicked()
                {
                    self.left_open = !self.left_open;
                }
            });
        egui::Area::new(egui::Id::unique("right_edge_handle"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_CENTER, [-4.0, 0.0])
            .show(ctx, |ui| {
                let label = if self.right_open { ">" } else { "<" };
                if ui
                    .add(
                        egui::Button::new(theme::bold(label, 14.0, text_primary()))
                            .fill(bg_raised()),
                    )
                    .on_hover_text(tr("Toggle panel (Ctrl+Shift+B)"))
                    .clicked()
                {
                    self.right_open = !self.right_open;
                }
            });
    }
}

fn window_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../../../assets/logo.png");
    let img = image::load_from_memory(bytes).ok()?;
    let rgba = img.to_rgba8();
    let (width, height) = (rgba.width(), rgba.height());
    Some(egui::IconData {
        rgba: rgba.into_raw(),
        width,
        height,
    })
}

impl ApatraApp {
    fn palette_items(&self) -> Vec<PaletteItem> {
        let mut items = vec![
            PaletteItem {
                id: "new_task".into(),
                label: tr("New task"),
                hint: "Ctrl+N".into(),
            },
            PaletteItem {
                id: "settings".into(),
                label: tr("Settings"),
                hint: "Ctrl+,".into(),
            },
            PaletteItem {
                id: "toggle_sidebar".into(),
                label: tr("Toggle sidebar"),
                hint: "Ctrl+B".into(),
            },
            PaletteItem {
                id: "toggle_panel".into(),
                label: tr("Toggle panel"),
                hint: "Ctrl+Shift+B".into(),
            },
            PaletteItem {
                id: "compact".into(),
                label: tr("Compact now"),
                hint: tr("session"),
            },
            PaletteItem {
                id: "toggle_mode".into(),
                label: tr("Toggle spark/inferno mode"),
                hint: String::new(),
            },
            PaletteItem {
                id: "cycle_permission".into(),
                label: tr("Cycle permission preset"),
                hint: String::new(),
            },
            PaletteItem {
                id: "search_sessions".into(),
                label: tr("Search sessions"),
                hint: "Ctrl+K".into(),
            },
            PaletteItem {
                id: "tab_changes".into(),
                label: tr("Changes"),
                hint: "Ctrl+1".into(),
            },
            PaletteItem {
                id: "tab_terminal".into(),
                label: tr("Terminal"),
                hint: "Ctrl+2".into(),
            },
            PaletteItem {
                id: "tab_files".into(),
                label: tr("Files"),
                hint: "Ctrl+3".into(),
            },
            PaletteItem {
                id: "tab_context".into(),
                label: tr("Context"),
                hint: "Ctrl+4".into(),
            },
            PaletteItem {
                id: "tab_find".into(),
                label: tr("Find"),
                hint: "Ctrl+5".into(),
            },
        ];
        for entry in &self.sidebar.sessions {
            items.push(PaletteItem {
                id: format!("session:{}", entry.id),
                label: entry.label(),
                hint: tr("session"),
            });
        }
        items
    }

    fn run_palette_item(&mut self, id: &str) {
        match id {
            "new_task" => self.new_task(),
            "settings" => self.settings_open = true,
            "toggle_sidebar" => self.left_open = !self.left_open,
            "toggle_panel" => self.right_open = !self.right_open,
            "compact" => {
                if !self.session_id.is_empty() {
                    self.request(
                        RespKind::Plain,
                        rpc::SESSION_COMPACT,
                        json!({"session_id": self.session_id}),
                    );
                }
            }
            "toggle_mode" => self.toggle_mode(),
            "cycle_permission" => self.cycle_permission(),
            "search_sessions" => {
                self.left_open = true;
                self.search_focus = true;
            }
            "tab_changes" => {
                self.side_tab = RightTab::Changes;
                self.right_open = true;
            }
            "tab_terminal" => {
                self.side_tab = RightTab::Terminal;
                self.right_open = true;
            }
            "tab_files" => {
                self.side_tab = RightTab::Files;
                self.right_open = true;
            }
            "tab_context" => {
                self.side_tab = RightTab::Context;
                self.right_open = true;
            }
            "tab_find" => {
                self.side_tab = RightTab::Find;
                self.right_open = true;
            }
            other => {
                if let Some(session_id) = other.strip_prefix("session:") {
                    self.resume_session(session_id.to_string());
                }
            }
        }
    }

    fn palette_window(&mut self, ctx: &egui::Context) {
        let mut open = true;
        let mut escape = false;
        let mut run: Option<PaletteItem> = None;
        egui::Window::new(tr("Command palette"))
            .anchor(egui::Align2::CENTER_TOP, [0.0, 70.0])
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.palette.query)
                        .hint_text(tr("Type a command…"))
                        .desired_width(420.0),
                );
                if !response.has_focus() {
                    response.request_focus();
                }
                if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                    escape = true;
                }
                if ui.input(|input| input.key_pressed(egui::Key::ArrowDown)) {
                    self.palette.move_selection(1);
                }
                if ui.input(|input| input.key_pressed(egui::Key::ArrowUp)) {
                    self.palette.move_selection(-1);
                }
                if ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                    run = self.palette.selected_item();
                }
                let filtered = self.palette.filtered();
                if filtered.is_empty() {
                    ui.label(theme::text(tr("No matches"), 12.0, text_secondary()));
                    return;
                }
                let selected = self.palette.selected.min(filtered.len() - 1);
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| {
                        for (index, item) in filtered.iter().enumerate() {
                            let text = if item.hint.is_empty() {
                                item.label.clone()
                            } else {
                                format!("{}   {}", item.label, item.hint)
                            };
                            if ui.selectable_label(index == selected, text).clicked() {
                                run = Some(item.clone());
                            }
                        }
                    });
            });
        if let Some(item) = run {
            self.palette.close();
            self.run_palette_item(&item.id);
        } else if !open || escape {
            self.palette.close();
        }
    }

    fn image_preview_window(&mut self, ctx: &egui::Context) {
        let Some((path, bytes, zoom)) = self
            .image_preview
            .as_ref()
            .map(|preview| (preview.path.clone(), preview.bytes.clone(), preview.zoom))
        else {
            return;
        };
        let mut zoom = zoom;
        let mut open = true;
        egui::Window::new(tr("Image preview"))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(theme::mono(path.clone(), 12.0, accent2()));
                ui.horizontal(|ui| {
                    if ui.button("−").clicked() {
                        zoom = (zoom - 0.25).max(0.5);
                    }
                    ui.label(format!("{:.0}%", zoom * 100.0));
                    if ui.button("+").clicked() {
                        zoom = (zoom + 0.25).min(3.0);
                    }
                });
                let uri = format!("bytes://image-preview-{path}");
                ui.add(
                    egui::Image::from_bytes(uri, bytes)
                        .max_size(egui::vec2(560.0 * zoom, 380.0 * zoom)),
                );
            });
        if let Some(state) = self.image_preview.as_mut() {
            state.zoom = zoom;
        }
        if !open {
            self.image_preview = None;
        }
    }
}

fn main() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([900.0, 640.0])
        .with_title("Apatra");
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "Apatra",
        options,
        Box::new(|cc| Ok(Box::new(ApatraApp::new(cc)))),
    )
}
