#!/usr/bin/env bash
# Repo guardrails adapted from OpenCode's desktop guardrails.
# Run from anywhere; exits non-zero on the first violation.
set -euo pipefail

cd "$(dirname "$0")/.."

fail=0

check_budget() {
  local file="$1" limit="$2"
  if [ ! -f "$file" ]; then
    return 0
  fi
  local lines
  lines="$(wc -l < "$file" | tr -d ' ')"
  if [ "$lines" -gt "$limit" ]; then
    echo "guardrail: $file has $lines lines (limit $limit); split it before growing." >&2
    fail=1
  fi
}

check_budget apps/desktop/src/main.rs 6500
check_budget apps/cli/src/main.rs 2500
check_budget crates/desktop-state/src/lib.rs 3600

# Format only Rust files changed against origin/main (existing legacy files may be unformatted).
if command -v rustfmt >/dev/null 2>&1 && git rev-parse --verify origin/main >/dev/null 2>&1; then
  changed="$(git diff --name-only --diff-filter=ACM origin/main...HEAD -- '*.rs' 2>/dev/null || true)"
  if [ -n "$changed" ]; then
    # shellcheck disable=SC2086
    rustfmt --edition 2024 --check $changed
  fi
else
  echo "guardrail: rustfmt or origin/main unavailable; skipping format check" >&2
fi

if [ "$fail" -ne 0 ]; then
  exit 1
fi

echo "guardrails ok"
