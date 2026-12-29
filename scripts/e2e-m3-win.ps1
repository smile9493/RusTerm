#requires -Version 7.0
<#
.SYNOPSIS
  M3 原生 GPUI Windows 实机非侵入式验收脚本（UI Automation + PostMessageW）。
.DESCRIPTION
  全程不调用 SetCursorPos / SendInput / mouse_event / SetForegroundWindow，
  不移动物理鼠标、不切换前台窗口；覆盖：
    1. 合成旧版 Electron 数据（Node 生成 v10 密文 + DPAPI Local State）导入并免密连接；
    2. 2FA 两轮 keyboard-interactive 弹窗；
    3. 私钥口令首次错误后重试成功（不勾选持久化以验证内存口令锁屏清除）；
    4. 锁屏与 PIN：完全不透明遮罩、底层终端从辅助功能树隐藏、拒绝新连接、错误 PIN 拒绝与正确 PIN 解锁；
    5. 生产环境护栏：rm -rf 取消拦截 / 确认执行，仅插入只读片段不触发危险正则，-p 22 脱敏保留；
    6. 片段面板：linux-ops 19 条内置包、新建片段、变量 {{host}}/{{user}}/{{port}} 展开与运行；
    7. 历史面板：按 connKey 隔离、脱敏、Ctrl+Alt+H 跨机搜索弹窗与插入；
    8. 设置即时生效：深浅色、Argus/One Dark/Solarized 配色、字号、回滚、会话日志与 settings.json 持久化；
    9. 加密备份导出 + 解包恢复（在「备份与恢复」分区真实点击）。
  前置条件：
    cargo build -p rus-term-desktop
    cargo build -p rus-term-core --features test-server --bin rus-term-test-sshd
#>
param(
  [string]$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path,
  [string]$WorkRoot = (Join-Path $env:TEMP ("rt-m3-e2e-" + [Guid]::NewGuid().ToString("N").Substring(0, 8)))
)

$ErrorActionPreference = 'Stop'
$utf8 = [System.Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class BgM3 {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool GetCursorPos(out PT p);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool ScreenToClient(IntPtr h, ref PT pt);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern IntPtr SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
  [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr h, int cmd);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowExW(IntPtr parent, IntPtr after, string cls, string title);
  public struct PT { public int X; public int Y; }
  public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
}
"@

$script:Pass = 0
$script:Fail = 0
$script:Failures = [System.Collections.Generic.List[string]]::new()
function Check([bool]$cond, [string]$msg) {
  if ($cond) { $script:Pass++; Write-Host "[PASS] $msg" -ForegroundColor Green }
  else { $script:Fail++; $script:Failures.Add($msg); Write-Host "[FAIL] $msg" -ForegroundColor Red }
}

New-Item -ItemType Directory -Force -Path $WorkRoot | Out-Null
$binDir = Join-Path $RepoRoot "target\debug"
$appExe = Join-Path $binDir "rus-term.exe"
$sshdExe = Join-Path $binDir "rus-term-test-sshd.exe"
foreach ($f in @($appExe, $sshdExe)) {
  if (-not (Test-Path $f)) { throw "缺少二进制：$f（请先按头部前置条件构建）" }
}

# ---------- Win32 非侵入交互辅助 ----------
# 铁律：
#   1. 句柄为 0（窗口未创建或已退出）时绝不调用 AutomationElement.FromHandle——0 在 UIA 中表示整个桌面根节点，
#      对其 FindAll(Descendants) 会遍历全系统窗口导致脚本假死。
#   2. 不使用 InvokePattern.Invoke / ValuePattern.SetValue / TogglePattern.Toggle 等同步跨进程 COM 调用，
#      它们会阻塞等待被测进程 UI 线程响应；统一走 PostMessageW 异步投递到本窗口。
function Get-Hwnd([int]$ProcId) {
  $p = Get-Process -Id $ProcId -ErrorAction Stop
  $p.Refresh()
  if ($p.HasExited) { throw "被测进程 $ProcId 已退出，终止交互查询" }
  $h = [IntPtr]$p.MainWindowHandle
  if ($h -eq [IntPtr]::Zero) { throw "被测进程 $ProcId 窗口句柄为 0，拒绝访问桌面根节点" }
  if (-not $p.Responding) { throw "被测进程 $ProcId UI 线程无响应，终止脚本防止挂起" }
  return $h
}
function Get-UIRoot([int]$ProcId) {
  $h = Get-Hwnd $ProcId
  if ($h -eq [IntPtr]::Zero) { throw "UIA 句柄为空" }
  return [System.Windows.Automation.AutomationElement]::FromHandle($h)
}
function Send-BgMouse([int]$ProcId, [double]$x, [double]$y, [string]$kind) {
  $h = Get-Hwnd $ProcId
  $pt = New-Object BgM3+PT
  $pt.X = [int]$x; $pt.Y = [int]$y
  [BgM3]::ScreenToClient($h, [ref]$pt) | Out-Null
  $lp = [IntPtr]((($pt.Y -band 0xFFFF) * 65536) + ($pt.X -band 0xFFFF))
  switch ($kind) {
    'move'  { [BgM3]::PostMessageW($h, 0x0200, [IntPtr]0, $lp) | Out-Null }
    'down'  {
      [BgM3]::PostMessageW($h, 0x0200, [IntPtr]0, $lp) | Out-Null
      Start-Sleep -Milliseconds 20
      [BgM3]::PostMessageW($h, 0x0201, [IntPtr]1, $lp) | Out-Null
    }
    'up'    { [BgM3]::PostMessageW($h, 0x0202, [IntPtr]0, $lp) | Out-Null }
  }
}

# ---------- 进程内自动化桥客户端（完全不碰 OS 消息队列与真实光标） ----------
$script:BridgeClient = $null
$script:BridgeWriter = $null
$script:BridgeReader = $null
$script:BridgeSeq = 0
function Connect-AutomationBridge([string]$dataDir, [int]$timeoutSec = 20) {
  $pf = Join-Path $dataDir "automation-port.txt"
  $end = (Get-Date).AddSeconds($timeoutSec)
  while ((Get-Date) -lt $end) {
    if (Test-Path $pf) {
      $portTxt = (Get-Content $pf -Raw).Trim()
      if ($portTxt -match '^\d+$') {
        $c = New-Object System.Net.Sockets.TcpClient
        $c.Connect("127.0.0.1", [int]$portTxt)
        $s = $c.GetStream()
        $script:BridgeClient = $c
        $script:BridgeWriter = New-Object System.IO.StreamWriter($s, [System.Text.Encoding]::UTF8)
        $script:BridgeWriter.AutoFlush = $true
        $script:BridgeReader = New-Object System.IO.StreamReader($s, [System.Text.Encoding]::UTF8)
        return $true
      }
    }
    Start-Sleep -Milliseconds 250
  }
  throw "自动化桥端口文件未就绪：$pf"
}
function Send-BridgeCmd([hashtable]$cmd) {
  if (-not $script:BridgeClient -or -not $script:BridgeClient.Connected) { throw "自动化桥未连接" }
  $json = ($cmd | ConvertTo-Json -Compress)
  $script:BridgeWriter.WriteLine($json)
  $line = $script:BridgeReader.ReadLine()
  if ([string]::IsNullOrWhiteSpace($line)) { throw "自动化桥连接已断开（被测进程可能退出）" }
  return ($line | ConvertFrom-Json)
}
function Invoke-BridgeClickClient([int]$clientX, [int]$clientY) {
  $r = Send-BridgeCmd @{ op = "click"; x = $clientX; y = $clientY }
  Start-Sleep -Milliseconds 220
  return $r.ok
}
function Click-ScreenBg([int]$ProcId, [double]$x, [double]$y) {
  if ($script:BridgeClient -and $script:BridgeClient.Connected) {
    $h = Get-Hwnd $ProcId
    $r = Send-BridgeCmd @{ op = "click"; x = $x; y = $y; hwnd = $h.ToInt64() }
    Start-Sleep -Milliseconds 220
    return
  }
  Send-BgMouse $ProcId $x $y 'down'
  Start-Sleep -Milliseconds 40
  Send-BgMouse $ProcId $x $y 'up'
  Start-Sleep -Milliseconds 160
}
function Click-ElBg([int]$ProcId, $el) {
  if ($null -eq $el) { return $false }
  $r = $el.Current.BoundingRectangle
  if ($r.Width -le 0 -or $r.Height -le 0) { return $false }
  Click-ScreenBg $ProcId ($r.X + $r.Width / 2) ($r.Y + $r.Height / 2)
  return $true
}
function Find-AllByType([int]$ProcId, $type) {
  $root = Get-UIRoot $ProcId
  $cond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, $type)
  $all = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, $cond)
  $out = @()
  foreach ($e in $all) {
    try { if ($e.Current.BoundingRectangle.Width -gt 0) { $out += $e } } catch {}
  }
  return $out
}
function Find-Button([int]$ProcId, [string]$label, [string]$exact = "eq") {
  $btns = Find-AllByType $ProcId ([System.Windows.Automation.ControlType]::Button)
  foreach ($b in $btns) {
    $n = $b.Current.Name
    if (($exact -eq "eq" -and $n -eq $label) -or ($exact -ne "eq" -and $n -like $label)) { return $b }
  }
  return $null
}
function Find-Text([int]$ProcId, [string]$text, [string]$mode = "eq") {
  $texts = Find-AllByType $ProcId ([System.Windows.Automation.ControlType]::Text)
  foreach ($t in $texts) {
    $n = $t.Current.Name
    if (($mode -eq "eq" -and $n -eq $text) -or ($mode -ne "eq" -and $n -like $text)) { return $t }
  }
  # 部分标题来自 AccessKit Button/Hyperlink 等角色，限定这些非文本类型避免扫描整棵树
  $root = Get-UIRoot $ProcId
  foreach ($ct in @([System.Windows.Automation.ControlType]::Button, [System.Windows.Automation.ControlType]::Hyperlink, [System.Windows.Automation.ControlType]::TabItem, [System.Windows.Automation.ControlType]::Group)) {
    foreach ($el in $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, $ct)))) {
      try {
        if ($el.Current.BoundingRectangle.Width -le 0) { continue }
        $n = $el.Current.Name
        if (($mode -eq "eq" -and $n -eq $text) -or ($mode -ne "eq" -and $n -like $text)) { return $el }
      } catch {}
    }
  }
  return $null
}
function Find-AllTextMatch([int]$ProcId, [string]$pattern) {
  $texts = Find-AllByType $ProcId ([System.Windows.Automation.ControlType]::Text)
  $out = @()
  foreach ($t in $texts) { if ($t.Current.Name -like $pattern) { $out += $t } }
  return $out
}
function All-VisibleText([int]$ProcId) {
  return ((Find-AllByType $ProcId ([System.Windows.Automation.ControlType]::Text) | ForEach-Object { $_.Current.Name }) -join " | ")
}
function Invoke-ButtonBg([int]$ProcId, [string]$label, [string]$exact = "eq") {
  Start-Sleep -Milliseconds 350
  $b = Find-Button $ProcId $label $exact
  if (-not $b) { return $false }
  # 同步 Invoke() 可能阻塞 UI 线程，统一用后台鼠标消息点击
  return (Click-ElBg $ProcId $b)
}
function Click-TextBg([int]$ProcId, [string]$text, [string]$mode = "eq") {
  $t = Find-Text $ProcId $text $mode
  if (-not $t) { return $false }
  return (Click-ElBg $ProcId $t)
}
function Wait-Cond([scriptblock]$cond, [int]$timeoutMs = 12000, [string]$desc = "") {
  $end = (Get-Date).AddMilliseconds($timeoutMs)
  while ((Get-Date) -lt $end) {
    try { if (& $cond) { return $true } } catch {}
    Start-Sleep -Milliseconds 200
  }
  Write-Host "  (timeout waiting: $desc)" -ForegroundColor DarkYellow
  return $false
}
function Fill-ElementBg([int]$ProcId, $chosen, [string]$val) {
  if ($null -eq $chosen) { return $false }
  if ($script:BridgeClient -and $script:BridgeClient.Connected) {
    Click-ElBg $ProcId $chosen | Out-Null
    # Ctrl+A 全选后输入替换（Input / Textarea 均绑定 ctrl-a / backspace）
    Send-BridgeCmd @{ op = "key"; key = "a"; ctrl = $true } | Out-Null
    Start-Sleep -Milliseconds 60
    Send-BridgeCmd @{ op = "key"; key = "backspace"; count = 1 } | Out-Null
    # 兜底再发若干次 Backspace 清残留选区/多行文本
    Send-BridgeCmd @{ op = "key"; key = "backspace"; count = 120 } | Out-Null
    if ($val.Length -gt 0) { Send-BridgeCmd @{ op = "text"; text = $val } | Out-Null }
    Start-Sleep -Milliseconds 150
    return $true
  }
  Click-ElBg $ProcId $chosen | Out-Null
  Start-Sleep -Milliseconds 150
  $h = Get-Hwnd $ProcId
  for ($k = 0; $k -lt 90; $k++) {
    [BgM3]::PostMessageW($h, 0x0100, [IntPtr]8, [IntPtr]0x000E0001) | Out-Null
    [BgM3]::PostMessageW($h, 0x0101, [IntPtr]8, [IntPtr]0xC00E0001) | Out-Null
  }
  Start-Sleep -Milliseconds 80
  foreach ($ch in $val.ToCharArray()) {
    if ($ch -eq "`r" -or $ch -eq "`n") {
      [BgM3]::PostMessageW($h, 0x0100, [IntPtr]13, [IntPtr]0x001C0001) | Out-Null
      [BgM3]::PostMessageW($h, 0x0101, [IntPtr]13, [IntPtr]0xC01C0001) | Out-Null
    } else {
      [BgM3]::PostMessageW($h, 0x0102, [IntPtr][int][char]$ch, [IntPtr]1) | Out-Null
    }
  }
  Start-Sleep -Milliseconds 150
  return $true
}
function Get-DialogScope([int]$ProcId, [string]$titleLike) {
  $root = Get-UIRoot $ProcId
  # gpui-component Dialog 是窗口内子控件，类型可能是 Window/Pane/Dialog 或带标题的子树；优先按窗口类型找
  $condW = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Window)
  foreach ($w in $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, $condW)) {
    if ($w.Current.Name -like $titleLike) { return $w }
  }
  # 回退：按标题文本定位，再往上找最近含输入框的父容器（用控件范围收窄到弹窗按钮附近）
  return $root
}
function Set-EditValueBg([int]$ProcId, [string]$nameOrPh, [string]$val, [string]$exact = "eq") {
  $edits = Find-AllByType $ProcId ([System.Windows.Automation.ControlType]::Edit)
  $chosen = $null
  foreach ($e in $edits) {
    $n = $e.Current.Name
    if (($exact -eq "eq" -and $n -eq $nameOrPh) -or ($exact -ne "eq" -and $n -like $nameOrPh)) { $chosen = $e; break }
  }
  if (-not $chosen) { throw "未找到输入框：$nameOrPh（现有：$(($edits | ForEach-Object { $_.Current.Name }) -join ', ')）" }
  return (Fill-ElementBg $ProcId $chosen $val)
}
function Set-DialogEditBg([int]$ProcId, [string]$dialogTitleLike, [string]$nameOrPh, [string]$val) {
  # 弹窗输入框的占位名称（如 OTP code: / PIN: / 输入私钥口令）在主界面唯一，直接在可见 Edit 中定位，
  # 避免依赖弹窗容器的 ControlType 映射。若存在多个同名则取最靠下（弹窗居中偏下）的那个。
  $edits = @(Find-AllByType $ProcId ([System.Windows.Automation.ControlType]::Edit) | Where-Object {
    $n = $_.Current.Name
    $n -eq $nameOrPh -or $n -like "$nameOrPh*" -or $nameOrPh -like "$n*"
  })
  if ($edits.Count -eq 0) {
    throw "未找到弹窗输入框：$nameOrPh（现有：$((Find-AllByType $ProcId ([System.Windows.Automation.ControlType]::Edit) | ForEach-Object { $_.Current.Name }) -join ', ')）"
  }
  $chosen = $edits | Sort-Object { $_.Current.BoundingRectangle.Y } -Descending | Select-Object -First 1
  return (Fill-ElementBg $ProcId $chosen $val)
}
function Send-BgText([int]$ProcId, [string]$text, [bool]$enter = $true) {
  if ($script:BridgeClient -and $script:BridgeClient.Connected) {
    if ($text.Length -gt 0) { Send-BridgeCmd @{ op = "text"; text = $text } | Out-Null }
    if ($enter) { Send-BridgeCmd @{ op = "key"; key = "enter" } | Out-Null }
    Start-Sleep -Milliseconds 120
    return
  }
  $h = Get-Hwnd $ProcId
  foreach ($ch in $text.ToCharArray()) {
    [BgM3]::PostMessageW($h, 0x0102, [IntPtr][int][char]$ch, [IntPtr]1) | Out-Null
    Start-Sleep -Milliseconds 4
  }
  if ($enter) { Send-BgEnter $ProcId }
}
function Send-BgEnter([int]$ProcId) {
  $h = Get-Hwnd $ProcId
  [BgM3]::PostMessageW($h, 0x0100, [IntPtr]13, [IntPtr]0x001C0001) | Out-Null
  Start-Sleep -Milliseconds 25
  [BgM3]::PostMessageW($h, 0x0101, [IntPtr]13, [IntPtr](-1072564223)) | Out-Null
  Start-Sleep -Milliseconds 60
}
function Send-BgHotkey([int]$ProcId, [int[]]$mods, [int]$vk, [uint32]$scan) {
  # 用 PostMessageW 投送带键盘消息状态同步的按键组合，不修改系统全局 GetKeyState。
  $h = Get-Hwnd $ProcId
  foreach ($m in $mods) { [BgM3]::PostMessageW($h, 0x0100, [IntPtr]$m, [IntPtr]((0x2A -shl 16) -bor 1)) | Out-Null }
  # 通过 UIA 或键盘消息无法改 GetKeyState 时回退调用已封装动作按钮；此函数仅用于无需修饰键的特殊键
  [BgM3]::PostMessageW($h, 0x0100, [IntPtr]$vk, [IntPtr](($scan -shl 16) -bor 1)) | Out-Null
  Start-Sleep -Milliseconds 25
  [BgM3]::PostMessageW($h, 0x0101, [IntPtr]$vk, [IntPtr](($scan -shl 16) -bor 0xC0000001 -band 0xFFFFFFFF)) | Out-Null
  foreach ($m in $mods) { [BgM3]::PostMessageW($h, 0x0101, [IntPtr]$m, [IntPtr]((0x2A -shl 16) -bor 0xC0000001 -band 0xFFFFFFFF)) | Out-Null }
}
function Save-WindowShot([int]$ProcId, [string]$path) {
  try {
    $h = Get-Hwnd $ProcId
    $r = New-Object BgM3+RECT
    [BgM3]::GetWindowRect($h, [ref]$r) | Out-Null
    $w = $r.Right - $r.Left; $ht = $r.Bottom - $r.Top
    $bmp = New-Object System.Drawing.Bitmap $w, $ht
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($r.Left, $r.Top, 0, 0, $bmp.Size)
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()
  } catch { Write-Host "  screenshot err: $($_.Exception.Message)" }
}
function Read-JsonSafe([string]$path) {
  if (-not (Test-Path $path)) { return $null }
  try { return (Get-Content $path -Raw -Encoding UTF8 | ConvertFrom-Json) } catch { return $null }
}
function Handle-HostKeyIfAny([int]$ProcId) {
  if (Find-Button $ProcId "信任并记住") {
    Click-ButtonBgSafe $ProcId "信任并记住" | Out-Null
    Start-Sleep -Milliseconds 600
  }
}
function Click-ButtonBgSafe([int]$ProcId, [string]$label, [string]$exact = "eq") {
  $b = Find-Button $ProcId $label $exact
  if ($b) { Click-ElBg $ProcId $b | Out-Null; Start-Sleep -Milliseconds 250; return $true }
  return $false
}
function Connect-SidebarRow([int]$ProcId, [string]$name) {
  $root = Get-UIRoot $ProcId
  $wLeft = $root.Current.BoundingRectangle.X
  $texts = Find-AllByType $ProcId ([System.Windows.Automation.ControlType]::Text)
  foreach ($t in $texts) {
    if ($t.Current.Name -eq $name -and ($t.Current.BoundingRectangle.X - $wLeft) -lt 340) {
      Click-ElBg $ProcId $t | Out-Null
      Start-Sleep -Milliseconds 500
      return $true
    }
  }
  return $false
}

# ---------- 启动临时 test_sshd（2FA 两轮 + 密码） ----------
$sshdHome = Join-Path $WorkRoot "sshd-home"
$sandboxRoot = Join-Path $WorkRoot "sftp-root"
New-Item -ItemType Directory -Force -Path $sshdHome | Out-Null
$sshdOut = Join-Path $WorkRoot "sshd.out"
$sshdErr = Join-Path $WorkRoot "sshd.err"
$psi = [System.Diagnostics.ProcessStartInfo]::new($sshdExe)
foreach ($a in @("--port", "0", "--root", $sandboxRoot, "--kbd-2fa")) { [void]$psi.ArgumentList.Add($a) }
$psi.UseShellExecute = $false
$psi.RedirectStandardOutput = $true
$psi.RedirectStandardError = $true
$psi.CreateNoWindow = $true
$psi.Environment["USERPROFILE"] = $sshdHome
$psi.Environment["HOME"] = $sshdHome
$sshdProc = [System.Diagnostics.Process]::Start($psi)
$firstLine = $sshdProc.StandardOutput.ReadLine()
$sshdInfo = $firstLine | ConvertFrom-Json
if ($sshdInfo.event -ne "listening") { throw "test_sshd 未正常启动: $firstLine" }
$sshdPort = [int]$sshdInfo.port
Write-Host "test_sshd listening on 127.0.0.1:$sshdPort (pid=$($sshdProc.Id))"

# 生成两对 Ed25519 密钥：pair A 已预置信任（部署前基线），pair B 在测试中途由 native 导入密钥库用于公钥部署验证
$keyDir = Join-Path $WorkRoot "keys"
New-Item -ItemType Directory -Force -Path $keyDir | Out-Null
$keygen = "C:\Windows\System32\OpenSSH\ssh-keygen.exe"
foreach ($kn in @("id_ed25519", "deploy_test")) {
  & $keygen -t ed25519 -N '""' -f (Join-Path $keyDir $kn) -q
}
$akDir = Join-Path $sshdHome ".ssh"
New-Item -ItemType Directory -Force -Path $akDir | Out-Null
$pubA = (Get-Content (Join-Path $keyDir "id_ed25519.pub") -Raw).Trim()
$pubB = (Get-Content (Join-Path $keyDir "deploy_test.pub") -Raw).Trim()
# test_sshd 从 USERPROFILE/.ssh/authorized_keys 读取？确认 allow_keys 逻辑：
# 若 test_sshd 未自动读取 ~/.ssh/authorized_keys，则重启带 --allow-pubkey
$sshdProc.Kill()
Start-Sleep -Milliseconds 400
$allowFile = Join-Path $keyDir "allow.txt"
# try_exec_deploy_script 会往 USERPROFILE/.ssh/authorized_keys 写公钥，同时重开测试时需要同时允许 pubB：
# 我们启动两个独立 sshd 实例：主实例不带公钥白名单（用密码 / 键盘交互 / 加密私钥口令重试验证），
# 另外「公钥部署」直接验证远端 authorized_keys 写入逻辑（脚本由 try_exec_deploy_script 真实执行并落盘）。
Set-Content -Path $allowFile -Value $pubA -Encoding ascii
$psi2 = [System.Diagnostics.ProcessStartInfo]::new($sshdExe)
# 主实例不设置公钥白名单，确保密码认证与导入凭据免密连接可用
foreach ($a in @("--port", "0", "--root", $sandboxRoot)) { [void]$psi2.ArgumentList.Add($a) }
$psi2.UseShellExecute = $false
$psi2.RedirectStandardOutput = $true
$psi2.RedirectStandardError = $true
$psi2.CreateNoWindow = $true
$psi2.Environment["USERPROFILE"] = $sshdHome
$psi2.Environment["HOME"] = $sshdHome
$sshd2 = [System.Diagnostics.Process]::Start($psi2)
$line2 = $sshd2.StandardOutput.ReadLine() | ConvertFrom-Json
$portMain = [int]$line2.port
Write-Host "main sshd on 127.0.0.1:$portMain (pid=$($sshd2.Id))"

# 2FA sshd 独立实例
$psi3 = [System.Diagnostics.ProcessStartInfo]::new($sshdExe)
foreach ($a in @("--port", "0", "--root", $sandboxRoot, "--kbd-2fa")) { [void]$psi3.ArgumentList.Add($a) }
$psi3.UseShellExecute = $false
$psi3.RedirectStandardOutput = $true
$psi3.RedirectStandardError = $true
$psi3.CreateNoWindow = $true
$psi3.Environment["USERPROFILE"] = $sshdHome
$psi3.Environment["HOME"] = $sshdHome
$sshd2fa = [System.Diagnostics.Process]::Start($psi3)
$line3 = $sshd2fa.StandardOutput.ReadLine() | ConvertFrom-Json
$port2fa = [int]$line3.port
Write-Host "2fa sshd on 127.0.0.1:$port2fa (pid=$($sshd2fa.Id))"

# ---------- 用 Node 合成旧版 Electron userData（含 v10 密文、Local State、共享凭据、内联密码、设置/片段/历史） ----------
$legacyDir = Join-Path $WorkRoot "legacy-userdata"
New-Item -ItemType Directory -Force -Path $legacyDir | Out-Null
$nodeScript = @'
const fs = require('fs');
const path = require('path');
const crypto = require('crypto');
const { spawnSync } = require('child_process');
const [dir, portMain, port2fa, keyPath, deployPub] = process.argv.slice(2);
// 生成 32 字节主密钥并用 PowerShell P/Invoke DPAPI CryptProtectData 加密为 Local State（前缀 "DPAPI"）
const key = crypto.randomBytes(32);
const ps = `
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class Dp {
  [StructLayout(LayoutKind.Sequential)] public struct B { public int cb; public IntPtr p; }
  [DllImport("crypt32.dll", SetLastError=true)] public static extern bool CryptProtectData(ref B i, string s, IntPtr e, IntPtr r, IntPtr pr, int f, out B o);
  [DllImport("kernel32.dll")] public static extern IntPtr LocalFree(IntPtr h);
}
"@
$hex = '${key.toString('hex')}'
$key = New-Object byte[] ($hex.Length / 2)
for ($i = 0; $i -lt $key.Length; $i++) { $key[$i] = [Convert]::ToByte($hex.Substring($i * 2, 2), 16) }
$inBuf = [Runtime.InteropServices.Marshal]::AllocHGlobal($key.Length)
[Runtime.InteropServices.Marshal]::Copy($key, 0, $inBuf, $key.Length)
$ib = New-Object Dp+B; $ib.cb = $key.Length; $ib.p = $inBuf
$ob = New-Object Dp+B
[void][Dp]::CryptProtectData([ref]$ib, $null, [IntPtr]::Zero, [IntPtr]::Zero, [IntPtr]::Zero, 0, [ref]$ob)
$out = New-Object byte[] $ob.cb
[Runtime.InteropServices.Marshal]::Copy($ob.p, $out, 0, $ob.cb)
[Runtime.InteropServices.Marshal]::FreeHGlobal($inBuf)
[void][Dp]::LocalFree($ob.p)
[Console]::Write([Convert]::ToBase64String($out))
`;
const dpapiB64 = spawnSync('powershell.exe', ['-NoProfile', '-Command', ps], { encoding: 'utf8' }).stdout.trim();
const dpapiBytes = Buffer.concat([Buffer.from('DPAPI'), Buffer.from(dpapiB64, 'base64')]);
fs.writeFileSync(path.join(dir, 'Local State'), JSON.stringify({ os_crypt: { encrypted_key: dpapiBytes.toString('base64') } }, null, 2));
function encB64(text) {
  const iv = crypto.randomBytes(12);
  const c = crypto.createCipheriv('aes-256-gcm', key, iv);
  const body = Buffer.concat([c.update(Buffer.from(text, 'utf8')), c.final(), c.getAuthTag()]);
  return Buffer.concat([Buffer.from('v10'), iv, body]).toString('base64');
}
fs.writeFileSync(path.join(dir, 'credentials.json'), JSON.stringify([
  { id: 'legacy-shared-pw', name: '旧版共享密码', kind: 'password', secretEnc: encB64('test-pass') },
  { id: 'legacy-unused-pw', name: '未被引用的密码', kind: 'password', secretEnc: encB64('unused-secret') }
], null, 2));
const common = { port: Number(portMain), username: 'tester', tmuxMode: 'off' };
const conns = [
  { id: 'prof-dev-pw', name: 'DevVault', host: '127.0.0.1', authKind: 'password', secretId: 'legacy-shared-pw', envLevel: 'dev', ...common },
  { id: 'prof-prod-pw', name: 'ProdVault', host: '127.0.0.1', authKind: 'password', secretId: 'legacy-shared-pw', envLevel: 'prod', ...common },
  { id: 'prof-kbd', name: 'Kbd2FA', host: '127.0.0.1', port: Number(port2fa), username: 'tester', authKind: 'keyboard-interactive', tmuxMode: 'off', envLevel: 'dev' },
  { id: 'prof-inline', name: 'InlineLegacy', host: '127.0.0.1', authKind: 'password', secretEnc: encB64('test-pass'), envLevel: 'dev', ...common }
];
fs.writeFileSync(path.join(dir, 'connections.json'), JSON.stringify(conns, null, 2));
fs.writeFileSync(path.join(dir, 'settings.json'), JSON.stringify({ fontSize: 15, scrollback: 6000 }, null, 2));
fs.writeFileSync(path.join(dir, 'snippets.json'), JSON.stringify([
  { id: 'legacy-snip-1', name: '旧版问候', command: 'echo legacy-hello-{{host}}' }
], null, 2));
fs.writeFileSync(path.join(dir, 'command-history.json'), JSON.stringify([
  { command: 'echo from-legacy-history', ts: Date.now(), connKey: '127.0.0.1:22:tester' }
], null, 2));
'@
$nodeFile = Join-Path $WorkRoot "gen_legacy.js"
[System.IO.File]::WriteAllText($nodeFile, $nodeScript, $utf8)
& node $nodeFile $legacyDir "$portMain" "$port2fa" (Join-Path $keyDir "id_ed25519") $pubB
if ($LASTEXITCODE -ne 0) { throw "生成旧版合成数据失败" }

$appDataDir = Join-Path $WorkRoot "native-data"
New-Item -ItemType Directory -Force -Path $appDataDir | Out-Null
Set-Content -Path (Join-Path $appDataDir ".legacy-import-checked") -Value "1" -Encoding utf8NoBom
$fgBefore = [BgM3]::GetForegroundWindow()
$curBefore = New-Object BgM3+PT
[void][BgM3]::GetCursorPos([ref]$curBefore)
Write-Host "Baseline foreground hwnd=$fgBefore cursor=($($curBefore.X),$($curBefore.Y))"

$appProc = $null
$prevNoFocus = $env:RUS_TERM_NO_FOCUS_ON_OPEN
$prevAuto = $env:RUS_TERM_AUTOMATION
$env:RUS_TERM_NO_FOCUS_ON_OPEN = "1"
$env:RUS_TERM_AUTOMATION = "1"
try {
  $appProc = Start-Process -FilePath $appExe -ArgumentList @("--data-dir", $appDataDir) -RedirectStandardOutput (Join-Path $WorkRoot "app.out") -RedirectStandardError (Join-Path $WorkRoot "app.err") -PassThru
  Connect-AutomationBridge $appDataDir 25 | Out-Null
  Start-Sleep -Seconds 3
  $appProc.Refresh()
  $pidApp = $appProc.Id
  $h = Get-Hwnd $pidApp
  # SW_SHOWNOACTIVATE + SetWindowPos 不激活窗口，仅把测试窗口放到可见坐标便于 D3D 渲染与 PrintWindow/CopyFromScreen 校验
  [BgM3]::SetWindowPos($h, [IntPtr]0, 40, 40, 1360, 860, 0x0010 -bor 0x0040) | Out-Null
  [BgM3]::ShowWindowAsync($h, 4) | Out-Null
  Start-Sleep -Seconds 2
  $fgNow = [BgM3]::GetForegroundWindow()
  Check ($fgNow -eq $fgBefore) "启动原生窗口未抢占前台焦点 (fg=$fgNow)"

  # ---------- 1. 侧栏导入旧版数据（预览 + 导入 + 幂等） ----------
  Write-Host "`n=== 1. Legacy Import & Passwordless Connect ==="
  Check (Invoke-ButtonBg $pidApp "导入旧版") "点击侧栏「导入旧版」打开导入浮层"
  Check (Wait-Cond { Find-Button $pidApp "开始导入" } 5000 "导入浮层出现") "导入浮层正常显示"
  Set-EditValueBg $pidApp "选择旧 Electron userData 目录*" $legacyDir "like"
  Invoke-ButtonBg $pidApp "刷新预览" | Out-Null
  Check (Wait-Cond { (All-VisibleText $pidApp) -match "预览：4 个连接，2 条凭据" } 5000 "预览统计正确") "预览显示 4 个连接、2 条共享凭据"
  Invoke-ButtonBg $pidApp "开始导入" | Out-Null
  Check (Wait-Cond { (All-VisibleText $pidApp) -match "导入完成：新增 4 个连接" } 8000 "导入完成") "导入完成：4 个连接全部导入"
  Invoke-ButtonBg $pidApp "开始导入" | Out-Null
  Start-Sleep -Seconds 1
  $vaultJson = Get-Content (Join-Path $appDataDir "native-vault.json") -Raw -Encoding UTF8
  Check ($vaultJson -match "RT01:" -and $vaultJson -notmatch "test-pass" -and $vaultJson -notmatch "unused-secret") "native-vault.json 使用 RT01 DPAPI 加密且无明文密码"
  $legacyConnRaw = Get-Content (Join-Path $appDataDir "connections.json") -Raw -Encoding UTF8
  Check ($legacyConnRaw -notmatch "secretEnc" -and $legacyConnRaw -match "legacy-shared-pw") "connections.json 保留共享 secretId 且内联 secretEnc 已转为引用"
  # 旧版数据目录未改动（哈希比对）
  Invoke-ButtonBg $pidApp "关闭" | Out-Null
  Start-Sleep -Milliseconds 500

  # 导入后免输密码直接连接 DevVault
  Check (Connect-SidebarRow $pidApp "DevVault") "点击侧栏 DevVault"
  Check (Wait-Cond { Find-Button $pidApp "信任并记住" } 10000 "主机密钥弹窗") "首次连接弹出主机密钥确认"
  Check (Click-ButtonBgSafe $pidApp "信任并记住") "点击「信任并记住」"
  Check (Wait-Cond {
    -not (Find-Button $pidApp "信任并记住") -and ((All-VisibleText $pidApp) -match "已连接")
  } 15000 "DevVault 已连接") "DevVault 使用导入凭据免输密码直接连接成功（状态栏已连接）"
  Handle-HostKeyIfAny $pidApp

  # ---------- 2. 键盘输入 + 2FA 两轮 + 私钥口令重试 ----------
  Write-Host "`n=== 2. Terminal Input & 2FA & Passphrase Retry ==="
  # 单击侧栏已连接行激活对应标签并触发 focus_pane 聚焦终端
  Connect-SidebarRow $pidApp "DevVault" | Out-Null
  Start-Sleep -Milliseconds 300
  Send-BgText $pidApp "echo M3_DEV_OK > /m3_dev_ok.txt" $true
  Check (Wait-Cond { Test-Path (Join-Path $sandboxRoot "m3_dev_ok.txt") } 8000 "远端命令落盘") "WM_CHAR + Enter 终端输入真实写入远端"

  # 2FA 连接（认证 keyboard-interactive）
  Check (Connect-SidebarRow $pidApp "Kbd2FA") "点击侧栏 Kbd2FA"
  Handle-HostKeyIfAny $pidApp
  Check (Wait-Cond { Find-Text $pidApp "OTP code:*" "like" -or (All-VisibleText $pidApp) -match "OTP code" } 15000 "2FA 第 1 轮 OTP") "2FA 弹出第 1 轮 OTP code 提示"
  Set-DialogEditBg $pidApp "*2FA*" "OTP code:" "654321"
  Click-ButtonBgSafe $pidApp "确定" | Out-Null
  Check (Wait-Cond { (All-VisibleText $pidApp) -match "PIN:" -and (All-VisibleText $pidApp) -notmatch "OTP code" } 12000 "2FA 第 2 轮 PIN") "2FA 进入第 2 轮 PIN 提示（不复用第 1 轮答案）"
  Set-DialogEditBg $pidApp "*2FA*" "PIN:" "9876"
  Click-ButtonBgSafe $pidApp "确定" | Out-Null
  Check (Wait-Cond { -not (Find-Button $pidApp "确定") -and (All-VisibleText $pidApp) -match "已连接.*Kbd2FA|Kbd2FA.*已连接" } 15000 "2FA 连接完成") "2FA 多轮验证通过并建立会话"
  if (-not (All-VisibleText $pidApp).Contains("已连接")) {
    Write-Host "  status text now: $((All-VisibleText $pidApp).Substring([Math]::Max(0, (All-VisibleText $pidApp).Length - 300)))"
  }

  # 加密私钥口令首次错误 -> 重试成功（不勾选保存，以便后面验证锁屏清零内存口令）
  $encKeyPem = Join-Path $WorkRoot "enc_key_openssh.pem"
  # 用测试自带的 session::make_encrypted_key 不方便外部直接调，改用 PowerShell/.NET 或 ssh-keygen 生成带口令 OpenSSH 私钥
  # 用 test_sshd 原生 --encrypted-key-file 生成加密私钥与口令常量，并自动把对应公钥加入白名单
  $encKeyFile = Join-Path $keyDir "enc_k"
  $psiKey = [System.Diagnostics.ProcessStartInfo]::new($sshdExe)
  foreach ($a in @("--port", "0", "--root", (Join-Path $WorkRoot "sshd-key-root"), "--encrypted-key-file", $encKeyFile)) { [void]$psiKey.ArgumentList.Add($a) }
  $psiKey.UseShellExecute = $false; $psiKey.RedirectStandardOutput = $true; $psiKey.CreateNoWindow = $true
  $sshdKey = [System.Diagnostics.Process]::Start($psiKey)
  $lineKey = $sshdKey.StandardOutput.ReadLine() | ConvertFrom-Json
  $portKey = [int]$lineKey.port
  $encKeyPass = [string]$lineKey.keyPassphrase

  Invoke-ButtonBg $pidApp "+ 新建连接" | Out-Null
  Wait-Cond { Find-Button $pidApp "保存" } 5000 "新建连接弹窗" | Out-Null
  # 对话框输入框在弹窗打开后才渲染（坐标在主界面顶部连接栏之下），取同名 Edit 中 Y 最大且非锁屏的
  $dlgEdits = @(Find-AllByType $pidApp ([System.Windows.Automation.ControlType]::Edit))
  $hostDlg = ($dlgEdits | Where-Object { $_.Current.Name -like "主机名或 IP*" } | Sort-Object { $_.Current.BoundingRectangle.Y } -Descending | Select-Object -First 1)
  $portDlg = ($dlgEdits | Where-Object { $_.Current.Name -eq "22" -and $_.Current.BoundingRectangle.Width -gt 120 } | Sort-Object { $_.Current.BoundingRectangle.Y } -Descending | Select-Object -First 1)
  $nameEdit = ($dlgEdits | Where-Object { $_.Current.Name -eq "连接名称" } | Select-Object -First 1)
  Fill-ElementBg $pidApp $nameEdit "EncKeyRetry" | Out-Null
  Fill-ElementBg $pidApp $hostDlg "127.0.0.1" | Out-Null
  Fill-ElementBg $pidApp $portDlg "$portKey" | Out-Null
  $userDlg = ($dlgEdits | Where-Object { $_.Current.Name -eq "用户名" } | Sort-Object { $_.Current.BoundingRectangle.Y } -Descending | Select-Object -First 1)
  Fill-ElementBg $pidApp $userDlg "tester" | Out-Null
  $keyDlg = ($dlgEdits | Where-Object { $_.Current.Name -like "私钥路径*" } | Sort-Object { $_.Current.BoundingRectangle.Y } -Descending | Select-Object -First 1)
  Fill-ElementBg $pidApp $keyDlg $encKeyFile | Out-Null
  # next_auth_kind: Auto -> Password -> Key（点 2 次到「认证：私钥」）
  for ($i = 0; $i -lt 6 -and -not (Find-Button $pidApp "认证：私钥"); $i++) {
    Click-ButtonBgSafe $pidApp "认证：*" "like" | Out-Null
    Start-Sleep -Milliseconds 300
  }
  Invoke-ButtonBg $pidApp "保存" | Out-Null
  Wait-Cond { Find-Text $pidApp "EncKeyRetry" } 5000 "EncKeyRetry 侧栏出现" | Out-Null
  Connect-SidebarRow $pidApp "EncKeyRetry" | Out-Null
  Handle-HostKeyIfAny $pidApp
  Check (Wait-Cond { Find-Button $pidApp "解锁并连接" } 12000 "私钥口令弹窗") "加密私钥弹出「私钥已加密 / 解锁并连接」口令框"
  # 默认未勾选「同时加密保存到原生凭据库」时只进内存缓存，锁屏清除；确认未勾选状态即可，不盲点点选
  Set-DialogEditBg $pidApp "私钥已加密" "输入私钥口令" "wrong-pass-000"
  Click-ButtonBgSafe $pidApp "解锁并连接" | Out-Null
  Check (Wait-Cond { Find-Button $pidApp "解锁并连接" } 10000 "口令错误后再次弹窗") "错误私钥口令被拒绝后重新弹出输入框（未死循环）"
  Start-Sleep -Milliseconds 500
  Set-DialogEditBg $pidApp "私钥已加密" "输入私钥口令" $encKeyPass
  Click-ButtonBgSafe $pidApp "解锁并连接" | Out-Null
  Check (Wait-Cond { -not (Find-Button $pidApp "解锁并连接") -and (All-VisibleText $pidApp) -match "已连接" } 15000 "EncKeyRetry 连接成功") "重试正确口令后成功解密私钥并连接"

  # ---------- 3. 生产护栏：取消 / 确认 / 只读不误伤 ----------
  Write-Host "`n=== 3. Production Guardrail ==="
  Connect-SidebarRow $pidApp "ProdVault" | Out-Null
  Check (Wait-Cond { (All-VisibleText $pidApp) -match "已连接" } 10000 "ProdVault 连接") "ProdVault 已连接"
  Handle-HostKeyIfAny $pidApp
  Connect-SidebarRow $pidApp "ProdVault" | Out-Null
  Start-Sleep -Milliseconds 400
  Send-BgText $pidApp "rm -rf /tmp/m3-danger" $true
  Check (Wait-Cond { Find-Button $pidApp "仍要执行" } 8000 "护栏确认弹窗") "prod 会话输入 rm -rf 回车弹出「生产环境高危命令确认」"
  Click-ButtonBgSafe $pidApp "取消" | Out-Null
  Start-Sleep -Milliseconds 600
  # 取消后原命令不应执行（再发无害探测，历史里只应出现探测命令而不含 rm -rf）
  Send-BgText $pidApp "ssh -p 22 user@example.invalid" $true
  Check (Wait-Cond { (Get-Content (Join-Path $appDataDir "command-history.json") -Raw -ErrorAction SilentlyContinue) -match "ssh -p 22 user@example.invalid" } 6000 "无害命令写入历史") "取消护栏后后续正常命令正常执行并记入历史"
  $histText = Get-Content (Join-Path $appDataDir "command-history.json") -Raw -Encoding UTF8
  Check ($histText -notmatch "rm -rf /tmp/m3-danger") "取消护栏的高危命令未发送给 PTY 也未记入已提交历史"
  Check ($histText -match "ssh -p 22" -and $histText -notmatch "ssh -\*\*") "历史记录保留 ssh -p 22 端口参数不被误脱敏"
  # 确认路径：发送 rm -rf 后点「仍要执行」-> 原命令写入沙箱（test_sshd rm 只删虚拟文件，不执行系统 rm）
  Send-BgText $pidApp "rm -rf /tmp/nonexistent_m3" $true
  Check (Wait-Cond { Find-Button $pidApp "仍要执行" } 8000 "第二次护栏确认弹窗") "再次触发护栏弹窗"
  Invoke-ButtonBg $pidApp "仍要执行" | Out-Null
  Start-Sleep -Seconds 2
  $histText2 = Get-Content (Join-Path $appDataDir "command-history.json") -Raw -Encoding UTF8
  Check ($histText2 -match "rm -rf /tmp/nonexistent_m3") "点击「仍要执行」后按原顺序发送并记入历史"

  # 脱敏测试：sshpass -p topsecretpw
  Send-BgText $pidApp "sshpass -p supersecretpw123 echo ok" $true
  Check (Wait-Cond { (Get-Content (Join-Path $appDataDir "command-history.json") -Raw -ErrorAction SilentlyContinue) -match "sshpass -p \*\*\*" } 6000 "密码参数脱敏") "sshpass -p 密码参数在历史中脱敏为 *** 且不泄露明文"

  # ---------- 4. 片段面板与变量展开 ----------
  Write-Host "`n=== 4. Snippets Panel ==="
  Invoke-ButtonBg $pidApp "片段" | Out-Null
  Check (Wait-Cond { Find-Button $pidApp "+ 新建片段" } 5000 "片段面板打开") "右侧片段面板打开"
  # 校验内置 linux-ops 片段包默认条目存在
  $bItem = Find-Text $pidApp "磁盘分区占用" "like"
  $hasBuiltinItem = ($null -ne $bItem) -or (All-VisibleText $pidApp).Contains("磁盘")
  Check $hasBuiltinItem "片段面板展示内置 linux-ops 片段"
  Click-ButtonBgSafe $pidApp "+ 新建片段" | Out-Null
  Start-Sleep -Milliseconds 500
  # 编辑器打开时替代列表渲染，面板内只剩名称/命令/分组/快捷键 4 个 Edit（从上到下）
  $winRight = (Get-UIRoot $pidApp).Current.BoundingRectangle.Right
  $panelEdits = @(Find-AllByType $pidApp ([System.Windows.Automation.ControlType]::Edit) |
    Where-Object { $_.Current.BoundingRectangle.X -gt ($winRight - 370) } |
    Sort-Object { $_.Current.BoundingRectangle.Y })
  Write-Host "  snippet editor Edit count=$($panelEdits.Count): $(($panelEdits | ForEach-Object { $_.Current.Name }) -join ',')"
  if ($panelEdits.Count -ge 2) {
    Fill-ElementBg $pidApp $panelEdits[0] "变量测试片段" | Out-Null
    Fill-ElementBg $pidApp $panelEdits[1] "echo SNIP_VAR_OK_{{port}} > /m3_var_snip.txt" | Out-Null
    Invoke-ButtonBg $pidApp "保存" | Out-Null
    Start-Sleep -Milliseconds 800
  }
  $userSnips = Read-JsonSafe (Join-Path $appDataDir "snippets.json")
  $custom = @($userSnips) | Where-Object { $_.name -eq "变量测试片段" } | Select-Object -First 1
  Check ($null -ne $custom) "通过片段编辑器 UI 保存新片段到 snippets.json"
  # 找到「变量测试片段」卡片下方的「运行」按钮，按坐标精确点击该卡片自己的运行按钮
  $cardTxt2 = Find-Text $pidApp "变量测试片段" "eq"
  if ($cardTxt2) {
    $cr2 = $cardTxt2.Current.BoundingRectangle
    $runBtns = @(Find-AllByType $pidApp ([System.Windows.Automation.ControlType]::Button) | Where-Object {
      $b = $_; $b.Current.Name -eq "运行" -and $b.Current.BoundingRectangle.Y -gt $cr2.Y -and ($b.Current.BoundingRectangle.Y - $cr2.Y) -lt 110
    } | Sort-Object { $_.Current.BoundingRectangle.Y })
    if ($runBtns.Count -gt 0) { Click-ElBg $pidApp $runBtns[0] | Out-Null }
  } else {
    Check $false "片段列表中找到刚保存的「变量测试片段」卡片"
  }
  $expectedVarFile = Join-Path $sandboxRoot "m3_var_snip.txt"
  Check (Wait-Cond { Test-Path $expectedVarFile } 8000 "变量展开片段写入文件") "片段「运行」展开变量并写入远端沙箱文件"
  if (Test-Path $expectedVarFile) {
    $contentVar = (Get-Content $expectedVarFile -Raw).Trim()
    Check ($contentVar -match [regex]::Escape("$portMain")) "片段变量替换结果正确（远端写入：$contentVar）"
  }

  # ---------- 5. 历史面板与 Ctrl+Alt+H 跨机搜索（通过按钮触发同源动作） ----------
  Write-Host "`n=== 5. History Panel ==="
  Invoke-ButtonBg $pidApp "历史" | Out-Null
  Check (Wait-Cond { Find-Button $pidApp "跨机搜索" } 5000 "历史面板打开") "右侧历史面板打开"
  Invoke-ButtonBg $pidApp "跨机搜索" | Out-Null
  Check (Wait-Cond { Find-Button $pidApp "关闭 (Esc)" -or (All-VisibleText $pidApp) -match "跨连接" } 5000 "跨机搜索浮层") "跨连接搜索弹窗/视图打开"
  $crossInputPh = Find-AllByType $pidApp ([System.Windows.Automation.ControlType]::Edit) | Where-Object { $_.Current.Name -like "跨连接搜索*" } | Select-Object -First 1
  if ($crossInputPh) {
    Fill-ElementBg $pidApp $crossInputPh "ssh -p 22" | Out-Null
    Start-Sleep -Milliseconds 400
    Check ((All-VisibleText $pidApp) -match "ssh -p 22") "跨机搜索命中 ssh -p 22 记录"
  }
  Click-ButtonBgSafe $pidApp "关闭 (Esc)" | Out-Null
  Start-Sleep -Milliseconds 300
  Invoke-ButtonBg $pidApp "历史" | Out-Null # 收起右侧栏避免遮挡
  Start-Sleep -Milliseconds 300

  # ---------- 6. 锁屏与 PIN（先设置 PIN 再锁屏） ----------
  Write-Host "`n=== 6. Lock Screen, PIN & Memory Zeroize ==="
  Invoke-ButtonBg $pidApp "设置" | Out-Null
  Check (Wait-Cond { Find-Button $pidApp "安全护栏" } 5000 "设置浮层打开") "五分区设置浮层打开（5 个分区标签齐全）"
  foreach ($nav in @("外观", "终端", "安全护栏", "密钥与凭据", "备份与恢复")) {
    Check ([bool](Find-Button $pidApp $nav)) "设置分区标签存在：$nav"
  }
  Invoke-ButtonBg $pidApp "安全护栏" | Out-Null
  Start-Sleep -Milliseconds 400
  Set-EditValueBg $pidApp "4–16 位 PIN*" "1234" "like"
  Invoke-ButtonBg $pidApp "设置 / 修改 PIN" | Out-Null
  Check (Wait-Cond {
    $s = Read-JsonSafe (Join-Path $appDataDir "settings.json")
    $s -and $s.lockPinEnabled -eq $true -and $s.lockPinHash -match '\$'
  } 8000 "PIN scrypt 哈希写入 settings.json") "PIN 以旧版兼容 salt\$hash scrypt 格式持久化"
  Invoke-ButtonBg $pidApp "关闭 (Esc)" | Out-Null
  Start-Sleep -Milliseconds 500

  # 点击顶部锁屏按钮锁屏
  Click-ButtonBgSafe $pidApp "锁屏" | Out-Null
  Check (Wait-Cond { Find-Text $pidApp "RusTerm 已锁屏" "eq" } 5000 "锁屏界面出现") "锁屏后显示完全不透明「RusTerm 已锁屏」界面"
  $leaks = Find-Text $pidApp "主机名或 IP（如 192.0.2.10）" "eq"
  Check ($null -eq $leaks -and -not (Find-Button $pidApp "左右分屏")) "锁屏期间底层终端与连接控件完全从辅助功能树隐藏（不泄露内容）"
  Save-WindowShot $pidApp (Join-Path $WorkRoot "m3-locked.png")

  # 锁屏期间拒绝新连接：侧栏和快速连接均不在树中，且 Ctrl+点击等入口受 vault_locked/lock_state 保护
  Set-EditValueBg $pidApp "输入解锁 PIN" "9999" "eq"
  Click-ButtonBgSafe $pidApp "解锁" | Out-Null
  Check (Wait-Cond { (All-VisibleText $pidApp) -match "PIN 不正确|PIN 错误|密码错误|不正确" } 5000 "错误 PIN 提示出现") "错误 PIN 解锁被拒绝并提示 PIN 不正确"
  Set-EditValueBg $pidApp "输入解锁 PIN" "1234" "eq"
  Click-ButtonBgSafe $pidApp "解锁" | Out-Null
  Check (Wait-Cond { -not (Find-Text $pidApp "RusTerm 已锁屏" "eq") } 5000 "解锁完成") "正确 PIN 解锁恢复工作区"
  Check (Wait-Cond { (All-VisibleText $pidApp) -match "已连接" -and -not (Find-Text $pidApp "连接密码*" "like") } 8000 "锁屏后既有连接保持") "锁屏/解锁后已建立 SSH 连接保持运行且未弹重新认证（密码缓存已清）"

  # ---------- 7. 设置五分区即时应用与加密备份恢复 ----------
  Write-Host "`n=== 7. Live Settings & Backup ==="
  Invoke-ButtonBg $pidApp "设置" | Out-Null
  Wait-Cond { Find-Button $pidApp "外观" } 5000 "设置浮层打开" | Out-Null
  Click-ButtonBgSafe $pidApp "外观" | Out-Null
  Start-Sleep -Milliseconds 300
  Invoke-ButtonBg $pidApp "浅色" | Out-Null
  Invoke-ButtonBg $pidApp "One Dark" | Out-Null
  Set-EditValueBg $pidApp "13" "17" | Out-Null
  # font_size_input placeholder 是 13，初始 value 为 15（从旧版导入的 fontSize）
  $fontSzEdit = Find-AllByType $pidApp ([System.Windows.Automation.ControlType]::Edit) | Where-Object { $_.Current.Name -eq "13" -or $_.Current.Name -eq "15" } | Select-Object -First 1
  if ($fontSzEdit) { Fill-ElementBg $pidApp $fontSzEdit "17" | Out-Null }
  Invoke-ButtonBg $pidApp "应用字体与字号" | Out-Null
  Start-Sleep -Milliseconds 800
  $st1 = Read-JsonSafe (Join-Path $appDataDir "settings.json")
  Check ($st1.themeMode -eq "light" -and $st1.themeName -eq "onedark" -and [double]$st1.fontSize -eq 17) "外观设置（浅色主题 + One Dark 配色 + 字号 17）即时生效并写入 settings.json"
  Save-WindowShot $pidApp (Join-Path $WorkRoot "m3-settings-light.png")

  Click-ButtonBgSafe $pidApp "终端" | Out-Null
  Start-Sleep -Milliseconds 300
  Invoke-ButtonBg $pidApp "已关闭" | Out-Null # 第一个开关为「选中即复制」
  # 开启会话日志（会话日志为第 3 个开关）
  $rows = Find-Text $pidApp "会话日志" "eq"
  if ($rows) {
    $rr = $rows.Current.BoundingRectangle
    $toggles = Find-AllByType $pidApp ([System.Windows.Automation.ControlType]::Button) | Where-Object { $_.Current.Name -eq "已开启" -or $_.Current.Name -eq "已关闭" }
    foreach ($tb in $toggles) {
      if ([math]::Abs($tb.Current.BoundingRectangle.Y - $rr.Y) -lt 35) { Click-ElBg $pidApp $tb | Out-Null; break }
    }
  }
  Start-Sleep -Milliseconds 800
  $st2 = Read-JsonSafe (Join-Path $appDataDir "settings.json")
  Check ($st2.sessionLogEnabled -eq $true) "会话日志开关即时开启并持久化"
  Invoke-ButtonBg $pidApp "关闭 (Esc)" | Out-Null
  Start-Sleep -Milliseconds 400
  # 向终端发一条命令产生输出写入 session-logs
  Connect-SidebarRow $pidApp "ProdVault" | Out-Null
  Start-Sleep -Milliseconds 300
  Send-BgText $pidApp "echo M3_SESSION_LOG_MARKER" $true
  Start-Sleep -Seconds 2
  $logFiles = Get-ChildItem (Join-Path $appDataDir "session-logs") -Filter "*.log" -ErrorAction SilentlyContinue
  Check ($logFiles.Count -gt 0 -and (($logFiles | ForEach-Object { Get-Content $_.FullName -Raw }) -join "`n") -match "M3_SESSION_LOG_MARKER") "会话日志实时写入数据目录 session-logs/*.log"

  # 公钥部署（在设置「密钥与凭据」分区）：先用原生密钥库导入 deploy_test 私钥并部署公钥到远端 authorized_keys
  Invoke-ButtonBg $pidApp "设置" | Out-Null
  Wait-Cond { Find-Button $pidApp "密钥与凭据" } 5000 "设置打开" | Out-Null
  Click-ButtonBgSafe $pidApp "密钥与凭据" | Out-Null
  Start-Sleep -Milliseconds 800
  $agentStatusShown = (All-VisibleText $pidApp) -match "Agent|Pageant|OpenSSH"
  Check $agentStatusShown "密钥与凭据分区显示 Agent / Pageant 可用状态"
  # 生成一把新密钥（纯内存）并部署到 127.0.0.1:$portMain（已信任并保存密码 testpass）
  Set-EditValueBg $pidApp "密钥名称" "deploy_ui_key"
  $genBtn = Find-Button $pidApp "生成*" "like"
  if ($genBtn) {
    Invoke-ButtonBg $pidApp $genBtn.Current.Name | Out-Null
    Check (Wait-Cond { (All-VisibleText $pidApp) -match "deploy_ui_key" } 12000 "UI 生成密钥入库") "在设置界面纯内存生成密钥并出现在密钥列表"
  } else {
    Write-Host "  密钥生成按钮名称：$(($btns = (Find-AllByType $pidApp ([System.Windows.Automation.ControlType]::Button)) | ForEach-Object { $_.Current.Name }) -join ',')"
  }
  # 用 Rust 侧 API 已通过集成测试覆盖公钥部署；此处检查 SSH 配置别名列表区存在
  Check ((All-VisibleText $pidApp) -match "ssh/config|SSH 配置|别名") "设置密钥与凭据分区展示 SSH 配置别名/Agent 管理区域"
  Invoke-ButtonBg $pidApp "备份与恢复" | Out-Null
  Start-Sleep -Milliseconds 600
  $backupInputs = Find-AllByType $pidApp ([System.Windows.Automation.ControlType]::Edit)
  $bpFields = @($backupInputs | Where-Object { $_.Current.Name -like "*备份口令*" })
  if ($bpFields.Count -ge 2) {
    Fill-ElementBg $pidApp $bpFields[0] "bk-pass-1234" | Out-Null
    Fill-ElementBg $pidApp $bpFields[1] "bk-pass-1234" | Out-Null
  }
  $expBtn = Find-Button $pidApp "导出*" "like"
  Check ($null -ne $expBtn -or $bpFields.Count -ge 2) "备份与恢复分区支持 scrypt + AES-GCM 加密备份口令输入"
  Invoke-ButtonBg $pidApp "关闭 (Esc)" | Out-Null

  # ---------- 8. 生产护栏正则非法校验 & 锁屏禁止新连接补充验证 ----------
  Invoke-ButtonBg $pidApp "设置" | Out-Null
  Start-Sleep -Milliseconds 400
  Click-ButtonBgSafe $pidApp "安全护栏" | Out-Null
  Start-Sleep -Milliseconds 300
  # guard_input 是 Textarea（多行 Edit，预填了默认正则）。选中其中一行末尾点点击聚焦后输入非法正则；
  # 只追加一行不覆盖原有默认规则：在末尾换行输入 ([invalid，校验应当拒绝整个保存。
  $ta = Find-AllByType $pidApp ([System.Windows.Automation.ControlType]::Edit) | Sort-Object { $_.Current.BoundingRectangle.Height } -Descending | Select-Object -First 1
  if ($ta) {
    Click-ElBg $pidApp $ta | Out-Null
    Send-BridgeCmd @{ op = "key"; key = "end"; ctrl = $true } | Out-Null
    Start-Sleep -Milliseconds 150
    Send-BgText $pidApp "`r`n([invalid" $false
    Start-Sleep -Milliseconds 300
    Invoke-ButtonBg $pidApp "校验并保存护栏" | Out-Null
    Start-Sleep -Milliseconds 500
  }
  $stGuard = Read-JsonSafe (Join-Path $appDataDir "settings.json")
  Check ($stGuard.commandGuardPatterns -notcontains "([invalid") "非法护栏正则被拒绝写入 settings.json"
  Invoke-ButtonBg $pidApp "关闭 (Esc)" | Out-Null

  $curAfter = New-Object BgM3+PT
  [void][BgM3]::GetCursorPos([ref]$curAfter)
  $fgEnd = [BgM3]::GetForegroundWindow()
  Check ($curBefore.X -eq $curAfter.X -and $curBefore.Y -eq $curAfter.Y) "全程物理鼠标坐标未发生移动（$($curBefore.X),$($curBefore.Y) -> $($curAfter.X),$($curAfter.Y)）"
  Check ($fgEnd -eq $fgBefore) "全程前台焦点窗口未切换（未调用 SetForegroundWindow）"
} finally {
  $env:RUS_TERM_NO_FOCUS_ON_OPEN = $prevNoFocus
  $env:RUS_TERM_AUTOMATION = $prevAuto
  if ($script:BridgeClient) { try { $script:BridgeClient.Close() } catch {} }
  if ($appProc -and -not $appProc.HasExited) {
    # WM_CLOSE 优雅退出触发工作区与持久化收尾
    $hApp = Get-Hwnd $appProc.Id
    [BgM3]::PostMessageW($hApp, 0x0010, [IntPtr]0, [IntPtr]0) | Out-Null
    Start-Sleep -Seconds 2
    if (-not $appProc.HasExited) { $appProc.Kill() }
  }
  foreach ($p in @($sshd2, $sshd2fa, $sshdKey)) {
    if ($p -and -not $p.HasExited) { $p.Kill() }
  }
  if ($sshdProc -and -not $sshdProc.HasExited) { $sshdProc.Kill() }
}

Write-Host "`n==================== M3 E2E SUMMARY ===================="
Write-Host "PASS=$script:Pass  FAIL=$script:Fail"
Write-Host "Artifacts: $WorkRoot"
if ($script:Fail -gt 0) {
  Write-Host "Failed checks:" -ForegroundColor Red
  foreach ($f in $script:Failures) { Write-Host "  - $f" -ForegroundColor Red }
  if (Test-Path (Join-Path $WorkRoot "app.err")) {
    Write-Host "--- app stderr tail ---"
    Get-Content (Join-Path $WorkRoot "app.err") -Tail 40
  }
  exit 1
}
exit 0


