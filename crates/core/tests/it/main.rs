mod compaction;
mod engine;
mod engine_helpers;
mod permissions;
mod phase2;
mod phase3;
mod phase4;
mod phase6;
mod phase7;
mod server;
mod skills;

use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use apatracode_core::{Record, SessionStore};
use apatracode_protocol::TurnEnd;
use apatracode_providers::{Message, Role};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "apatracode-core-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn store(tag: &str) -> SessionStore {
    SessionStore::new(temp_dir(tag).join("sessions"))
}

#[test]
fn create_then_load_round_trips() {
    let store = store("create");
    let cwd = temp_dir("create-cwd");
    let created = store.create(&cwd).unwrap();
    let loaded = store.load(&created.id).unwrap();
    assert_eq!(loaded.id, created.id);
    assert_eq!(loaded.cwd, cwd);
    assert!(loaded.messages.is_empty());
}

#[test]
fn appended_messages_are_reloaded() {
    let store = store("append");
    let cwd = temp_dir("append-cwd");
    let session = store.create(&cwd).unwrap();
    store
        .append(
            &session.id,
            Record::Message {
                role: Role::User,
                content: "hello".into(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
        )
        .unwrap();
    store
        .append(
            &session.id,
            Record::TurnEnd {
                turn_id: "t1".into(),
                reason: TurnEnd::Completed,
            },
        )
        .unwrap();
    let loaded = store.load(&session.id).unwrap();
    assert_eq!(loaded.messages, vec![Message::user("hello")]);
}

#[test]
fn truncated_final_line_is_ignored() {
    let store = store("truncate");
    let cwd = temp_dir("truncate-cwd");
    let session = store.create(&cwd).unwrap();
    store
        .append(
            &session.id,
            Record::Message {
                role: Role::User,
                content: "kept".into(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
        )
        .unwrap();
    let path = store.dir().join(format!("{}.jsonl", session.id));
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    file.write_all(b"{\"type\":\"mess").unwrap();
    let loaded = store.load(&session.id).unwrap();
    assert_eq!(loaded.messages, vec![Message::user("kept")]);
}

#[test]
fn loading_a_missing_session_is_an_error() {
    let store = store("missing");
    assert!(store.load("no-such-session").is_err());
}

#[test]
fn latest_for_cwd_picks_the_newest_session_for_that_directory() {
    let store = store("latest");
    let dir_a = temp_dir("latest-a");
    let dir_b = temp_dir("latest-b");
    let older = store.create(&dir_a).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let newer = store.create(&dir_a).unwrap();
    let _ = store.create(&dir_b).unwrap();
    let latest = store.latest_for_cwd(&dir_a).expect("latest session");
    assert_eq!(latest.id, newer.id);
    assert_ne!(latest.id, older.id);
    assert!(store.latest_for_cwd(&temp_dir("latest-none")).is_none());
}
