#!/usr/bin/env bash
# 一键：同步 engine 到构建机编译 → 同步 tests/e2e → 在构建机上跑 E2E（本机不装 Rust）
# 可选环境变量 TEST_SSH_PW 传入口令可额外测口令认证；不传则只测密钥认证。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
HOST="${RTERM_BUILD_HOST:-root@192.168.2.227}"
KEY="${RTERM_SSH_KEY:-$HOME/.ssh/rterm_1panel}"
REMOTE="${RTERM_BUILD_DIR:-/root/work/RusTerm}"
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
