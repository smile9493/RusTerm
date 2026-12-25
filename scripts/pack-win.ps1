# Pack RusTerm for Windows: NSIS installer + portable exe.
# Requires dist/rus-term-engine.exe (built on the LAN builder; this machine does not run cargo).
$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
$Engine = Join-Path $Root "dist\rus-term-engine.exe"
$AppDir = Join-Path $Root "app"

if (-not (Test-Path -LiteralPath $Engine)) {
  Write-Error "Missing dist/rus-term-engine.exe. Copy the Windows engine binary into dist/ before packing."
  exit 1
}

Push-Location $AppDir
try {
  npm run build
  if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
  }

  npx electron-builder --win nsis portable
  if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
  }
}
finally {
  Pop-Location
}

Write-Host "Packed artifacts are in app/release/"
