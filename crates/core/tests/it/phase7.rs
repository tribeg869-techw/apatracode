use std::fs;

use apatracode_core::backup::{
    RestoreMode, decode_chat, decrypt_backup, encode_chat, encrypt_backup, export_chat,
    export_settings, restore_chat, restore_settings,
};

use super::engine_helpers::*;

#[test]
fn chat_backup_round_trip_preview_restore_modes_and_validation() {
    let source_sessions = temp_dir("backup-sessions");
    fs::write(source_sessions.join("s1.jsonl"), "{\"type\":\"session\"}\n").unwrap();
    fs::write(source_sessions.join("s2.jsonl"), "{}\n").unwrap();
    fs::write(source_sessions.join("notes.txt"), "ignored").unwrap();
    let cwd = temp_dir("backup-cwd");
    fs::create_dir_all(cwd.join(".apatracode/memory")).unwrap();
    fs::write(cwd.join(".apatracode/memory.md"), "- core\n").unwrap();
    fs::write(cwd.join(".apatracode/memory/style.md"), "- style\n").unwrap();

    let backup = export_chat(&source_sessions, Some(&cwd)).unwrap();
    assert_eq!(backup.sessions.len(), 2);
    assert_eq!(backup.memories.len(), 2);
    let encoded = encode_chat(&backup).unwrap();
    let decoded = decode_chat(&encoded).unwrap();
    assert_eq!(decoded, backup);

    let target_store = temp_dir("backup-target-sessions");
    let target_cwd = temp_dir("backup-target-cwd");
    let report = restore_chat(
        &decoded,
        &target_store,
        Some(&target_cwd),
        RestoreMode::Skip,
    )
    .unwrap();
    assert_eq!((report.added, report.renamed, report.skipped), (4, 0, 0));
    assert_eq!(
        fs::read_to_string(target_store.join("s1.jsonl")).unwrap(),
        "{\"type\":\"session\"}\n"
    );
    assert_eq!(
        fs::read_to_string(target_cwd.join(".apatracode/memory/style.md")).unwrap(),
        "- style\n"
    );

    fs::write(target_store.join("s1.jsonl"), "local edit\n").unwrap();
    let report = restore_chat(
        &decoded,
        &target_store,
        Some(&target_cwd),
        RestoreMode::Skip,
    )
    .unwrap();
    assert_eq!(report.skipped, 4);
    assert_eq!(report.added, 0);
    assert_eq!(
        fs::read_to_string(target_store.join("s1.jsonl")).unwrap(),
        "local edit\n"
    );

    let report = restore_chat(
        &decoded,
        &target_store,
        Some(&target_cwd),
        RestoreMode::KeepBoth,
    )
    .unwrap();
    assert_eq!(report.renamed, 4);
    assert!(target_store.join("s1-restored.jsonl").exists());
    assert!(target_store.join("s2-restored.jsonl").exists());
    assert_eq!(
        fs::read_to_string(target_store.join("s1.jsonl")).unwrap(),
        "local edit\n"
    );
    assert_eq!(
        fs::read_to_string(target_store.join("s1-restored.jsonl")).unwrap(),
        "{\"type\":\"session\"}\n"
    );
    assert!(target_cwd.join(".apatracode/memory-restored.md").exists());

    assert!(decode_chat("not json").is_err());
    let wrong_version = encoded.replace("\"version\": 1", "\"version\": 99");
    assert!(decode_chat(&wrong_version).unwrap_err().contains("version"));
    let unsafe_archive = serde_json::json!({
        "version": 1,
        "sessions": [{"name": "../escape.jsonl", "content": "x"}],
        "memories": []
    })
    .to_string();
    assert!(decode_chat(&unsafe_archive).unwrap_err().contains("unsafe"));
    assert_eq!(RestoreMode::parse("keep_both"), Some(RestoreMode::KeepBoth));
    assert!(RestoreMode::parse("other").is_none());
}

#[test]
fn encrypted_settings_backup_round_trip_and_password_checks() {
    let dir = temp_dir("backup-settings");
    fs::write(
        dir.join("config.jsonc"),
        "{ \"defaultModel\": \"openai:m\" }",
    )
    .unwrap();
    fs::write(
        dir.join("credentials.json"),
        "{\"keys\":{\"openai\":\"sk-backup-secret\"}}",
    )
    .unwrap();
    assert!(
        export_settings(&dir, false, "short")
            .unwrap_err()
            .contains("at least 6")
    );
    let archive = export_settings(&dir, false, "secret1").unwrap();
    assert!(!archive.contains("sk-backup-secret"));
    assert!(!archive.contains("defaultModel"));
    assert!(
        decrypt_backup(&archive, "wrongpw1")
            .unwrap_err()
            .contains("wrong password")
    );
    assert!(
        decrypt_backup("nope", "secret1")
            .unwrap_err()
            .contains("not a valid encrypted backup")
    );

    let target = temp_dir("backup-settings-in");
    let report = restore_settings(&archive, &target, "secret1", RestoreMode::Skip).unwrap();
    assert_eq!(report.added, 1);
    assert!(target.join("config.jsonc").exists());
    assert!(!target.join("credentials.json").exists());

    let archive = export_settings(&dir, true, "secret1").unwrap();
    let secrets_target = temp_dir("backup-settings-secrets");
    let report = restore_settings(&archive, &secrets_target, "secret1", RestoreMode::Skip).unwrap();
    assert_eq!(report.added, 2);
    assert!(
        fs::read_to_string(secrets_target.join("credentials.json"))
            .unwrap()
            .contains("sk-backup-secret")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(secrets_target.join("credentials.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    fs::write(secrets_target.join("config.jsonc"), "local").unwrap();
    let report = restore_settings(&archive, &secrets_target, "secret1", RestoreMode::Skip).unwrap();
    assert!(report.skipped >= 1);
    assert_eq!(
        fs::read_to_string(secrets_target.join("config.jsonc")).unwrap(),
        "local"
    );
    let report =
        restore_settings(&archive, &secrets_target, "secret1", RestoreMode::KeepBoth).unwrap();
    assert!(report.renamed >= 1);
    assert!(secrets_target.join("config-restored.jsonc").exists());

    let bogus = encrypt_backup(
        &serde_json::json!({"version": 1, "files": [{"name": "../x", "content": "x"}]}).to_string(),
        "secret1",
    )
    .unwrap();
    assert!(
        restore_settings(&bogus, &secrets_target, "secret1", RestoreMode::Skip)
            .unwrap_err()
            .contains("unexpected file")
    );
}
