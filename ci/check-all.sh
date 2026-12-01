#!/usr/bin/env bash
# Runs every check a commit must pass (CLAUDE.md "Before every commit"). Prints one line on success;
# on failure, names each failing step with the tail of its output. Bash 3.2 compatible (macOS).
set -uo pipefail
cd "$(dirname "$0")/.."

failed_steps=()

run_step() {
  local name=$1
  shift
  local output
  if ! output=$("$@" 2>&1); then
    failed_steps+=("$name")
    echo "FAIL: $name" >&2
    tail -40 <<<"$output" >&2
  fi
}

for tool in jq qemu-system-arm mformat python3; do
  command -v "$tool" >/dev/null || { echo "missing tool: $tool (see BUILD.md)" >&2; exit 1; }
done

run_step "cargo fmt --check" cargo fmt --all --check
run_step "fmt (boards)" cargo fmt --check --manifest-path boards/pi-zero/Cargo.toml
run_step "conventions" ci/check-conventions.sh
run_step "clippy" cargo clippy --locked --all-targets -- -D warnings
run_step "tests" cargo test --locked
run_step "docs" env RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked
run_step "boards" ci/check-boards.sh

if [ "${#failed_steps[@]}" -gt 0 ]; then
  echo "check-all: ${#failed_steps[@]} step(s) failed: ${failed_steps[*]}" >&2
  exit 1
fi
echo "check-all: OK (fmt, conventions, clippy, tests, docs, boards + QEMU boot)"
