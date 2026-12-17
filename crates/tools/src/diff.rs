//! Line-based unified diff for tool previews.
//!
//! Small enough to read: LCS on lines for normal-sized files, and a prefix /
//! suffix fallback when the matrix would be too large for a phone.

const CONTEXT: usize = 3;
const MAX_CELLS: usize = 1_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op<'a> {
    Same(&'a str),
    Remove(&'a str),
    Add(&'a str),
}

pub fn unified_diff(path: &str, old: &str, new: &str) -> String {
    if old == new {
        return String::new();
    }
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let ops = if old_lines.len().saturating_mul(new_lines.len()) <= MAX_CELLS {
        lcs_ops(&old_lines, &new_lines)
    } else {
        prefix_suffix_ops(&old_lines, &new_lines)
    };

    let mut out = format!("--- a/{path}\n+++ b/{path}\n");
    for (start, end) in hunks(&ops) {
        let slice = &ops[start..end];
        let old_before = ops[..start]
            .iter()
            .filter(|op| matches!(op, Op::Same(_) | Op::Remove(_)))
            .count();
        let new_before = ops[..start]
            .iter()
            .filter(|op| matches!(op, Op::Same(_) | Op::Add(_)))
            .count();
        let old_count = slice
            .iter()
            .filter(|op| matches!(op, Op::Same(_) | Op::Remove(_)))
            .count();
        let new_count = slice
            .iter()
            .filter(|op| matches!(op, Op::Same(_) | Op::Add(_)))
            .count();
        let old_start = if old_count == 0 { old_before } else { old_before + 1 };
        let new_start = if new_count == 0 { new_before } else { new_before + 1 };
        out.push_str(&format!(
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
        ));
        for op in slice {
            match op {
                Op::Same(line) => {
                    out.push(' ');
                    out.push_str(line);
                }
                Op::Remove(line) => {
                    out.push('-');
                    out.push_str(line);
                }
                Op::Add(line) => {
                    out.push('+');
                    out.push_str(line);
                }
            }
            out.push('\n');
        }
    }
    out
}

fn lcs_ops<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<Op<'a>> {
    let n = old.len();
    let m = new.len();
    let width = m + 1;
    let mut table = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            table[i * width + j] = if old[i] == new[j] {
                table[(i + 1) * width + j + 1] + 1
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
        }
    }
    let mut ops = Vec::with_capacity(n + m);
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if old[i] == new[j] {
            ops.push(Op::Same(old[i]));
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            ops.push(Op::Remove(old[i]));
            i += 1;
        } else {
            ops.push(Op::Add(new[j]));
            j += 1;
        }
    }
    for line in &old[i..] {
        ops.push(Op::Remove(line));
    }
    for line in &new[j..] {
        ops.push(Op::Add(line));
    }
    ops
}

fn prefix_suffix_ops<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<Op<'a>> {
    let mut prefix = 0;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old.len() - prefix
        && suffix < new.len() - prefix
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let mut ops = Vec::with_capacity(old.len() + new.len());
    for line in &old[..prefix] {
        ops.push(Op::Same(line));
    }
    for line in &old[prefix..old.len() - suffix] {
        ops.push(Op::Remove(line));
    }
    for line in &new[prefix..new.len() - suffix] {
        ops.push(Op::Add(line));
    }
    for line in &old[old.len() - suffix..] {
        ops.push(Op::Same(line));
    }
    ops
}

/// Returns the `(start, end)` op ranges of each hunk, with context and merged
/// when two changes are close enough that their context overlaps.
fn hunks(ops: &[Op<'_>]) -> Vec<(usize, usize)> {
    let changed: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, op)| !matches!(op, Op::Same(_)))
        .map(|(index, _)| index)
        .collect();
    let mut result: Vec<(usize, usize)> = Vec::new();
    for index in changed {
        let start = index.saturating_sub(CONTEXT);
        let end = (index + CONTEXT + 1).min(ops.len());
        match result.last_mut() {
            Some((_, last_end)) if start <= *last_end => *last_end = (*last_end).max(end),
            _ => result.push((start, end)),
        }
    }
    result
}
