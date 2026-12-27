# 安装/检查本机 MSVC C++ Build Tools 与 Rust MSVC 工具链（原生 GPUI 版本构建前置）
# 用法：
#   powershell -ExecutionPolicy Bypass -File scripts/setup-msvc.ps1
#   powershell -ExecutionPolicy Bypass -File scripts/setup-msvc.ps1 -CheckOnly
param(
  [switch]$CheckOnly,
  [string]$Toolchain = "1.101.0"
)

$ErrorActionPreference = "Stop"

function Find-VSInstallPath {
  $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
  if (-not (Test-Path -LiteralPath $vswhere)) { return $null }
  $path = & $vswhere -latest -products * -property installationPath
  if ($LASTEXITCODE -eq 0 -and $path) { return $path.Trim() }
  return $null
}

function Find-Fxc {
  $kits = Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin"
  if (-not (Test-Path -LiteralPath $kits)) { return $null }
  $found = Get-ChildItem -Path $kits -Recurse -Filter fxc.exe -ErrorAction SilentlyContinue |
    Where-Object { $_.FullName -match "\\x64\\fxc\.exe$" } |
    Sort-Object FullName -Descending |
    Select-Object -First 1
  if ($found) { return $found.FullName }
  return $null
}

function Assert-Toolchain {
  $vs = Find-VSInstallPath
  if (-not $vs) { throw "未找到 Visual Studio / MSVC Build Tools 安装路径" }
  $vcTools = Get-ChildItem (Join-Path $vs "VC\Tools\MSVC") -Directory -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending | Select-Object -First 1
  if (-not $vcTools) { throw "未找到 MSVC C++ 编译器目录 (VC\Tools\MSVC\*)" }
  $cl = Join-Path $vcTools.FullName "bin\Hostx64\x64\cl.exe"
  $link = Join-Path $vcTools.FullName "bin\Hostx64\x64\link.exe"
  foreach ($p in @($cl, $link)) {
    if (-not (Test-Path -LiteralPath $p)) { throw "缺少文件：$p" }
  }
  $fxc = Find-Fxc
  if (-not $fxc) { throw "未找到 Windows SDK fxc.exe（请确认已安装 Windows 10/11 SDK）" }

  $installed = & rustup toolchain list
  if (-not ($installed -match [regex]::Escape($Toolchain))) {
    throw "未安装 Rust toolchain $Toolchain"
  }

  Write-Host "MSVC cl.exe : $cl"
  Write-Host "MSVC link   : $link"
  Write-Host "fxc.exe     : $fxc"
  Write-Host "Rust MSVC   : 已安装 $Toolchain"
}

if ($CheckOnly) {
  Assert-Toolchain
  exit 0
}

# 1. Rust toolchain（无需管理员权限）
& rustup toolchain install $Toolchain --profile default --component rustfmt,clippy
if ($LASTEXITCODE -ne 0) { throw "rustup 安装 $Toolchain 失败（exit $LASTEXITCODE）" }

# 2. Visual Studio 2022 Build Tools（需要管理员权限）
$existing = Find-VSInstallPath
$fxcNow = Find-Fxc
if ($existing -and $fxcNow) {
  Write-Host "检测到已安装 MSVC Build Tools 与 Windows SDK，跳过 Build Tools 安装：$existing"
} else {
  $work = Join-Path $env:TEMP "rusterm-msvc-setup"
  New-Item -ItemType Directory -Force -Path $work | Out-Null
  $bootstrapper = Join-Path $work "vs_buildtools.exe"
  Write-Host "下载 Visual Studio 2022 Build Tools 引导器..."
  Invoke-WebRequest -Uri "https://aka.ms/vs/17/release/vs_buildtools.exe" -OutFile $bootstrapper -UseBasicParsing

  $args = @(
    "--add", "Microsoft.VisualStudio.Workload.VCTools",
    "--add", "Microsoft.VisualStudio.Component.Windows11SDK.22621",
    "--includeRecommended",
    "--passive", "--norestart", "--wait"
  )

  $principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
  $isAdmin = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
  if ($isAdmin) {
    $proc = Start-Process -FilePath $bootstrapper -ArgumentList $args -Wait -PassThru
  } else {
    Write-Host "请求管理员权限以安装 MSVC Build Tools（请在 UAC 弹窗中点击「是」）..."
    $proc = Start-Process -FilePath $bootstrapper -ArgumentList $args -Verb RunAs -Wait -PassThru
  }

  if ($proc.ExitCode -notin @(0, 3010)) {
    throw "VS Build Tools 安装返回非零退出码：$($proc.ExitCode)"
  }
}

Assert-Toolchain
Write-Host "本机 MSVC + Rust 工具链准备完成。"
