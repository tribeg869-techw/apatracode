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

#[cfg(unix)]
#[tokio::test]
async fn run_command_caps_captured_output_and_keeps_the_tail() {
    let dir = temp_dir("run-cap");
    let out = RunCommand
        .execute(
            serde_json::json!({
                "command": "yes x 2>/dev/null | head -c 5000000; echo TAIL_MARKER",
                "timeout_secs": 20
            }),
            &dir,
        )
        .await
        .unwrap();
    assert!(out.content.contains("TAIL_MARKER"), "{}", out.content);
    assert!(
        out.content.contains("[output truncated"),
        "{}",
        out.content.chars().take(80).collect::<String>()
    );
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

#[test]
fn sha256_matches_known_vector_and_atomic_write_replaces() {
    use apatracode_tools::file_util::{atomic_write, sha256_hex};
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let dir = temp_dir("atomic");
    let target = dir.join("a.txt");
    std::fs::write(&target, "old").unwrap();
    atomic_write(&target, b"new content").unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "new content");
    let leftovers = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp-"))
        .count();
    assert_eq!(leftovers, 0);
}

#[tokio::test]
async fn write_and_edit_refuse_non_utf8_and_symlinks() {
    let dir = temp_dir("utf8");
    std::fs::write(dir.join("bin.dat"), [0xff, 0xfe, 0x00]).unwrap();
    let write = WriteFile
        .execute(
            serde_json::json!({"path": "bin.dat", "content": "text"}),
            &dir,
        )
        .await;
    assert!(write.unwrap_err().to_string().contains("not UTF-8"));
    let edit = EditFile
        .execute(
            serde_json::json!({"path": "bin.dat", "old_string": "a", "new_string": "b"}),
            &dir,
        )
        .await;
    assert!(edit.unwrap_err().to_string().contains("not UTF-8"));

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join("outside.txt"), dir.join("link.txt")).unwrap();
        let out = WriteFile
            .execute(
                serde_json::json!({"path": "link.txt", "content": "x"}),
                &dir,
            )
            .await;
        assert!(out.unwrap_err().to_string().contains("symlink"));
        let read = ReadFile
            .execute(serde_json::json!({"path": "link.txt"}), &dir)
            .await;
        assert!(read.unwrap_err().to_string().contains("symlink"));
    }
}

#[tokio::test]
async fn apply_patch_applies_and_validates_atomically() {
    use apatracode_tools::ApplyPatch;
    let dir = temp_dir("patch");
    std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(dir.join("b.txt"), "alpha\n").unwrap();
    let patch = "--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-alpha\n+ALPHA\n";
    ApplyPatch
        .execute(serde_json::json!({"patch": patch}), &dir)
        .await
        .expect("patch applies");
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "one\nTWO\nthree\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("b.txt")).unwrap(),
        "ALPHA\n"
    );

    let bad = "--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n one\n-TWO\n+TWO\n three\n--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-WRONG\n+CHANGED\n";
    let error = ApplyPatch
        .execute(serde_json::json!({"patch": bad}), &dir)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("mismatch"), "{error}");
    // First file was valid but nothing may be written when any hunk fails.
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "one\nTWO\nthree\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("b.txt")).unwrap(),
        "ALPHA\n"
    );

    let escape = "--- a/../outside.txt\n+++ b/../outside.txt\n@@ -1 +1 @@\n-a\n+b\n";
    assert!(
        ApplyPatch
            .execute(serde_json::json!({"patch": escape}), &dir)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn file_history_lists_and_restores_with_sha_check() {
    use apatracode_tools::file_history::{
        FileHistoryTool, FileRestoreTool, history_root, list, record,
    };
    use apatracode_tools::file_util::sha256_hex;
    let dir = temp_dir("history-cwd");
    let data = temp_dir("history-data");
    let root = history_root(&data);
    let target = dir.join("a.txt");
    std::fs::write(&target, "v1").unwrap();
    let entry = record(&root, "a.txt", Some(b"v1"), Some(b"v2")).unwrap();
    std::fs::write(&target, "v2").unwrap();
    assert_eq!(list(&root, None).len(), 1);
    let listed = FileHistoryTool { root: root.clone() }
        .execute(serde_json::json!({}), &dir)
        .await
        .unwrap();
    assert!(listed.content.contains(&entry.id));

    let restore = FileRestoreTool { root: root.clone() };
    // Existing file without hash/overwrite is refused.
    assert!(
        restore
            .execute(serde_json::json!({"id": entry.id}), &dir)
            .await
            .is_err()
    );
    // Stale hash is refused.
    let stale = restore
        .execute(
            serde_json::json!({"id": entry.id, "expected_sha256": sha256_hex(b"other")}),
            &dir,
        )
        .await;
    assert!(stale.unwrap_err().to_string().contains("stale"));
    restore
        .execute(
            serde_json::json!({"id": entry.id, "version": "before", "expected_sha256": sha256_hex(b"v2")}),
            &dir,
        )
        .await
        .expect("restore");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "v1");

    // Missing file restores without a hash.
    std::fs::remove_file(&target).unwrap();
    restore
        .execute(
            serde_json::json!({"id": entry.id, "version": "after"}),
            &dir,
        )
        .await
        .expect("restore missing");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "v2");
}

#[tokio::test]
async fn move_delete_paging_and_tool_output() {
    use apatracode_tools::{DeleteFile, MoveFile, ReadToolOutputTool};
    let dir = temp_dir("file-ops");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    std::fs::write(dir.join("sub/b.txt"), "b").unwrap();
    let out = ListFiles
        .execute(serde_json::json!({"offset": 1, "limit": 1}), &dir)
        .await
        .unwrap();
    assert!(out.content.starts_with("sub/b.txt"), "got: {}", out.content);
    let pages = Grep
        .execute(serde_json::json!({"query": "b", "limit": 1}), &dir)
        .await
        .unwrap();
    assert!(pages.content.contains("sub/b.txt"));

    MoveFile
        .execute(
            serde_json::json!({"path": "a.txt", "destination": "sub/a.txt"}),
            &dir,
        )
        .await
        .unwrap();
    assert!(dir.join("sub/a.txt").exists());
    let conflict = MoveFile
        .execute(
            serde_json::json!({"path": "sub/b.txt", "destination": "sub/a.txt"}),
            &dir,
        )
        .await;
    assert!(conflict.unwrap_err().to_string().contains("already exists"));
    MoveFile
        .execute(
            serde_json::json!({"path": "sub/b.txt", "destination": "sub/a.txt", "overwrite": true}),
            &dir,
        )
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("sub/a.txt")).unwrap(), "b");

    assert!(
        DeleteFile
            .execute(serde_json::json!({"path": "sub"}), &dir)
            .await
            .is_err()
    );
    assert!(
        DeleteFile
            .execute(serde_json::json!({"path": "."}), &dir)
            .await
            .is_err()
    );
    DeleteFile
        .execute(serde_json::json!({"path": "sub", "recursive": true}), &dir)
        .await
        .unwrap();
    assert!(!dir.join("sub").exists());

    let output_root = temp_dir("tool-output");
    std::fs::write(output_root.join("c1.txt"), "l1\nl2\nl3\nl4\n").unwrap();
    let read = ReadToolOutputTool { root: output_root }
        .execute(
            serde_json::json!({"call_id": "c1", "offset": 1, "limit": 2}),
            &dir,
        )
        .await
        .unwrap();
    assert!(read.content.contains("l2\nl3"), "got: {}", read.content);
    assert!(read.content.contains("next_offset=3"));
}

fn run_git_setup(dir: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .expect("git available");
    assert!(status.success(), "git {:?} failed", args);
}

#[tokio::test]
async fn git_tools_work_inside_repo_and_refuse_outside() {
    use apatracode_tools::{
        GitBranch, GitCheckout, GitCommit, GitDiff, GitLog, GitShow, GitStatus,
    };
    let git_ok = std::process::Command::new("git")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
    if !git_ok {
        return;
    }
    let dir = temp_dir("git-tools");
    run_git_setup(&dir, &["init", "-q"]);
    run_git_setup(&dir, &["config", "user.email", "test@example.com"]);
    run_git_setup(&dir, &["config", "user.name", "Test"]);
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    let commit = GitCommit
        .execute(
            serde_json::json!({"message": "initial", "paths": ["a.txt"]}),
            &dir,
        )
        .await
        .unwrap();
    assert!(commit.content.contains("initial"));
    let status = GitStatus
        .execute(serde_json::json!({}), &dir)
        .await
        .unwrap();
    assert!(status.content.contains("##"));
    let log = GitLog
        .execute(serde_json::json!({"limit": 5}), &dir)
        .await
        .unwrap();
    assert!(log.content.contains("initial"));
    let show = GitShow.execute(serde_json::json!({}), &dir).await.unwrap();
    assert!(show.content.contains("a.txt"));
    std::fs::write(dir.join("a.txt"), "two\n").unwrap();
    let diff = GitDiff.execute(serde_json::json!({}), &dir).await.unwrap();
    assert!(diff.content.contains("-one") && diff.content.contains("+two"));
    GitCheckout
        .execute(
            serde_json::json!({"branch": "feature", "create": true}),
            &dir,
        )
        .await
        .unwrap();
    let branches = GitBranch
        .execute(serde_json::json!({}), &dir)
        .await
        .unwrap();
    assert!(branches.content.contains("feature"));
    assert!(
        GitCheckout
            .execute(serde_json::json!({"branch": "--bad"}), &dir)
            .await
            .is_err()
    );
    assert!(
        GitShow
            .execute(serde_json::json!({"rev": "HEAD;rm"}), &dir)
            .await
            .is_err()
    );

    let plain = temp_dir("not-git");
    assert!(
        GitStatus
            .execute(serde_json::json!({}), &plain)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn background_jobs_start_list_and_kill() {
    use apatracode_tools::{
        BackgroundKillTool, BackgroundListTool, BackgroundShell, BackgroundStartTool,
    };
    let dir = temp_dir("background");
    let shell = BackgroundShell::new();
    #[cfg(windows)]
    let quick = "Write-Output bg-ok";
    #[cfg(not(windows))]
    let quick = "echo bg-ok";
    let started = BackgroundStartTool {
        shell: shell.clone(),
    }
    .execute(serde_json::json!({"command": quick}), &dir)
    .await
    .unwrap();
    assert!(started.content.contains("bg-1"), "{}", started.content);
    #[cfg(windows)]
    let long = "Start-Sleep -Seconds 30";
    #[cfg(not(windows))]
    let long = "sleep 30";
    let second = BackgroundStartTool {
        shell: shell.clone(),
    }
    .execute(serde_json::json!({"command": long}), &dir)
    .await
    .unwrap();
    assert!(second.content.contains("bg-2"));
    let listed = BackgroundListTool {
        shell: shell.clone(),
    }
    .execute(serde_json::json!({}), &dir)
    .await
    .unwrap();
    assert!(
        listed.content.contains("bg-1") && listed.content.contains("bg-2"),
        "{}",
        listed.content
    );
    let killed = BackgroundKillTool {
        shell: shell.clone(),
    }
    .execute(serde_json::json!({"id": "bg-2"}), &dir)
    .await
    .unwrap();
    assert!(killed.content.contains("killed"), "{}", killed.content);
    let missing = BackgroundKillTool { shell }
        .execute(serde_json::json!({"id": "bg-99"}), &dir)
        .await;
    assert!(missing.is_err());
}

#[test]
fn ssrf_validation_and_html_extraction() {
    use apatracode_tools::net::{extract_html_text, extract_image_urls, is_public_ip};
    use std::net::IpAddr;
    for blocked in [
        "127.0.0.1",
        "0.0.0.0",
        "0.1.2.3",
        "10.0.0.1",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.1.1",
        "::1",
        "fc00::1",
        "fe80::1",
        "fec0::1",
        "::ffff:127.0.0.1",
        "::127.0.0.1",
        "64:ff9b::7f00:1",
        "2002:7f00:1::1",
        "2001::1",
    ] {
        let ip: IpAddr = blocked.parse().unwrap();
        assert!(!is_public_ip(ip), "{blocked} must not be public");
    }
    let public: IpAddr = "93.184.216.34".parse().unwrap();
    assert!(is_public_ip(public));

    let text = extract_html_text(
        "<html><head><style>.x{}</style><script>alert(1)</script></head><body><h1>Hello</h1><p>World &amp; friends</p></body></html>",
    );
    assert!(text.contains("Hello"));
    assert!(text.contains("World & friends"));
    assert!(!text.contains("alert"));
    let html = "<img src=\"https://x/a.png\"><img src='/b.jpg'><img src=\"c.txt\">";
    assert_eq!(extract_image_urls(html), vec!["https://x/a.png", "/b.jpg"]);
}

#[tokio::test]
async fn ssrf_validate_url_rejects_private_and_plain_http_schemes() {
    use apatracode_tools::net::validate_url;
    assert!(validate_url("http://127.0.0.1:8080/").await.is_err());
    assert!(validate_url("http://localhost/").await.is_err());
    assert!(validate_url("http://10.0.0.5/").await.is_err());
    assert!(validate_url("file:///etc/passwd").await.is_err());
    assert!(validate_url("https://93.184.216.34/path").await.is_ok());
}

#[tokio::test]
async fn web_search_falls_through_providers() {
    use apatracode_config::{WebSearchConfig, WebSearchKind, WebSearchProvider};
    use apatracode_tools::WebSearchTool;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for index in 0..2 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let (status, body) = if index == 0 {
                ("500 Internal Server Error", "{}")
            } else {
                (
                    "200 OK",
                    "{\"results\":[{\"title\":\"Rust\",\"url\":\"https://rust-lang.org\",\"content\":\"A language\"}]}",
                )
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(response.as_bytes()).await;
        }
    });
    let config = WebSearchConfig {
        providers: vec![
            WebSearchProvider {
                name: "one".into(),
                url: format!("http://{addr}/one"),
                api_key_env: None,
                kind: WebSearchKind::Tavily,
            },
            WebSearchProvider {
                name: "two".into(),
                url: format!("http://{addr}/two"),
                api_key_env: None,
                kind: WebSearchKind::Tavily,
            },
        ],
    };
    let tool = WebSearchTool { config };
    let out = tool
        .execute(
            serde_json::json!({"query": "rust"}),
            &temp_dir("web-search"),
        )
        .await
        .unwrap();
    assert!(out.content.starts_with("provider: two"), "{}", out.content);
    assert!(
        out.content.contains("https://rust-lang.org"),
        "{}",
        out.content
    );
}

#[tokio::test]
async fn shell_output_redacts_configured_secrets() {
    use apatracode_tools::RedactingRunCommand;
    let dir = temp_dir("redact");
    #[cfg(windows)]
    let command = "Write-Output supersecret";
    #[cfg(not(windows))]
    let command = "echo supersecret";
    let out = RedactingRunCommand::new(vec!["supersecret".into()])
        .execute(serde_json::json!({"command": command}), &dir)
        .await
        .unwrap();
    assert!(!out.content.contains("supersecret"), "{}", out.content);
    assert!(out.content.contains("***"));
}

#[tokio::test]
async fn todo_write_tool_updates_snapshot() {
    use apatracode_tools::{TodoWriteTool, todo::snapshot};
    let dir = temp_dir("todo");
    assert!(snapshot(&dir).is_empty());
    TodoWriteTool
        .execute(
            serde_json::json!({"todos": [{"content": "write tests", "status": "in_progress"}]}),
            &dir,
        )
        .await
        .unwrap();
    let items = snapshot(&dir);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].status, "in_progress");
    assert!(
        TodoWriteTool
            .execute(
                serde_json::json!({"todos": [{"content": "x", "status": "bogus"}]}),
                &dir
            )
            .await
            .is_err()
    );
}

#[test]
fn reference_catalog_directory_does_not_double_prefix() {
    use apatracode_config::ReferenceConfig;
    let dir = temp_dir("references-dir-prefix");
    std::fs::create_dir_all(dir.join("docs/sub")).unwrap();
    std::fs::write(dir.join("docs/sub/page.md"), "x").unwrap();
    let entries = apatracode_tools::references::catalog(
        &dir,
        &[ReferenceConfig {
            path: "docs".into(),
            description: "Docs".into(),
        }],
    );
    let paths: Vec<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();
    assert_eq!(paths, vec!["docs/sub/page.md"]);
}

#[tokio::test]
async fn reference_catalog_and_read_tool() {
    use apatracode_config::ReferenceConfig;
    use apatracode_tools::ReferenceReadTool;
    let dir = temp_dir("references");
    std::fs::create_dir_all(dir.join("docs")).unwrap();
    std::fs::write(dir.join("docs/guide.md"), "Guide line one\nline two\n").unwrap();
    std::fs::write(dir.join("README.md"), "Read me").unwrap();
    let tool = ReferenceReadTool {
        references: vec![
            ReferenceConfig {
                path: "docs/*.md".into(),
                description: "Docs".into(),
            },
            ReferenceConfig {
                path: "README.md".into(),
                description: "Root".into(),
            },
        ],
    };
    let list = tool.execute(serde_json::json!({}), &dir).await.unwrap();
    assert!(
        list.content.contains("1. docs/guide.md — Docs"),
        "{}",
        list.content
    );
    assert!(
        list.content.contains("2. README.md — Root"),
        "{}",
        list.content
    );
    let one = tool
        .execute(
            serde_json::json!({"index": 1, "offset": 6, "limit": 4}),
            &dir,
        )
        .await
        .unwrap();
    assert!(one.content.contains("Reference 1: docs/guide.md"));
    assert!(one.content.contains("line"), "{}", one.content);
    let by_path = tool
        .execute(serde_json::json!({"path": "README.md"}), &dir)
        .await
        .unwrap();
    assert!(by_path.content.contains("Read me"));
    assert!(
        tool.execute(serde_json::json!({"path": "secret.txt"}), &dir)
            .await
            .is_err()
    );
    assert!(
        tool.execute(serde_json::json!({"index": 9}), &dir)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn memory_tools_remember_recall_trigger_limits_and_forget() {
    use apatracode_config::MemoryConfig;
    use apatracode_tools::memory::{core_memory, remember};
    use apatracode_tools::{ForgetTool, RecallTool, RememberTool};
    let dir = temp_dir("memory");
    let config = MemoryConfig::default();
    let remember_tool = RememberTool {
        config: config.clone(),
    };
    let recall_tool = RecallTool {
        config: config.clone(),
    };
    let forget_tool = ForgetTool {
        config: config.clone(),
    };

    remember_tool
        .execute(
            serde_json::json!({"content": "Use tabs in Rust files", "folder": "style", "keywords": ["formatting", "rust"]}),
            &dir,
        )
        .await
        .unwrap();
    remember_tool
        .execute(
            serde_json::json!({"content": "Deploy uses staging cluster", "folder": "ops", "keywords": ["deploy"], "trigger_only": true}),
            &dir,
        )
        .await
        .unwrap();
    remember_tool
        .execute(
            serde_json::json!({"content": "Project uses Rust", "folder": "core"}),
            &dir,
        )
        .await
        .unwrap();

    // Persisted on disk and core injection returns core memory.
    assert!(dir.join(".apatracode/memory/style.md").exists());
    assert!(dir.join(".apatracode/memory.md").exists());
    assert!(
        core_memory(&dir, &config)
            .unwrap()
            .contains("Project uses Rust")
    );
    assert!(
        core_memory(
            &dir,
            &MemoryConfig {
                enabled: false,
                ..Default::default()
            }
        )
        .is_none()
    );

    let content = recall_tool
        .execute(serde_json::json!({"query": "tabs"}), &dir)
        .await
        .unwrap();
    assert!(
        content.content.contains("Use tabs in Rust files"),
        "{}",
        content.content
    );
    // Trigger-only entry is hidden without its keyword.
    let hidden = recall_tool
        .execute(serde_json::json!({"query": "cluster"}), &dir)
        .await
        .unwrap();
    assert_eq!(hidden.content, "No memories found.");
    let triggered = recall_tool
        .execute(serde_json::json!({"query": "how to deploy"}), &dir)
        .await
        .unwrap();
    assert!(
        triggered.content.contains("staging cluster"),
        "{}",
        triggered.content
    );

    // Folder limits and disabled memory.
    let tight = MemoryConfig {
        max_core_lines: 1,
        max_core_chars: 10,
        max_entries_per_folder: 1,
        ..config.clone()
    };
    assert!(remember(&dir, &tight, "another entry", Some("style"), &[], false).is_err());
    assert!(
        remember(
            &dir,
            &MemoryConfig {
                enabled: false,
                ..Default::default()
            },
            "x",
            None,
            &[],
            false
        )
        .is_err()
    );
    assert!(remember(&dir, &config, "x", Some("../escape"), &[], false).is_err());
    assert!(remember(&dir, &config, "x", None, &["a,b".into()], false).is_err());

    let forgot = forget_tool
        .execute(serde_json::json!({"match_text": "tabs"}), &dir)
        .await
        .unwrap();
    assert!(forgot.content.contains("forgot 1"));
    let after = recall_tool
        .execute(serde_json::json!({"query": "tabs"}), &dir)
        .await
        .unwrap();
    assert_eq!(after.content, "No memories found.");
}

#[tokio::test]
async fn absolute_reference_paths_from_global_config_are_readable() {
    use apatracode_config::ReferenceConfig;
    use apatracode_tools::ReferenceReadTool;
    let cwd = temp_dir("abs-ref-cwd");
    let data = temp_dir("abs-ref-data");
    let file = data.join("notes.md");
    std::fs::write(&file, "Global reference body").unwrap();
    let tool = ReferenceReadTool {
        references: vec![ReferenceConfig {
            path: file.to_string_lossy().to_string(),
            description: "Global notes".into(),
        }],
    };
    let list = tool.execute(serde_json::json!({}), &cwd).await.unwrap();
    assert!(list.content.contains("Global notes"), "{}", list.content);
    let read = tool
        .execute(serde_json::json!({"index": 1}), &cwd)
        .await
        .unwrap();
    assert!(read.content.contains("Global reference body"));
}

#[test]
fn memory_remove_exact_and_list_keep_other_entries() {
    use apatracode_config::MemoryConfig;
    use apatracode_tools::memory::{list_entries, remember, remove_exact};

    let dir = temp_dir("memory-exact");
    let config = MemoryConfig::default();
    remember(&dir, &config, "first core fact", Some("core"), &[], false).unwrap();
    remember(&dir, &config, "second core fact", Some("core"), &[], false).unwrap();
    remember(
        &dir,
        &config,
        "strip ANSI before diff",
        Some("build"),
        &["ansi".into()],
        true,
    )
    .unwrap();
    remember(
        &dir,
        &config,
        "another build note",
        Some("build"),
        &[],
        false,
    )
    .unwrap();

    assert!(!remove_exact(&dir, "build", "missing").unwrap());
    assert!(remove_exact(&dir, "build", "strip ANSI before diff").unwrap());
    let build = list_entries(&dir, Some("build"));
    assert_eq!(build.len(), 1);
    assert_eq!(build[0].content, "another build note");
    assert!(!remove_exact(&dir, "build", "strip ANSI before diff").unwrap());

    // Removing one core fact keeps the other.
    assert!(remove_exact(&dir, "core", "first core fact").unwrap());
    let core = list_entries(&dir, Some("core"));
    assert_eq!(core.len(), 1);
    assert_eq!(core[0].content, "second core fact");
    assert_eq!(list_entries(&dir, None).len(), 2);
    assert!(remove_exact(&dir, "core", " ").is_err());
}

#[tokio::test]
async fn lsp_tool_reports_diagnostics_hover_definition_and_references() {
    use apatracode_config::{LspConfig, LspServerConfig};
    use apatracode_tools::{LspTool, Tool};
    use serde_json::json;

    let dir = temp_dir("lsp");
    std::fs::write(dir.join("a.rs"), "fn main() {}\nlet x = 1;\nlet y = x;\n").unwrap();
    let config = LspConfig {
        servers: vec![LspServerConfig {
            name: "fake".into(),
            command: vec![env!("CARGO_BIN_EXE_lsp_helper").to_string()],
            extensions: vec!["rs".into()],
        }],
    };
    let tool = LspTool::new(config);
    assert_eq!(tool.spec().id, "lsp");
    let output = tool
        .execute(json!({"action": "diagnostics", "path": "a.rs"}), &dir)
        .await
        .unwrap();
    assert!(
        output.content.contains("1:1 error [E1]: fake diagnostic"),
        "{}",
        output.content
    );
    let output = tool
        .execute(
            json!({"action": "hover", "path": "a.rs", "line": 1, "column": 1}),
            &dir,
        )
        .await
        .unwrap();
    assert_eq!(output.content, "hover text");
    let output = tool
        .execute(
            json!({"action": "definition", "path": "a.rs", "line": 1, "column": 1}),
            &dir,
        )
        .await
        .unwrap();
    assert!(output.content.contains("a.rs:2:3"), "{}", output.content);
    let output = tool
        .execute(
            json!({"action": "references", "path": "a.rs", "line": 1, "column": 1}),
            &dir,
        )
        .await
        .unwrap();
    assert_eq!(output.content.lines().count(), 2, "{}", output.content);
    let error = tool
        .execute(json!({"action": "hover", "path": "other.txt"}), &dir)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("no LSP server"));
    let error = tool
        .execute(
            json!({"action": "hover", "path": "a.rs", "server": "nope"}),
            &dir,
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("unknown LSP server"));
    assert!(
        tool.execute(json!({"action": "hover", "path": "../x.rs"}), &dir)
            .await
            .is_err()
    );
    let error = tool
        .execute(json!({"action": "rename", "path": "a.rs"}), &dir)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("action"));
}

#[test]
fn sensitive_env_names_are_scrubbed_for_child_processes() {
    use apatracode_tools::file_util::is_sensitive_env_name;
    for secret in [
        "OPENAI_API_KEY",
        "APATRACODE_DATA_DIR",
        "GITHUB_TOKEN",
        "DB_PASS",
        "MY_SECRET",
        "SSH_AUTH_SOCK",
        "AWS_CREDENTIAL_FILE",
        "ANTHROPIC_API_KEY",
    ] {
        assert!(is_sensitive_env_name(secret), "{secret}");
    }
    for safe in ["PATH", "HOME", "LD_PRELOAD", "SystemRoot", "LANG", "TERM"] {
        assert!(!is_sensitive_env_name(safe), "{safe}");
    }
}

#[tokio::test]
async fn codegraph_lists_symbols_references_and_outline() {
    use apatracode_tools::{CodeGraphTool, Tool};
    use serde_json::json;

    let dir = temp_dir("codegraph");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        "pub fn alpha() {\n    helper();\n}\nstruct Beta {\n    value: u32,\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.py"),
        "class Widget:\n    pass\n\ndef render(alpha):\n    return alpha\n",
    )
    .unwrap();
    let tool = CodeGraphTool;
    assert_eq!(tool.spec().id, "codegraph");
    assert_eq!(tool.spec().risk, Risk::Read);

    let symbols = tool
        .execute(json!({"action": "symbols"}), &dir)
        .await
        .unwrap()
        .content;
    assert!(symbols.contains("src/lib.rs:1 function alpha"), "{symbols}");
    assert!(symbols.contains("src/lib.rs:4 struct Beta"), "{symbols}");
    assert!(symbols.contains("src/main.py:1 class Widget"), "{symbols}");
    assert!(
        symbols.contains("src/main.py:4 function render"),
        "{symbols}"
    );

    let filtered = tool
        .execute(json!({"action": "symbols", "query": "wid"}), &dir)
        .await
        .unwrap()
        .content;
    assert!(filtered.contains("Widget"), "{filtered}");
    assert!(!filtered.contains("alpha"), "{filtered}");

    let refs = tool
        .execute(json!({"action": "references", "symbol": "alpha"}), &dir)
        .await
        .unwrap()
        .content;
    assert!(refs.contains("src/lib.rs:1"), "{refs}");
    assert!(refs.contains("src/main.py:4"), "{refs}");
    assert!(refs.contains("src/main.py:5"), "{refs}");
    assert_eq!(refs.lines().count(), 3, "{refs}");

    let outline = tool
        .execute(json!({"action": "outline", "path": "src/lib.rs"}), &dir)
        .await
        .unwrap()
        .content;
    assert!(outline.contains("function alpha"), "{outline}");
    assert!(outline.contains("struct Beta"), "{outline}");
    assert!(!outline.contains("Widget"), "{outline}");

    // Ignored directories and missing/unsafe paths behave clearly.
    std::fs::create_dir_all(dir.join("target")).unwrap();
    std::fs::write(dir.join("target/gen.rs"), "fn ignored() {}\n").unwrap();
    let symbols = tool
        .execute(json!({"action": "symbols"}), &dir)
        .await
        .unwrap()
        .content;
    assert!(!symbols.contains("ignored"), "{symbols}");
    assert!(
        tool.execute(json!({"action": "references"}), &dir)
            .await
            .unwrap_err()
            .to_string()
            .contains("symbol")
    );
    assert!(
        tool.execute(json!({"action": "outline", "path": "../x.rs"}), &dir)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn list_files_grep_and_codegraph_respect_root_gitignore() {
    use apatracode_tools::{CodeGraphTool, Grep, ListFiles, Tool};
    use serde_json::json;

    let dir = temp_dir("gitignore");
    std::fs::write(dir.join(".gitignore"), "*.log\nbuild/\n!keep.log\n").unwrap();
    std::fs::create_dir_all(dir.join("build")).unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("keep.log"), "needle kept\n").unwrap();
    std::fs::write(dir.join("debug.log"), "needle hidden\n").unwrap();
    std::fs::write(dir.join("build/out.rs"), "fn ignored_build() {}\nneedle\n").unwrap();
    std::fs::write(dir.join("src/main.rs"), "fn visible_fn() {}\n").unwrap();
    std::fs::write(dir.join("notes.txt"), "needle notes\n").unwrap();

    let listing = ListFiles
        .execute(json!({"depth": 4, "limit": 100}), &dir)
        .await
        .unwrap()
        .content;
    assert!(listing.contains("keep.log"), "{listing}");
    assert!(listing.contains("src/main.rs"), "{listing}");
    assert!(!listing.contains("debug.log"), "{listing}");
    assert!(!listing.contains("build/out.rs"), "{listing}");

    let hits = Grep
        .execute(json!({"query": "needle"}), &dir)
        .await
        .unwrap()
        .content;
    assert!(hits.contains("notes.txt"), "{hits}");
    assert!(hits.contains("keep.log"), "{hits}");
    assert!(!hits.contains("debug.log"), "{hits}");
    assert!(!hits.contains("build/out.rs"), "{hits}");

    let symbols = CodeGraphTool
        .execute(json!({"action": "symbols"}), &dir)
        .await
        .unwrap()
        .content;
    assert!(symbols.contains("visible_fn"), "{symbols}");
    assert!(!symbols.contains("ignored_build"), "{symbols}");
}

#[tokio::test]
async fn gitignore_double_star_and_negation_patterns() {
    use apatracode_tools::{ListFiles, Tool};
    use serde_json::json;

    let dir = temp_dir("gitignore-double-star");
    std::fs::create_dir_all(dir.join("tmp")).unwrap();
    std::fs::create_dir_all(dir.join("a/tmp")).unwrap();
    std::fs::create_dir_all(dir.join("a/b")).unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".gitignore"),
        "**/tmp/\na/**/skip.txt\n*.log\n!**/keep.log\n",
    )
    .unwrap();
    std::fs::write(dir.join("tmp/x.txt"), "x").unwrap();
    std::fs::write(dir.join("a/tmp/y.txt"), "y").unwrap();
    std::fs::write(dir.join("a/skip.txt"), "skip").unwrap();
    std::fs::write(dir.join("a/b/skip.txt"), "skip").unwrap();
    std::fs::write(dir.join("keep.log"), "keep").unwrap();
    std::fs::write(dir.join("src/keep.log"), "keep").unwrap();
    std::fs::write(dir.join("debug.log"), "debug").unwrap();

    let listing = ListFiles
        .execute(json!({"depth": 6, "limit": 100}), &dir)
        .await
        .unwrap()
        .content;
    assert!(!listing.contains("tmp/x.txt"), "{listing}");
    assert!(!listing.contains("a/tmp/y.txt"), "{listing}");
    assert!(!listing.contains("a/skip.txt"), "{listing}");
    assert!(!listing.contains("a/b/skip.txt"), "{listing}");
    assert!(!listing.contains("debug.log"), "{listing}");
    assert!(listing.contains("keep.log"), "{listing}");
    assert!(listing.contains("src/keep.log"), "{listing}");
}

#[tokio::test]
async fn file_history_compresses_blobs_and_reads_legacy_raw_copies() {
    use apatracode_tools::file_history::{decompress_blob, history_root, record, restore};

    let data = temp_dir("history-compress-data");
    let cwd = temp_dir("history-compress-cwd");
    let root = history_root(&data);
    let repeated = "abc123 ".repeat(400);
    let entry = record(&root, "big.txt", Some(repeated.as_bytes()), Some(b"small")).unwrap();
    let blob = root.join(entry.before_blob.as_deref().unwrap());
    let stored = std::fs::read(&blob).unwrap();
    assert!(stored.starts_with(&[0x1f, 0x8b]), "blob must be gzip");
    assert!(
        stored.len() < repeated.len(),
        "compressed blob {} should be smaller than {}",
        stored.len(),
        repeated.len()
    );
    assert_eq!(decompress_blob(&stored), repeated.as_bytes());
    {
        use apatracode_tools::{FileRestoreTool, Tool};
        let tool = FileRestoreTool { root: root.clone() };
        let preview = tool
            .preview(
                &serde_json::json!({"id": entry.id, "version": "before"}),
                &cwd,
            )
            .unwrap();
        assert!(
            preview.contains("abc123"),
            "{}",
            preview.chars().take(200).collect::<String>()
        );
    }
    // Legacy uncompressed blob still restores.
    std::fs::write(&blob, repeated.as_bytes()).unwrap();
    restore(&root, &cwd, &entry.id, "before", None, true).unwrap();
    assert_eq!(
        std::fs::read_to_string(cwd.join("big.txt")).unwrap(),
        repeated
    );
}

#[test]
fn pdf_text_extraction_reads_plain_and_flate_streams() {
    use apatracode_tools::net::extract_pdf_text;

    let plain = b"BT /F1 12 Tf (Hello PDF) Tj (Second line) Tj ET";
    let mut pdf = b"%PDF-1.4\n1 0 obj << /Length 10 >>\nstream\n".to_vec();
    pdf.extend_from_slice(plain);
    pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF");
    let text = extract_pdf_text(&pdf).unwrap();
    assert!(text.contains("Hello PDF"), "{text}");
    assert!(text.contains("Second line"), "{text}");

    use flate2::write::ZlibEncoder;
    let mut encoder = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut encoder, plain).unwrap();
    let compressed = encoder.finish().unwrap();
    let mut zipped = b"%PDF-1.4\n1 0 obj << /Filter /FlateDecode >>\nstream\n".to_vec();
    zipped.extend_from_slice(&compressed);
    zipped.extend_from_slice(b"\nendstream\nendobj\n%%EOF");
    let text = extract_pdf_text(&zipped).unwrap();
    assert!(text.contains("Hello PDF"), "{text}");

    let scanned = b"%PDF-1.4\n1 0 obj << /Length 0 >>\nstream\n\nendstream\n%%EOF";
    assert!(
        extract_pdf_text(scanned)
            .unwrap_err()
            .contains("no extractable text")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn read_tools_do_not_follow_directory_symlinks() {
    use apatracode_tools::{CodeGraphTool, Grep, ListFiles, Tool};
    use serde_json::json;
    use std::os::unix::fs::symlink;

    let cwd = temp_dir("read-symlink-cwd");
    let outside = temp_dir("read-symlink-outside");
    std::fs::write(outside.join("secret.txt"), "fn needle_token() {}").unwrap();
    std::fs::write(cwd.join("inside.txt"), "inside").unwrap();
    symlink(&outside, cwd.join("link")).unwrap();

    let listed = ListFiles.execute(json!({"depth": 3}), &cwd).await.unwrap();
    assert!(listed.content.contains("inside.txt"));
    assert!(!listed.content.contains("secret.txt"), "{}", listed.content);

    let found = Grep
        .execute(json!({"query": "needle_token"}), &cwd)
        .await
        .unwrap();
    assert!(!found.content.contains("needle_token"), "{}", found.content);
    assert!(
        Grep.execute(json!({"query": "needle_token", "path": "link"}), &cwd)
            .await
            .is_err()
    );

    let outline = CodeGraphTool
        .execute(
            json!({"action": "outline", "path": "link/secret.txt"}),
            &cwd,
        )
        .await;
    assert!(outline.is_err(), "{outline:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn mutate_tools_refuse_paths_through_directory_symlinks() {
    use apatracode_tools::file_history::{history_root, record, restore};
    use apatracode_tools::{ApplyPatch, DeleteFile, EditFile, MoveFile, Tool};
    use serde_json::json;
    use std::os::unix::fs::symlink;

    let cwd = temp_dir("symlink-cwd");
    let outside = temp_dir("symlink-outside");
    std::fs::write(outside.join("secret.txt"), "original").unwrap();
    symlink(&outside, cwd.join("link")).unwrap();

    let edit = EditFile
        .execute(
            json!({"path": "link/secret.txt", "old_string": "original", "new_string": "hacked"}),
            &cwd,
        )
        .await;
    assert!(edit.is_err(), "{edit:?}");
    assert_eq!(
        std::fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "original"
    );

    let patch = "--- a/link/secret.txt\n+++ b/link/secret.txt\n@@ -1 +1 @@\n-original\n+hacked\n";
    assert!(
        ApplyPatch
            .execute(json!({"patch": patch}), &cwd)
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "original"
    );

    assert!(
        MoveFile
            .execute(
                json!({"path": "link/secret.txt", "destination": "stolen.txt"}),
                &cwd
            )
            .await
            .is_err()
    );
    assert!(outside.join("secret.txt").exists());

    assert!(
        DeleteFile
            .execute(json!({"path": "link/secret.txt"}), &cwd)
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "original"
    );

    let root = history_root(&temp_dir("symlink-history"));
    let entry = record(
        &root,
        "link/secret.txt",
        Some(b"original"),
        Some(b"changed"),
    )
    .unwrap();
    assert!(restore(&root, &cwd, &entry.id, "before", None, true).is_err());
    assert_eq!(
        std::fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "original"
    );
}

#[tokio::test]
async fn delete_and_move_refuse_workspace_root_variants() {
    use apatracode_tools::{DeleteFile, MoveFile, Tool};
    use serde_json::json;

    let dir = temp_dir("root-guard");
    std::fs::write(dir.join("keep.txt"), "keep").unwrap();
    for path in [".", "./", "./.", ".//"] {
        assert!(
            DeleteFile
                .execute(json!({"path": path, "recursive": true}), &dir)
                .await
                .is_err(),
            "delete `{path}` must fail"
        );
        assert!(
            MoveFile
                .execute(json!({"path": path, "destination": "moved"}), &dir)
                .await
                .is_err(),
            "move `{path}` must fail"
        );
    }
    assert!(dir.join("keep.txt").exists());
}
