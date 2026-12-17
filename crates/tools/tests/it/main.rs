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

#[test]
fn diff_is_empty_for_equal_inputs() {
    assert_eq!(apatracode_tools::diff::unified_diff("f.rs", "a\nb\n", "a\nb\n"), "");
}

#[test]
fn diff_shows_headers_and_changed_lines() {
    let diff = apatracode_tools::diff::unified_diff("f.rs", "a\nb\n", "a\nc\n");
    assert!(diff.contains("--- a/f.rs"), "{diff}");
    assert!(diff.contains("+++ b/f.rs"), "{diff}");
    assert!(diff.contains("@@ "), "{diff}");
    assert!(diff.lines().any(|l| l == "-b"), "{diff}");
    assert!(diff.lines().any(|l| l == "+c"), "{diff}");
}

#[test]
fn diff_of_a_new_or_deleted_file_only_adds_or_removes() {
    let added = apatracode_tools::diff::unified_diff("new.rs", "", "x\ny\n");
    assert!(added.lines().any(|l| l == "+x"));
    assert!(added.lines().any(|l| l == "+y"));
    assert!(!added.lines().any(|l| l.starts_with('-') && !l.starts_with("--- ")), "{added}");

    let removed = apatracode_tools::diff::unified_diff("old.rs", "x\ny\n", "");
    assert!(removed.lines().any(|l| l == "-x"));
    assert!(removed.lines().any(|l| l == "-y"));
    assert!(!removed.lines().any(|l| l.starts_with('+') && !l.starts_with("+++ ")), "{removed}");
}

fn numbered_lines(count: usize) -> Vec<String> {
    (1..=count).map(|n| format!("line {n}")).collect()
}

#[test]
fn far_apart_changes_split_into_two_hunks() {
    let old = numbered_lines(20);
    let mut new = old.clone();
    new[1] = "changed two".into();
    new[18] = "changed nineteen".into();
    let diff = apatracode_tools::diff::unified_diff("f.txt", &old.join("\n"), &new.join("\n"));
    assert_eq!(diff.matches("@@ ").count(), 2, "{diff}");
}

#[test]
fn adjacent_changes_share_one_hunk() {
    let old = numbered_lines(10);
    let mut new = old.clone();
    new[2] = "changed three".into();
    new[4] = "changed five".into();
    let diff = apatracode_tools::diff::unified_diff("f.txt", &old.join("\n"), &new.join("\n"));
    assert_eq!(diff.matches("@@ ").count(), 1, "{diff}");
}
