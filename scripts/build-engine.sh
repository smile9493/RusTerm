#!/usr/bin/env bash
# 在 LAN 构建机上编译 engine（本机不装 Rust）
# 用法: scripts/build-engine.sh [cargo 额外参数...]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
HOST="${RTERM_BUILD_HOST:-root@192.168.2.227}"
KEY="${RTERM_SSH_KEY:-$HOME/.ssh/rterm_1panel}"
REMOTE="${RTERM_BUILD_DIR:-/root/work/RusTerm}"
SSH=(ssh -i "$KEY" -o IdentitiesOnly=yes -o BatchMode=yes "$HOST")

echo "[1/3] sync engine/ -> $HOST:$REMOTE"
tar -C "$ROOT" --exclude=target -czf - engine | "${SSH[@]}" "mkdir -p '$REMOTE' && tar -xzf - -C '$REMOTE'"

echo "[2/3] cargo build --release $*"
"${SSH[@]}" "cd '$REMOTE/engine' && cargo build --release $*"

echo "[3/3] artifact"
"${SSH[@]}" "ls -la '$REMOTE/engine/target/release/rus-term-engine'"
