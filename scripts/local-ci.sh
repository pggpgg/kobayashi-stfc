#!/usr/bin/env bash
# Run the same checks as .github/workflows/ci.yml (Rust + frontend jobs).
# Usage: from repo root: ./scripts/local-ci.sh
# Requires: Rust stable (rustfmt, clippy), Node 20+, npm. Optional: cargo-audit (cargo install cargo-audit).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

echo "=== cargo fmt --check ==="
cargo fmt --all -- --check

echo "=== cargo clippy ==="
cargo clippy --workspace --all-targets -- -D warnings

if command -v cargo-nextest >/dev/null 2>&1; then
  echo "=== cargo nextest run (+ doctests) ==="
  cargo nextest run --workspace
  cargo test --doc
else
  echo "=== cargo test (install cargo-nextest for the faster CI-parity runner) ==="
  cargo test --workspace
fi

echo "=== root scripts (node:test import helpers) ==="
npm run test:scripts

echo "=== cargo build --release --bin kobayashi ==="
cargo build --release --bin kobayashi

if command -v cargo-audit >/dev/null 2>&1; then
  echo "=== cargo audit ==="
  cargo audit
else
  echo "=== cargo audit (skipped: install with 'cargo install cargo-audit' or use taiki-e/install-action in CI) ==="
fi

echo "=== frontend (npm ci, audit, lint, typecheck, test, build) ==="
(
  cd frontend
  npm ci
  node ../scripts/audit-frontend.mjs
  npm run lint
  npm run typecheck
  npm run test
  npm run build
)

echo "=== local-ci.sh: OK ==="
