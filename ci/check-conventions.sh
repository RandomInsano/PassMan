#!/usr/bin/env bash
# Conventions clippy can't express (CLAUDE.md "Checked by tools"). Bash 3.2 compatible (macOS).
set -uo pipefail
cd "$(dirname "$0")/.."

failures=0
fail() { echo "conventions: $1" >&2; failures=$((failures + 1)); }

for file in boards/*/src/*.rs; do
  head -1 "$file" | grep -q '^//!' || fail "$file: must start with //! module docs"
done

for file in core/src/*.rs; do
  name=$(basename "$file" .rs)
  # Library code is everything before the test module.
  library_code=$(awk '/^#\[cfg\(test\)\]/ { exit } { print }' "$file")

  grep -Eq '(^|[^_])assert(_eq|_ne)?!' <<<"$library_code" \
    && fail "$file: assert! in library code (use debug_assert! or return an error)"

  head -1 "$file" | grep -q '^//!' || fail "$file: must start with //! module docs"

  # The test module must be last: nothing but its own body may follow the attribute.
  if grep -q '^#\[cfg(test)\]' "$file"; then
    after=$(awk 'f && /^(pub |fn |impl |struct |enum |trait |const |static |use |mod )/ && !/^mod tests/ { print } /^mod tests/ { f=1 }' "$file")
    [ -z "$after" ] || fail "$file: test module must be last"
  fi

  if grep -q '^pub mod '"$name"';' core/src/lib.rs; then
    grep -q "\`$name\`" STATUS.md || fail "STATUS.md: no row for public module \`$name\`"
  fi
done

[ "$failures" -eq 0 ]
