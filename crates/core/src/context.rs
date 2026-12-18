//! Workspace instructions, reference catalog summary and core memory prompt.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use apatracode_config::Config;

const MAX_INSTRUCTION_FILES: usize = 20;
const MAX_INSTRUCTION_CHARS: usize = 40_000;
const MAX_SCAN_FILES: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionFile {
    pub path: String,
    pub content: String,
}

fn scan_files(root: &Path, dir: &Path, out: &mut Vec<String>, scanned: &mut usize) {
    if *scanned >= MAX_SCAN_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if *scanned >= MAX_SCAN_FILES {
            return;
        }
        *scanned += 1;
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if apatracode_tools::file_util::is_ignored_name(name) {
            continue;
        }
        if std::fs::symlink_metadata(&path)
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false)
        {
            continue;
        }
        if path.is_dir() {
            scan_files(root, &path, out, scanned);
        } else if let Ok(relative) = path.strip_prefix(root)
            && let Some(relative) = relative.to_str()
        {
            out.push(relative.replace('\\', "/"));
        }
    }
}

fn has_glob(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?')
}

fn pattern_matches(path: &str, pattern: &str) -> bool {
    if has_glob(pattern) {
        apatracode_skills::glob_match(path, pattern)
    } else {
        let pattern = pattern.trim_end_matches('/');
        path == pattern || path.starts_with(&format!("{pattern}/"))
    }
}

/// Discovers instruction files: `AGENTS.md` by default, plus workspace-relative
/// globs/files from `instructions`; entries starting with `!` exclude matches.
pub fn discover_instructions(cwd: &Path, config: &Config) -> Vec<InstructionFile> {
    let root = cwd.to_path_buf();
    let mut scanned = 0usize;
    let mut workspace_files = Vec::new();
    scan_files(&root, &root, &mut workspace_files, &mut scanned);
    let files: BTreeSet<String> = workspace_files.into_iter().collect();
    let exclude: Vec<String> = config
        .instructions
        .iter()
        .filter_map(|pattern| pattern.strip_prefix('!'))
        .map(|pattern| pattern.trim().to_string())
        .collect();
    let excluded = |path: &str| {
        let abs = if Path::new(path).is_absolute() {
            path.to_string()
        } else {
            root.join(path).to_string_lossy().to_string()
        };
        exclude
            .iter()
            .any(|pattern| pattern_matches(path, pattern) || pattern_matches(&abs, pattern))
    };
    let mut selected: Vec<(String, PathBuf)> = Vec::new();
    let mut add = |display: String, target: PathBuf| {
        if selected.len() < MAX_INSTRUCTION_FILES
            && !selected.iter().any(|(existing, _)| existing == &display)
            && !excluded(&display)
        {
            selected.push((display, target));
        }
    };
    if files.contains("AGENTS.md") {
        add("AGENTS.md".to_string(), root.join("AGENTS.md"));
    }
    for pattern in &config.instructions {
        if pattern.starts_with('!') {
            continue;
        }
        let pattern = pattern.trim();
        if Path::new(pattern).is_absolute() {
            if has_glob(pattern) {
                let path = Path::new(pattern);
                let dir = path.parent().unwrap_or(Path::new("/"));
                if let Ok(entries) = std::fs::read_dir(dir) {
                    let mut matched: Vec<String> = entries
                        .flatten()
                        .map(|entry| entry.path())
                        .filter(|entry| entry.is_file() && !entry.is_symlink())
                        .filter_map(|entry| entry.to_str().map(str::to_string))
                        .filter(|entry| apatracode_skills::glob_match(entry, pattern))
                        .collect();
                    matched.sort();
                    for file in matched {
                        add(file.clone(), PathBuf::from(file));
                    }
                }
            } else if Path::new(pattern).is_file() {
                add(pattern.to_string(), PathBuf::from(pattern));
            }
        } else if has_glob(pattern) {
            for file in &files {
                if apatracode_skills::glob_match(file, pattern) {
                    add(file.clone(), root.join(file));
                }
            }
        } else {
            let normalized = pattern.trim_start_matches("./").to_string();
            let prefix = format!("{}/", normalized.trim_end_matches('/'));
            if files.contains(&normalized) {
                add(normalized.clone(), root.join(&normalized));
            } else {
                for file in &files {
                    if file.starts_with(&prefix) {
                        add(file.clone(), root.join(file));
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    let mut total_chars = 0usize;
    for (display, target) in selected {
        if apatracode_tools::file_util::ensure_not_symlink(&target, &display).is_err() {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&target) else {
            continue;
        };
        let content = content.trim().to_string();
        if content.is_empty() {
            continue;
        }
        let remaining = MAX_INSTRUCTION_CHARS.saturating_sub(total_chars);
        if remaining == 0 {
            break;
        }
        let clipped: String = content.chars().take(remaining).collect();
        total_chars += clipped.chars().count();
        out.push(InstructionFile {
            path: display,
            content: clipped,
        });
    }
    out
}

/// Builds the system prompt from instructions, active agent, references catalog and memory.
pub fn build_system_prompt(cwd: &Path, config: &Config) -> Option<String> {
    build_system_prompt_for(cwd, config, None)
}

pub fn build_system_prompt_for(
    cwd: &Path,
    config: &Config,
    agent_override: Option<&str>,
) -> Option<String> {
    let mut sections = Vec::new();
    let instructions = discover_instructions(cwd, config);
    if !instructions.is_empty() {
        let mut section = String::from("# Workspace instructions\n");
        for file in instructions {
            section.push_str(&format!("\n## {}\n{}\n", file.path, file.content));
        }
        sections.push(section.trim_end().to_string());
    }
    if let Some(agent_name) = agent_override.or(config.default_agent.as_deref())
        && let Some(agent) = config.agents.get(agent_name)
    {
        let mut section = format!("# Agent: {agent_name}\n");
        if !agent.description.trim().is_empty() {
            section.push_str(agent.description.trim());
            section.push('\n');
        }
        if !agent.instructions.trim().is_empty() {
            section.push_str(agent.instructions.trim());
            section.push('\n');
        }
        if agent.read_only {
            section.push_str("\nRead-only profile: do not modify workspace files.\n");
        }
        sections.push(section.trim_end().to_string());
    }
    let references = apatracode_tools::references::catalog(cwd, &config.references);
    if !references.is_empty() {
        sections.push(format!(
            "# References\nRead catalog entries with reference_read (index or path); they are not injected automatically.\n{}",
            apatracode_tools::references::catalog_lines(&references)
        ));
    }
    if config.memory.enabled
        && let Some(memory) = apatracode_tools::memory::core_memory(cwd, &config.memory)
    {
        sections.push(format!("# Memory\n{memory}"));
    }
    if sections.is_empty() {
        None
    } else {
        Some(sections.join("\n\n"))
    }
}
