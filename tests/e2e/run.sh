#!/usr/bin/env bash
# 在 Linux 测试机上执行引擎 E2E：用法 run.sh <engine-binary>
# 前提：本机 127.0.0.1:22 有 sshd；测试账号默认当前用户（可用 TEST_USER 覆盖）
set -euo pipefail

BIN="${1:?usage: run.sh <engine-binary>}"
TESTS_DIR="$(cd "$(dirname "$0")" && pwd)"

python3 "$TESTS_DIR/test_hostkey.py" "$BIN"
python3 "$TESTS_DIR/test_phase1.py" "$BIN"
python3 "$TESTS_DIR/test_stage3.py" "$BIN"
python3 "$TESTS_DIR/test_tmux_smoke.py" "$BIN"
