use std::path::PathBuf;

use apatracode_core::skills::{get_skill, list_skills};

use super::engine_helpers::temp_dir;

fn write_skill(root: &std::path::Path, dir: &str, text: &str) -> PathBuf {
    let path = root.join(dir).join("SKILL.md");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn workspace_and_user_skills_are_discovered_and_override() {
    let cwd = temp_dir("skills-cwd");
    let data = temp_dir("skills-data");
    write_skill(
        &data.join("skills"),
        "alpha",
        "---\nname: alpha\ndescription: user version\ntopic: General\n---\nuser body",
    );
    write_skill(
        &cwd.join(".apatracode").join("skills"),
        "alpha",
        "---\nname: alpha\ndescription: workspace version\ntopic: General\n---\nworkspace body",
    );
    write_skill(
        &cwd.join(".apatracode").join("skills"),
        "zeta",
        "---\nname: zeta\ndescription: zeta desc\ntopic: Rust\n---\nzeta body",
    );

    let skills = list_skills(&cwd, Some(&data));
    assert_eq!(skills.len(), 2);
    assert_eq!(skills[0].topic, "General");
    assert_eq!(skills[0].description, "workspace version");
    assert_eq!(skills[1].name, "zeta");
    assert_eq!(skills[1].content, "zeta body");
    assert_eq!(
        get_skill(&cwd, Some(&data), "alpha").unwrap().content,
        "workspace body"
    );
    assert!(get_skill(&cwd, Some(&data), "missing").is_none());
}

#[test]
fn skill_without_frontmatter_uses_directory_name() {
    let cwd = temp_dir("skills-plain");
    write_skill(
        &cwd.join(".apatracode").join("skills"),
        "plain",
        "Do things",
    );
    let skills = list_skills(&cwd, None);
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].name, "plain");
    assert_eq!(skills[0].content, "Do things");
}
