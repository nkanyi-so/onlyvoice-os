#!/usr/bin/env bash
# Pre-commit gate for the harness. Nothing commits unless lint and tests pass.
# Wire this up in Claude Code's hooks config (or as a git pre-commit hook).
# Adjust the commands to your project's package.json scripts.

set -euo pipefail

echo "→ harness gate: lint"
if npm run --silent lint 2>/dev/null; then
  echo "  lint ok"
else
  echo "  ✗ lint failed — commit blocked"
  exit 1
fi

echo "→ harness gate: tests"
if npm run --silent test 2>/dev/null; then
  echo "  tests ok"
else
  echo "  ✗ tests failed — commit blocked"
  exit 1
fi

echo "✓ harness gate passed"
