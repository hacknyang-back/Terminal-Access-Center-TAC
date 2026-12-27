#!/bin/bash
# Builds the test program of the version $1 (a tag, or "." for what is here) with today's score.rs in it, and prints
# where it is. Everything is built into the same folder, so the dependencies are only built once.
set -euo pipefail
cd "$(dirname "$0")/../.."
here=$PWD
if [ "$1" != . ]; then
  there="$here/../tac-$1"
  [ -d "$there" ] || git worktree add -q --detach "$there" "$1" >&2
  cp src-tauri/src/score.rs "$there/src-tauri/src/score.rs"
  grep -q 'mod score;' "$there/src-tauri/src/lib.rs" || sed -i 's/^mod secret;/#[cfg(test)]\nmod score;\nmod secret;/' "$there/src-tauri/src/lib.rs"
  cd "$there"
fi
cd src-tauri
CARGO_TARGET_DIR="$here/src-tauri/target" cargo test --locked --lib --no-run --message-format=json |
  jq -r 'select(.executable != null) | .executable' | tail -n 1
