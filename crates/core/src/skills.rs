//! Workspace and user skill discovery.
//!
//! A skill lives in `<root>/<dir>/SKILL.md`; frontmatter may set `name`,
//! `description` and `topic`. Workspace skills override user skills with the
//! same name.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub topic: String,
    pub content: String,
}

/// Loads user skills from `<data_dir>/skills` and workspace skills from
/// `<cwd>/.apatracode/skills`, sorted by topic then name.
pub fn list_skills(cwd: &Path, data_dir: Option<&Path>) -> Vec<Skill> {
    let mut skills: HashMap<String, Skill> = HashMap::new();
    if let Some(data_dir) = data_dir {
        collect_dir(&data_dir.join("skills"), &mut skills);
    }
    collect_dir(&cwd.join(".apatracode").join("skills"), &mut skills);
    let mut list: Vec<Skill> = skills.into_values().collect();
    list.sort_by(|a, b| a.topic.cmp(&b.topic).then_with(|| a.name.cmp(&b.name)));
    list
}

pub fn get_skill(cwd: &Path, data_dir: Option<&Path>, name: &str) -> Option<Skill> {
    list_skills(cwd, data_dir)
        .into_iter()
        .find(|skill| skill.name == name)
}

fn collect_dir(dir: &Path, out: &mut HashMap<String, Skill>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if !path.is_dir() {
            continue;
        }
        let Some(fallback_name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let file = path.join("SKILL.md");
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        let skill = parse_skill(fallback_name, &text);
        out.insert(skill.name.clone(), skill);
    }
}

fn parse_skill(fallback_name: &str, text: &str) -> Skill {
    let cleaned = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = cleaned.lines().collect();
    let mut name = fallback_name.to_string();
    let mut description = String::new();
    let mut topic = "General".to_string();
    let mut body_start = 0;
    if lines.first().map(|line| line.trim()) == Some("---")
        && let Some(close) = lines
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, line)| line.trim() == "---")
            .map(|(index, _)| index)
    {
        for line in &lines[1..close] {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim().trim_matches('"').trim_matches('\'');
            match key.trim().to_ascii_lowercase().as_str() {
                "name" if !value.is_empty() => name = value.to_string(),
                "description" => description = value.to_string(),
                "topic" if !value.is_empty() => topic = value.to_string(),
                _ => {}
            }
        }
        body_start = close + 1;
    }
    let content = lines[body_start..].join("\n").trim().to_string();
    Skill {
        name,
        description,
        topic,
        content,
    }
}

#[cfg(test)]
mod tests {
    use super::parse_skill;

    #[test]
    fn frontmatter_and_body_are_parsed() {
        let skill = parse_skill(
            "dir-name",
            "---\nname: demo\ndescription: \"A demo skill\"\ntopic: Rust\n---\nDo the thing.\n",
        );
        assert_eq!(skill.name, "demo");
        assert_eq!(skill.description, "A demo skill");
        assert_eq!(skill.topic, "Rust");
        assert_eq!(skill.content, "Do the thing.");
    }

    #[test]
    fn missing_frontmatter_uses_directory_name() {
        let skill = parse_skill("plain", "Just instructions");
        assert_eq!(skill.name, "plain");
        assert_eq!(skill.topic, "General");
        assert_eq!(skill.content, "Just instructions");
    }
}
