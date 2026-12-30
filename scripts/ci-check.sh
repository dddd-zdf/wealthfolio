#!/usr/bin/env bash
# Run local CI checks before commit/push.
# Usage:
#   bash scripts/ci-check.sh           # fast checks (commit mode)
#   bash scripts/ci-check.sh --full    # full PR CI checks (push mode)
#   bash scripts/ci-check.sh --format-only  # Oxfmt and rustfmt only

set -euo pipefail

FULL=false
FORMAT_ONLY=false
case "${1:-}" in
  --full) FULL=true; shift ;;
  --format-only) FORMAT_ONLY=true; shift ;;
esac
if [[ "$#" -ne 0 ]]; then
  echo "Usage: scripts/ci-check.sh [--full|--format-only]" >&2
  exit 2
fi

REPO_ROOT="$(git -C "$(dirname "${BASH_SOURCE[0]}")/.." rev-parse --show-toplevel)"
cd "$REPO_ROOT"

PNPM=(pnpm)
if ! command -v pnpm >/dev/null && command -v corepack >/dev/null; then
  PNPM=(corepack pnpm)
fi

check_format() {
  echo "=== pnpm format:check ===" >&2
  # A linked worktree may have no node_modules. Use the primary checkout's
  # formatter only when its installed version matches this worktree's lock.
  if [[ ! -x node_modules/.bin/oxfmt ]]; then
    local primary locked bin
    primary="$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")"
    bin="$primary/node_modules/oxfmt/bin/oxfmt"
    locked="$(awk '/^      oxfmt:/{found=1} found && /version:/{print $2; exit}' pnpm-lock.yaml)"
    if [[ -n "$locked" && -f "$bin" && "$(node "$bin" --version)" == "Version: $locked" ]]; then
      node "$bin" --check .
      return
    fi
    echo "Install the locked Oxfmt with pnpm install --frozen-lockfile --ignore-scripts." >&2
    return 1
  fi
  "${PNPM[@]}" format:check
}

if [[ "$FORMAT_ONLY" == "true" || "$FULL" == "true" ]]; then
  check_format
fi
if [[ "$FORMAT_ONLY" == "true" ]]; then
  echo "=== cargo fmt ===" >&2
  cargo fmt --all -- --check
  exit 0
fi

changed_files() {
  if [[ "$FULL" == "false" ]]; then
    git diff --cached --name-only --diff-filter=ACMR 2>/dev/null || true
    return
  fi

  local base=""
  if git rev-parse --verify --quiet "@{upstream}" >/dev/null; then
    base="$(git merge-base HEAD "@{upstream}")"
  elif git rev-parse --verify --quiet origin/main >/dev/null; then
    base="$(git merge-base HEAD origin/main)"
  elif git rev-parse --verify --quiet main >/dev/null; then
    base="$(git merge-base HEAD main)"
  fi

  if [[ -n "$base" ]]; then
    git diff --name-only --diff-filter=ACMR "$base"...HEAD 2>/dev/null || true
  else
    git diff --name-only --diff-filter=ACMR HEAD~1...HEAD 2>/dev/null || true
  fi
}

is_docs_only_file() {
  case "$1" in
    *.md|*.mdx|*.txt|LICENSE|CLA.md|TRADEMARKS.md|docs/*)
      return 0
      ;;
    *)
      return 1
      ;;
  esac
}

CHANGED="$(changed_files)"

if [[ -z "$CHANGED" ]]; then
  exit 0
fi

RUN_RUST=false
RUN_FRONTEND=false
HAS_NON_DOC=false

while IFS= read -r file; do
  [[ -z "$file" ]] && continue

  if ! is_docs_only_file "$file"; then
    HAS_NON_DOC=true
  fi

  case "$file" in
    *.rs|Cargo.toml|Cargo.lock|rust-toolchain*|.cargo/*)
      RUN_RUST=true
      ;;
    crates/*/Cargo.toml|apps/*/Cargo.toml)
      RUN_RUST=true
      ;;
    *.ts|*.tsx|*.js|*.jsx|*.css|*.mjs|*.cjs|*.json)
      RUN_FRONTEND=true
      ;;
    package.json|pnpm-lock.yaml|pnpm-workspace.yaml|tsconfig*.json)
      RUN_FRONTEND=true
      ;;
    vite.config.*|eslint.config.*|oxlint.config.*|oxfmt.config.*|.oxlintrc.*|.oxfmtrc.*|oxlint.base.json)
      RUN_FRONTEND=true
      ;;
    postcss.config.*|tailwind.config.*)
      RUN_FRONTEND=true
      ;;
    apps/frontend/*|packages/*/package.json)
      RUN_FRONTEND=true
      ;;
    .github/workflows/pr-check.yml|scripts/ci-check.sh)
      RUN_RUST=true
      RUN_FRONTEND=true
      ;;
  esac
done <<< "$CHANGED"

if [[ "$FULL" == "true" && "$HAS_NON_DOC" == "true" ]]; then
  RUN_RUST=true
  RUN_FRONTEND=true
fi

if [[ "$RUN_RUST" == "false" && "$RUN_FRONTEND" == "false" ]]; then
  exit 0
fi

ensure_tauri_dist() {
  if [[ ! -f dist/index.html ]]; then
    mkdir -p dist
    echo '<!DOCTYPE html><html><head></head><body></body></html>' > dist/index.html
  fi
}

if [[ "$RUN_RUST" == "true" ]]; then
  ensure_tauri_dist

  echo "=== cargo fmt ===" >&2
  cargo fmt --all -- --check

  echo "=== cargo clippy ===" >&2
  cargo clippy --workspace --all-targets --all-features -- -D warnings

  if [[ "$FULL" == "true" ]]; then
    echo "=== cargo test ===" >&2
    CONNECT_API_URL=http://test.local cargo test --workspace

    echo "=== cargo build (wealthfolio-server) ===" >&2
    cargo build -p wealthfolio-server --release
  fi
fi

if [[ "$RUN_FRONTEND" == "true" ]]; then
  echo "=== pnpm build:types ===" >&2
  "${PNPM[@]}" run build:types

  if [[ "$FULL" == "false" ]]; then
    check_format
  fi

  echo "=== pnpm lint ===" >&2
  "${PNPM[@]}" lint

  echo "=== pnpm type-check ===" >&2
  "${PNPM[@]}" type-check

  if [[ "$FULL" == "true" ]]; then
    echo "=== pnpm test ===" >&2
    "${PNPM[@]}" test

    echo "=== pnpm build ===" >&2
    "${PNPM[@]}" build
  fi
fi
