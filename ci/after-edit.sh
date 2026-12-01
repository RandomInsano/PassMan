#!/usr/bin/env bash
# Claude Code PostToolUse hook: after an Edit/Write of a Rust or Cargo file, re-verify that the boards
# still lint, build and boot in QEMU. Formatting waits for the commit. Exit 2 feeds stderr back to Claude.
set -uo pipefail
cd "$(dirname "$0")/.."

file=$(jq -r '.tool_response.filePath // .tool_input.file_path // empty')
case "$file" in
  *.rs|*.toml|*/Cargo.lock) ;;
  *) exit 0 ;;
esac
case "$file" in
  */target/*|*/.cargo/*) exit 0 ;;
esac

if ! out=$(ci/check-boards.sh 2>&1); then
  echo "Board check failed after editing $file:" >&2
  echo "$out" | tail -40 >&2
  exit 2
fi
