#!/usr/bin/env bash
# 在远程 Linux 构建机上编译 engine（可选旧流程；原生 GPUI 版本使用本机 MSVC cargo）
# 用法: RTERM_BUILD_HOST=user@build.example RTERM_SSH_KEY=~/.ssh/id_ed25519 scripts/build-engine.sh
set -euo pipefail

if [[ -z "${RTERM_BUILD_HOST:-}" ]]; then
  echo "error: 请先设置环境变量 RTERM_BUILD_HOST（如 user@build.example），详见 docs/DEVELOPMENT.md" >&2
  exit 1
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
HOST="$RTERM_BUILD_HOST"
KEY="${RTERM_SSH_KEY:-$HOME/.ssh/id_ed25519}"
REMOTE="${RTERM_BUILD_DIR:-~/work/RusTerm}"
SSH=(ssh -i "$KEY" -o IdentitiesOnly=yes -o BatchMode=yes "$HOST")

echo "[1/3] sync workspace manifests + vendor/ + src-gpui/ + engine/ + crates/ -> $HOST:$REMOTE"
tar -C "$ROOT" --exclude=target -czf - \
  Cargo.toml Cargo.lock vendor resources src-gpui engine crates |
  "${SSH[@]}" "mkdir -p '$REMOTE' && tar -xzf - -C '$REMOTE'"

echo "[2/3] cargo build --release -p rus-term-engine $*"
"${SSH[@]}" "cd '$REMOTE' && cargo build --release -p rus-term-engine $*"

echo "[3/3] artifact"
"${SSH[@]}" "ls -la '$REMOTE/target/release/rus-term-engine'"
