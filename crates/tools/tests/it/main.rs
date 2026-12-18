use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use apatracode_tools::{
    EditFile, Grep, ListFiles, ReadFile, Registry, Risk, RunCommand, Tool, WriteFile,
};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "apatracode-tools-{tag}-{}-{nanos}",
        std::process::id()
    ));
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
    assert!(
        ReadFile
            .execute(serde_json::json!({"path": "missing.rs"}), &dir)
            .await
            .is_err()
    );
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
        out.content
            .ends_with("… truncated (showing 10 of 5000 lines)"),
        "got: {}",
        out.content
    );
}

#[test]
fn registry_exposes_read_file_with_read_risk() {
    let registry = Registry::new();
    registry.register(Arc::new(ReadFile));
    let specs = registry.specs();
    let spec = specs
        .iter()
        .find(|spec| spec.id == "read_file")
        .expect("read_file spec");
    assert_eq!(spec.risk, Risk::Read);
    assert!(registry.get("read_file").is_some());
    assert!(registry.get("nope").is_none());
}

#[test]
fn diff_is_empty_for_equal_inputs() {
    assert_eq!(
        apatracode_tools::diff::unified_diff("f.rs", "a\nb\n", "a\nb\n"),
        ""
    );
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
    assert!(
        !added
            .lines()
            .any(|l| l.starts_with('-') && !l.starts_with("--- ")),
        "{added}"
    );

    let removed = apatracode_tools::diff::unified_diff("old.rs", "x\ny\n", "");
    assert!(removed.lines().any(|l| l == "-x"));
    assert!(removed.lines().any(|l| l == "-y"));
    assert!(
        !removed
            .lines()
            .any(|l| l.starts_with('+') && !l.starts_with("+++ ")),
        "{removed}"
    );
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

#[tokio::test]
async fn write_file_creates_a_new_file() {
    let dir = temp_dir("write-new");
    let out = WriteFile
        .execute(
            serde_json::json!({"path": "new.txt", "content": "hello"}),
            &dir,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "wrote 5 bytes to new.txt");
    assert_eq!(
        std::fs::read_to_string(dir.join("new.txt")).unwrap(),
        "hello"
    );
}

#[tokio::test]
async fn write_file_rejects_escape_paths() {
    let parent = temp_dir("write-escape-parent");
    let cwd = parent.join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    let result = WriteFile
        .execute(
            serde_json::json!({"path": "../escape.txt", "content": "no"}),
            &cwd,
        )
        .await;
    assert!(result.is_err());
    assert!(!parent.join("escape.txt").exists());
}

#[tokio::test]
async fn write_file_overwrites_and_previews_the_change() {
    let dir = temp_dir("write-preview");
    std::fs::write(dir.join("a.txt"), "old\n").unwrap();
    let preview = WriteFile
        .preview(
            &serde_json::json!({"path": "a.txt", "content": "new\n"}),
            &dir,
        )
        .expect("diff preview");
    assert!(preview.contains("-old"), "{preview}");
    assert!(preview.contains("+new"), "{preview}");
    WriteFile
        .execute(
            serde_json::json!({"path": "a.txt", "content": "new\n"}),
            &dir,
        )
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "new\n");

    let brand_new = WriteFile
        .preview(
            &serde_json::json!({"path": "brand.txt", "content": "x\n"}),
            &dir,
        )
        .expect("preview");
    assert!(brand_new.starts_with("--- a/brand.txt"), "{brand_new}");
}

#[tokio::test]
async fn edit_file_replaces_one_occurrence() {
    let dir = temp_dir("edit-one");
    std::fs::write(dir.join("a.txt"), "a\nb\nc\n").unwrap();
    let out = EditFile
        .execute(
            serde_json::json!({"path": "a.txt", "old_string": "b", "new_string": "B"}),
            &dir,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "edited a.txt");
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "a\nB\nc\n"
    );
}

#[tokio::test]
async fn edit_file_handles_ambiguous_and_missing_matches() {
    let dir = temp_dir("edit-ambiguous");
    std::fs::write(dir.join("a.txt"), "x x").unwrap();
    let err = EditFile
        .execute(
            serde_json::json!({"path": "a.txt", "old_string": "x", "new_string": "y"}),
            &dir,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("matches 2"), "{err}");
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "x x");

    EditFile
        .execute(
            serde_json::json!({"path": "a.txt", "old_string": "x", "new_string": "y", "replace_all": true}),
            &dir,
        )
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "y y");

    assert!(
        EditFile
            .execute(
                serde_json::json!({"path": "a.txt", "old_string": "nope", "new_string": "y"}),
                &dir,
            )
            .await
            .is_err()
    );
    assert!(
        EditFile
            .execute(
                serde_json::json!({"path": "missing.txt", "old_string": "a", "new_string": "b"}),
                &dir,
            )
            .await
            .is_err()
    );
}

#[cfg(windows)]
const SLEEP_COMMAND: &str = "Start-Sleep -Seconds 5";
#[cfg(not(windows))]
const SLEEP_COMMAND: &str = "sleep 5";

#[cfg(windows)]
const MARKER_COMMAND: &str = "New-Item marker.txt -ItemType File | Out-Null";
#[cfg(not(windows))]
const MARKER_COMMAND: &str = "touch marker.txt";

#[tokio::test]
async fn run_command_captures_output_and_status() {
    let dir = temp_dir("run-echo");
    let out = RunCommand
        .execute(serde_json::json!({"command": "echo hello"}), &dir)
        .await
        .unwrap();
    assert!(out.content.contains("exit code: 0"), "{}", out.content);
    assert!(out.content.contains("hello"), "{}", out.content);

    let failed = RunCommand
        .execute(serde_json::json!({"command": "exit 3"}), &dir)
        .await
        .unwrap();
    assert!(
        failed.content.contains("exit code: 3"),
        "{}",
        failed.content
    );
}

#[tokio::test]
async fn run_command_times_out_and_kills_the_child() {
    let dir = temp_dir("run-timeout");
    let started = std::time::Instant::now();
    let out = RunCommand
        .execute(
            serde_json::json!({"command": SLEEP_COMMAND, "timeout_secs": 1}),
            &dir,
        )
        .await
        .unwrap();
    assert!(
        out.content.starts_with("timed out after 1s"),
        "{}",
        out.content
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
}

#[tokio::test]
async fn run_command_runs_in_cwd() {
    let dir = temp_dir("run-cwd");
    RunCommand
        .execute(serde_json::json!({"command": MARKER_COMMAND}), &dir)
        .await
        .unwrap();
    assert!(dir.join("marker.txt").exists());
}

#[tokio::test]
async fn list_files_returns_sorted_paths_and_skips_noise() {
    let dir = temp_dir("list-files");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::create_dir_all(dir.join("target")).unwrap();
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    std::fs::write(dir.join("sub/b.txt"), "b").unwrap();
    std::fs::write(dir.join(".git/config"), "c").unwrap();
    std::fs::write(dir.join("target/out"), "d").unwrap();
    let out = ListFiles
        .execute(serde_json::json!({}), &dir)
        .await
        .unwrap();
    assert_eq!(out.content, "a.txt\nsub/b.txt");
}

#[tokio::test]
async fn grep_finds_case_insensitive_matches_with_lines() {
    let dir = temp_dir("grep-find");
    std::fs::write(dir.join("a.txt"), "Hello World\nsecond line\n").unwrap();
    std::fs::write(dir.join("b.txt"), "nothing here\n").unwrap();
    let out = Grep
        .execute(serde_json::json!({"query": "hello"}), &dir)
        .await
        .unwrap();
    assert_eq!(out.content, "a.txt:1: Hello World");
}

#[tokio::test]
async fn skill_tools_list_view_and_read_without_disabled_skills() {
    use apatracode_config::SkillsConfig;
    use apatracode_tools::{SkillCatalog, SkillReadTool, SkillViewTool, SkillsListTool};

    let dir = temp_dir("skills-tools");
    let skill_dir = dir.join(".apatracode").join("skills").join("demo");
    std::fs::create_dir_all(skill_dir.join("references")).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo\ndescription: Demo\ntopic: Demo\n---\nDo $ARGUMENTS carefully.",
    )
    .unwrap();
    std::fs::write(
        skill_dir.join("references").join("ref.md"),
        "Reference body",
    )
    .unwrap();

    let config = SkillsConfig::default();
    let catalog = SkillCatalog::new(None, config.clone());
    let listed = SkillsListTool::new(catalog.clone())
        .execute(serde_json::json!({}), &dir)
        .await
        .unwrap();
    assert!(
        listed.content.contains("- demo [Demo]: Demo"),
        "{}",
        listed.content
    );
    assert!(listed.content.contains("plan"));

    let view = SkillViewTool::new(catalog.clone())
        .execute(serde_json::json!({"name": "demo"}), &dir)
        .await
        .unwrap();
    assert!(view.content.contains("Do $ARGUMENTS carefully."));
    assert!(view.content.contains("references/ref.md"));

    let read = SkillReadTool::new(catalog.clone())
        .execute(
            serde_json::json!({"name": "demo", "file": "references/ref.md"}),
            &dir,
        )
        .await
        .unwrap();
    assert_eq!(read.content, "Reference body");

    let escape = SkillReadTool::new(catalog.clone())
        .execute(
            serde_json::json!({"name": "demo", "file": "../SKILL.md"}),
            &dir,
        )
        .await;
    assert!(escape.is_err());

    let disabled_config = SkillsConfig {
        disable: vec!["demo".into()],
        ..Default::default()
    };
    let disabled = SkillCatalog::new(None, disabled_config);
    assert!(
        SkillViewTool::new(disabled.clone())
            .execute(serde_json::json!({"name": "demo"}), &dir)
            .await
            .is_err()
    );
    let listed = SkillsListTool::new(disabled)
        .execute(serde_json::json!({}), &dir)
        .await
        .unwrap();
    assert!(!listed.content.contains("- demo"));
    assert!(
        SkillReadTool::new(SkillCatalog::new(None, config))
            .spec()
            .risk
            == Risk::Read
    );
}
