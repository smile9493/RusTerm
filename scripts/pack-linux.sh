#!/usr/bin/env bash
# 在 Linux 构建机 / CI 上打包 RusTerm：cargo build --release + electron-builder AppImage/deb。
# 产物输出到 app/release/；引擎放进包内 resources/rus-term-engine。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WITH_TEST_SSHD="${RUS_TERM_PACK_TEST_SSHD:-0}"

cd "$ROOT"
cargo build --release -p rus-term-engine
if [[ "$WITH_TEST_SSHD" == "1" ]]; then
  cargo build --release -p rus-term-core --features test-server --bin rus-term-test-sshd
fi

mkdir -p "$ROOT/dist"
cp -f "$ROOT/target/release/rus-term-engine" "$ROOT/dist/rus-term-engine"
chmod +x "$ROOT/dist/rus-term-engine"
if [[ -f "$ROOT/target/release/rus-term-test-sshd" ]]; then
  cp -f "$ROOT/target/release/rus-term-test-sshd" "$ROOT/dist/rus-term-test-sshd"
  chmod +x "$ROOT/dist/rus-term-test-sshd"
fi

cd "$ROOT/app"
if [[ ! -d node_modules ]]; then
  npm ci
fi
npm run build

export RUS_TERM_TARGET_OS=linux
export RUS_TERM_ENGINE_FILE="rus-term-engine"
# Linux AppImage/deb 需要 icon（若只有 icon.ico，electron-builder 会自动转换或回退默认图标）
npx electron-builder --linux AppImage deb --config electron-builder.config.cjs

echo "Linux artifacts are in $ROOT/app/release/"
