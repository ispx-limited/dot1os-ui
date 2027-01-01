#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

for cmd in rustc cargo; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "missing required tool: $cmd" >&2
    exit 1
  fi
done

if ! cargo fmt --version >/dev/null 2>&1; then
  echo "missing rustfmt component; install with: rustup component add rustfmt" >&2
  exit 1
fi

if ! cargo clippy --version >/dev/null 2>&1; then
  echo "missing clippy component; install with: rustup component add clippy" >&2
  exit 1
fi

cargo fetch
cargo check --tests
echo "bootstrap complete"
