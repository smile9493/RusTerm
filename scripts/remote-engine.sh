#!/usr/bin/env bash
# 在远程 Linux 构建机上启动 engine 并通过 SSH 隧道映射到本机同号端口（可选旧流程联调用）
# 用法: RTERM_BUILD_HOST=user@build.example scripts/remote-engine.sh（Ctrl-C 关闭隧道并停止远端 engine）
# 注意: known_hosts 与 privateKeyPath 均按构建机上的路径解析
set -euo pipefail

if [[ -z "${RTERM_BUILD_HOST:-}" ]]; then
  echo "error: 请先设置环境变量 RTERM_BUILD_HOST（如 user@build.example）" >&2
  exit 1
fi

HOST="$RTERM_BUILD_HOST"
KEY="${RTERM_SSH_KEY:-$HOME/.ssh/id_ed25519}"
REMOTE="${RTERM_BUILD_DIR:-~/work/RusTerm}"
BIN="$REMOTE/engine/target/release/rus-term-engine"
SSH_OPTS=(-i "$KEY" -o IdentitiesOnly=yes -o BatchMode=yes)
OUT=/tmp/rus-term-engine.out
LOG=/tmp/rus-term-engine.log

echo "[1/2] start engine on $HOST"
PORT=$(ssh "${SSH_OPTS[@]}" "$HOST" "
  pkill -x rus-term-engine || true
  rm -f $OUT
  nohup '$BIN' > $OUT 2> $LOG < /dev/null &
  for _ in \$(seq 50); do grep -q listening $OUT 2>/dev/null && break; sleep 0.1; done
  sed -n 's/.*\"port\":\([0-9]*\).*/\1/p' $OUT
")
TOKEN=$(ssh "${SSH_OPTS[@]}" "$HOST" "sed -n 's/.*\"token\":\"\([0-9a-f]*\)\".*/\1/p' $OUT")

if [[ -z "$PORT" ]]; then
  echo "engine failed to start; see $HOST:$LOG" >&2
  exit 1
fi

cleanup() {
  ssh "${SSH_OPTS[@]}" "$HOST" "pkill -x rus-term-engine || true"
  echo "remote engine stopped"
}
trap cleanup EXIT

echo "[2/2] tunnel 127.0.0.1:$PORT -> $HOST:127.0.0.1:$PORT"
echo "run: cd app && RUS_TERM_ENGINE_PORT=$PORT RUS_TERM_ENGINE_TOKEN=$TOKEN npm start"
ssh "${SSH_OPTS[@]}" -o ExitOnForwardFailure=yes -N -L "127.0.0.1:$PORT:127.0.0.1:$PORT" "$HOST"
