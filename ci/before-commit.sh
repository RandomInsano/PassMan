#!/usr/bin/env bash
# Claude Code PreToolUse hook: before a Bash `git commit`, format, then run ci/check-all.sh and block the
# commit if it fails. Reads the hook JSON on stdin. Exit 2 blocks the tool call and feeds stderr back.
set -uo pipefail
cd "$(dirname "$0")/.."

command=$(jq -r '.tool_input.command // empty')
grep -Eq '(^|[;&|(][[:space:]]*|[[:space:]])git([[:space:]]+-C[[:space:]]+[^[:space:]]+)?[[:space:]]+commit([[:space:]]|$)' \
  <<<"$command" || exit 0

# Re-stage only files that were fully staged, so the commit carries the formatting.
fully_staged=$(comm -23 <(git diff --cached --name-only | sort) <(git diff --name-only | sort))
if ! fmt_out=$(cargo fmt --all 2>&1 && cargo fmt --manifest-path boards/pi-zero/Cargo.toml 2>&1); then
  echo "cargo fmt failed:" >&2
  echo "$fmt_out" >&2
  exit 2
fi
[ -z "$fully_staged" ] || xargs git add -- <<<"$fully_staged"

if ! ci/check-all.sh >/dev/null; then
  echo "Commit blocked: ci/check-all.sh failed (details above). Fix the failures, then commit again." >&2
  exit 2
fi
