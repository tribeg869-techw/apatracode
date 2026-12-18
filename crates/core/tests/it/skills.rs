use std::path::PathBuf;

use apatracode_config::SkillsConfig;
use apatracode_core::skills::{
    SkillSource, discover, enabled_skills, expand_skill_body, get, glob_match,
    read_supporting_file, split_arguments,
};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = super::engine_helpers::temp_dir(tag);
    dir
}

fn write_skill(root: &std::path::Path, dir: &str, text: &str) -> PathBuf {
    let path = root.join(dir).join("SKILL.md");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn bundled_skills_load_and_user_workspace_extra_precedence() {
    let cwd = temp_dir("skills-cwd");
    let data = temp_dir("skills-data");
    write_skill(
        &data.join("skills"),
        "plan",
        "---\nname: plan\ndescription: user plan\ntopic: General\n---\nuser body",
    );
    let extra_a = cwd.join("extra-a");
    let extra_b = cwd.join("extra-b");
    write_skill(
        &extra_a,
        "shared",
        "---\nname: shared\ndescription: from a\ntopic: Shared\n---\nbody a",
    );
    write_skill(
        &extra_b,
        "shared",
        "---\nname: shared\ndescription: from b\ntopic: Shared\n---\nbody b",
    );
    write_skill(
        &cwd.join(".apatracode").join("skills"),
        "shared",
        "---\nname: shared\ndescription: workspace\ntopic: Shared\n---\nworkspace body",
    );
    write_skill(
        &cwd.join(".apatracode").join("skills"),
        "zeta",
        "---\nname: zeta\ndescription: zeta desc\ntopic: Rust\n---\nzeta body",
    );

    let config = SkillsConfig {
        paths: vec!["extra-a".into(), "extra-b".into()],
        ..Default::default()
    };
    let skills = discover(&cwd, Some(&data), &config).unwrap();
    let find = |name: &str| skills.iter().find(|skill| skill.name == name).unwrap();

    assert_eq!(find("plan").source, SkillSource::User);
    assert_eq!(find("plan").content, "user body");
    assert_eq!(find("review").source, SkillSource::Bundled);
    assert_eq!(find("shared").description, "workspace");
    assert_eq!(find("shared").content, "workspace body");
    assert_eq!(find("shared").source, SkillSource::Workspace);
    assert_eq!(find("zeta").source, SkillSource::Workspace);
    assert!(
        skills
            .iter()
            .any(|skill| skill.name == "test-driven-development")
    );
    assert!(skills.iter().any(|skill| skill.name == "git"));
    assert!(skills.iter().any(|skill| skill.name == "simplify-code"));
}

#[test]
fn extra_paths_later_wins_over_earlier() {
    let cwd = temp_dir("skills-extra");
    write_skill(
        &cwd.join("extra-a"),
        "x",
        "---\nname: x\ndescription: from a\ntopic: X\n---\na",
    );
    write_skill(
        &cwd.join("extra-b"),
        "x",
        "---\nname: x\ndescription: from b\ntopic: X\n---\nb",
    );
    let config = SkillsConfig {
        paths: vec!["extra-a".into(), "extra-b".into()],
        ..Default::default()
    };
    let skills = discover(&cwd, None, &config).unwrap();
    assert_eq!(
        skills.iter().find(|s| s.name == "x").unwrap().description,
        "from b"
    );
}

#[test]
fn enable_disable_filters_and_auto_load_validation() {
    let cwd = temp_dir("skills-filter");
    write_skill(
        &cwd.join(".apatracode").join("skills"),
        "alpha",
        "---\nname: alpha\ntopic: T\n---\na",
    );
    write_skill(
        &cwd.join(".apatracode").join("skills"),
        "beta",
        "---\nname: beta\ntopic: T\n---\nb",
    );
    write_skill(
        &cwd.join(".apatracode").join("skills"),
        "review-extra",
        "---\nname: review-extra\ntopic: T\n---\nr",
    );

    let config = SkillsConfig {
        enable: vec!["alpha".into(), "review-*".into()],
        disable: vec!["review-*".into()],
        ..Default::default()
    };
    let skills = discover(&cwd, None, &config).unwrap();
    assert!(skills.iter().find(|s| s.name == "alpha").unwrap().enabled);
    assert!(!skills.iter().find(|s| s.name == "beta").unwrap().enabled);
    // disable wins over enable
    assert!(
        !skills
            .iter()
            .find(|s| s.name == "review-extra")
            .unwrap()
            .enabled
    );
    assert!(!skills.iter().find(|s| s.name == "plan").unwrap().enabled);
    let enabled = enabled_skills(&cwd, None, &config).unwrap();
    assert_eq!(
        enabled.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        vec!["alpha"]
    );

    let mut auto = config.clone();
    auto.auto_load = vec!["beta".into()];
    let error = discover(&cwd, None, &auto).unwrap_err();
    assert!(error.to_string().contains("beta"));
    auto.auto_load = vec!["alpha".into()];
    assert!(discover(&cwd, None, &auto).is_ok());
}

#[test]
fn missing_configured_path_is_an_error() {
    let cwd = temp_dir("skills-missing");
    let config = SkillsConfig {
        paths: vec!["does-not-exist".into()],
        ..Default::default()
    };
    let error = discover(&cwd, None, &config).unwrap_err();
    assert!(error.to_string().contains("does-not-exist"));
    let escape = SkillsConfig {
        paths: vec!["../outside".into()],
        ..Default::default()
    };
    assert!(discover(&cwd, None, &escape).is_err());
}

#[test]
fn supporting_files_are_listed_and_read_safely() {
    let cwd = temp_dir("skills-files");
    let root = cwd.join(".apatracode").join("skills").join("demo");
    write_skill(
        &root,
        ".",
        "---\nname: demo\ndescription: demo\ntopic: Demo\n---\nbody",
    );
    std::fs::create_dir_all(root.join("references")).unwrap();
    std::fs::write(root.join("references").join("doc.md"), "reference text").unwrap();
    std::fs::write(root.join("template.txt"), "template").unwrap();

    let skills = discover(&cwd, None, &SkillsConfig::default()).unwrap();
    let demo = get(&cwd, None, &SkillsConfig::default(), "demo")
        .unwrap()
        .unwrap();
    assert!(skills.iter().any(|s| s.name == "demo"));
    assert_eq!(demo.files, vec!["references/doc.md", "template.txt"]);
    assert_eq!(
        read_supporting_file(&demo, "references/doc.md").unwrap(),
        "reference text"
    );
    assert!(read_supporting_file(&demo, "../escape.md").is_err());
    assert!(read_supporting_file(&demo, "/etc/passwd").is_err());
    assert!(read_supporting_file(&demo, "SKILL.md").is_err());
    assert!(read_supporting_file(&demo, "missing.txt").is_err());
}

#[test]
fn expansion_handles_arguments_quoting_and_reference_markers() {
    assert_eq!(
        split_arguments("one \"two words\" 'three four' five"),
        vec!["one", "two words", "three four", "five"]
    );
    let cwd = temp_dir("skills-expand");
    std::fs::write(cwd.join("a.rs"), "fn main() {}").unwrap();
    let body = "Args: $ARGUMENTS | 1: $1 | 2: $2 | alt {{args}} | @a.rs @missing.rs @../escape";
    let expanded = expand_skill_body(
        "Args: $ARGUMENTS | 1: $1 | 2: $2 | alt {{args}} | @a.rs",
        "first \"second value\"",
        &cwd,
    )
    .unwrap();
    assert!(expanded.contains("Args: first \"second value\""));
    assert!(expanded.contains("1: first"));
    assert!(expanded.contains("2: second value"));
    assert!(expanded.contains("@a.rs"));

    assert!(expand_skill_body(body, "x", &cwd).is_err());
    let missing = expand_skill_body("only $9 here", "one", &cwd).unwrap();
    assert_eq!(missing, "only  here");
    assert!(glob_match("review-extra", "review-*"));
    assert!(!glob_match("plan", "review-*"));
}
