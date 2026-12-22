//! Headless state for the desktop client: no egui types, fully unit-tested.

use apatracode_protocol::{ApprovalDecision, ApprovalRequest, TurnEnd, TurnEvent};
use serde_json::{Value, json};

// ---------- Sidebar ----------

#[derive(Debug, Clone, PartialEq)]
pub struct SessionEntry {
    pub id: String,
    pub cwd: String,
    pub updated_at: u64,
    pub preview: String,
    pub title: Option<String>,
    pub pinned: bool,
    pub archived: bool,
    pub agent: Option<String>,
}

impl SessionEntry {
    /// Shown name: explicit title, else the first user message preview.
    pub fn label(&self) -> String {
        match &self.title {
            Some(title) if !title.trim().is_empty() => title.clone(),
            _ => self.preview.clone(),
        }
    }
}

#[derive(Debug, Default)]
pub struct SidebarState {
    pub sessions: Vec<SessionEntry>,
    pub active_id: Option<String>,
    pub filter: String,
    pub project_filter: Option<String>,
    pub show_archived: bool,
    pub content_matches: Option<std::collections::BTreeSet<String>>,
    pub rename_target: Option<String>,
    pub rename_text: String,
}

impl SidebarState {
    pub fn apply_sessions(&mut self, result: &Value) {
        let mut sessions = Vec::new();
        if let Some(array) = result["sessions"].as_array() {
            for item in array {
                let Some(id) = item["session_id"].as_str() else {
                    continue;
                };
                sessions.push(SessionEntry {
                    id: id.to_string(),
                    cwd: item["cwd"].as_str().unwrap_or_default().to_string(),
                    updated_at: item["updated_at"].as_u64().unwrap_or(0),
                    preview: item["preview"].as_str().unwrap_or_default().to_string(),
                    title: item["title"].as_str().map(str::to_string),
                    pinned: item["pinned"].as_bool().unwrap_or(false),
                    archived: item["archived"].as_bool().unwrap_or(false),
                    agent: item["agent"].as_str().map(str::to_string),
                });
            }
        }
        self.sessions = sessions;
        self.content_matches = None;
    }

    /// Applies `session/search` hits as a temporary id filter.
    pub fn apply_search(&mut self, result: &Value) {
        let ids: std::collections::BTreeSet<String> = result["sessions"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item["session_id"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        self.content_matches = Some(ids);
    }

    pub fn clear_search(&mut self) {
        self.content_matches = None;
    }

    pub fn begin_rename(&mut self, id: &str) -> bool {
        let Some(session) = self.sessions.iter().find(|session| session.id == id) else {
            return false;
        };
        self.rename_target = Some(id.to_string());
        self.rename_text = session.title.clone().unwrap_or_default();
        true
    }

    pub fn cancel_rename(&mut self) {
        self.rename_target = None;
        self.rename_text.clear();
    }

    /// Params for `session/rename`; updates the local row and clears any blank title.
    pub fn commit_rename(&mut self) -> Option<Value> {
        let id = self.rename_target.clone()?;
        let trimmed = self.rename_text.trim().to_string();
        let title = (!trimmed.is_empty()).then_some(trimmed);
        if let Some(session) = self.sessions.iter_mut().find(|session| session.id == id) {
            session.title = title.clone();
        }
        self.rename_target = None;
        self.rename_text.clear();
        Some(json!({"session_id": id, "title": title}))
    }

    /// Flips the pinned flag locally and returns the `session/pin` params.
    pub fn toggle_pin_patch(&mut self, id: &str) -> Option<Value> {
        let session = self.sessions.iter_mut().find(|session| session.id == id)?;
        session.pinned = !session.pinned;
        Some(json!({"session_id": id, "pinned": session.pinned}))
    }

    /// Flips the archived flag locally and returns the `session/archive` params.
    pub fn toggle_archive_patch(&mut self, id: &str) -> Option<Value> {
        let session = self.sessions.iter_mut().find(|session| session.id == id)?;
        session.archived = !session.archived;
        Some(json!({"session_id": id, "archived": session.archived}))
    }

    pub fn set_active(&mut self, id: Option<String>) {
        self.active_id = id;
    }

    pub fn visible(&self) -> Vec<&SessionEntry> {
        let needle = self.filter.trim().to_lowercase();
        self.sessions
            .iter()
            .filter(|session| !session.archived || self.show_archived)
            .filter(|session| {
                self.project_filter
                    .as_deref()
                    .is_none_or(|project| session.cwd == project)
            })
            .filter(|session| {
                if let Some(ids) = &self.content_matches {
                    return ids.contains(&session.id);
                }
                needle.is_empty()
                    || session.label().to_lowercase().contains(&needle)
                    || session.preview.to_lowercase().contains(&needle)
                    || session.cwd.to_lowercase().contains(&needle)
                    || session
                        .agent
                        .as_deref()
                        .is_some_and(|agent| agent.to_lowercase().contains(&needle))
            })
            .collect()
    }

    /// Distinct project directories in first-seen order.
    pub fn projects(&self) -> Vec<String> {
        let mut projects = Vec::new();
        for session in &self.sessions {
            if !projects.contains(&session.cwd) {
                projects.push(session.cwd.clone());
            }
        }
        projects
    }

    /// Active group holds the selected session; the rest are finished.
    pub fn groups(&self) -> (Vec<&SessionEntry>, Vec<&SessionEntry>) {
        let mut active = Vec::new();
        let mut finished = Vec::new();
        for session in self.visible() {
            if self.active_id.as_deref() == Some(session.id.as_str()) {
                active.push(session);
            } else {
                finished.push(session);
            }
        }
        (active, finished)
    }
}

// ---------- Timeline ----------

#[derive(Debug, Clone, PartialEq)]
pub enum Card {
    User {
        text: String,
    },
    Assistant {
        text: String,
        steps: u32,
        elapsed_ms: Option<u64>,
    },
    Tool {
        call_id: String,
        tool: String,
        preview: String,
        input: String,
        ok: Option<bool>,
        output: Option<String>,
        full_output: Option<String>,
        duration_ms: Option<u64>,
    },
    Notice {
        text: String,
    },
    Thinking {
        text: String,
        expanded: bool,
    },
}

/// Index ranges `(start, end)` of consecutive tool cards, for rolling them up in the timeline.
pub fn tool_runs(cards: &[Card]) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut index = 0;
    while index < cards.len() {
        if matches!(cards[index], Card::Tool { .. }) {
            let start = index;
            while index < cards.len() && matches!(cards[index], Card::Tool { .. }) {
                index += 1;
            }
            runs.push((start, index));
        } else {
            index += 1;
        }
    }
    runs
}

#[derive(Debug, Default)]
pub struct TimelineState {
    pub cards: Vec<Card>,
    pub running_since_ms: Option<u64>,
    pub tool_expanded: std::collections::BTreeSet<String>,
    tool_input_view: std::collections::BTreeSet<String>,
    tool_started: std::collections::HashMap<String, u64>,
}

fn first_line(text: &str, max: usize) -> String {
    text.lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(max)
        .collect()
}

fn tool_preview(tool: &str, arguments: &Value) -> String {
    match tool {
        "run_command" => arguments["command"].as_str().unwrap_or("").to_string(),
        _ => arguments["path"].as_str().unwrap_or("").to_string(),
    }
}

impl TimelineState {
    pub fn push_user(&mut self, text: impl Into<String>) {
        self.cards.push(Card::User { text: text.into() });
    }

    pub fn start_running(&mut self, now_ms: u64) {
        self.running_since_ms = Some(now_ms);
    }

    pub fn elapsed_ms(&self, now_ms: u64) -> Option<u64> {
        self.running_since_ms
            .map(|start| now_ms.saturating_sub(start))
    }

    /// Whether a tool card shows its details (default: collapsed summary row).
    pub fn tool_expanded(&self, call_id: &str) -> bool {
        self.tool_expanded.contains(call_id)
    }

    /// Expands or collapses a thinking card at `index`.
    pub fn toggle_thinking(&mut self, index: usize) {
        if let Some(Card::Thinking { expanded, .. }) = self.cards.get_mut(index) {
            *expanded = !*expanded;
        }
    }

    pub fn toggle_tool(&mut self, call_id: &str) {
        if !self.tool_expanded.remove(call_id) {
            self.tool_expanded.insert(call_id.to_string());
        }
    }

    /// Expanded tool cards default to the Output tab; the Input tab is opt-in.
    pub fn tool_shows_output(&self, call_id: &str) -> bool {
        !self.tool_input_view.contains(call_id)
    }

    pub fn set_tool_view(&mut self, call_id: &str, show_output: bool) {
        if show_output {
            self.tool_input_view.remove(call_id);
        } else {
            self.tool_input_view.insert(call_id.to_string());
        }
    }

    pub fn apply_event(&mut self, event: &TurnEvent, now_ms: u64) {
        match event {
            TurnEvent::ThinkingDelta { text } => {
                if let Some(Card::Thinking { text: current, .. }) = self.cards.last_mut() {
                    current.push_str(text);
                } else {
                    self.cards.push(Card::Thinking {
                        text: text.clone(),
                        expanded: false,
                    });
                }
            }
            TurnEvent::TextDelta { text } => {
                if let Some(Card::Assistant { text: current, .. }) = self.cards.last_mut() {
                    current.push_str(text);
                } else {
                    self.cards.push(Card::Assistant {
                        text: text.clone(),
                        steps: 0,
                        elapsed_ms: None,
                    });
                }
            }
            TurnEvent::ToolCall {
                call_id,
                tool,
                arguments,
            } => {
                if let Some(Card::Assistant { steps, .. }) = self
                    .cards
                    .iter_mut()
                    .rev()
                    .find(|card| matches!(card, Card::Assistant { .. }))
                {
                    *steps += 1;
                }
                self.tool_started.insert(call_id.clone(), now_ms);
                let input = serde_json::to_string_pretty(arguments)
                    .unwrap_or_else(|_| arguments.to_string());
                let input: String = input.chars().take(4000).collect();
                self.cards.push(Card::Tool {
                    call_id: call_id.clone(),
                    tool: tool.clone(),
                    preview: tool_preview(tool, arguments),
                    input,
                    ok: None,
                    output: None,
                    full_output: None,
                    duration_ms: None,
                });
            }
            TurnEvent::ToolResult {
                call_id,
                ok,
                content,
            } => {
                if let Some(Card::Tool {
                    ok: slot,
                    output,
                    full_output,
                    duration_ms,
                    ..
                }) = self.cards.iter_mut().rev().find(|card| {
                    matches!(card, Card::Tool { call_id: id, ok: None, .. } if id == call_id)
                }) {
                    *slot = Some(*ok);
                    *output = Some(first_line(content, 160));
                    *full_output = Some(content.clone());
                    *duration_ms = self
                        .tool_started
                        .remove(call_id)
                        .map(|started| now_ms.saturating_sub(started));
                }
            }
            TurnEvent::FileChanged { .. } => {}
            TurnEvent::ContextCompacted { .. } => {}
            TurnEvent::Usage { .. } => {}
            TurnEvent::ModelFallback { to, .. } => {
                self.cards.push(Card::Notice {
                    text: format!("model fallback → {to}"),
                });
            }
            TurnEvent::GoalStatus {
                active,
                turns,
                max_turns,
                message,
            } => {
                self.cards.push(Card::Notice {
                    text: format!(
                        "goal{}{message} ({turns}/{max_turns})",
                        if *active { ": " } else { " done: " }
                    ),
                });
            }
            TurnEvent::Verification { commands } => {
                let passed = commands.iter().filter(|entry| entry.ok).count();
                self.cards.push(Card::Notice {
                    text: format!("verification: {passed}/{} passed", commands.len()),
                });
            }
            TurnEvent::Subagent { .. } => {}
            TurnEvent::Hook {
                plugin,
                event,
                ok,
                output,
            } => {
                let detail = if output.is_empty() {
                    String::new()
                } else {
                    format!(": {output}")
                };
                self.cards.push(Card::Notice {
                    text: format!(
                        "hook {plugin}/{event} ({}){detail}",
                        if *ok { "ok" } else { "failed" }
                    ),
                });
            }
            TurnEvent::TurnFinished { reason } => {
                let label = match reason {
                    TurnEnd::Completed => "Turn finished: Completed",
                    TurnEnd::Cancelled => "Turn finished: Cancelled",
                    TurnEnd::Error => "Turn finished: Error",
                };
                let elapsed = self
                    .running_since_ms
                    .map(|start| now_ms.saturating_sub(start));
                if let Some(start) = elapsed
                    && let Some(Card::Assistant { elapsed_ms, .. }) = self
                        .cards
                        .iter_mut()
                        .rev()
                        .find(|card| matches!(card, Card::Assistant { .. }))
                {
                    *elapsed_ms = Some(start);
                }
                self.running_since_ms = None;
                self.cards.push(Card::Notice {
                    text: label.to_string(),
                });
            }
        }
    }
}

// ---------- Changes ----------

#[derive(Debug, Clone, PartialEq)]
pub struct FileChange {
    pub path: String,
    pub diff: String,
    pub added: u32,
    pub removed: u32,
    pub expanded: bool,
}

#[derive(Debug, Default)]
pub struct ChangesState {
    pub files: Vec<FileChange>,
    pub focused: Option<String>,
    pub side_by_side: bool,
}

impl ChangesState {
    pub fn apply_event(&mut self, event: &TurnEvent) {
        if let TurnEvent::FileChanged {
            path,
            diff,
            added,
            removed,
        } = event
        {
            if let Some(existing) = self.files.iter_mut().find(|file| &file.path == path) {
                existing.diff = diff.clone();
                existing.added = *added;
                existing.removed = *removed;
            } else {
                self.files.push(FileChange {
                    path: path.clone(),
                    diff: diff.clone(),
                    added: *added,
                    removed: *removed,
                    expanded: true,
                });
            }
        }
    }

    pub fn toggle_layout(&mut self) {
        self.side_by_side = !self.side_by_side;
    }

    pub fn remove(&mut self, path: &str) {
        self.files.retain(|file| file.path != path);
        if self.focused.as_deref() == Some(path) {
            self.focused = None;
        }
    }

    pub fn totals(&self) -> (u32, u32) {
        self.files.iter().fold((0, 0), |(added, removed), file| {
            (added + file.added, removed + file.removed)
        })
    }

    pub fn toggle(&mut self, path: &str) {
        if let Some(file) = self.files.iter_mut().find(|file| file.path == path) {
            file.expanded = !file.expanded;
        }
    }

    pub fn focus(&mut self, path: String) {
        if let Some(file) = self.files.iter_mut().find(|file| file.path == path) {
            file.expanded = true;
        }
        self.focused = Some(path);
    }
}

// ---------- Terminal ----------

#[derive(Debug, Clone, PartialEq)]
pub struct TerminalEntry {
    pub call_id: String,
    pub command: String,
    pub ok: Option<bool>,
    pub output: Option<String>,
}

#[derive(Debug, Default)]
pub struct TerminalState {
    pub entries: Vec<TerminalEntry>,
}

impl TerminalEntry {
    /// Human-readable status derived from the tool output (exit code or timeout).
    pub fn status_label(&self) -> Option<String> {
        self.ok?;
        let last = self
            .output
            .as_deref()
            .and_then(|output| output.lines().rev().find(|line| !line.trim().is_empty()))
            .map(str::trim)
            .unwrap_or_default();
        if last.starts_with("timed out") || last.starts_with("exit code:") {
            return Some(last.to_string());
        }
        Some(if self.ok == Some(true) {
            "exit code: 0".to_string()
        } else {
            "failed".to_string()
        })
    }
}

impl TerminalState {
    pub fn apply_event(&mut self, event: &TurnEvent) {
        match event {
            TurnEvent::ToolCall {
                call_id,
                tool,
                arguments,
            } if tool == "run_command" => {
                self.entries.push(TerminalEntry {
                    call_id: call_id.clone(),
                    command: arguments["command"].as_str().unwrap_or("").to_string(),
                    ok: None,
                    output: None,
                });
            }
            TurnEvent::ToolResult {
                call_id,
                ok,
                content,
            } => {
                if let Some(entry) = self
                    .entries
                    .iter_mut()
                    .find(|entry| &entry.call_id == call_id)
                {
                    entry.ok = Some(*ok);
                    entry.output = Some(content.clone());
                }
            }
            _ => {}
        }
    }
}

// ---------- Files / Find ----------

#[derive(Debug, Clone, PartialEq)]
pub struct FilePreview {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeRow {
    Dir {
        path: String,
        name: String,
        depth: usize,
        expanded: bool,
    },
    File {
        path: String,
        name: String,
        depth: usize,
    },
}

#[derive(Debug, Default)]
pub struct FilesState {
    pub entries: Vec<String>,
    pub preview: Option<FilePreview>,
    pub collapsed: std::collections::HashSet<String>,
}

impl FilesState {
    pub fn set_listing(&mut self, content: &str) {
        self.entries = content
            .lines()
            .filter(|line| !line.starts_with("… truncated"))
            .map(str::to_string)
            .collect();
        self.collapsed.retain(|dir| {
            self.entries
                .iter()
                .any(|path| path.starts_with(&format!("{dir}/")))
        });
    }

    pub fn set_preview(&mut self, path: &str, content: &str) {
        self.preview = Some(FilePreview {
            path: path.to_string(),
            content: content.to_string(),
        });
    }

    pub fn toggle_dir(&mut self, path: &str) {
        if !self.collapsed.remove(path) {
            self.collapsed.insert(path.to_string());
        }
    }

    /// Depth-first workspace tree with collapsed directories omitted.
    pub fn visible_rows(&self) -> Vec<TreeRow> {
        let mut dirs = std::collections::BTreeSet::new();
        let mut files = std::collections::BTreeSet::new();
        for path in &self.entries {
            files.insert(path.clone());
            let mut prefix = String::new();
            let parts: Vec<&str> = path.split('/').collect();
            for part in &parts[..parts.len().saturating_sub(1)] {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(part);
                dirs.insert(prefix.clone());
            }
        }
        let mut rows = Vec::new();
        walk_tree("", 0, &dirs, &files, &self.collapsed, &mut rows);
        rows
    }
}

fn walk_tree(
    parent: &str,
    depth: usize,
    dirs: &std::collections::BTreeSet<String>,
    files: &std::collections::BTreeSet<String>,
    collapsed: &std::collections::HashSet<String>,
    out: &mut Vec<TreeRow>,
) {
    let parent_prefix = if parent.is_empty() {
        String::new()
    } else {
        format!("{parent}/")
    };
    let mut children: Vec<(String, String, bool)> = Vec::new();
    for dir in dirs {
        if let Some(rest) = dir.strip_prefix(&parent_prefix)
            && !rest.is_empty()
            && !rest.contains('/')
        {
            children.push((dir.clone(), rest.to_string(), true));
        }
    }
    for file in files {
        if let Some(rest) = file.strip_prefix(&parent_prefix)
            && !rest.is_empty()
            && !rest.contains('/')
        {
            children.push((file.clone(), rest.to_string(), false));
        }
    }
    children.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.cmp(&b.1)));
    for (path, name, is_dir) in children {
        if is_dir {
            let expanded = !collapsed.contains(&path);
            out.push(TreeRow::Dir {
                path: path.clone(),
                name,
                depth,
                expanded,
            });
            if expanded {
                walk_tree(&path, depth + 1, dirs, files, collapsed, out);
            }
        } else {
            out.push(TreeRow::File { path, name, depth });
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FindHit {
    pub path: String,
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct FindState {
    pub query: String,
    pub hits: Vec<FindHit>,
    pub preview: Option<FilePreview>,
}

impl FindState {
    pub fn set_results(&mut self, content: &str) {
        let mut hits = Vec::new();
        for line in content.lines() {
            if line.starts_with("… truncated") {
                continue;
            }
            let mut parts = line.splitn(3, ':');
            let (Some(path), Some(number), Some(text)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let Ok(line_number) = number.trim().parse::<usize>() else {
                continue;
            };
            hits.push(FindHit {
                path: path.to_string(),
                line: line_number,
                text: text.trim_start().to_string(),
            });
        }
        self.hits = hits;
    }

    pub fn set_preview(&mut self, path: &str, content: &str) {
        self.preview = Some(FilePreview {
            path: path.to_string(),
            content: content.to_string(),
        });
    }

    /// Hits grouped by file path in first-seen order.
    pub fn grouped(&self) -> Vec<(&str, Vec<&FindHit>)> {
        let mut groups: Vec<(&str, Vec<&FindHit>)> = Vec::new();
        for hit in &self.hits {
            match groups.iter_mut().find(|(path, _)| *path == hit.path) {
                Some((_, hits)) => hits.push(hit),
                None => groups.push((hit.path.as_str(), vec![hit])),
            }
        }
        groups
    }
}

// ---------- Approval ----------

#[derive(Debug, Default)]
pub struct ApprovalState {
    pub pending: Option<ApprovalRequest>,
}

impl ApprovalState {
    pub fn request(&mut self, request: ApprovalRequest) {
        self.pending = Some(request);
    }

    pub fn answer_key(&mut self, key: char) -> Option<(String, ApprovalDecision)> {
        let decision = match key {
            'y' => ApprovalDecision::AllowOnce,
            'a' => ApprovalDecision::AllowSession,
            'n' => ApprovalDecision::Deny,
            _ => return None,
        };
        let request = self.pending.take()?;
        Some((request.approval_id, decision))
    }
}

// ---------- Todos and verification ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoItemRow {
    pub content: String,
    pub status: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TodoState {
    pub items: Vec<TodoItemRow>,
}

impl TodoState {
    pub fn apply_todos(&mut self, value: &Value) {
        let mut items = Vec::new();
        if let Some(list) = value["todos"].as_array() {
            for item in list {
                let Some(content) = item["content"].as_str() else {
                    continue;
                };
                items.push(TodoItemRow {
                    content: content.to_string(),
                    status: item["status"].as_str().unwrap_or("pending").to_string(),
                });
            }
        }
        self.items = items;
    }

    pub fn completed(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.status == "completed")
            .count()
    }

    pub fn total(&self) -> usize {
        self.items.len()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerificationState {
    pub checks: Vec<(String, bool)>,
}

impl VerificationState {
    pub fn record_event(&mut self, event: &TurnEvent) {
        if let TurnEvent::Verification { commands } = event {
            self.checks = commands
                .iter()
                .map(|entry| (entry.command.clone(), entry.ok))
                .collect();
        }
    }

    pub fn passed(&self) -> usize {
        self.checks.iter().filter(|(_, ok)| *ok).count()
    }

    pub fn total(&self) -> usize {
        self.checks.len()
    }
}

// ---------- Usage ----------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageState {
    pub context_tokens: u32,
    pub context_window: u32,
    pub messages: u32,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub cached_tokens: u32,
    pub cost: Option<f64>,
    pub tools_tokens: u32,
    pub summary_tokens: u32,
    pub breakdown_messages: u32,
    pub available: bool,
}

impl UsageState {
    pub fn apply_cost(&mut self, value: &Value) {
        self.context_tokens = value["tokens"].as_u64().unwrap_or(0) as u32;
        self.context_window = value["context_window"].as_u64().unwrap_or(0) as u32;
        self.messages = value["messages"].as_u64().unwrap_or(0) as u32;
        self.input_tokens = value["input_tokens"].as_u64().unwrap_or(0) as u32;
        self.output_tokens = value["output_tokens"].as_u64().unwrap_or(0) as u32;
        self.cached_tokens = value["cached_tokens"].as_u64().unwrap_or(0) as u32;
        self.cost = value["cost"].as_f64();
        self.tools_tokens = value["breakdown"]["tools"].as_u64().unwrap_or(0) as u32;
        self.summary_tokens = value["breakdown"]["summary"].as_u64().unwrap_or(0) as u32;
        self.breakdown_messages = value["breakdown"]["messages"].as_u64().unwrap_or(0) as u32;
        self.available = true;
    }

    pub fn context_percent(&self) -> u32 {
        if self.context_window == 0 {
            return 0;
        }
        ((self.context_tokens as f32 / self.context_window as f32) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u32
    }
}

// ---------- Settings ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Models,
    Mcp,
    Skills,
    General,
    Memory,
    Automations,
    Backup,
    Plugins,
    Logs,
}

fn is_thinking_level(level: &str) -> bool {
    matches!(level, "off" | "low" | "medium" | "high")
}

fn masked_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() < 12 {
        return "••••".to_string();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderRow {
    pub id: String,
    pub name: String,
    pub service: String,
    pub base_url: String,
    pub has_key: bool,
    pub enabled: bool,
    pub proxy: String,
    pub models: Vec<String>,
    pub context_windows: Vec<(String, u32)>,
    pub model_thinking: Vec<(String, Option<String>)>,
    pub raw: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FallbackRow {
    pub provider: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPoolRow {
    pub provider_id: String,
    pub name: String,
    pub masked: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct McpRow {
    pub name: String,
    pub kind: String,
    pub target: String,
    pub headers: String,
    pub environment: String,
    pub disabled: bool,
    pub connected: bool,
    pub tool_count: usize,
    pub error: Option<String>,
    pub source: String,
    pub trusted: bool,
    pub requires_approval: bool,
    pub raw: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderForm {
    pub original_id: Option<String>,
    pub id: String,
    pub name: String,
    pub service: String,
    pub base_url: String,
    pub api_key: String,
    pub proxy: String,
    pub models: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServerForm {
    pub name: String,
    pub local: bool,
    pub command: String,
    pub url: String,
    pub headers: String,
    pub environment: String,
    pub disabled: bool,
    pub remote_base: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRow {
    pub name: String,
    pub description: String,
    pub topic: String,
    pub source: String,
    pub enabled: bool,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SkillEnabledFilter {
    #[default]
    All,
    Enabled,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillEditor {
    pub name: String,
    pub source: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestResult {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct SettingsState {
    pub tab: SettingsTab,
    pub providers: Vec<ProviderRow>,
    pub servers: Vec<McpRow>,
    pub provider_form: Option<ProviderForm>,
    pub server_form: Option<ServerForm>,
    pub test_result: Option<TestResult>,
    pub skills: Vec<SkillRow>,
    pub skills_search: String,
    pub mcp_import_text: String,
    pub skills_enabled_filter: SkillEnabledFilter,
    pub skills_source_filter: Option<String>,
    pub skill_selected: std::collections::BTreeSet<String>,
    pub skill_preview: Option<(String, String)>,
    pub skill_editor: Option<SkillEditor>,
    pub skill_delete_confirm: Option<String>,
    pub skills_batch_delete_confirm: bool,
    pub request_log_enabled: bool,
    pub request_log_include_bodies: bool,
    pub request_log_include_headers: bool,
    pub request_log_keep_on_device: bool,
    pub request_log_paused: bool,
    pub request_log_max_entries: usize,
    pub fallback: Vec<FallbackRow>,
    pub thinking: Option<String>,
    pub model_thinking_provider: String,
    pub model_thinking_model: String,
    pub model_thinking_level: String,
    pub key_pools: Vec<KeyPoolRow>,
    pub key_pool_provider: String,
    pub key_pool_name: String,
    pub key_pool_key: String,
    pub proxy: String,
    pub subagents_enabled: bool,
    pub subagents_raw: Value,
    pub search: String,
    pub permission: String,
    pub language: String,
    pub theme: String,
    pub default_model: String,
    pub compact_auto: bool,
    pub trigger_percent: u8,
    pub keep_tokens: u32,
}

impl SettingsState {
    /// Replaces the fields that come from `config/get`.
    pub fn apply_config(&mut self, config: &Value) {
        self.default_model = config["defaultModel"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        self.permission = config["permission"].as_str().unwrap_or("forge").to_string();
        self.language = config["language"].as_str().unwrap_or("en").to_string();
        self.theme = config["theme"].as_str().unwrap_or("dark").to_string();
        self.request_log_enabled = config["requestLog"]["enabled"].as_bool().unwrap_or(false);
        self.request_log_include_bodies = config["requestLog"]["includeBodies"]
            .as_bool()
            .unwrap_or(false);
        self.request_log_include_headers = config["requestLog"]["includeHeaders"]
            .as_bool()
            .unwrap_or(false);
        self.request_log_keep_on_device = config["requestLog"]["keepOnDevice"]
            .as_bool()
            .unwrap_or(true);
        self.request_log_paused = config["requestLog"]["paused"].as_bool().unwrap_or(false);
        self.request_log_max_entries =
            config["requestLog"]["maxEntries"].as_u64().unwrap_or(200) as usize;
        self.compact_auto = config["compaction"]["auto"].as_bool().unwrap_or(true);
        self.trigger_percent = config["compaction"]["triggerPercent"]
            .as_u64()
            .unwrap_or(80) as u8;
        self.keep_tokens = config["compaction"]["keepTokens"]
            .as_u64()
            .unwrap_or(15_000) as u32;
        self.thinking = config["thinking"]
            .as_str()
            .filter(|level| is_thinking_level(level))
            .map(str::to_string);
        self.subagents_raw = config["subagents"].clone();
        self.subagents_enabled = config["subagents"]["enabled"].as_bool().unwrap_or(true);
        self.proxy = config["proxy"].as_str().unwrap_or_default().to_string();
        self.fallback = config["fallback"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        let provider = item["provider"].as_str()?.to_string();
                        let model = item["model"].as_str()?.to_string();
                        if provider.is_empty() || model.is_empty() {
                            return None;
                        }
                        Some(FallbackRow { provider, model })
                    })
                    .take(SettingsState::MAX_FALLBACK)
                    .collect()
            })
            .unwrap_or_default();
        let mut key_pools = Vec::new();
        if let Some(map) = config["keyPools"].as_object() {
            for (provider_id, value) in map {
                let Some(rows) = value.as_array() else {
                    continue;
                };
                for row in rows {
                    let Some(name) = row["name"].as_str() else {
                        continue;
                    };
                    key_pools.push(KeyPoolRow {
                        provider_id: provider_id.clone(),
                        name: name.to_string(),
                        masked: row["masked"].as_str().unwrap_or("••••").to_string(),
                        enabled: row["enabled"].as_bool().unwrap_or(true),
                    });
                }
            }
        }
        key_pools.sort_by(|a, b| {
            a.provider_id
                .cmp(&b.provider_id)
                .then_with(|| a.name.cmp(&b.name))
        });
        self.key_pools = key_pools;
        let mut providers = Vec::new();
        if let Some(map) = config["providers"].as_object() {
            for (id, value) in map {
                let mut models = Vec::new();
                let mut context_windows = Vec::new();
                let mut model_thinking = Vec::new();
                if let Some(items) = value["models"].as_array() {
                    for model in items {
                        let Some(model_id) = model["id"].as_str() else {
                            continue;
                        };
                        models.push(model_id.to_string());
                        if let Some(tokens) = model["contextWindow"].as_u64() {
                            context_windows.push((model_id.to_string(), tokens as u32));
                        }
                        if let Some(level) = model["thinking"].as_str() {
                            model_thinking.push((model_id.to_string(), Some(level.to_string())));
                        }
                    }
                }
                providers.push(ProviderRow {
                    id: id.clone(),
                    name: value["name"].as_str().unwrap_or(id).to_string(),
                    service: value["service"].as_str().unwrap_or_default().to_string(),
                    base_url: value["baseUrl"].as_str().unwrap_or_default().to_string(),
                    has_key: config["hasKey"][id].as_bool().unwrap_or(false),
                    enabled: value["enabled"].as_bool().unwrap_or(true),
                    proxy: value["proxy"].as_str().unwrap_or_default().to_string(),
                    models,
                    context_windows,
                    model_thinking,
                    raw: value.clone(),
                });
            }
        }
        providers.sort_by(|a, b| a.id.cmp(&b.id));
        if !providers
            .iter()
            .any(|provider| provider.id == self.key_pool_provider)
        {
            self.key_pool_provider = providers
                .first()
                .map(|provider| provider.id.clone())
                .unwrap_or_default();
        }
        if !providers
            .iter()
            .any(|provider| provider.id == self.model_thinking_provider)
        {
            self.model_thinking_provider = providers
                .first()
                .map(|provider| provider.id.clone())
                .unwrap_or_default();
        }
        self.providers = providers;

        let mut servers = Vec::new();
        if let Some(map) = config["mcp"]["servers"].as_object() {
            for (name, value) in map {
                let local = value["type"].as_str() == Some("local");
                let target = if local {
                    value["command"]
                        .as_array()
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| item.as_str())
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default()
                } else {
                    value["url"].as_str().unwrap_or_default().to_string()
                };
                let headers = value["headers"]
                    .as_object()
                    .map(|map| {
                        map.iter()
                            .map(|(key, val)| {
                                format!("{key}: {}", val.as_str().unwrap_or_default())
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                let environment = value["environment"]
                    .as_object()
                    .map(|map| {
                        map.iter()
                            .map(|(key, val)| format!("{key}={}", val.as_str().unwrap_or_default()))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                servers.push(McpRow {
                    name: name.clone(),
                    kind: if local {
                        "local".into()
                    } else {
                        "remote".into()
                    },
                    target,
                    headers,
                    environment,
                    disabled: value["disabled"].as_bool().unwrap_or(false),
                    connected: false,
                    tool_count: 0,
                    error: None,
                    source: "config".to_string(),
                    trusted: false,
                    requires_approval: false,
                    raw: value.clone(),
                });
            }
        }
        servers.sort_by(|a, b| a.name.cmp(&b.name));
        // Keep connection state already received for the same server.
        for server in &mut servers {
            if let Some(previous) = self.servers.iter().find(|row| row.name == server.name) {
                server.connected = previous.connected;
                server.tool_count = previous.tool_count;
                server.error = previous.error.clone();
            }
        }
        self.servers = servers;
    }

    pub fn apply_mcp_status(&mut self, statuses: &Value) {
        for row in &mut self.servers {
            if let Some(status) = statuses.as_array().and_then(|items| {
                items
                    .iter()
                    .find(|item| item["name"].as_str() == Some(row.name.as_str()))
            }) {
                row.connected = status["connected"].as_bool().unwrap_or(false);
                row.tool_count = status["tool_count"].as_u64().unwrap_or(0) as usize;
                row.error = status["error"].as_str().map(str::to_string);
                if let Some(source) = status["source"].as_str() {
                    row.source = source.to_string();
                }
                row.trusted = status["trusted"].as_bool().unwrap_or(false);
                row.requires_approval = status["requires_approval"].as_bool().unwrap_or(false);
            }
        }
    }

    pub fn apply_skills(&mut self, result: &Value) {
        let mut skills = Vec::new();
        if let Some(items) = result["skills"].as_array() {
            for item in items {
                let Some(name) = item["name"].as_str() else {
                    continue;
                };
                skills.push(SkillRow {
                    name: name.to_string(),
                    description: item["description"].as_str().unwrap_or_default().to_string(),
                    topic: item["topic"].as_str().unwrap_or("General").to_string(),
                    source: item["source"].as_str().unwrap_or("bundled").to_string(),
                    enabled: item["enabled"].as_bool().unwrap_or(true),
                    files: item["files"]
                        .as_array()
                        .map(|files| {
                            files
                                .iter()
                                .filter_map(|file| file.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default(),
                });
            }
        }
        self.skills = skills;
        let names: std::collections::BTreeSet<String> =
            self.skills.iter().map(|skill| skill.name.clone()).collect();
        self.skill_selected.retain(|name| names.contains(name));
    }

    /// Skills grouped by topic in first-seen order.
    pub fn skills_by_topic(&self) -> Vec<(String, Vec<SkillRow>)> {
        let mut groups: Vec<(String, Vec<SkillRow>)> = Vec::new();
        for skill in &self.skills {
            match groups.iter_mut().find(|(topic, _)| *topic == skill.topic) {
                Some((_, rows)) => rows.push(skill.clone()),
                None => groups.push((skill.topic.clone(), vec![skill.clone()])),
            }
        }
        groups
    }

    /// Skills after search, enabled and source filters, grouped by topic.
    pub fn visible_skills_by_topic(&self) -> Vec<(String, Vec<SkillRow>)> {
        let needle = self.skills_search.trim().to_lowercase();
        let mut groups: Vec<(String, Vec<SkillRow>)> = Vec::new();
        for skill in &self.skills {
            if !needle.is_empty()
                && !skill.name.to_lowercase().contains(&needle)
                && !skill.description.to_lowercase().contains(&needle)
                && !skill.topic.to_lowercase().contains(&needle)
            {
                continue;
            }
            match self.skills_enabled_filter {
                SkillEnabledFilter::All => {}
                SkillEnabledFilter::Enabled if !skill.enabled => continue,
                SkillEnabledFilter::Disabled if skill.enabled => continue,
                _ => {}
            }
            if let Some(source) = &self.skills_source_filter
                && &skill.source != source
            {
                continue;
            }
            match groups.iter_mut().find(|(topic, _)| *topic == skill.topic) {
                Some((_, rows)) => rows.push(skill.clone()),
                None => groups.push((skill.topic.clone(), vec![skill.clone()])),
            }
        }
        groups
    }

    pub fn toggle_skill_selected(&mut self, name: &str) {
        if !self.skill_selected.remove(name) {
            self.skill_selected.insert(name.to_string());
        }
    }

    pub fn select_all_visible_skills(&mut self, selected: bool) {
        let names: Vec<String> = self
            .visible_skills_by_topic()
            .into_iter()
            .flat_map(|(_, rows)| rows.into_iter().map(|skill| skill.name))
            .collect();
        if selected {
            for name in names {
                self.skill_selected.insert(name);
            }
        } else {
            for name in names {
                self.skill_selected.remove(&name);
            }
        }
    }

    pub fn selected_skills(&self) -> Vec<String> {
        self.skill_selected.iter().cloned().collect()
    }

    pub fn set_skill_enabled_local(&mut self, name: &str, enabled: bool) {
        if let Some(skill) = self.skills.iter_mut().find(|skill| skill.name == name) {
            skill.enabled = enabled;
        }
    }

    pub fn remove_skill_local(&mut self, name: &str) {
        self.skills.retain(|skill| skill.name != name);
        self.skill_selected.remove(name);
    }

    pub fn open_skill_editor(&mut self, name: &str, source: &str, content: &str) {
        self.skill_editor = Some(SkillEditor {
            name: name.to_string(),
            source: source.to_string(),
            content: content.to_string(),
        });
    }

    /// Validates and returns `(name, content)` from the open skill editor.
    pub fn save_skill_editor(&mut self) -> Option<(String, String)> {
        let editor = self.skill_editor.take()?;
        if editor.content.trim().is_empty() || editor.content.len() > 512 * 1024 {
            return None;
        }
        Some((editor.name, editor.content))
    }

    pub fn request_log_patch(&self) -> Value {
        json!({
            "requestLog": {
                "enabled": self.request_log_enabled,
                "includeBodies": self.request_log_include_bodies,
                "includeHeaders": self.request_log_include_headers,
                "keepOnDevice": self.request_log_keep_on_device,
                "paused": self.request_log_paused,
                "maxEntries": self.request_log_max_entries.max(1),
            }
        })
    }

    pub fn open_provider_form(&mut self) {
        self.provider_form = Some(ProviderForm {
            enabled: true,
            ..Default::default()
        });
    }

    pub fn edit_provider(&mut self, id: &str) {
        if let Some(row) = self.providers.iter().find(|row| row.id == id) {
            self.provider_form = Some(ProviderForm {
                original_id: Some(row.id.clone()),
                id: row.id.clone(),
                name: row.name.clone(),
                service: row.service.clone(),
                base_url: row.base_url.clone(),
                api_key: String::new(),
                proxy: row.proxy.clone(),
                enabled: row.enabled,
                models: row
                    .models
                    .iter()
                    .map(|id| {
                        match row
                            .context_windows
                            .iter()
                            .find(|(model, _)| model == id)
                            .map(|(_, tokens)| *tokens)
                        {
                            Some(tokens) => format!("{id}={tokens}"),
                            None => id.clone(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            });
        }
    }

    /// Finishes the open provider form and returns its `config/set` provider patch.
    pub fn save_provider_form(&mut self) -> Option<Value> {
        let form = self.provider_form.take()?;
        let id = form.id.trim();
        if id.is_empty() {
            return None;
        }
        let name = if form.name.trim().is_empty() {
            id
        } else {
            form.name.trim()
        };
        let service = if form.service.trim().is_empty() {
            "openai-compatible"
        } else {
            form.service.trim()
        };
        let existing_raw = form
            .original_id
            .as_deref()
            .and_then(|orig| self.providers.iter().find(|row| row.id == orig))
            .map(|row| row.raw.clone());
        let existing_models: Vec<Value> = existing_raw
            .as_ref()
            .and_then(|raw| raw["models"].as_array().cloned())
            .unwrap_or_default();
        let models: Vec<Value> = form
            .models
            .split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                let (model_id, window) = match entry.split_once('=') {
                    Some((id, window)) => (id.trim(), window.trim().parse::<u32>().ok()),
                    None => (entry, None),
                };
                let mut model = existing_models
                    .iter()
                    .find(|model| model["id"].as_str() == Some(model_id))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_else(|| {
                        let mut object = serde_json::Map::new();
                        object.insert("id".into(), Value::String(model_id.to_string()));
                        object
                    });
                match window {
                    Some(tokens) => {
                        model.insert("contextWindow".into(), json!(tokens));
                    }
                    None => {
                        model.remove("contextWindow");
                    }
                }
                Value::Object(model)
            })
            .collect();
        let mut value = json!({
            "name": name,
            "service": service,
            "baseUrl": form.base_url.trim(),
            "enabled": form.enabled,
            "models": models,
        });
        if let Some(headers) = existing_raw.as_ref().and_then(|raw| raw.get("headers")) {
            value["headers"] = headers.clone();
        }
        let proxy = form.proxy.trim();
        if !proxy.is_empty() {
            value["proxy"] = Value::String(proxy.to_string());
        } else if existing_raw
            .as_ref()
            .is_some_and(|raw| raw.get("proxy").is_some_and(|proxy| !proxy.is_null()))
        {
            value["proxy"] = Value::Null;
        }
        if !form.api_key.trim().is_empty() {
            value["apiKey"] = Value::String(form.api_key.trim().to_string());
        }
        let mut providers = serde_json::Map::new();
        providers.insert(id.to_string(), value);
        let mut patch = serde_json::Map::new();
        patch.insert("providers".to_string(), Value::Object(providers));
        Some(Value::Object(patch))
    }

    /// `config/set` patch that makes `provider_id`'s model the default.
    pub fn set_default_patch(&mut self, provider_id: &str) -> Option<Value> {
        let row = self.providers.iter().find(|row| row.id == provider_id)?;
        let current_model = self
            .default_model
            .split_once(':')
            .filter(|(provider, _)| *provider == provider_id)
            .map(|(_, model)| model.to_string());
        let model = current_model.or_else(|| row.models.first().cloned())?;
        let target = format!("{provider_id}:{model}");
        self.default_model = target.clone();
        Some(json!({ "defaultModel": target }))
    }

    /// `config/set` patch that removes a provider and its stored key.
    pub fn remove_provider_patch(&self, provider_id: &str) -> Value {
        let mut providers = serde_json::Map::new();
        providers.insert(provider_id.to_string(), Value::Null);
        let mut patch = serde_json::Map::new();
        patch.insert("providers".to_string(), Value::Object(providers));
        Value::Object(patch)
    }

    /// `config/set` patch that flips a provider's enabled flag.
    pub fn toggle_provider_patch(&mut self, provider_id: &str) -> Option<Value> {
        let row = self
            .providers
            .iter_mut()
            .find(|row| row.id == provider_id)?;
        row.enabled = !row.enabled;
        let mut provider = row.raw.as_object().cloned().unwrap_or_default();
        if !provider.contains_key("name") {
            provider.insert("name".into(), Value::String(row.name.clone()));
        }
        if !provider.contains_key("service") {
            provider.insert("service".into(), Value::String(row.service.clone()));
        }
        if !provider.contains_key("baseUrl") {
            provider.insert("baseUrl".into(), Value::String(row.base_url.clone()));
        }
        provider.insert("enabled".into(), Value::Bool(row.enabled));
        row.raw = Value::Object(provider.clone());
        let mut providers = serde_json::Map::new();
        providers.insert(provider_id.to_string(), Value::Object(provider));
        let mut patch = serde_json::Map::new();
        patch.insert("providers".into(), Value::Object(providers));
        Some(Value::Object(patch))
    }

    pub const MAX_FALLBACK: usize = 4;

    fn provider_patch_with(
        &self,
        provider_id: &str,
        api_keys: Option<Vec<Value>>,
    ) -> Option<Value> {
        let row = self.providers.iter().find(|row| row.id == provider_id)?;
        let mut provider = row.raw.as_object().cloned().unwrap_or_default();
        if !provider.contains_key("name") {
            provider.insert("name".into(), Value::String(row.name.clone()));
        }
        if !provider.contains_key("service") {
            provider.insert("service".into(), Value::String(row.service.clone()));
        }
        if !provider.contains_key("baseUrl") {
            provider.insert("baseUrl".into(), Value::String(row.base_url.clone()));
        }
        if let Some(keys) = api_keys {
            provider.insert("apiKeys".into(), Value::Array(keys));
        }
        let mut providers = serde_json::Map::new();
        providers.insert(provider_id.to_string(), Value::Object(provider));
        let mut patch = serde_json::Map::new();
        patch.insert("providers".into(), Value::Object(providers));
        Some(Value::Object(patch))
    }

    /// Named keys of one provider as `config/set` entries: names and flags only, never values.
    fn key_pool_entries(&self, provider_id: &str) -> Vec<Value> {
        self.key_pools
            .iter()
            .filter(|row| row.provider_id == provider_id)
            .map(|row| json!({ "name": row.name, "enabled": row.enabled }))
            .collect()
    }

    /// Appends a fallback target row; returns false when the four-row limit is reached.
    pub fn add_fallback_row(&mut self) -> bool {
        if self.fallback.len() >= Self::MAX_FALLBACK {
            return false;
        }
        self.fallback.push(FallbackRow::default());
        true
    }

    pub fn remove_fallback_row(&mut self, index: usize) {
        if index < self.fallback.len() {
            self.fallback.remove(index);
        }
    }

    /// `config/set` patch for the fallback chain; incomplete rows are skipped.
    pub fn fallback_patch(&self) -> Value {
        let targets: Vec<Value> = self
            .fallback
            .iter()
            .filter(|row| !row.provider.trim().is_empty() && !row.model.trim().is_empty())
            .take(Self::MAX_FALLBACK)
            .map(|row| json!({"provider": row.provider.trim(), "model": row.model.trim()}))
            .collect();
        json!({ "fallback": targets })
    }

    /// Stores the global thinking level and returns its `config/set` patch.
    pub fn set_thinking_patch(&mut self, level: &str) -> Value {
        let level = level.trim();
        if is_thinking_level(level) {
            self.thinking = Some(level.to_string());
            json!({ "thinking": level })
        } else {
            self.thinking = None;
            json!({ "thinking": null })
        }
    }

    /// `config/set` patch for a per-model thinking override; `None` clears it.
    pub fn model_thinking_patch(
        &mut self,
        provider_id: &str,
        model: &str,
        level: Option<&str>,
    ) -> Option<Value> {
        if let Some(level) = level
            && !is_thinking_level(level)
        {
            return None;
        }
        let row = self
            .providers
            .iter_mut()
            .find(|row| row.id == provider_id)?;
        row.model_thinking.retain(|(id, _)| id != model);
        if let Some(level) = level {
            row.model_thinking
                .push((model.to_string(), Some(level.to_string())));
        }
        let mut provider = row.raw.as_object().cloned().unwrap_or_default();
        let mut models: Vec<Value> = provider
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if let Some(entry) = models
            .iter_mut()
            .find(|entry| entry["id"].as_str() == Some(model))
        {
            if let Some(object) = entry.as_object_mut() {
                match level {
                    Some(level) => {
                        object.insert("thinking".into(), Value::String(level.to_string()));
                    }
                    None => {
                        object.remove("thinking");
                    }
                }
            }
        } else {
            let level = level?;
            models.push(json!({"id": model, "thinking": level}));
        }
        if !provider.contains_key("name") {
            provider.insert("name".into(), Value::String(row.name.clone()));
        }
        if !provider.contains_key("service") {
            provider.insert("service".into(), Value::String(row.service.clone()));
        }
        if !provider.contains_key("baseUrl") {
            provider.insert("baseUrl".into(), Value::String(row.base_url.clone()));
        }
        provider.insert("models".into(), Value::Array(models));
        row.raw = Value::Object(provider.clone());
        let mut providers = serde_json::Map::new();
        providers.insert(provider_id.to_string(), Value::Object(provider));
        let mut patch = serde_json::Map::new();
        patch.insert("providers".into(), Value::Object(providers));
        Some(Value::Object(patch))
    }

    /// Tabs whose labels or setting keywords match every word of the search.
    pub fn matching_tabs(&self) -> Vec<SettingsTab> {
        let query = self.search.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let words: Vec<&str> = query.split_whitespace().collect();
        let haystacks = [
            (
                SettingsTab::Models,
                "models model provider providers fallback thinking key keys pool api proxy default test",
            ),
            (
                SettingsTab::Mcp,
                "mcp server servers oauth import sign in token connect",
            ),
            (SettingsTab::Skills, "skills skill bundle tool tools"),
            (
                SettingsTab::General,
                "general permission language theme appearance compaction subagents proxy",
            ),
            (SettingsTab::Memory, "memory remember recall entries"),
            (
                SettingsTab::Automations,
                "automations automation schedule scheduled prompts daily hourly once",
            ),
            (
                SettingsTab::Logs,
                "logs log request headers bodies provider logs pause",
            ),
            (
                SettingsTab::Backup,
                "backup restore export archive password sessions memory settings",
            ),
            (
                SettingsTab::Plugins,
                "plugins plugin bundle install update uninstall enable skills instructions mcp",
            ),
        ];
        haystacks
            .iter()
            .filter(|(_, haystack)| words.iter().all(|word| haystack.contains(word)))
            .map(|(tab, _)| *tab)
            .collect()
    }

    /// `config/set` patch for subagents settings, keeping the other fields intact.
    pub fn subagents_patch(&self) -> Value {
        let mut subagents = self.subagents_raw.as_object().cloned().unwrap_or_default();
        subagents.insert("enabled".to_string(), Value::Bool(self.subagents_enabled));
        json!({ "subagents": Value::Object(subagents) })
    }

    /// `config/set` patch for the global proxy; an empty field clears it.
    pub fn proxy_patch(&self) -> Value {
        let proxy = self.proxy.trim();
        if proxy.is_empty() {
            json!({ "proxy": null })
        } else {
            json!({ "proxy": proxy })
        }
    }

    /// `config/set` patch that adds the key pool entry typed in the pool form.
    pub fn add_key_pool_patch(&mut self) -> Option<Value> {
        let provider_id = self.key_pool_provider.trim().to_string();
        let name = self.key_pool_name.trim().to_string();
        let key = self.key_pool_key.trim().to_string();
        if provider_id.is_empty() || name.is_empty() || key.is_empty() {
            return None;
        }
        if self
            .key_pools
            .iter()
            .any(|row| row.provider_id == provider_id && row.name == name)
        {
            return None;
        }
        let mut entries = self.key_pool_entries(&provider_id);
        entries.push(json!({ "name": name, "enabled": true, "key": key }));
        let patch = self.provider_patch_with(&provider_id, Some(entries))?;
        self.key_pools.push(KeyPoolRow {
            provider_id,
            name,
            masked: masked_key(&key),
            enabled: true,
        });
        self.key_pools.sort_by(|a, b| {
            a.provider_id
                .cmp(&b.provider_id)
                .then_with(|| a.name.cmp(&b.name))
        });
        self.key_pool_name.clear();
        self.key_pool_key.clear();
        Some(patch)
    }

    /// `config/set` patch that flips one key pool entry; stored values are kept by name.
    pub fn toggle_key_pool_patch(&mut self, provider_id: &str, name: &str) -> Option<Value> {
        let row = self
            .key_pools
            .iter_mut()
            .find(|row| row.provider_id == provider_id && row.name == name)?;
        row.enabled = !row.enabled;
        let entries = self.key_pool_entries(provider_id);
        self.provider_patch_with(provider_id, Some(entries))
    }

    /// `config/set` patch that removes one key pool entry.
    pub fn remove_key_pool_patch(&mut self, provider_id: &str, name: &str) -> Option<Value> {
        let index = self
            .key_pools
            .iter()
            .position(|row| row.provider_id == provider_id && row.name == name)?;
        self.key_pools.remove(index);
        let entries = self.key_pool_entries(provider_id);
        self.provider_patch_with(provider_id, Some(entries))
    }

    /// Provider, model and key name for testing one stored key pool entry.
    pub fn test_target_with_key(
        &self,
        provider_id: &str,
        key_name: &str,
    ) -> Option<(String, String, String)> {
        let (provider_id, model) = self.test_target(provider_id)?;
        Some((provider_id, model, key_name.to_string()))
    }

    /// Provider and model to use for this provider's Test button.
    pub fn test_target(&self, provider_id: &str) -> Option<(String, String)> {
        let row = self.providers.iter().find(|row| row.id == provider_id)?;
        let current_model = self
            .default_model
            .split_once(':')
            .filter(|(provider, _)| *provider == provider_id)
            .map(|(_, model)| model.to_string());
        let model = current_model.or_else(|| row.models.first().cloned())?;
        Some((provider_id.to_string(), model))
    }

    /// `config/set` patch for the compaction fields in the General tab.
    pub fn compaction_patch(&self) -> Value {
        json!({
            "compaction": {
                "auto": self.compact_auto,
                "triggerPercent": self.trigger_percent,
                "keepTokens": self.keep_tokens,
            }
        })
    }

    pub fn open_server_form(&mut self) {
        self.server_form = Some(ServerForm::default());
    }

    pub fn edit_server(&mut self, name: &str) {
        if let Some(row) = self.servers.iter().find(|row| row.name == name) {
            let local = row.kind == "local";
            self.server_form = Some(ServerForm {
                name: row.name.clone(),
                local,
                command: if local {
                    row.target.clone()
                } else {
                    String::new()
                },
                url: if local {
                    String::new()
                } else {
                    row.target.clone()
                },
                headers: row.headers.clone(),
                environment: row.environment.clone(),
                disabled: row.disabled,
                remote_base: if local { None } else { Some(row.raw.clone()) },
            });
        }
    }

    /// Finishes the open server form and returns `(name, mcp config value)`.
    pub fn save_server_form(&mut self) -> Option<(String, Value)> {
        let form = self.server_form.take()?;
        let name = form.name.trim().to_string();
        if name.is_empty() {
            return None;
        }
        let config = if form.local {
            let command: Vec<String> = form
                .command
                .split_whitespace()
                .map(str::to_string)
                .collect();
            if command.is_empty() {
                return None;
            }
            let mut environment = serde_json::Map::new();
            for line in form.environment.lines() {
                if let Some((key, value)) = line.split_once('=') {
                    environment.insert(
                        key.trim().to_string(),
                        Value::String(value.trim().to_string()),
                    );
                }
            }
            json!({ "type": "local", "command": command, "environment": environment, "disabled": form.disabled })
        } else {
            let url = form.url.trim();
            if url.is_empty() {
                return None;
            }
            let mut headers = serde_json::Map::new();
            for line in form.headers.lines() {
                if let Some((key, value)) = line.split_once(':') {
                    headers.insert(
                        key.trim().to_string(),
                        Value::String(value.trim().to_string()),
                    );
                }
            }
            let mut remote = form
                .remote_base
                .as_ref()
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            remote.insert("type".into(), Value::String("remote".into()));
            remote.insert("url".into(), Value::String(url.to_string()));
            remote.insert("headers".into(), Value::Object(headers));
            remote.insert("disabled".into(), Value::Bool(form.disabled));
            Value::Object(remote)
        };
        Some((name, config))
    }

    pub fn set_test_result(&mut self, ok: bool, message: impl Into<String>) {
        self.test_result = Some(TestResult {
            ok,
            message: message.into(),
        });
    }
}

// ---------- Subagents ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentCard {
    pub call_id: String,
    pub index: u32,
    pub total: u32,
    pub model: String,
    pub status: String,
    pub detail: String,
}

impl SubagentCard {
    pub fn running(&self) -> bool {
        self.status == "running"
    }

    pub fn label(&self) -> String {
        format!("{}/{}", self.index + 1, self.total)
    }
}

#[derive(Debug, Default)]
pub struct SubagentState {
    pub cards: Vec<SubagentCard>,
}

impl SubagentState {
    /// Updates the card list from a `Subagent` event; returns true when handled.
    pub fn apply_event(&mut self, event: &TurnEvent) -> bool {
        let TurnEvent::Subagent {
            call_id,
            index,
            total,
            model,
            status,
            detail,
        } = event
        else {
            return false;
        };
        if let Some(card) = self
            .cards
            .iter_mut()
            .find(|card| card.call_id == *call_id && card.index == *index)
        {
            card.total = *total;
            card.model = model.clone();
            card.status = status.clone();
            if !detail.is_empty() {
                card.detail = detail.clone();
            }
        } else {
            self.cards.push(SubagentCard {
                call_id: call_id.clone(),
                index: *index,
                total: *total,
                model: model.clone(),
                status: status.clone(),
                detail: detail.clone(),
            });
        }
        true
    }

    pub fn cancel_params(card: &SubagentCard) -> Value {
        json!({"call_id": card.call_id, "index": card.index})
    }

    pub fn dismiss(&mut self, call_id: &str, index: u32) {
        self.cards
            .retain(|card| !(card.call_id == call_id && card.index == index));
    }

    pub fn clear_finished(&mut self) {
        self.cards.retain(SubagentCard::running);
    }
}

// ---------- Plugins ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRow {
    pub name: String,
    pub description: String,
    pub version: Option<String>,
    pub scope: String,
    pub enabled: bool,
    pub source: Option<String>,
    pub skills: bool,
    pub instructions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginCommandRow {
    pub name: String,
    pub description: String,
    pub prompt: String,
    pub shell: Option<String>,
    pub plugin: String,
}

#[derive(Debug, Default)]
pub struct PluginsState {
    pub items: Vec<PluginRow>,
    pub commands: Vec<PluginCommandRow>,
    pub install_source: String,
    pub report: Option<String>,
    pub error: Option<String>,
}

impl PluginsState {
    pub fn apply_list(&mut self, value: &Value) {
        self.items = value["plugins"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        let name = item["name"].as_str()?;
                        Some(PluginRow {
                            name: name.to_string(),
                            description: item["description"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string(),
                            version: item["version"].as_str().map(str::to_string),
                            scope: item["scope"].as_str().unwrap_or("global").to_string(),
                            enabled: item["enabled"].as_bool().unwrap_or(true),
                            source: item["source"].as_str().map(str::to_string),
                            skills: item["skills"].as_bool().unwrap_or(false),
                            instructions: item["instructions"].as_u64().unwrap_or(0) as usize,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.error = None;
    }

    /// Applies a `plugins/commands` response (prompt commands, never shell code).
    pub fn apply_commands(&mut self, value: &Value) {
        self.commands = value["commands"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        let name = item["name"].as_str()?;
                        Some(PluginCommandRow {
                            name: name.to_string(),
                            description: item["description"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string(),
                            prompt: item["prompt"].as_str().unwrap_or_default().to_string(),
                            shell: item["shell"].as_str().map(str::to_string),
                            plugin: item["plugin"].as_str().unwrap_or_default().to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
    }

    /// Expands `/name args` for a prompt plugin command; `None` when unknown or executable.
    pub fn expand_command(&self, name: &str, arguments: &str) -> Option<String> {
        let command = self.commands.iter().find(|row| row.name == name)?;
        if command.shell.is_some() {
            return None;
        }
        Some(command.prompt.replace("$ARGUMENTS", arguments.trim()))
    }

    /// Shell text for an executable plugin command, with `$ARGUMENTS` replaced.
    pub fn shell_command(&self, name: &str, arguments: &str) -> Option<String> {
        let command = self.commands.iter().find(|row| row.name == name)?;
        let shell = command.shell.as_ref()?;
        Some(shell.replace("$ARGUMENTS", arguments.trim()))
    }

    pub fn install_params(&mut self) -> Option<Value> {
        let source = self.install_source.trim().to_string();
        if source.is_empty() {
            self.error = Some("Plugin source folder is required".to_string());
            return None;
        }
        if source.starts_with("http://") || source.starts_with("https://") {
            return Some(json!({ "url": source }));
        }
        if source.starts_with("npm:") {
            let package = source.trim_start_matches("npm:").trim().to_string();
            if package.is_empty() {
                self.error = Some("npm package name or path is required".to_string());
                return None;
            }
            return Some(json!({ "package": package }));
        }
        Some(json!({ "source": source }))
    }

    pub fn toggle_params(&mut self, name: &str, enabled: bool) -> Value {
        if let Some(row) = self.items.iter_mut().find(|row| row.name == name) {
            row.enabled = enabled;
        }
        json!({ "name": name, "enabled": enabled })
    }

    pub fn update_params(&self, name: &str) -> Value {
        json!({ "name": name })
    }

    pub fn uninstall_params(&self, name: &str) -> Value {
        json!({ "name": name })
    }

    pub fn apply_report(&mut self, message: impl Into<String>) {
        self.report = Some(message.into());
        self.error = None;
    }

    pub fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }
}

// ---------- Backup ----------

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BackupPreview {
    pub sessions: usize,
    pub memories: usize,
    pub session_files: Vec<String>,
    pub memory_files: Vec<String>,
}

#[derive(Debug, Default)]
pub struct BackupState {
    pub chat_archive: String,
    pub chat_preview: Option<BackupPreview>,
    pub settings_archive: String,
    pub settings_files: Option<Vec<String>>,
    pub password: String,
    pub include_secrets: bool,
    pub report: Option<String>,
    pub error: Option<String>,
}

impl BackupState {
    pub fn export_chat_params(&self, cwd: &str) -> Value {
        json!({ "cwd": cwd })
    }

    pub fn apply_export(&mut self, value: &Value) {
        self.chat_archive = value["archive"].as_str().unwrap_or_default().to_string();
        self.chat_preview = None;
        self.report = Some(format!(
            "Exported {} session(s), {} memory file(s)",
            value["sessions"].as_u64().unwrap_or(0),
            value["memories"].as_u64().unwrap_or(0)
        ));
        self.error = None;
    }

    pub fn preview_params(&self) -> Option<Value> {
        let archive = self.chat_archive.trim();
        if archive.is_empty() {
            return None;
        }
        Some(json!({ "archive": archive }))
    }

    pub fn apply_preview(&mut self, value: &Value) {
        let files = |key: &str| -> Vec<String> {
            value[key]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        self.chat_preview = Some(BackupPreview {
            sessions: value["sessions"].as_u64().unwrap_or(0) as usize,
            memories: value["memories"].as_u64().unwrap_or(0) as usize,
            session_files: files("session_files"),
            memory_files: files("memory_files"),
        });
        self.error = None;
    }

    pub fn restore_chat_params(&self, cwd: &str, mode: &str) -> Option<Value> {
        let archive = self.chat_archive.trim();
        if archive.is_empty() {
            return None;
        }
        Some(json!({ "archive": archive, "cwd": cwd, "mode": mode }))
    }

    pub fn preview_settings_params(&mut self) -> Option<Value> {
        let archive = self.settings_archive.trim().to_string();
        if archive.is_empty() {
            self.error = Some("Paste a settings backup first".to_string());
            return None;
        }
        let password = self.password.trim().to_string();
        if password.chars().count() < 6 {
            self.error = Some("password must be at least 6 characters".to_string());
            return None;
        }
        Some(json!({ "archive": archive, "password": password }))
    }

    pub fn apply_settings_preview(&mut self, value: &Value) {
        self.settings_files = Some(
            value["files"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
        );
        self.error = None;
    }

    pub fn apply_report(&mut self, value: &Value) {
        self.report = Some(format!(
            "added {} · renamed {} · skipped {}",
            value["added"].as_u64().unwrap_or(0),
            value["renamed"].as_u64().unwrap_or(0),
            value["skipped"].as_u64().unwrap_or(0)
        ));
        self.chat_preview = None;
        self.settings_files = None;
        self.error = None;
    }

    pub fn export_settings_params(&mut self) -> Option<Value> {
        let password = self.password.trim().to_string();
        if password.chars().count() < 6 {
            self.error = Some("password must be at least 6 characters".to_string());
            return None;
        }
        self.password = password.clone();
        Some(json!({ "include_secrets": self.include_secrets, "password": password }))
    }

    pub fn apply_settings_export(&mut self, value: &Value) {
        self.settings_archive = value["archive"].as_str().unwrap_or_default().to_string();
        self.settings_files = None;
        self.report = Some("Settings backup created".to_string());
        self.error = None;
    }

    pub fn restore_settings_params(&mut self, mode: &str) -> Option<Value> {
        let archive = self.settings_archive.trim().to_string();
        if archive.is_empty() {
            self.error = Some("Paste a settings backup first".to_string());
            return None;
        }
        let password = self.password.trim().to_string();
        if password.chars().count() < 6 {
            self.error = Some("password must be at least 6 characters".to_string());
            return None;
        }
        Some(json!({ "archive": archive, "password": password, "mode": mode }))
    }

    pub fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }
}

// ---------- Editor ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorFile {
    pub path: String,
    pub content: String,
    pub draft: String,
    pub base_sha256: Option<String>,
    pub exists: bool,
}

#[derive(Debug, Default)]
pub struct EditorState {
    pub open: Option<EditorFile>,
    pub error: Option<String>,
    /// Path and content of a save request awaiting its response.
    pending_save: Option<(String, String)>,
}

impl EditorState {
    /// Applies a `file/read` response, opening the file for editing.
    pub fn open_file(&mut self, path: &str, value: &Value) {
        let content = value["content"].as_str().unwrap_or_default().to_string();
        self.open = Some(EditorFile {
            path: value["path"].as_str().unwrap_or(path).to_string(),
            draft: content.clone(),
            content,
            base_sha256: value["sha256"].as_str().map(str::to_string),
            exists: value["exists"].as_bool().unwrap_or(false),
        });
        self.error = None;
        self.pending_save = None;
    }

    pub fn close(&mut self) {
        self.open = None;
        self.error = None;
        self.pending_save = None;
    }

    pub fn dirty(&self) -> bool {
        self.open
            .as_ref()
            .is_some_and(|file| file.draft != file.content)
    }

    /// Params for `file/write`, including the SHA-256 the draft was based on.
    pub fn save_params(&self, cwd: &str) -> Option<Value> {
        let file = self.open.as_ref()?;
        let mut params = json!({
            "cwd": cwd,
            "path": file.path,
            "content": file.draft,
        });
        if let Some(sha) = &file.base_sha256 {
            params["base_sha256"] = Value::String(sha.clone());
        }
        Some(params)
    }

    /// Records the pending save and returns the `file/write` params for it.
    pub fn begin_save(&mut self, cwd: &str) -> Option<Value> {
        let params = self.save_params(cwd)?;
        let file = self.open.as_ref()?;
        self.pending_save = Some((file.path.clone(), file.draft.clone()));
        Some(params)
    }

    pub fn apply_save(&mut self, value: &Value) {
        let response_path = value["path"].as_str();
        if let Some((pending_path, saved_content)) = self.pending_save.take() {
            if response_path.is_some_and(|path| path != pending_path) {
                return;
            }
            let Some(file) = self.open.as_mut() else {
                return;
            };
            if file.path != pending_path {
                // The response belongs to a file the user has since closed or switched away from.
                return;
            }
            // Only the saved snapshot is clean; edits made while the save was in flight
            // stay dirty instead of being marked saved.
            file.content = saved_content;
            file.base_sha256 = value["sha256"].as_str().map(str::to_string);
            file.exists = true;
        } else if let Some(file) = self.open.as_mut() {
            if response_path.is_some_and(|path| path != file.path) {
                return;
            }
            file.content = file.draft.clone();
            file.base_sha256 = value["sha256"].as_str().map(str::to_string);
            file.exists = true;
        }
        self.error = None;
    }

    pub fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }

    /// Drops the draft back to the last loaded/saved content.
    pub fn revert(&mut self) {
        if let Some(file) = self.open.as_mut() {
            file.draft = file.content.clone();
        }
        self.error = None;
    }

    /// Value persisted to `<data_dir>/editor-draft.json`; `None` when clean or closed.
    pub fn draft_value(&self) -> Option<Value> {
        let file = self.open.as_ref()?;
        if file.draft == file.content {
            return None;
        }
        Some(json!({
            "path": file.path,
            "content": file.content,
            "draft": file.draft,
            "base_sha256": file.base_sha256,
            "exists": file.exists,
        }))
    }

    /// Restores a saved draft from `draft_value`; returns false for malformed input.
    pub fn restore_draft(&mut self, value: &Value) -> bool {
        let Some(path) = value["path"]
            .as_str()
            .filter(|path| !path.trim().is_empty())
        else {
            return false;
        };
        let Some(draft) = value["draft"].as_str() else {
            return false;
        };
        self.open = Some(EditorFile {
            path: path.to_string(),
            content: value["content"].as_str().unwrap_or_default().to_string(),
            draft: draft.to_string(),
            base_sha256: value["base_sha256"].as_str().map(str::to_string),
            exists: value["exists"].as_bool().unwrap_or(false),
        });
        self.error = None;
        self.pending_save = None;
        true
    }
}

// ---------- Memory ----------

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MemoryRow {
    pub folder: String,
    pub content: String,
    pub keywords: Vec<String>,
    pub trigger_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MemoryDraft {
    pub folder: String,
    pub content: String,
    pub keywords: String,
    pub trigger_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEdit {
    pub folder: String,
    pub content: String,
}

#[derive(Debug, Default)]
pub struct MemoryState {
    pub entries: Vec<MemoryRow>,
    pub filter: String,
    pub folder: Option<String>,
    pub draft: MemoryDraft,
    pub editing: Option<MemoryEdit>,
    pub save_error: Option<String>,
}

impl MemoryState {
    pub fn apply(&mut self, value: &Value) {
        let mut entries = Vec::new();
        if let Some(items) = value["entries"].as_array() {
            for item in items {
                let Some(folder) = item["folder"].as_str() else {
                    continue;
                };
                entries.push(MemoryRow {
                    folder: folder.to_string(),
                    content: item["content"].as_str().unwrap_or_default().to_string(),
                    keywords: item["keywords"]
                        .as_array()
                        .map(|keywords| {
                            keywords
                                .iter()
                                .filter_map(|keyword| keyword.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default(),
                    trigger_only: item["trigger_only"].as_bool().unwrap_or(false),
                });
            }
        }
        self.entries = entries;
        if let Some(folder) = &self.folder
            && !self.entries.iter().any(|row| &row.folder == folder)
        {
            self.folder = None;
        }
    }

    pub fn folders(&self) -> Vec<String> {
        let mut folders: Vec<String> = self.entries.iter().map(|row| row.folder.clone()).collect();
        folders.sort();
        folders.dedup();
        folders
    }

    pub fn visible(&self) -> Vec<&MemoryRow> {
        let needle = self.filter.trim().to_lowercase();
        self.entries
            .iter()
            .filter(|row| {
                self.folder
                    .as_deref()
                    .is_none_or(|folder| row.folder == folder)
            })
            .filter(|row| {
                needle.is_empty()
                    || row.content.to_lowercase().contains(&needle)
                    || row.folder.to_lowercase().contains(&needle)
                    || row
                        .keywords
                        .iter()
                        .any(|keyword| keyword.to_lowercase().contains(&needle))
            })
            .collect()
    }

    pub fn begin_edit(&mut self, folder: &str, content: &str) -> bool {
        let Some(row) = self
            .entries
            .iter()
            .find(|row| row.folder == folder && row.content == content)
        else {
            return false;
        };
        self.draft = MemoryDraft {
            folder: row.folder.clone(),
            content: row.content.clone(),
            keywords: row.keywords.join(", "),
            trigger_only: row.trigger_only,
        };
        self.editing = Some(MemoryEdit {
            folder: row.folder.clone(),
            content: row.content.clone(),
        });
        self.save_error = None;
        true
    }

    pub fn cancel_edit(&mut self) {
        self.editing = None;
        self.draft = MemoryDraft::default();
        self.save_error = None;
    }

    /// Params for `memory/save` from the draft; clears the draft on success.
    pub fn save_params(&mut self, cwd: &str) -> Option<Value> {
        let content = self.draft.content.trim().to_string();
        if content.is_empty() {
            self.save_error = Some("Memory text is required".to_string());
            return None;
        }
        let keywords: Vec<String> = self
            .draft
            .keywords
            .split(',')
            .map(str::trim)
            .filter(|keyword| !keyword.is_empty())
            .map(str::to_string)
            .collect();
        let mut params = json!({
            "cwd": cwd,
            "content": content,
            "keywords": keywords,
            "trigger_only": self.draft.trigger_only,
        });
        let folder = self.draft.folder.trim();
        if !folder.is_empty() {
            params["folder"] = Value::String(folder.to_string());
        }
        if let Some(edit) = &self.editing {
            params["replace"] = json!({"folder": edit.folder, "content": edit.content});
        }
        self.editing = None;
        self.draft = MemoryDraft::default();
        self.save_error = None;
        Some(params)
    }

    pub fn remove_params(&self, cwd: &str, folder: &str, content: &str) -> Value {
        json!({"cwd": cwd, "folder": folder, "content": content})
    }
}

// ---------- Queue ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedItem {
    pub id: String,
    pub content: String,
}

#[derive(Debug, Default)]
pub struct QueueState {
    pub items: Vec<QueuedItem>,
    pub editing_id: Option<String>,
    pub draft: String,
}

impl QueueState {
    pub fn apply(&mut self, value: &Value) {
        let mut items = Vec::new();
        if let Some(array) = value["queue"].as_array() {
            for item in array {
                let Some(id) = item["id"].as_str() else {
                    continue;
                };
                items.push(QueuedItem {
                    id: id.to_string(),
                    content: item["content"].as_str().unwrap_or_default().to_string(),
                });
            }
        }
        self.items = items;
        if let Some(editing) = &self.editing_id
            && !self.items.iter().any(|item| &item.id == editing)
        {
            self.editing_id = None;
            self.draft.clear();
        }
    }

    pub fn begin_edit(&mut self, id: &str) -> bool {
        let Some(item) = self.items.iter().find(|item| item.id == id) else {
            return false;
        };
        self.editing_id = Some(id.to_string());
        self.draft = item.content.clone();
        true
    }

    pub fn cancel_edit(&mut self) {
        self.editing_id = None;
        self.draft.clear();
    }

    /// Params for `queue/update`; updates the local copy immediately.
    pub fn edit_patch(&mut self, session_id: &str) -> Option<Value> {
        let id = self.editing_id.clone()?;
        let content = self.draft.trim().to_string();
        if content.is_empty() {
            return None;
        }
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
            item.content = content.clone();
        }
        self.editing_id = None;
        self.draft.clear();
        Some(json!({"session_id": session_id, "id": id, "content": content}))
    }

    /// Params for `queue/reorder` after swapping one item with its neighbour.
    pub fn move_patch(&mut self, session_id: &str, id: &str, delta: i32) -> Option<Value> {
        let index = self.items.iter().position(|item| item.id == id)?;
        let target = index as i32 + delta;
        if target < 0 || target as usize >= self.items.len() {
            return None;
        }
        self.items.swap(index, target as usize);
        let ids: Vec<String> = self.items.iter().map(|item| item.id.clone()).collect();
        Some(json!({"session_id": session_id, "ids": ids}))
    }

    pub fn remove_params(&self, session_id: &str, id: &str) -> Value {
        json!({"session_id": session_id, "id": id})
    }

    pub fn send_now_params(&self, session_id: &str, id: &str) -> Value {
        json!({"session_id": session_id, "id": id})
    }

    /// Applies the response of `queue/send_now` and returns its content.
    pub fn apply_sent(&mut self, value: &Value) -> Option<String> {
        let id = value["id"].as_str()?;
        let content = value["content"].as_str()?.to_string();
        self.items.retain(|item| item.id != id);
        if self.editing_id.as_deref() == Some(id) {
            self.cancel_edit();
        }
        Some(content)
    }
}

// ---------- Automations ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomationRow {
    pub id: String,
    pub prompt: String,
    pub schedule_label: String,
    pub enabled: bool,
    pub workspace: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomationDraft {
    pub prompt: String,
    pub kind: String,
    pub minute: String,
    pub hour: String,
    pub at_minute: String,
    pub workspace: String,
    pub model: String,
    pub unmetered_only: bool,
}

impl Default for AutomationDraft {
    fn default() -> Self {
        Self {
            prompt: String::new(),
            kind: "daily".to_string(),
            minute: "0".to_string(),
            hour: "9".to_string(),
            at_minute: String::new(),
            workspace: String::new(),
            model: String::new(),
            unmetered_only: false,
        }
    }
}

#[derive(Debug, Default)]
pub struct AutomationState {
    pub items: Vec<AutomationRow>,
    pub draft: AutomationDraft,
    pub error: Option<String>,
}

fn automation_row(value: &Value) -> Option<AutomationRow> {
    let id = value["id"].as_str()?;
    let kind = value["schedule"]["kind"].as_str().unwrap_or_default();
    let schedule_label = match kind {
        "once" => format!(
            "once @ {}",
            value["schedule"]["at_minute"].as_i64().unwrap_or_default()
        ),
        "hourly" => format!(
            "hourly @ :{:02}",
            value["schedule"]["minute"].as_u64().unwrap_or_default()
        ),
        "daily" => format!(
            "daily @ {:02}:{:02}",
            value["schedule"]["hour"].as_u64().unwrap_or_default(),
            value["schedule"]["minute"].as_u64().unwrap_or_default()
        ),
        other => other.to_string(),
    };
    Some(AutomationRow {
        id: id.to_string(),
        prompt: value["prompt"].as_str().unwrap_or_default().to_string(),
        schedule_label,
        enabled: value["enabled"].as_bool().unwrap_or(true),
        workspace: value["workspace"].as_str().map(str::to_string),
        model: value["model"].as_str().map(str::to_string),
    })
}

impl AutomationState {
    pub fn apply(&mut self, value: &Value) {
        self.items = value["automations"]
            .as_array()
            .map(|items| items.iter().filter_map(automation_row).collect())
            .unwrap_or_default();
    }

    /// Updates or inserts one automation from an `automation/*` response.
    pub fn apply_one(&mut self, value: &Value) {
        let Some(row) = automation_row(&value["automation"]) else {
            return;
        };
        if let Some(existing) = self.items.iter_mut().find(|item| item.id == row.id) {
            *existing = row;
        } else {
            self.items.push(row);
        }
    }

    /// Params for `automation/add` from the draft; clears the draft on success.
    pub fn add_params(&mut self) -> Option<Value> {
        let prompt = self.draft.prompt.trim().to_string();
        if prompt.is_empty() {
            self.error = Some("Automation prompt is required".to_string());
            return None;
        }
        let schedule = match self.draft.kind.as_str() {
            "once" => match self.draft.at_minute.trim().parse::<i64>() {
                Ok(at_minute) if at_minute >= 0 => {
                    json!({"kind": "once", "at_minute": at_minute})
                }
                _ => {
                    self.error = Some("Minute must be a non-negative number".to_string());
                    return None;
                }
            },
            "hourly" => match self.draft.minute.trim().parse::<u32>() {
                Ok(value) if value < 60 => json!({"kind": "hourly", "minute": value}),
                _ => {
                    self.error = Some("Minute must be 0-59".to_string());
                    return None;
                }
            },
            "daily" => {
                let hour = self.draft.hour.trim().parse::<u32>().ok();
                let minute = self.draft.minute.trim().parse::<u32>().ok();
                match (hour, minute) {
                    (Some(hour), Some(minute)) if hour < 24 && minute < 60 => {
                        json!({"kind": "daily", "hour": hour, "minute": minute})
                    }
                    _ => {
                        self.error = Some("Time must be hour 0-23 and minute 0-59".to_string());
                        return None;
                    }
                }
            }
            _ => {
                self.error = Some("Choose once, hourly or daily".to_string());
                return None;
            }
        };
        let mut params = json!({
            "prompt": prompt,
            "schedule": schedule,
            "unmetered_only": self.draft.unmetered_only
        });
        let workspace = self.draft.workspace.trim();
        if !workspace.is_empty() {
            params["workspace"] = Value::String(workspace.to_string());
        }
        let model = self.draft.model.trim();
        if !model.is_empty() {
            params["model"] = Value::String(model.to_string());
        }
        self.draft = AutomationDraft {
            kind: self.draft.kind.clone(),
            ..AutomationDraft::default()
        };
        self.error = None;
        Some(params)
    }

    pub fn toggle_params(&self, id: &str, enabled: bool) -> Value {
        json!({"id": id, "enabled": enabled})
    }

    pub fn remove_params(&self, id: &str) -> Value {
        json!({"id": id})
    }
}

// ---------- Agent ----------

#[derive(Debug, Default)]
pub struct AgentState {
    pub available: Vec<String>,
    pub current: Option<String>,
}

impl AgentState {
    pub fn apply_config(&mut self, config: &Value) {
        self.available = config["agents"]
            .as_object()
            .map(|agents| agents.keys().cloned().collect())
            .unwrap_or_default();
        self.available.sort();
    }

    pub fn apply_session(&mut self, value: &Value) {
        self.current = value["agent"]
            .as_str()
            .map(str::trim)
            .filter(|agent| !agent.is_empty())
            .map(str::to_string);
    }

    pub fn set_params(&mut self, session_id: &str, agent: Option<&str>) -> Value {
        let agent = agent.map(str::trim).filter(|name| !name.is_empty());
        self.current = agent.map(str::to_string);
        json!({"session_id": session_id, "agent": agent})
    }
}

/// Formats catalog model details as `(provider:model, label with capability tags)`.
pub fn model_choices(provider_id: &str, details: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Some(items) = details.as_array() else {
        return out;
    };
    for item in items {
        let Some(id) = item["id"].as_str() else {
            continue;
        };
        let mut tags = Vec::new();
        if let Some(tokens) = item["context_window"].as_u64() {
            if tokens >= 1_000_000 {
                tags.push(format!("{:.1}M", tokens as f64 / 1_000_000.0));
            } else {
                tags.push(format!("{}k", tokens / 1000));
            }
        }
        if item["reasoning"].as_bool() == Some(true) {
            tags.push("reasoning".to_string());
        }
        if item["vision"].as_bool() == Some(true) {
            tags.push("vision".to_string());
        }
        if let (Some(input), Some(output)) =
            (item["input_price"].as_f64(), item["output_price"].as_f64())
        {
            tags.push(format!("${input}/${output}"));
        }
        let label = if tags.is_empty() {
            id.to_string()
        } else {
            format!("{id} · {}", tags.join(" · "))
        };
        out.push((format!("{provider_id}:{id}"), label));
    }
    out
}

// ---------- Command palette ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    pub id: String,
    pub label: String,
    pub hint: String,
}

#[derive(Debug, Default)]
pub struct PaletteState {
    pub open: bool,
    pub query: String,
    pub selected: usize,
    pub items: Vec<PaletteItem>,
}

impl PaletteState {
    pub fn open_with(&mut self, items: Vec<PaletteItem>) {
        self.open = true;
        self.query.clear();
        self.selected = 0;
        self.items = items;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.selected = 0;
    }

    pub fn set_query(&mut self, query: String) {
        self.query = query;
        self.selected = 0;
    }

    pub fn filtered(&self) -> Vec<PaletteItem> {
        let query = self.query.trim().to_lowercase();
        self.items
            .iter()
            .filter(|item| {
                query.is_empty()
                    || query.split_whitespace().all(|word| {
                        format!("{} {}", item.label, item.hint)
                            .to_lowercase()
                            .contains(word)
                    })
            })
            .cloned()
            .collect()
    }

    pub fn move_selection(&mut self, delta: i32) {
        let len = self.filtered().len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        let current = self.selected.min(len - 1) as i32;
        self.selected = (current + delta).rem_euclid(len as i32) as usize;
    }

    pub fn selected_item(&self) -> Option<PaletteItem> {
        let items = self.filtered();
        if items.is_empty() {
            return None;
        }
        items.get(self.selected.min(items.len() - 1)).cloned()
    }
}

#[cfg(test)]
mod palette_tests {
    use super::*;

    fn items() -> Vec<PaletteItem> {
        vec![
            PaletteItem {
                id: "settings".into(),
                label: "Open settings".into(),
                hint: "Ctrl+,".into(),
            },
            PaletteItem {
                id: "new_task".into(),
                label: "New task".into(),
                hint: "Ctrl+N".into(),
            },
            PaletteItem {
                id: "compact".into(),
                label: "Compact now".into(),
                hint: "context".into(),
            },
        ]
    }

    #[test]
    fn palette_filters_selects_and_wraps() {
        let mut palette = PaletteState::default();
        palette.open_with(items());
        assert_eq!(palette.filtered().len(), 3);
        assert_eq!(palette.selected_item().unwrap().id, "settings");
        palette.set_query("compact".into());
        assert_eq!(palette.filtered().len(), 1);
        assert_eq!(palette.selected_item().unwrap().id, "compact");
        palette.set_query("new".into());
        palette.move_selection(1);
        assert_eq!(palette.selected_item().unwrap().id, "new_task");
        palette.set_query("missing".into());
        assert!(palette.selected_item().is_none());
        palette.move_selection(1);
        assert_eq!(palette.selected, 0);
        palette.close();
        assert!(!palette.open);
        assert!(palette.query.is_empty());
    }
}
