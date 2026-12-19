//! Small Markdown block parser shared by the terminal and desktop clients.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdBlock {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph(String),
    Bullet(Vec<String>),
    Numbered(Vec<String>),
    Code {
        lang: String,
        code: String,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Quote(String),
}

/// Strips common inline markers, turning links into `label (url)`.
pub fn inline(text: &str) -> String {
    let mut out = text.to_string();
    // Links first while brackets are intact.
    loop {
        let Some(start) = out.find('[') else { break };
        let Some(mid) = out[start..].find("](") else {
            break;
        };
        let mid = start + mid;
        let Some(end) = out[mid + 2..].find(')') else {
            break;
        };
        let end = mid + 2 + end;
        let label = &out[start + 1..mid];
        let url = &out[mid + 2..end];
        let replacement = if label == url {
            url.to_string()
        } else {
            format!("{label} ({url})")
        };
        out.replace_range(start..=end, &replacement);
    }
    for marker in ["**", "__", "`"] {
        out = out.replace(marker, "");
    }
    out
}

fn split_row(line: &str) -> Vec<String> {
    line.trim()
        .trim_matches('|')
        .split('|')
        .map(|cell| inline(cell.trim()))
        .collect()
}

fn is_separator(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty()
        && trimmed.contains('-')
        && trimmed
            .chars()
            .all(|ch| ch == '|' || ch == '-' || ch == ':' || ch == ' ')
}

fn numbered_item(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let rest = &trimmed[digits..];
    rest.strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))
        .map(|item| inline(item.trim()))
}

pub fn parse(text: &str) -> Vec<MdBlock> {
    let lines: Vec<&str> = text.lines().collect();
    let mut blocks = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            index += 1;
            continue;
        }
        if let Some(fence) = trimmed.strip_prefix("```") {
            let lang = fence.trim().to_string();
            let mut code = Vec::new();
            index += 1;
            while index < lines.len() && !lines[index].trim().starts_with("```") {
                code.push(lines[index]);
                index += 1;
            }
            if index < lines.len() {
                index += 1;
            }
            blocks.push(MdBlock::Code {
                lang,
                code: code.join("\n"),
            });
            continue;
        }
        let heading_marks = trimmed.chars().take_while(|ch| *ch == '#').count();
        if (1..=6).contains(&heading_marks)
            && trimmed
                .chars()
                .nth(heading_marks)
                .is_some_and(char::is_whitespace)
        {
            blocks.push(MdBlock::Heading {
                level: heading_marks as u8,
                text: inline(trimmed[heading_marks..].trim()),
            });
            index += 1;
            continue;
        }
        if trimmed.starts_with('|') && index + 1 < lines.len() && is_separator(lines[index + 1]) {
            let headers = split_row(trimmed);
            index += 2;
            let mut rows = Vec::new();
            while index < lines.len() && lines[index].trim().starts_with('|') {
                rows.push(split_row(lines[index]));
                index += 1;
            }
            blocks.push(MdBlock::Table { headers, rows });
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            let mut items = vec![inline(rest.trim())];
            index += 1;
            while index < lines.len() {
                let next = lines[index].trim();
                if let Some(rest) = next
                    .strip_prefix("- ")
                    .or_else(|| next.strip_prefix("* "))
                    .or_else(|| next.strip_prefix("+ "))
                {
                    items.push(inline(rest.trim()));
                    index += 1;
                } else {
                    break;
                }
            }
            blocks.push(MdBlock::Bullet(items));
            continue;
        }
        if numbered_item(line).is_some() {
            let mut items = Vec::new();
            while index < lines.len() {
                if let Some(item) = numbered_item(lines[index]) {
                    items.push(item);
                    index += 1;
                } else {
                    break;
                }
            }
            blocks.push(MdBlock::Numbered(items));
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("> ") {
            let mut parts = vec![inline(rest.trim())];
            index += 1;
            while index < lines.len() {
                if let Some(rest) = lines[index].trim().strip_prefix("> ") {
                    parts.push(inline(rest.trim()));
                    index += 1;
                } else {
                    break;
                }
            }
            blocks.push(MdBlock::Quote(parts.join(" ")));
            continue;
        }
        let mut paragraph = vec![inline(trimmed)];
        index += 1;
        while index < lines.len() {
            let next = lines[index].trim();
            if next.is_empty()
                || next.starts_with('#')
                || next.starts_with("```")
                || next.starts_with("- ")
                || next.starts_with("* ")
                || next.starts_with("+ ")
                || next.starts_with("> ")
                || next.starts_with('|')
                || numbered_item(lines[index]).is_some()
            {
                break;
            }
            paragraph.push(inline(next));
            index += 1;
        }
        blocks.push(MdBlock::Paragraph(paragraph.join(" ")));
    }
    blocks
}
