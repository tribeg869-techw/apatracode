use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use apatracode_tools::{ReadFile, Registry, Risk, Tool};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("apatracode-tools-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn reads_a_file_inside_cwd() {
    let dir = temp_dir("read");
    std::fs::write(dir.join("a.rs"), "fn main() {}\n").unwrap();
    let out = ReadFile
        .execute(serde_json::json!({"path": "a.rs"}), &dir)
        .await
        .unwrap();
    assert_eq!(out.content, "fn main() {}");
}

#[tokio::test]
async fn rejects_paths_outside_cwd() {
    let parent = temp_dir("escape-parent");
    let cwd = parent.join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(parent.join("secret"), "top secret").unwrap();
    let err = ReadFile
        .execute(serde_json::json!({"path": "../secret"}), &cwd)
        .await
        .unwrap_err();
    let message = err.to_string();
    assert!(!message.contains("top secret"), "leaked content: {message}");
}

#[tokio::test]
async fn missing_file_is_an_error() {
    let dir = temp_dir("missing");
    assert!(ReadFile
        .execute(serde_json::json!({"path": "missing.rs"}), &dir)
        .await
        .is_err());
}

#[tokio::test]
async fn limit_truncates_and_notes_it() {
    let dir = temp_dir("limit");
    let body: String = (1..=5000).map(|n| format!("line {n}\n")).collect();
    std::fs::write(dir.join("big.txt"), body).unwrap();
    let out = ReadFile
        .execute(
            serde_json::json!({"path": "big.txt", "start_line": 10, "limit": 10}),
            &dir,
        )
        .await
        .unwrap();
    assert!(out.content.contains("line 10"));
    assert!(out.content.contains("line 19"));
    assert!(
        out.content.ends_with("… truncated (showing 10 of 5000 lines)"),
        "got: {}",
        out.content
    );
}

#[test]
fn registry_exposes_read_file_with_read_risk() {
    let mut registry = Registry::new();
    registry.register(Arc::new(ReadFile));
    let specs = registry.specs();
    let spec = specs.iter().find(|spec| spec.id == "read_file").expect("read_file spec");
    assert_eq!(spec.risk, Risk::Read);
    assert!(registry.get("read_file").is_some());
    assert!(registry.get("nope").is_none());
}
