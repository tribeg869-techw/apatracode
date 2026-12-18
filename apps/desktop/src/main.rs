mod theme;

use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use apatracode_client::{engine_from_env, EngineClient};
use apatracode_core::serve;
use apatracode_desktop_state::*;
use apatracode_protocol::rpc;
use apatracode_protocol::{ApprovalRequest, TurnEvent};
use eframe::egui;
use egui::{Color32, CornerRadius, Frame, Layout, Margin, Stroke};
use serde_json::{json, Value};

use theme::{
    ACCENT, ACCENT2, BG_BASE, BG_RAISED, BG_SURFACE, ERROR, INFO, SUCCESS, TEXT_PRIMARY,
    TEXT_SECONDARY, WARNING,
};

const WINDOW_TOKENS: f32 = 128_000.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RightTab {
    Changes,
    Terminal,
    Files,
    Context,
    Find,
}

impl RightTab {
    const ALL: [RightTab; 5] = [
        RightTab::Changes,
        RightTab::Terminal,
        RightTab::Files,
        RightTab::Context,
        RightTab::Find,
    ];

    fn label(self) -> &'static str {
        match self {
            RightTab::Changes => "Changes",
            RightTab::Terminal => "Terminal",
            RightTab::Files => "Files",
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
}

enum Msg {
    Note(apatracode_protocol::rpc::Notification),
    Response {
        kind: RespKind,
        result: Result<Value, String>,
    },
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
}

impl ApatraApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        egui_extras::install_image_loaders(&cc.egui_ctx);

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let (tx, rx) = std::sync::mpsc::channel();
        let model = std::env::var("APATRACODE_MODEL").unwrap_or_else(|_| "no model".to_string());
        let base_url = std::env::var("APATRACODE_BASE_URL")
            .unwrap_or_else(|_| "https://api.openai.com/v1".to_string());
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
            mode: "build".to_string(),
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
        };

        let setup = app.rt.block_on(async {
            let engine = engine_from_env().map_err(|e| e.to_string())?;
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
            Ok::<_, String>((client, session, sessions))
        });

        match setup {
            Ok((mut client, session, sessions)) => {
                app.session_id = session["session_id"].as_str().unwrap_or_default().to_string();
                app.sidebar.apply_sessions(&sessions);
                app.sidebar.set_active(Some(app.session_id.clone()));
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
            }
            Err(err) => {
                app.engine_error = Some(err);
            }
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
        self.request(RespKind::Sessions, rpc::SESSION_LIST, json!({"cwd": self.cwd}));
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
        let next = if self.mode == "plan" { "build" } else { "plan" };
        self.mode = next.to_string();
        let params = json!({"session_id": self.session_id, "mode": next});
        self.request(RespKind::Plain, rpc::SESSION_SET_MODE, params);
    }

    fn send_prompt(&mut self) {
        if self.running || self.client.is_none() {
            return;
        }
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return;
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
                    text: format!("tool result: {}", content.chars().take(80).collect::<String>()),
                }),
                _ => {}
            }
        }
    }

    fn handle_event(&mut self, event: TurnEvent) {
        let now = now_ms();
        self.timeline.apply_event(&event, now);
        self.terminal.apply_event(&event);
        self.changes.apply_event(&event);
        if let TurnEvent::TurnFinished { .. } = event {
            self.running = false;
            self.turn_id = None;
            self.refresh_sessions();
        }
    }

    fn drain_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Note(note) => {
                    if note.method == rpc::TURN_EVENT
                        && let Ok(event) =
                            serde_json::from_value::<TurnEvent>(note.params["event"].clone())
                    {
                        self.handle_event(event);
                    } else if note.method == rpc::APPROVAL_REQUEST
                        && let Ok(request) = serde_json::from_value::<ApprovalRequest>(note.params)
                    {
                        self.approval.request(request);
                    }
                }
                Msg::Response { kind, result } => match (kind, result) {
                    (RespKind::TurnStart, Ok(value)) => {
                        self.turn_id = value["turn_id"].as_str().map(str::to_string);
                    }
                    (RespKind::TurnStart, Err(err)) => {
                        self.running = false;
                        self.timeline.running_since_ms = None;
                        self.timeline.cards.push(Card::Notice { text: format!("error: {err}") });
                    }
                    (RespKind::NewSession, Ok(value)) => {
                        self.session_id = value["session_id"].as_str().unwrap_or_default().to_string();
                        self.sidebar.set_active(Some(self.session_id.clone()));
                        self.timeline = TimelineState::default();
                        self.changes = ChangesState::default();
                        self.terminal = TerminalState::default();
                        self.approval.pending = None;
                        self.running = false;
                        self.mode = "build".to_string();
                        self.refresh_sessions();
                    }
                    (RespKind::Resumed, Ok(value)) => {
                        self.session_id = value["session_id"].as_str().unwrap_or_default().to_string();
                        self.sidebar.set_active(Some(self.session_id.clone()));
                        self.load_history(value["messages"].as_array().map(Vec::as_slice).unwrap_or_default());
                        self.changes = ChangesState::default();
                        self.terminal = TerminalState::default();
                        self.running = false;
                        self.mode = "build".to_string();
                    }
                    (RespKind::Sessions, Ok(value)) => self.sidebar.apply_sessions(&value),
                    (RespKind::FilesList, Ok(value)) => {
                        if value["ok"] == true {
                            self.files.set_listing(value["content"].as_str().unwrap_or_default());
                        }
                    }
                    (RespKind::FindResults, Ok(value)) => {
                        if value["ok"] == true {
                            self.find.set_results(value["content"].as_str().unwrap_or_default());
                        }
                    }
                    (RespKind::FilesPreview { path }, Ok(value)) => {
                        if value["ok"] == true {
                            self.files.set_preview(&path, value["content"].as_str().unwrap_or_default());
                        }
                    }
                    (RespKind::FindPreview { path }, Ok(value)) => {
                        if value["ok"] == true {
                            self.find.set_preview(&path, value["content"].as_str().unwrap_or_default());
                        }
                    }
                    (_, Err(err)) => {
                        self.timeline.cards.push(Card::Notice { text: format!("error: {err}") });
                    }
                    _ => {}
                },
            }
        }
    }

    fn context_percent(&self) -> u32 {
        let chars: usize = self
            .timeline
            .cards
            .iter()
            .map(|card| match card {
                Card::User { text } | Card::Assistant { text, .. } | Card::Notice { text } => {
                    text.chars().count()
                }
                Card::Tool { preview, output, .. } => {
                    preview.chars().count() + output.as_deref().unwrap_or("").chars().count()
                }
            })
            .sum();
        let tokens = chars / 4;
        ((tokens as f32 / WINDOW_TOKENS) * 100.0).round().min(100.0) as u32
    }

    fn pulse_color(&self) -> Color32 {
        if self.reduce_motion {
            return ACCENT;
        }
        let secs = self.started.elapsed().as_secs_f32();
        theme::lerp_color(ACCENT, ACCENT2, theme::pulse(secs / 0.9))
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let (ctrl, shift, b, n, k, comma) = ctx.input(|i| {
            (
                i.modifiers.ctrl,
                i.modifiers.shift,
                i.key_pressed(egui::Key::B),
                i.key_pressed(egui::Key::N),
                i.key_pressed(egui::Key::K),
                i.key_pressed(egui::Key::Comma),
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
        } else if ctrl && comma {
            self.settings_open = true;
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
            .frame(Frame::new().fill(BG_SURFACE).inner_margin(Margin::symmetric(8, 6)))
            .show(root, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Image::new(egui::include_image!("../../../assets/logo.png"))
                            .fit_to_exact_size(egui::vec2(22.0, 22.0)),
                    );
                    ui.label(theme::bold("Apatra", 14.0, TEXT_PRIMARY));
                    ui.separator();
                    let title = self
                        .sidebar
                        .sessions
                        .iter()
                        .find(|s| s.id == self.session_id)
                        .map(|s| s.preview.clone())
                        .filter(|p| !p.is_empty())
                        .unwrap_or_else(|| "New task".to_string());
                    ui.label(theme::text(title.chars().take(60).collect::<String>(), 13.0, TEXT_SECONDARY));

                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("⚙").on_hover_text("Settings (Ctrl+,)").clicked() {
                            self.settings_open = true;
                        }
                        let mode_label = if self.mode == "plan" { "Plan" } else { "Build" };
                        if ui.small_button(mode_label).on_hover_text("Toggle build/plan mode").clicked() {
                            self.toggle_mode();
                        }
                    });
                });
            });
    }

    fn sidebar_ui(&mut self, root: &mut egui::Ui) {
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
            .frame(Frame::new().fill(BG_SURFACE).inner_margin(Margin::same(10)));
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
                    ui.label(theme::bold("Apatra", 15.0, TEXT_PRIMARY));
                });
                ui.add_space(8.0);
                if ui
                    .add_sized([ui.available_width(), 30.0], egui::Button::new(theme::bold("＋ New task", 13.0, BG_BASE)).fill(ACCENT))
                    .clicked()
                {
                    self.new_task();
                }
                ui.add_space(6.0);
                let search = ui.add(
                    egui::TextEdit::singleline(&mut self.sidebar.filter)
                        .hint_text("Search sessions")
                        .desired_width(f32::INFINITY),
                );
                if self.search_focus {
                    search.request_focus();
                    self.search_focus = false;
                }
                ui.add_space(6.0);
                ui.label(theme::text(format!("Active  ·  {}", self.sidebar.visible().len()), 12.0, TEXT_SECONDARY));
                egui::ScrollArea::vertical()
                    .id_salt("sessions")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let active = self.sidebar.active_id.clone();
                        let entries: Vec<SessionEntry> = self.sidebar.visible().into_iter().cloned().collect();
                        for entry in entries {
                            let title = if entry.preview.is_empty() {
                                entry.id.clone()
                            } else {
                                entry.preview.chars().take(28).collect::<String>()
                            };
                            let selected = active.as_deref() == Some(entry.id.as_str());
                            let label = format!("{title}  ·  {}", age_label(entry.updated_at));
                            if ui.selectable_label(selected, label).clicked() {
                                self.resume_session(entry.id.clone());
                            }
                        }
                    });
                ui.with_layout(Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.label(theme::text(
                        format!("this computer · v{}", env!("CARGO_PKG_VERSION")),
                        11.0,
                        TEXT_SECONDARY,
                    ));
                });
            },
        );
        self.left_open = open;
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
            .frame(Frame::new().fill(BG_SURFACE).inner_margin(Margin::same(10)));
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
                            format!("Changes {changes_count}")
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
                    RightTab::Context => self.context_ui(ui),
                    RightTab::Find => self.find_ui(ui),
                }
            },
        );
        self.right_open = open;
    }

    fn changes_ui(&mut self, ui: &mut egui::Ui) {
        let (added, removed) = self.changes.totals();
        ui.label(theme::text(
            format!(
                "All changes · {} files  +{added} -{removed}",
                self.changes.files.len()
            ),
            12.0,
            TEXT_SECONDARY,
        ));
        if self.changes.files.is_empty() {
            ui.add_space(12.0);
            ui.label(theme::text(
                "No changes yet. Writes and edits land here.",
                12.0,
                TEXT_SECONDARY,
            ));
            return;
        }
        egui::ScrollArea::vertical().id_salt("changes").show(ui, |ui| {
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
                    .fill(BG_RAISED)
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let arrow = if file.expanded { "▾" } else { "▸" };
                            if ui.small_button(arrow).clicked() {
                                self.changes.toggle(&file.path);
                            }
                            ui.label(theme::mono(file.path.clone(), 12.5, TEXT_PRIMARY));
                            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(theme::mono(format!("-{}", file.removed), 12.0, ERROR));
                                ui.label(theme::mono(format!("+{}", file.added), 12.0, SUCCESS));
                            });
                        });
                        if file.expanded {
                            let mut shown = 0;
                            for line in file.diff.lines() {
                                if line.starts_with("--- ") || line.starts_with("+++ ") {
                                    continue;
                                }
                                shown += 1;
                                if shown > 200 {
                                    ui.label(theme::text("… more diff lines", 11.0, TEXT_SECONDARY));
                                    break;
                                }
                                let color = if line.starts_with('+') {
                                    SUCCESS
                                } else if line.starts_with('-') {
                                    ERROR
                                } else if line.starts_with("@@") {
                                    INFO
                                } else {
                                    TEXT_SECONDARY
                                };
                                ui.label(theme::mono(line.to_string(), 12.0, color));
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
            ui.label(theme::text("No commands yet. run_command output lands here.", 12.0, TEXT_SECONDARY));
            return;
        }
        egui::ScrollArea::vertical().id_salt("terminal").show(ui, |ui| {
            for entry in &self.terminal.entries {
                Frame::new()
                    .fill(BG_RAISED)
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.label(theme::mono(format!("$ {}", entry.command), 12.5, TEXT_PRIMARY));
                        match entry.ok {
                            None => {
                                ui.label(theme::text("running…", 12.0, WARNING));
                            }
                            Some(true) => {
                                ui.label(theme::text("exit ok", 12.0, SUCCESS));
                            }
                            Some(false) => {
                                ui.label(theme::text("failed", 12.0, ERROR));
                            }
                        }
                        if let Some(output) = &entry.output {
                            let mut job = theme::mono(output.clone(), 12.0, TEXT_SECONDARY);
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
            if ui.button("Refresh").clicked() {
                self.call_read("list_files", json!({"depth": 3}), RespKind::FilesList);
            }
            ui.label(theme::text(format!("{} files", self.files.entries.len()), 12.0, TEXT_SECONDARY));
        });
        if let Some(preview) = &self.files.preview {
            Frame::new()
                .fill(BG_RAISED)
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.label(theme::mono(preview.path.clone(), 12.0, ACCENT2));
                    let mut job = theme::mono(preview.content.clone(), 12.0, TEXT_PRIMARY);
                    job.wrap.max_width = ui.available_width();
                    ui.label(job);
                });
            ui.add_space(6.0);
        }
        if self.files.entries.is_empty() {
            ui.label(theme::text("Press Refresh to list the workspace.", 12.0, TEXT_SECONDARY));
            return;
        }
        egui::ScrollArea::vertical().id_salt("files").show(ui, |ui| {
            let entries = self.files.entries.clone();
            for path in entries {
                if ui.selectable_label(false, theme::mono(path.clone(), 12.0, TEXT_PRIMARY)).clicked() {
                    self.call_read(
                        "read_file",
                        json!({"path": path, "start_line": 1, "limit": 200}),
                        RespKind::FilesPreview { path },
                    );
                }
            }
        });
    }

    fn context_ui(&mut self, ui: &mut egui::Ui) {
        let (added, removed) = self.changes.totals();
        let rows = [
            ("session", self.session_id.clone()),
            ("cwd", self.cwd.clone()),
            ("model", self.model.clone()),
            ("mode", self.mode.clone()),
            ("context", format!("~{}%", self.context_percent())),
            ("changes", format!("{} files +{added} -{removed}", self.changes.files.len())),
        ];
        for (label, value) in rows {
            ui.horizontal(|ui| {
                ui.label(theme::text(format!("{label:<8}"), 12.0, TEXT_SECONDARY));
                ui.label(theme::mono(value, 12.0, TEXT_PRIMARY));
            });
        }
    }

    fn find_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.find.query).hint_text("Search files").desired_width(160.0));
            if ui.button("Find").clicked() && !self.find.query.trim().is_empty() {
                let query = self.find.query.trim().to_string();
                self.call_read("grep", json!({"query": query}), RespKind::FindResults);
            }
        });
        if let Some(preview) = &self.find.preview {
            Frame::new()
                .fill(BG_RAISED)
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.label(theme::mono(preview.path.clone(), 12.0, ACCENT2));
                    let mut job = theme::mono(preview.content.clone(), 12.0, TEXT_PRIMARY);
                    job.wrap.max_width = ui.available_width();
                    ui.label(job);
                });
            ui.add_space(6.0);
        }
        if self.find.hits.is_empty() {
            ui.label(theme::text("Type a word and press Find.", 12.0, TEXT_SECONDARY));
            return;
        }
        egui::ScrollArea::vertical().id_salt("find").show(ui, |ui| {
            let hits = self.find.hits.clone();
            for hit in hits {
                let label = format!("{}:{}  {}", hit.path, hit.line, hit.text);
                if ui.selectable_label(false, theme::mono(label, 12.0, TEXT_PRIMARY)).clicked() {
                    let start = hit.line.saturating_sub(6).max(1);
                    self.call_read(
                        "read_file",
                        json!({"path": hit.path, "start_line": start, "limit": 24}),
                        RespKind::FindPreview { path: hit.path },
                    );
                }
            }
        });
    }

    fn timeline_ui(&mut self, ui: &mut egui::Ui) {
        if self.timeline.cards.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(40.0);
                let (glow_rect, _) = ui.allocate_exact_size(egui::vec2(120.0, 120.0), egui::Sense::hover());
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
                ui.label(theme::bold("Apatra", 22.0, ACCENT));
                ui.label(theme::text(
                    "Ask for follow-up changes…  Type below and press Enter.",
                    13.0,
                    TEXT_SECONDARY,
                ));
                ui.add_space(8.0);
                if ui.button("New task").clicked() {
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
                let (added, removed) = self.changes.totals();
                let first_change = self.changes.files.first().map(|f| f.path.clone());
                for (index, card) in cards.iter().enumerate() {
                    let kind = match card {
                        Card::User { .. } => "user",
                        Card::Assistant { .. } => "assistant",
                        Card::Tool { .. } => "tool",
                        Card::Notice { .. } => "notice",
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
                                    .fill(BG_RAISED)
                                    .corner_radius(CornerRadius::same(12))
                                    .inner_margin(Margin::same(10))
                                    .show(ui, |ui| {
                                        let mut job = theme::text(text.clone(), 13.0, TEXT_PRIMARY);
                                        job.wrap.max_width = 460.0;
                                        ui.label(job);
                                    });
                            });
                        }
                        Card::Assistant { text, steps, elapsed_ms } => {
                            Frame::new()
                                .fill(BG_SURFACE)
                                .stroke(Stroke::new(1.0, BG_RAISED))
                                .corner_radius(CornerRadius::same(12))
                                .inner_margin(Margin::same(12))
                                .show(ui, |ui| {
                                    let header = match elapsed_ms {
                                        Some(ms) => format!("Ran {steps} steps · {:.1}s", *ms as f32 / 1000.0),
                                        None => format!("Ran {steps} steps"),
                                    };
                                    ui.label(theme::text(header, 11.5, TEXT_SECONDARY));
                                    let mut job = theme::text(text.clone(), 13.0, TEXT_PRIMARY);
                                    job.wrap.max_width = ui.available_width();
                                    ui.label(job);
                                    if !self.changes.files.is_empty() {
                                        let label = format!(
                                            "{} changed files  +{added} -{removed}  ›",
                                            self.changes.files.len()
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
                        Card::Tool { tool, preview, ok, output, .. } => {
                            Frame::new()
                                .fill(BG_SURFACE)
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::same(8))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let dot_color = match ok {
                                            Some(true) => SUCCESS,
                                            Some(false) => ERROR,
                                            None => self.pulse_color(),
                                        };
                                        ui.label(theme::text("●", 12.0, dot_color));
                                        ui.label(theme::mono(tool.clone(), 12.0, TEXT_PRIMARY));
                                        ui.label(theme::mono(preview.clone(), 12.0, TEXT_SECONDARY));
                                    });
                                    if let Some(line) = output
                                        && !line.is_empty()
                                    {
                                        ui.label(theme::mono(line.clone(), 11.5, TEXT_SECONDARY));
                                    }
                                });
                            ui.add_space(4.0);
                        }
                        Card::Notice { text } => {
                            ui.label(theme::text(format!("· {text}"), 12.0, TEXT_SECONDARY));
                        }
                    }
                    });
                }
            });
    }

    fn approval_ui(&mut self, ui: &mut egui::Ui, request: &ApprovalRequest) {
        Frame::new()
            .fill(BG_SURFACE)
            .stroke(Stroke::new(1.5, self.pulse_color()))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.label(theme::bold(format!("approval needed · {}", request.tool), 13.0, ACCENT2));
                ui.label(theme::text(request.summary.clone(), 12.5, TEXT_PRIMARY));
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
                            SUCCESS
                        } else if line.starts_with('-') {
                            ERROR
                        } else {
                            TEXT_SECONDARY
                        };
                        let mut job = theme::mono(line.to_string(), 12.0, color);
                        job.wrap.max_width = ui.available_width();
                        ui.label(job);
                    }
                }
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(theme::bold("Allow once (y)", 12.0, BG_BASE)).fill(ACCENT)).clicked() {
                        self.answer_approval('y');
                    }
                    if ui.button("Allow session (a)").clicked() {
                        self.answer_approval('a');
                    }
                    if ui.button("Deny (n)").clicked() {
                        self.answer_approval('n');
                    }
                });
            });
    }

    fn composer_ui(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        if !self.attached.is_empty() {
            ui.horizontal_wrapped(|ui| {
                let mut remove = None;
                for (index, path) in self.attached.iter().enumerate() {
                    let name = Path::new(path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(path)
                        .to_string();
                    if ui.small_button(format!("{name} ✕")).clicked() {
                        remove = Some(index);
                    }
                }
                if let Some(index) = remove {
                    self.attached.remove(index);
                }
            });
        }
        Frame::new()
            .fill(BG_SURFACE)
            .stroke(Stroke::new(1.0, BG_RAISED))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.input)
                            .hint_text("Ask for follow-up changes…")
                            .desired_rows(2)
                            .desired_width((ui.available_width() - 70.0).max(120.0))
                            .frame(Frame::new()),
                    );
                    ui.vertical(|ui| {
                        if ui.small_button("📎").on_hover_text("Attach a file").clicked()
                            && let Some(paths) = rfd::FileDialog::new().pick_files()
                        {
                            for path in paths {
                                self.attached.push(path.display().to_string());
                            }
                        }
                        if self.running {
                            if ui
                                .add(egui::Button::new(theme::bold("■", 15.0, BG_BASE)).fill(ERROR))
                                .on_hover_text("Stop (Esc)")
                                .clicked()
                            {
                                self.stop_turn();
                            }
                        } else if ui
                            .add(egui::Button::new(theme::bold("↑", 15.0, BG_BASE)).fill(ACCENT))
                            .on_hover_text("Send (Enter)")
                            .clicked()
                        {
                            self.send_prompt();
                        }
                    });
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(theme::text("✦", 12.0, ACCENT2));
                    ui.label(theme::mono(self.model.clone(), 12.0, TEXT_PRIMARY))
                        .on_hover_text("Model (APATRACODE_MODEL)");
                    ui.label(theme::text("🛡", 12.0, TEXT_SECONDARY))
                        .on_hover_text("Writes and commands always ask for approval");
                    let mode_label = if self.mode == "plan" { "⚖ Plan" } else { "⚖ Build" };
                    if ui.add(egui::Button::new(theme::mono(mode_label, 12.0, ACCENT)).fill(theme::accent_soft())).clicked() {
                        self.toggle_mode();
                    }
                    if ui.small_button("📁").on_hover_text(self.cwd.clone()).clicked() {
                        ctx.copy_text(self.cwd.clone());
                    }
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(branch) = self.branch.clone() {
                            ui.label(theme::mono(format!("⑂ {branch}"), 12.0, TEXT_SECONDARY));
                        }
                    });
                });
            });
        let (enter, shift) = ctx.input(|i| (i.key_pressed(egui::Key::Enter), i.modifiers.shift));
        if enter && !shift {
            self.send_prompt();
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.settings_open;
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(360.0)
            .show(ctx, |ui| {
                ui.label(theme::bold("Appearance", 13.0, TEXT_PRIMARY));
                ui.horizontal_wrapped(|ui| {
                    let swatches = [
                        ("bg", BG_BASE),
                        ("surface", BG_SURFACE),
                        ("raised", BG_RAISED),
                        ("text", TEXT_PRIMARY),
                        ("muted", TEXT_SECONDARY),
                        ("accent", ACCENT),
                        ("gold", ACCENT2),
                        ("ok", SUCCESS),
                        ("warn", WARNING),
                        ("err", ERROR),
                        ("info", INFO),
                        ("think", theme::THINKING),
                    ];
                    for (index, (name, color)) in swatches.into_iter().enumerate() {
                        let selected = self.settings_swatch == index;
                        if ui
                            .add(egui::Button::new(theme::text(name, 11.0, if selected { BG_BASE } else { TEXT_PRIMARY })).fill(color))
                            .clicked()
                        {
                            self.settings_swatch = index;
                        }
                    }
                });
                ui.checkbox(&mut self.reduce_motion, "Reduce motion");
                ui.separator();
                ui.label(theme::bold("Environment (read-only)", 13.0, TEXT_PRIMARY));
                for (label, value) in [
                    ("model", self.model.clone()),
                    ("base URL", self.base_url.clone()),
                    ("data dir", self.data_dir.clone()),
                    ("cwd", self.cwd.clone()),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(theme::text(label, 12.0, TEXT_SECONDARY));
                        ui.label(theme::mono(value, 12.0, TEXT_PRIMARY));
                    });
                }
                ui.label(theme::text("Models and providers are configured in a later milestone.", 12.0, TEXT_SECONDARY));
                ui.label(theme::text("Font: Spline Sans Mono (OFL) · letter spacing -0.25", 11.0, TEXT_SECONDARY));
            });
        self.settings_open = open;
    }
}

impl eframe::App for ApatraApp {
    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = root.ctx().clone();
        self.drain_messages();
        self.handle_shortcuts(&ctx);
        if self.running
            || self.approval.pending.is_some()
            || (self.timeline.cards.is_empty() && !self.reduce_motion)
        {
            ctx.request_repaint_after(Duration::from_millis(50));
        }

        self.top_bar(root);
        self.sidebar_ui(root);
        self.right_panel_ui(root);
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG_BASE).inner_margin(Margin::same(12)))
            .show(root, |ui| {
                if let Some(err) = &self.engine_error {
                    Frame::new()
                        .fill(BG_SURFACE)
                        .stroke(Stroke::new(1.0, ERROR))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.label(theme::bold("The engine could not start", 13.0, ERROR));
                            ui.label(theme::mono(err.clone(), 12.0, TEXT_PRIMARY));
                            ui.label(theme::text("Set APATRACODE_MODEL and restart Apatra.", 12.0, TEXT_SECONDARY));
                        });
                    return;
                }
                let pending = self.approval.pending.clone();
                self.timeline_ui(ui);
                ui.add_space(8.0);
                if let Some(request) = &pending {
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
                    .add(egui::Button::new(theme::bold(label, 14.0, TEXT_PRIMARY)).fill(BG_RAISED))
                    .on_hover_text("Toggle sidebar (Ctrl+B)")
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
                    .add(egui::Button::new(theme::bold(label, 14.0, TEXT_PRIMARY)).fill(BG_RAISED))
                    .on_hover_text("Toggle panel (Ctrl+Shift+B)")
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
