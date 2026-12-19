#![cfg_attr(not(unix), allow(dead_code))]

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "apatracode-skills-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(unix)]
#[test]
fn skill_supporting_files_refuse_symlinks_and_are_not_collected() {
    use apatracode_config::SkillsConfig;
    use apatracode_skills::{discover, read_supporting_file};

    let data = temp_dir("skill-symlink-data");
    let workspace = temp_dir("skill-symlink-ws");
    let skill_dir = workspace.join(".apatracode/skills/demo");
    std::fs::create_dir_all(&skill_dir).unwrap();
    let outside = temp_dir("skill-symlink-outside");
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo\ndescription: Demo\n---\nbody\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(&outside, skill_dir.join("refs")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret.txt"), skill_dir.join("leak.txt")).unwrap();
    let skills = discover(&workspace, Some(&data), &SkillsConfig::default()).unwrap();
    let skill = skills
        .iter()
        .find(|skill| skill.name == "demo")
        .expect("skill");
    assert!(skill.files.iter().all(|file| !file.starts_with("refs")));
    assert!(read_supporting_file(skill, "leak.txt").is_err());
    assert!(read_supporting_file(skill, "refs/secret.txt").is_err());
}
