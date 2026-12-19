//! Append-only JSONL session store.
//!
//! One file per session, `<session_id>.jsonl`, in the directory the caller
//! passes. A crash can only truncate the last line, so `load` ignores a
//! broken final line and fails on a broken line anywhere else.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use apatracode_protocol::TurnEnd;
use apatracode_providers::{Message, Role, ToolCall};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Record {
    Session {
        id: String,
        cwd: PathBuf,
        created_at: String,
    },
    Message {
        role: Role,
        content: String,
        #[serde(default)]
        tool_calls: Vec<ToolCall>,
        #[serde(default)]
        tool_call_id: Option<String>,
    },
    TurnEnd {
        turn_id: String,
        reason: TurnEnd,
    },
    Compaction {
        summary: String,
        up_to: usize,
        tokens_before: u32,
    },
    Pin {
        pinned: bool,
    },
    QueueAdd {
        id: String,
        content: String,
    },
    QueueRemove {
        id: String,
    },
    QueueUpdate {
        id: String,
        content: String,
    },
    QueueReorder {
        ids: Vec<String>,
    },
    Agent {
        #[serde(default)]
        name: Option<String>,
    },
    Title {
        #[serde(default)]
        title: Option<String>,
    },
    Archived {
        #[serde(default)]
        archived: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedMessage {
    pub id: String,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub id: String,
    pub cwd: PathBuf,
    pub messages: Vec<Message>,
    pub pinned: bool,
    pub queue: Vec<QueuedMessage>,
    pub agent: Option<String>,
    pub title: Option<String>,
    pub archived: bool,
}

#[derive(Debug, Clone)]
pub struct SessionSummary {
    pub session_id: String,
    pub cwd: PathBuf,
    pub updated_at: u64,
    pub preview: String,
    pub pinned: bool,
    pub agent: Option<String>,
    pub title: Option<String>,
    pub archived: bool,
}

#[derive(Debug, Clone)]
pub struct SessionStore {
    dir: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("session store I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("session data is corrupt: {0}")]
    Corrupt(String),
    #[error("session `{0}` was not found")]
    Missing(String),
}

pub fn compaction_message(summary: &str) -> Message {
    Message::assistant(format!("[Summary of earlier conversation]\n{summary}"))
}

impl SessionStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, session_id: &str) -> PathBuf {
        self.dir.join(format!("{session_id}.jsonl"))
    }

    fn valid_id(session_id: &str) -> bool {
        !session_id.is_empty()
            && session_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
    }

    pub fn create(&self, cwd: &Path) -> Result<Session, StoreError> {
        fs::create_dir_all(&self.dir)?;
        let id = uuid::Uuid::new_v4().to_string();
        let created_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs().to_string())
            .unwrap_or_default();
        let record = Record::Session {
            id: id.clone(),
            cwd: cwd.to_path_buf(),
            created_at,
        };
        self.append(&id, record)?;
        Ok(Session {
            id,
            cwd: cwd.to_path_buf(),
            messages: Vec::new(),
            pinned: false,
            queue: Vec::new(),
            agent: None,
            title: None,
            archived: false,
        })
    }

    pub fn append(&self, session_id: &str, record: Record) -> Result<(), StoreError> {
        if !Self::valid_id(session_id) {
            return Err(StoreError::Corrupt(format!(
                "invalid session id `{session_id}`"
            )));
        }
        fs::create_dir_all(&self.dir)?;
        let path = self.path(session_id);
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        if fs::metadata(&path).is_ok_and(|meta| meta.len() > 0) {
            use std::io::{Read, Seek, SeekFrom};
            if let Ok(mut reader) = OpenOptions::new().read(true).open(&path) {
                let mut last = [0u8; 1];
                if reader.seek(SeekFrom::End(-1)).is_ok()
                    && reader.read_exact(&mut last).is_ok()
                    && last[0] != b'\n'
                {
                    file.write_all(b"\n")?;
                }
            }
        }
        let line =
            serde_json::to_string(&record).map_err(|e| StoreError::Corrupt(e.to_string()))?;
        writeln!(file, "{line}")?;
        Ok(())
    }

    pub fn latest_for_cwd(&self, cwd: &Path) -> Option<Session> {
        let entries = fs::read_dir(&self.dir).ok()?;
        let mut best: Option<(SystemTime, Session)> = None;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let Ok(session) = self.load(stem) else {
                continue;
            };
            if session.cwd != cwd || session.archived {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .unwrap_or(UNIX_EPOCH);
            if best.as_ref().is_none_or(|(time, _)| modified > *time) {
                best = Some((modified, session));
            }
        }
        best.map(|(_, session)| session)
    }

    pub fn list_for_cwd(&self, cwd: &Path) -> Vec<SessionSummary> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let Ok(session) = self.load(stem) else {
                continue;
            };
            if session.cwd != cwd {
                continue;
            }
            let updated_at = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs())
                .unwrap_or(0);
            let preview = session
                .messages
                .iter()
                .find(|message| matches!(message.role, Role::User))
                .map(|message| message.content.chars().take(120).collect())
                .unwrap_or_default();
            out.push(SessionSummary {
                session_id: session.id,
                cwd: session.cwd,
                updated_at,
                preview,
                pinned: session.pinned,
                agent: session.agent,
                title: session.title,
                archived: session.archived,
            });
        }
        out.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        out
    }

    pub fn load(&self, session_id: &str) -> Result<Session, StoreError> {
        if !Self::valid_id(session_id) {
            return Err(StoreError::Missing(session_id.to_string()));
        }
        let path = self.path(session_id);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(StoreError::Missing(session_id.to_string()));
            }
            Err(err) => return Err(StoreError::Io(err)),
        };

        let lines: Vec<&str> = text.lines().collect();
        let last_index = lines.len().saturating_sub(1);
        let mut header: Option<(String, PathBuf)> = None;
        let mut messages = Vec::new();
        let mut pinned = false;
        let mut queue: Vec<QueuedMessage> = Vec::new();
        let mut agent: Option<String> = None;
        let mut title: Option<String> = None;
        let mut archived = false;

        for (index, line) in lines.iter().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let record: Record = match serde_json::from_str(line) {
                Ok(record) => record,
                Err(_) if index == last_index => break,
                Err(err) => return Err(StoreError::Corrupt(format!("line {}: {err}", index + 1))),
            };
            match record {
                Record::Session { id, cwd, .. } => header = Some((id, cwd)),
                Record::Message {
                    role,
                    content,
                    tool_calls,
                    tool_call_id,
                } => messages.push(Message {
                    role,
                    content,
                    tool_calls,
                    tool_call_id,
                }),
                Record::Compaction {
                    summary,
                    up_to,
                    tokens_before: _,
                } => {
                    let mut tail = if up_to < messages.len() {
                        messages.split_off(up_to)
                    } else {
                        Vec::new()
                    };
                    messages = vec![compaction_message(&summary)];
                    messages.append(&mut tail);
                }
                Record::Pin { pinned: value } => pinned = value,
                Record::QueueAdd { id, content } => queue.push(QueuedMessage { id, content }),
                Record::QueueRemove { id } => queue.retain(|item| item.id != id),
                Record::QueueUpdate { id, content } => {
                    if let Some(item) = queue.iter_mut().find(|item| item.id == id) {
                        item.content = content;
                    }
                }
                Record::QueueReorder { ids } => {
                    let mut reordered = Vec::new();
                    for id in &ids {
                        if let Some(pos) = queue.iter().position(|item| &item.id == id) {
                            reordered.push(queue.remove(pos));
                        }
                    }
                    reordered.append(&mut queue);
                    queue = reordered;
                }
                Record::Agent { name } => agent = name,
                Record::Title { title: value } => title = value,
                Record::Archived { archived: value } => archived = value,
                Record::TurnEnd { .. } => {}
            }
        }

        let (id, cwd) = header
            .ok_or_else(|| StoreError::Corrupt("session file has no Session header".into()))?;
        Ok(Session {
            id,
            cwd,
            messages,
            pinned,
            queue,
            agent,
            title,
            archived,
        })
    }
}
