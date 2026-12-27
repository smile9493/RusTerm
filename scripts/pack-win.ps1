# Pack RusTerm for Windows: NSIS installer + portable exe.
# Builds rus-term-engine.exe from the root Cargo workspace into dist/ if cargo is available.
$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
$Engine = Join-Path $Root "dist\rus-term-engine.exe"
$AppDir = Join-Path $Root "app"

Push-Location $Root
try {
  cargo build --release -p rus-term-engine
  if ($LASTEXITCODE -eq 0) {
    New-Item -ItemType Directory -Force -Path (Join-Path $Root "dist") | Out-Null
    Copy-Item -Force (Join-Path $Root "target\release\rus-term-engine.exe") $Engine
  }
}
finally {
  Pop-Location
}

if (-not (Test-Path -LiteralPath $Engine)) {
  Write-Error "Missing dist/rus-term-engine.exe and cargo build failed. Run cargo build --release -p rus-term-engine first."
  exit 1
}

Push-Location $AppDir
try {
  npm run build
  if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
  }

  # 按平台指定 extraResources，避免 Linux 构建残留旧配置；Windows 打包显式传 exe 路径
  $env:RUS_TERM_ENGINE_FILE = "rus-term-engine.exe"
  npx electron-builder --win nsis portable --config electron-builder.config.cjs
  if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
  }
}
finally {
  Pop-Location
}

Write-Host "Packed artifacts are in app/release/"
