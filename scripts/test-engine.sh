#!/usr/bin/env bash
# 一键：同步 engine 到远程 Linux 构建机编译并跑 E2E（可选旧流程）
# 需先设置 RTERM_BUILD_HOST；可选 TEST_SSH_PW 传入口令测试口令认证。
set -euo pipefail

if [[ -z "${RTERM_BUILD_HOST:-}" ]]; then
  echo "error: 请先设置环境变量 RTERM_BUILD_HOST（如 user@build.example）" >&2
  exit 1
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
HOST="$RTERM_BUILD_HOST"
KEY="${RTERM_SSH_KEY:-$HOME/.ssh/id_ed25519}"
REMOTE="${RTERM_BUILD_DIR:-~/work/RusTerm}"
SSH=(ssh -i "$KEY" -o IdentitiesOnly=yes -o BatchMode=yes "$HOST")
SSH_ENV=()

if [[ -n "${TEST_SSH_PW:-}" ]]; then
  SSH_ENV=(env "TEST_SSH_PW=$TEST_SSH_PW")
fi

"$ROOT/scripts/build-engine.sh"

echo "== sync tests/e2e =="
tar -C "$ROOT" --exclude=__pycache__ -czf - tests/e2e | "${SSH[@]}" "mkdir -p '$REMOTE' && tar -xzf - -C '$REMOTE'"

echo "== run e2e on $HOST =="
"${SSH[@]}" "chmod +x '$REMOTE/tests/e2e/run.sh' && ${SSH_ENV[*]} '$REMOTE/tests/e2e/run.sh' '$REMOTE/engine/target/release/rus-term-engine'"
