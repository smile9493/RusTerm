# Vendor 来源与同步说明

本目录包含来自本地 Argus 仓库的 GPUI Windows 定制三件套，通过根 `Cargo.toml` 的 `[patch.crates-io]` 覆盖上游 crate。

## 上游与修改基线

- 上游项目：Zed `gpui`（Apache-2.0），各目录保留原 `LICENSE-APACHE`
- 定制仓库：本地 Argus 仓库（公开文件不记录本机绝对路径）
- Argus 同步 commit：`d0b2cde1e01593b53fc82116d837f223a056379c`
- 各 crate 版本：
  - `gpui` `0.3.0`
  - `gpui_platform_windows` `0.3.0`（启用 feature `d3d11`）
  - `gpui_renderer_d3d11` `0.3.0`（构建期用 Windows SDK `fxc.exe` 编译 HLSL shader）
- 配套精确锁死 `=1.0.0` 的 crates.io 组件（在 `src-gpui/Cargo.toml` 中声明，防止范围依赖漂移到 1.1.x 导致 `ScrollDelta` 等 API 与 vendor `gpui` 不兼容）：
  - `gpui-kit` `1.0.0`
  - `gpui-component` `1.0.0`
  - `gpui-base` `1.0.0`
  - `gpui-kit-assets` `1.0.0`

## Argus 本地补丁摘要

各目录的 `ARGUS-PATCHES.md` 记录了完整补丁说明，主要包括：
- DirectWrite 字体回退 map 共享（降低多窗口内存与初始化开销）
- Windows 11 窗口图标 `WM_SETICON` 处理与自定义标题栏 hit-test
- D3D11 swapchain / device-lost 恢复、合成呈现与 Argus 图表专用渲染优化

> RusTerm 使用 Argus 补丁版 D3D11 渲染器，因此首次构建必须在本机 MSVC + Windows SDK `fxc.exe` 下完成，使 22 个 `.cso` 着色器正常编译进二进制。

## 重新同步步骤

在同时检出 RusTerm 与 Argus 的本机执行（`$Argus` 为本机 Argus 仓库根目录）：

```powershell
$Argus = "本地 Argus 仓库路径"
foreach ($d in @("gpui", "gpui_platform_windows", "gpui_renderer_d3d11")) {
  robocopy (Join-Path $Argus "vendor\$d") (Join-Path "vendor" $d) /MIR
}
git rev-parse HEAD # 在 $Argus 目录执行，更新本文件中的 commit 哈希
```

同步后更新上方 commit 哈希，并运行：

```powershell
cargo check -p rus-term-desktop
cargo test --workspace
```

请勿在代码中写 `path = "../Argus/..."` 引用仓库外目录。
