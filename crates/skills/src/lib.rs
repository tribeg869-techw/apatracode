//! Skill discovery, bundled skills, supporting files and command expansion.

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use apatracode_config::SkillsConfig;

const BUNDLED: &[(&str, &str)] = &[
    ("plan", include_str!("../../../assets/skills/plan/SKILL.md")),
    (
        "review",
        include_str!("../../../assets/skills/review/SKILL.md"),
    ),
    (
        "test-driven-development",
        include_str!("../../../assets/skills/test-driven-development/SKILL.md"),
    ),
    (
        "systematic-debugging",
        include_str!("../../../assets/skills/systematic-debugging/SKILL.md"),
    ),
    ("git", include_str!("../../../assets/skills/git/SKILL.md")),
    (
        "simplify-code",
        include_str!("../../../assets/skills/simplify-code/SKILL.md"),
    ),
];

const MAX_SKILL_FILE: u64 = 512 * 1024;
const MAX_SUPPORTING_FILE: u64 = 1024 * 1024;
const MAX_SUPPORTING_FILES: usize = 100;

#[derive(Debug, thiserror::Error)]
pub enum SkillError {
    #[error("configured skills path `{0}` is missing or invalid")]
    MissingPath(String),
    #[error("auto-load skill `{0}` was not found or is disabled")]
    InvalidAutoLoad(String),
    #[error("invalid skill path: {0}")]
    InvalidPath(String),
    #[error("skill I/O error: {0}")]
    Io(String),
    #[error("skill is missing or disabled: {0}")]
    NotFound(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillSource {
    Bundled,
    User,
    Workspace,
    Extra,
}

impl SkillSource {
    pub fn as_str(self) -> &'static str {
        match self {
            SkillSource::Bundled => "bundled",
            SkillSource::User => "user",
            SkillSource::Workspace => "workspace",
            SkillSource::Extra => "extra",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub topic: String,
    pub content: String,
    pub source: SkillSource,
    pub enabled: bool,
    pub files: Vec<String>,
    pub root: Option<PathBuf>,
}

/// Discovers all skills, applies config filters and validates auto-load names.
/// Precedence: bundled < user < extra paths (later wins) < workspace.
pub fn discover(
    cwd: &Path,
    data_dir: Option<&Path>,
    config: &SkillsConfig,
) -> Result<Vec<Skill>, SkillError> {
    let mut skills: HashMap<String, Skill> = HashMap::new();

    for (fallback, text) in BUNDLED {
        let skill = parse_skill(fallback, text, SkillSource::Bundled, None, Vec::new());
        skills.insert(skill.name.clone(), skill);
    }

    if let Some(data_dir) = data_dir {
        collect_dir(&data_dir.join("skills"), SkillSource::User, &mut skills);
    }

    for configured in &config.paths {
        let path = resolve_configured_path(cwd, configured)?;
        if path.join("SKILL.md").is_file() {
            let fallback = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("skill");
            load_skill_dir(&path, fallback, SkillSource::Extra, &mut skills);
        } else if path.is_dir() {
            collect_dir(&path, SkillSource::Extra, &mut skills);
        } else {
            return Err(SkillError::MissingPath(configured.clone()));
        }
    }

    collect_dir(
        &cwd.join(".apatracode").join("skills"),
        SkillSource::Workspace,
        &mut skills,
    );

    let mut list: Vec<Skill> = skills.into_values().collect();
    for skill in &mut list {
        skill.enabled = is_enabled(&skill.name, config);
    }
    for name in &config.auto_load {
        let valid = list
            .iter()
            .any(|skill| skill.name == *name && skill.enabled);
        if !valid {
            return Err(SkillError::InvalidAutoLoad(name.clone()));
        }
    }
    list.sort_by(|a, b| a.topic.cmp(&b.topic).then_with(|| a.name.cmp(&b.name)));
    Ok(list)
}

pub fn enabled_skills(
    cwd: &Path,
    data_dir: Option<&Path>,
    config: &SkillsConfig,
) -> Result<Vec<Skill>, SkillError> {
    Ok(discover(cwd, data_dir, config)?
        .into_iter()
        .filter(|skill| skill.enabled)
        .collect())
}

pub fn get(
    cwd: &Path,
    data_dir: Option<&Path>,
    config: &SkillsConfig,
    name: &str,
) -> Result<Option<Skill>, SkillError> {
    Ok(discover(cwd, data_dir, config)?
        .into_iter()
        .find(|skill| skill.name == name))
}

pub fn get_enabled(
    cwd: &Path,
    data_dir: Option<&Path>,
    config: &SkillsConfig,
    name: &str,
) -> Result<Option<Skill>, SkillError> {
    Ok(get(cwd, data_dir, config, name)?.filter(|skill| skill.enabled))
}

fn is_enabled(name: &str, config: &SkillsConfig) -> bool {
    if !config.enable.is_empty()
        && !config
            .enable
            .iter()
            .any(|pattern| glob_match(name, pattern))
    {
        return false;
    }
    !config
        .disable
        .iter()
        .any(|pattern| glob_match(name, pattern))
}

pub fn glob_match(text: &str, pattern: &str) -> bool {
    let text: Vec<char> = text.chars().collect();
    let pattern: Vec<char> = pattern.chars().collect();
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while ti < text.len() {
        if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == text[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(star_pos) = star {
            pi = star_pos + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}

fn resolve_configured_path(cwd: &Path, configured: &str) -> Result<PathBuf, SkillError> {
    let trimmed = configured.trim();
    if trimmed.is_empty() {
        return Err(SkillError::MissingPath(configured.to_string()));
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        if path.exists() {
            return Ok(path.to_path_buf());
        }
        return Err(SkillError::MissingPath(configured.to_string()));
    }
    if path.components().any(|part| {
        matches!(
            part,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return Err(SkillError::MissingPath(configured.to_string()));
    }
    let resolved = cwd.join(path);
    if !resolved.exists() {
        return Err(SkillError::MissingPath(configured.to_string()));
    }
    Ok(resolved)
}

fn collect_dir(dir: &Path, source: SkillSource, out: &mut HashMap<String, Skill>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if !path.is_dir() {
            continue;
        }
        let Some(fallback) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        load_skill_dir(&path, fallback, source, out);
    }
}

fn load_skill_dir(
    dir: &Path,
    fallback_name: &str,
    source: SkillSource,
    out: &mut HashMap<String, Skill>,
) {
    let file = dir.join("SKILL.md");
    let Ok(metadata) = fs::metadata(&file) else {
        return;
    };
    if metadata.len() > MAX_SKILL_FILE {
        return;
    }
    let Ok(text) = fs::read_to_string(&file) else {
        return;
    };
    let files = list_supporting_files(dir);
    let skill = parse_skill(fallback_name, &text, source, Some(dir.to_path_buf()), files);
    out.insert(skill.name.clone(), skill);
}

fn list_supporting_files(dir: &Path) -> Vec<String> {
    let mut files = Vec::new();
    collect_files(dir, dir, &mut files);
    files.sort();
    files.truncate(MAX_SUPPORTING_FILES);
    files
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    if out.len() >= MAX_SUPPORTING_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if out.len() >= MAX_SUPPORTING_FILES {
            return;
        }
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        if relative == Path::new("SKILL.md") {
            continue;
        }
        if path
            .symlink_metadata()
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(true)
        {
            continue;
        }
        if path.is_dir() {
            collect_files(root, &path, out);
        } else if let Some(relative) = relative.to_str() {
            out.push(relative.replace('\\', "/"));
        }
    }
}

fn parse_skill(
    fallback_name: &str,
    text: &str,
    source: SkillSource,
    root: Option<PathBuf>,
    files: Vec<String>,
) -> Skill {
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
        source,
        enabled: true,
        files,
        root,
    }
}

/// Reads a supporting file inside a disk-backed skill directory.
pub fn read_supporting_file(skill: &Skill, relative: &str) -> Result<String, SkillError> {
    let Some(root) = &skill.root else {
        return Err(SkillError::InvalidPath(
            "bundled skills have no supporting files on disk".into(),
        ));
    };
    let path = Path::new(relative);
    if relative.trim().is_empty()
        || path.is_absolute()
        || path.components().any(|part| {
            matches!(
                part,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(SkillError::InvalidPath(relative.to_string()));
    }
    if relative == "SKILL.md" {
        return Err(SkillError::InvalidPath(relative.to_string()));
    }
    let target = root.join(path);
    let root_canon = fs::canonicalize(root).map_err(|error| SkillError::Io(error.to_string()))?;
    let target_canon =
        fs::canonicalize(&target).map_err(|error| SkillError::Io(error.to_string()))?;
    if !target_canon.starts_with(&root_canon) {
        return Err(SkillError::InvalidPath(relative.to_string()));
    }
    let metadata =
        fs::metadata(&target_canon).map_err(|error| SkillError::Io(error.to_string()))?;
    if !metadata.is_file() {
        return Err(SkillError::InvalidPath(relative.to_string()));
    }
    if metadata.len() > MAX_SUPPORTING_FILE {
        return Err(SkillError::Io("file is too large".into()));
    }
    fs::read_to_string(&target_canon).map_err(|error| SkillError::Io(error.to_string()))
}

/// Whether a skill body contains argument placeholders.
pub fn has_arguments(body: &str) -> bool {
    body.contains("$ARGUMENTS")
        || body.contains("{{args}}")
        || (1..=9).any(|index| body.contains(&format!("${index}")))
}

/// Splits arguments shell-style, honouring single and double quotes.
pub fn split_arguments(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for ch in input.chars() {
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            } else {
                current.push(ch);
            }
            started = true;
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
            started = true;
        } else if ch.is_whitespace() {
            if started {
                args.push(std::mem::take(&mut current));
                started = false;
            }
        } else {
            current.push(ch);
            started = true;
        }
    }
    if started {
        args.push(current);
    }
    args
}

/// Expands skill variables (`$ARGUMENTS`, `{{args}}`, `$1`–`$9`) and validates
/// `@path` reference markers against the workspace.
pub fn expand_skill_body(body: &str, args: &str, cwd: &Path) -> Result<String, SkillError> {
    let positional = split_arguments(args);
    let mut expanded = body
        .replace("$ARGUMENTS", args.trim())
        .replace("{{args}}", args.trim());
    for index in 1..=9 {
        let value = positional
            .get(index - 1)
            .map(String::as_str)
            .unwrap_or_default();
        expanded = expanded.replace(&format!("${index}"), value);
    }
    let mut output = String::with_capacity(expanded.len());
    for token in expanded.split_inclusive(char::is_whitespace) {
        let trimmed = token.trim_end_matches(char::is_whitespace);
        let whitespace = &token[trimmed.len()..];
        if let Some(marker) = trimmed.strip_prefix('@')
            && !marker.is_empty()
            && marker
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-' | '/' | '@'))
        {
            validate_marker(cwd, marker)?;
            output.push('@');
            output.push_str(marker);
        } else {
            output.push_str(trimmed);
        }
        output.push_str(whitespace);
    }
    Ok(output)
}

fn validate_marker(cwd: &Path, marker: &str) -> Result<(), SkillError> {
    let path = Path::new(marker);
    if path.is_absolute()
        || path.components().any(|part| {
            matches!(
                part,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(SkillError::InvalidPath(format!("@{marker}")));
    }
    let target = cwd.join(path);
    if !target.exists() {
        return Err(SkillError::InvalidPath(format!("@{marker}")));
    }
    Ok(())
}
