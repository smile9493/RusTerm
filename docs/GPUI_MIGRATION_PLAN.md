# RusTerm 原生 GPUI 迁移确定规划

> **文档状态**：正式规划（2026-12-27 用户确认选型后定稿），是后续所有原生桌面端开发的唯一权威路线文档。
> 本文编写前已对 `<Argus 仓库路径>`、本机环境、RusTerm 引擎源码与真实用户数据格式逐项核实；文中标注「已核实」的事实均来自源码/命令输出，非推测。

## 0. 已拍板的决策（不再反复讨论）

| 决策项 | 结论 | 原因与边界 |
|---|---|---|
| 产品形态 | **纯 Rust + GPUI 原生桌面程序**，单一 `rus-term.exe`，参照 Zed / Argus | 不再以 Electron + xterm.js 为终态；窗口、标题栏、面板、弹窗、终端网格全部由 Rust 原生绘制 |
| 平台范围 | **先只做 Windows x64**，使用 Argus 的 vendored GPUI + Direct3D 11 后端 | 已在 Win10（本机 10.0.19044）和 Argus 实机验证；带自绘标题栏、DirectWrite 字体回退、窗口图标与 D3D11 设备恢复补丁 |
| Linux / macOS | **原生版暂不承诺**；并存期内旧 Electron 的 Linux CI/产物保留至 M5 退役 | Argus 的 `vendor/` 只包含 `gpui` 核心、`gpui_platform_windows` 与 `gpui_renderer_d3d11`，没有 Linux/macOS 平台后端；硬接跨平台后端会拖垮主线 |
| 终端状态机 | **`alacritty_terminal` + `alacritty_terminal::vte`** 负责 VT/ANSI 解析、网格、回滚、选区、OSC | 与 Zed 思路一致；成熟覆盖 DEC 模式、宽字符、alternate screen、bracketed paste、鼠标编码等边界行为 |
| 终端绘制 | **自研 GPUI `TerminalElement`**（自绘背景 quad、按 run 整形字形、光标、选区、高亮） | 不用 xterm.js，也不用 DOM；每帧只绘制可见视口行（约 40×140 单元格） |
| SSH 内核 | **进程内直接调用 `russh`**（沿用 commit `44cdd087752f990b02e32ed6558c39050d3bc715`），去掉原生路径的 WebSocket / JSON-RPC / token / 二进制帧头 | 引擎抽成普通 Rust 库 crate，经 `tokio` channel 与前端通信；崩溃域合一但消除 IPC 序列化与引擎子进程守护 |
| 迁移策略 | **仓库内并存、渐进迁移，功能对齐后一次性切默认产物并退役 Electron** | 并存期内旧 `app/` + WS `engine/` 继续可编译、可跑 E2E，作为行为与数据格式的对照基准；不为新原生版写新 TS 功能 |

---

## 1. 目标架构与工程结构

### 1.1 目标拓扑

```
┌─ rus-term.exe（单进程，Windows x64 MSVC，Rust 1.101.0，edition 2024，resolver 3）
│
│  ├─ GPUI 主线程（UI / 事件 / 渲染，Direct3D 11 + DirectWrite）
│  │   └─ src-gpui (package: rus-term-desktop, bin: rus-term)
│  │       ├─ 窗口壳：自绘标题栏 + 标签条 + 左侧连接栏 + 主分屏区 + 右侧面板栈 + 状态栏
│  │       ├─ TerminalElement：alacritty_terminal 网格 → GPUI quad / shaped_line
│  │       ├─ 弹窗/菜单/通知：复用 gpui-kit / gpui-component 组件 + Argus 风格 token
│  │       └─ 通过 cx.spawn / async-channel 订阅后台事件并 cx.notify() 触发重绘
│  │
│  ├─ 共享只读视图逻辑（纯 Rust，不依赖 GPUI，毫秒级 cargo test）
│  │   └─ crates/rus-term-view-logic
│  │       ├─ split_layout：二叉树分屏（ratio 0.15–0.85）、几何方向导航、序列化
│  │       ├─ tabs / workspace：标签分组、排序、workspace.json 恢复模型
│  │       ├─ snippets / snippet_packs：内置 linux-ops、导入校验、risk 推导、变量展开
│  │       ├─ guard / history：prod 高危正则护栏、口令脱敏、按连接历史检索
│  │       ├─ tmux：探测/接回脚本生成、多窗格会话名固化、attached 判断
│  │       └─ fleet / presets：批量并发池调度模型、Matrix 排序规则、工作区模板
│  │
│  ├─ 终端仿真层（纯 Rust + alacritty_terminal，不直接画像素）
│  │   └─ crates/rus-term-terminal
│  │       ├─ TermSession：alacritty_terminal::Term<Listener>、网格锁、脏行跟踪
│  │       ├─ input：键盘 KeyDown → VT 字节序列（含修饰键/光标键模式）、鼠标 SGR/URXVT 编码
│  │       ├─ osc_hooks：OSC 0/2 标题、OSC 7 CWD、OSC 52 仅写剪贴板
│  │       └─ render_model：可见行 → 合并相同样式的 CellRun（前景/背景/粗体/斜体/下划线/反色）
│  │
│  ├─ 安全与数据层（纯 Rust / Windows DPAPI）
│  │   └─ crates/rus-term-vault
│  │       ├─ dpapi：CryptProtectData / CryptUnprotectData 加解密本机密钥（RT01 格式）
│  │       ├─ legacy_import：解密 Electron safeStorage 的 v10 AES-GCM 密文（一次性导入）
│  │       ├─ key_store：keys/index.json + 私钥文件、ssh-keygen 调用/纯 Rust 密钥生成
│  │       └─ backup：与 vault-backup.ts 完全互通的 scrypt + AES-256-GCM 备份导入导出
│  │
│  └─ Tokio 多线程运行时（静态全局 LazyLock<tokio::runtime::Runtime>，仿 Argus async_runtime.rs）
│      └─ crates/rus-term-core（由 engine/src 去除 WS/JSON 耦合后迁入）
│          ├─ engine_handle：Rust 类型化 API（非 JSON-RPC），统一 Connection 引用计数与断线事件
│          ├─ ssh / auth：russh 客户端、密码/公钥/加密私钥/Agent/Pageant/keyboard-interactive、known_hosts
│          ├─ channel：russh 隧道建立（ProxyJump / ProxyCommand）、PTY 字节流与 resize、session.exec
│          ├─ sftp：russh-sftp 目录操作、128 KiB 分块上传/下载/取消、服务器间流式直传
│          ├─ tunnels：-L / -R / SOCKS5 -D / UDS 转发及生命周期清理
│          ├─ stats：/proc 后台采样与 RTT
│          └─ events：EngineEvent 广播（PtyBytes / HostKeyPrompt / AuthPrompt / Exit / SftpProgress…）
│
└─ 并存期保留（M5 删除）：
    ├─ engine/          → 薄 WS 适配壳，复用 rus-term-core，继续服务 Electron 与 Python E2E
    └─ app/             → 现有 Electron + TS + xterm.js 前端（冻结新功能，作为行为基准）
```

### 1.2 Cargo 工作区目录布局

仓库根目录直接升级为 Cargo workspace（与 Argus 完全同构），不再嵌套独立 `engine/Cargo.toml`：

```
RusTerm/
  Cargo.toml                    # 新建根 workspace 清单（见 1.3）
  Cargo.lock                    # 根级统一锁文件
  rust-toolchain.toml           # channel = "1.101.0", components = ["rustfmt", "clippy"]
  vendor/
    PROVENANCE.md               # 记录来源、Argus commit、Apache-2.0 许可与同步方法
    gpui/                       # 从本地 Argus 仓库 vendor 目录复制（本机路径见 `AGENTS.local.md`）/gpui（保留 ARGUS-PATCHES.md、LICENSE）
    gpui_platform_windows/      # 复制自 Argus vendor/gpui_platform_windows（含 ARGUS-PATCHES.md）
    gpui_renderer_d3d11/        # 复制自 Argus vendor/gpui_renderer_d3d11（含 ARGUS-PATCHES.md）
  resources/
    theme.json                  # 按 STYLE.md 与 Argus theme.json 结构编写的原生主题 token
    icon.ico                    # 从 app/build/icon.ico 复制（embed-resource 嵌入 exe）
  crates/
    rus-term-core/              # SSH/SFTP/隧道/监控核心（库 + test_sshd 测试辅助）
    rus-term-vault/             # 凭据加密、密钥库、备份格式
    rus-term-view-logic/        # 纯逻辑与 ViewModel
    rus-term-terminal/          # alacritty_terminal 封装、输入编码、渲染模型
  src-gpui/
    Cargo.toml                  # package name = "rus-term-desktop"，[[bin]] name = "rus-term"
    build.rs                    # embed-resource 嵌入 icon.ico 与版本信息（参考 Argus）
    src/
      main.rs
      lib.rs                    # 初始化 tokio runtime、加载主题/配置、gpui_kit::application() 启动
      async_runtime.rs          # LazyLock tokio Runtime + spawn/block_on（参照 Argus）
      theme.rs                  # 读取 resources/theme.json + 三套终端配色 + 浅/深/跟随系统
      shell.rs                  # 主窗口布局：标题栏/标签栏、侧栏、工作区、右侧面板、状态栏
      terminal_element.rs       # GPUI Element：layout / prepaint / paint / 鼠标与键盘监听
      dialogs.rs                # 主机密钥确认、keyboard-interactive、私钥口令、连接编辑、prod 确认
      panels/                   # sidebar / sftp / tunnels / stats / snippets / history / fleet / vault
      settings_view.rs          # 原生设置视图（可为独立 GPUI 窗口或主窗内浮层，M3 定）
      lock_overlay.rs           # Ctrl+Shift+L 锁屏遮罩与 PIN 输入
  engine/                       # 并存期保留：薄 WS JSON-RPC 适配层，内部依赖 rus-term-core
  app/                          # 并存期保留：Electron 旧前端（M5 整体删除）
  tests/                        # 跨 crate 集成测试、test_sshd E2E（逐步替代 tests/e2e Python）
```

**vendor 来源（已核实）**：
- 来源路径：`<Argus 仓库路径>\vendor\`，Argus 当前 HEAD 为 `d0b2cde1e01593b53fc82116d837f223a056379c`（`vendor/` 工作区干净无未提交改动）。
- 三个目录总大小约 **5.6 MB**（`gpui` 3.98 MB / `gpui_platform_windows` 0.59 MB / `gpui_renderer_d3d11` 1.02 MB），完全适合直接入库。
- **不要**在 `Cargo.toml` 里写 `path = "../Argus/vendor/gpui"`：这会让本仓库绑死本地绝对目录结构、无法独立 clone/CI。必须复制进 RusTerm 自己的 `vendor/` 并用 `vendor/PROVENANCE.md` 记录上游版本、commit 和重新同步步骤。遵循 `gpui` 为 Apache-2.0 许可证，保留 LICENSE 文件；M0 同时核对 crates.io `gpui-kit 1.0.0` 与 `gpui-component 1.0.0` 的许可证字段。

### 1.3 根 `Cargo.toml` 关键写法

直接对齐 Argus 已验证的版本组合（避免自行搭配上游 crates.io 的 GPUI 导致与 vendor 补丁冲突）：

```toml
[workspace]
resolver = "3"
members = [
  "crates/rus-term-core",
  "crates/rus-term-vault",
  "crates/rus-term-view-logic",
  "crates/rus-term-terminal",
  "src-gpui",
  # 并存期：engine 改薄壳后并入 workspace
  "engine",
]
default-members = ["src-gpui"]
exclude = ["vendor/gpui", "vendor/gpui_platform_windows", "vendor/gpui_renderer_d3d11"]

[patch.crates-io]
gpui = { path = "vendor/gpui" }
gpui_platform_windows = { path = "vendor/gpui_platform_windows" }
gpui_renderer_d3d11 = { path = "vendor/gpui_renderer_d3d11" }

[workspace.package]
version = "0.7.0-gpui.0"
edition = "2024"
rust-version = "1.100.0"
license = "MIT"

[workspace.dependencies]
serde = { version = "1", features = ["derive"] }
serde_json = "1"
anyhow = "1"
tokio = { version = "1", features = ["rt-multi-thread", "sync", "time", "net", "fs", "io-util", "process", "macros"] }
tracing = "0.1"
russh = { git = "https://github.com/Eugeny/russh.git", rev = "44cdd087752f990b02e32ed6558c39050d3bc715", default-features = false, features = [
  "ring", "flate2",
  "cipher-aes-cbc", "cipher-aes-ctr", "cipher-aes-gcm",
  "kex-dh", "kex-ecdh", "kex-mlkem", "kex-mlkem-nistp",
  "key-ecdsa", "key-mldsa", "key-rsa", "key-encryption",
  "hash-sha1",
] }
russh-config = { git = "https://github.com/Eugeny/russh.git", rev = "44cdd087752f990b02e32ed6558c39050d3bc715" }
russh-sftp = "4"
alacritty_terminal = "0.26.0"   # M0 首次拉取后按 Cargo.lock 锁死精确版本

[profile.release]
codegen-units = 1
lto = "fat"
opt-level = 3
strip = true
# 注意：不抄 Argus 的 panic = "abort"。SSH 终端任一后台任务或组件 panic 不应直接终止整个进程而丢失现场日志。

# 快速打包/日常发布前验证：跳过跨 crate LTO（抄 Argus 经验，大幅缩短链接时间）
[profile.quick]
inherits = "release"
lto = false
codegen-units = 16
strip = false
debug = "line-tables-only"

[profile.dev]
debug = "line-tables-only"

# 关键：依赖在 dev 下也开 opt-level 2，否则 alacritty_terminal 解析与文本整形在 debug 下卡顿
[profile.dev.package."*"]
opt-level = 2
debug = false
```

`src-gpui/Cargo.toml` 中 GPUI 相关依赖（与 Argus `src-gpui/Cargo.toml` 一致，已核实）：

```toml
[dependencies]
gpui-kit = { version = "=1.0.0", features = ["profiler"] }
rus-term-core = { path = "../crates/rus-term-core" }
rus-term-vault = { path = "../crates/rus-term-vault" }
rus-term-view-logic = { path = "../crates/rus-term-view-logic" }
rus-term-terminal = { path = "../crates/rus-term-terminal" }
windows = { version = "0.101.0", features = [
  "Win32_Security_Cryptography",
  "Win32_Foundation",
  "Win32_UI_WindowsAndMessaging",
] }

[target.'cfg(windows)'.dependencies]
gpui_windows = { package = "gpui_platform_windows", version = "=0.3.0", default-features = false, features = ["d3d11"] }

[dev-dependencies]
gpui_test = { package = "gpui", version = "=0.3.0", features = ["test-support"] }
gpui_windows = { package = "gpui_platform_windows", version = "=0.3.0", features = ["test-support"] }
```

**为什么 `russh` 改用 `ring` 后端（已核实 russh `Cargo.toml` 与源码）**：
- russh 默认开 `aws-lc-rs`，其 `aws-lc-sys` 在 Windows 原生编译需要 CMake + NASM + 特定汇编工具链，也是当初只能在 Linux 上交叉编译的根源之一。
- 当前 rev `44cdd087` 的 `Cargo.toml` 明确提供 `ring = ["dep:ring"]` 作为替代加密后端，`src/cipher/gcm.rs`、`chacha20poly1305.rs`、`cipher/mod.rs` 均带 `not(feature = "aws-lc-rs"), feature = "ring"` 分支，`lib.rs` 只要求 `ring` / `aws-lc-rs` 二选一，没有发现排斥 `key-rsa`/`key-mldsa` 等纯 Rust feature 的 `compile_error!`。
- 用 `ring` + 显式列出原默认算法 feature（见上方 `workspace.dependencies.russh`）可去掉 CMake/NASM 依赖（`ring 0.17` 在 MSVC x86_64 下使用预生成汇编/纯 C 编译，只需 `cl.exe`）。
- **M0 验收硬门禁**：用 `ring` 编译全部原默认算法，并对 `test_sshd` 实测 `aes256-gcm`、`chacha20-poly1305`、curve25519、ed25519 与 RSA 公钥登录；若某项确有隐藏 `aws-lc` 绑定，退回 `aws-lc-rs` 并在本机补装 CMake + NASM（作为预案，不作为首选）。

---

## 2. 本机工具链安装与环境约束（M0 前置）

### 2.1 本机现状（已核实）

- 已存在 `%USERPROFILE%\.cargo\bin\rustc.exe` / `cargo.exe`（rustup shim），但 `rustup toolchain list` 输出 **`no installed toolchains`**，没有默认 toolchain。
- **未安装** Visual Studio / MSVC C++ Build Tools（`vswhere` 不存在）。
- **未安装** `winget`，也无法用 winget 一键装 VS Build Tools；`gh` 已通过手动下载 zip 便携版装好（位于用户目录下的 `Programs/GitHubCLI/bin`）。
- 构建机 `192.0.2.227` 上 stable 已是 `rustc 1.101.0 (2026-12-22)`，证明 `1.101.0` 是已发布的稳定版；Argus vendor GPUI 要求 `rust-version = "1.100.0"`。
- 本机 Windows 10 `10.0.19044`（22H2），GPU/D3D11 环境已被 Argus 实机验证可用。

### 2.2 需要执行的安装动作（用户已授权本机安装 Rust/MSVC）

1. **安装 MSVC C++ Build Tools（无需完整 VS IDE）**：
   - 下载官方引导器 `https://aka.ms/vs/17/release/vs_buildtools.exe`。
   - 静默安装命令（写入 `scripts/setup-msvc.ps1` 并记录文档）：
     ```
     vs_buildtools.exe --quiet --wait --norestart `
       --add Microsoft.VisualStudio.Workload.VCTools `
       --add Microsoft.VisualStudio.Component.Windows11SDK.22621 `
       --includeRecommended
     ```
   - 作用：提供 `cl.exe`（`ring` / `cc` 与部分原生 crate 需要）、MSVC 链接器 `link.exe`、Windows SDK 头文件与 `.lib`（D3D11 / DXGI / DirectWrite / DPAPI）。
2. **安装 Windows MSVC Rust 1.101.0 toolchain**：
   ```powershell
   rustup toolchain install 1.101.0-x86_64-pc-windows-msvc --profile default --component rustfmt,clippy
   ```
   - 根目录 `rust-toolchain.toml` 固定 `channel = "1.101.0"`，在根 workspace 内所有 `cargo` 命令自动使用该版本。
3. **消除 `engine/rust-toolchain.toml` 版本割裂**：
   - 现状 `engine/rust-toolchain.toml` 固定 `channel = "1.91.0"`，优先级高于根 `rust-toolchain.toml`（cargo 向上查找最近 toolchain 文件），会导致进入 `engine/` 执行 cargo 时偷偷切回 1.91 并下载第二套工具链。
   - 处理方式：把 `engine` 并入根 workspace 时**删除 `engine/rust-toolchain.toml`**（russh 只要求 `rust-version = "1.89"`，在 1.101.0 下编译完全满足；`engine/Cargo.lock` 也随根 workspace 合并成单一 `Cargo.lock`）。
4. **Git Bash / PowerShell 执行策略**：
   - `build.rs` 中 `embed-resource` 会自动寻找 LLVM `llvm-rc`（rustup toolchain 自带）或 MSVC `rc.exe`（VCTools 自带），两者在 M0 冒烟测试验证。
5. **旧构建机定位变化**：
   - 本机原生编译成为主路径；`192.0.2.227` 在并存期仅用于需要 Linux 环境跑 `test_sshd` 或旧 Linux 回归时，不再承担 Rust 编译主任务。
   - `AGENTS.md` 的硬性约束第 1 条同步修改为「本机允许 Rust/MSVC 原生构建」。

---

## 3. GPUI 接入与视觉体系（照搬 Argus 模式，延续 STYLE.md）

### 3.1 应用启动骨架

Argus `src-gpui/src/frontend.rs` 的入口（已核实源码）：

```rust
gpui_kit::application()
    .with_assets(assets::Assets) // 实现 AssetSource，提供内嵌 SVG 图标
    .run(move |cx| {
        gpui_kit::init(cx);
        // 注册自定义 action / 快捷键 / 加载 theme
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1360.), px(860.)), cx)),
            titlebar: Some(TitlebarOptions {
                title: Some("RusTerm".into()),
                appears_transparent: true,
                ..Default::default()
            }),
            window_min_size: Some(size(px(960.), px(640.))),
            ..Default::default()
        };
        cx.spawn(async move |cx| {
            let _ = gpui_kit::open_window(opts, cx, |_window, cx| cx.new(|cx| MainShell::new(cx)));
        }).detach();
    });
```

- 标题栏使用 `gpui_kit::component::TitleBar` + 自定义标签条内容（参考 Zed / Windows Terminal：应用图标 + 菜单按钮 + 标签页列表 + 新建按钮 + 窗口最小化/最大化/关闭按钮融合在一行）。
- 窗口图标：Argus 的 `gpui_platform_windows` vendor 补丁已处理 `WM_SETICON`（任务栏与窗口小图标自动取 exe 图标，含 Win11 26H2 修复），`src-gpui/build.rs` 只需用 `embed-resource` 把 `resources/icon.ico` 嵌进 exe。

### 3.2 视觉 Token 与字体

- 延续 `docs/STYLE.md`（该文档本身即提取自 Argus 应用），新建 `resources/theme.json`：
  - 界面字体：`"Segoe UI Variable Text", "Segoe UI Variable", "Segoe UI", "Microsoft YaHei UI"`
  - 终端等宽字体：默认 `"Cascadia Mono"`，回退 `"Cascadia Code", Consolas`
  - 强调色 `#0067c0`，浅/深主题中性灰、1px 细描边、无霓虹、菜单/提示不加投影（仅对话框遮罩+投影）
  - 终端配色三套（Argus 默认 / One Dark / Solarized）各含 `background / foreground / cursor / selection / ansi[16]`，支持 `light / dark / system` 跟随系统。
- 中文/宽字符回退：Argus 的 `vendor/gpui_platform_windows` 自带 DirectWrite fallback map 缓存与「同族回退字体保留独立 font ID」补丁（见 `ARGUS-PATCHES.md`），CJK 终端字无需额外字体引擎补丁，但要注意**在 `TerminalElement` 里严格按 2 列网格宽度定位文本 run**（见 4.2）。

### 3.3 Tokio 与 GPUI 线程桥接（照搬 Argus 模式）

- `src-gpui/src/async_runtime.rs` 仿照 Argus：
  ```rust
  static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
      tokio::runtime::Builder::new_multi_thread()
          .enable_all()
          .thread_name("rusterm-worker")
          .build()
          .expect("tokio runtime")
  });
  pub fn spawn<F: Future + Send + 'static>(f: F) -> tokio::task::JoinHandle<F::Output> { RUNTIME.spawn(f) }
  ```
- 所有 russh 连接、认证、PTY 读写、SFTP 分块传输、tunnel 监听、stats 采样全部在 Tokio worker 上运行，**绝不阻塞 GPUI 前台执行器**。
- 后台 → 前端通信：每个活跃会话/引擎服务一条有界 `async_channel`（或 Tokio `mpsc` 转桥）→ GPUI 内 `cx.spawn` 循环 `recv().await` → 更新视图模型 → `cx.notify()`。
- **背压与合批**：PTY 高频输出（如 `cat` 大文件、编译刷屏）不能每个 chunk 都触发一帧重绘。`TermSession` 收到字节后写入 `alacritty_terminal` 网格并置 dirty，UI 侧按 **60 Hz（16.6 ms）或下一帧合并通知**唤醒窗口；单帧最多消费固定字节量（如 4 MiB）防饿死事件循环，超出部分在后台缓冲继续排队并施加 channel 背压。

---

## 4. 终端自绘详细设计（核心难点，单独成章）

### 4.1 职责边界：`rus-term-terminal` vs `src-gpui`

`crates/rus-term-terminal` 不依赖 GPUI，便于脱离窗口做单元测试；`src-gpui` 只负责把它转成 GPUI 图元。

`rus-term-terminal` 核心类型：

```rust
pub struct TermSize { pub cols: usize, pub rows: usize, pub cell_w_px: f64, pub cell_h_px: f64 }
impl alacritty_terminal::Dimensions for TermSize { /* screen_lines / columns 等 */ }

pub struct TermHandle {
    pub term: Arc<alacritty_terminal::sync::FairMutex<alacritty_terminal::Term<EventProxy>>>,
    dirty: Arc<AtomicBool>,
    title: Arc<RwLock<String>>,
    cwd: Arc<RwLock<Option<String>>>,
}

pub struct EventProxy { /* 实现 alacritty_terminal::event::EventListener */ }
impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        // Event::PtyWrite(bytes) -> 立即转后台回复到 SSH PTY（应答查询序列必须及时，不能等下一帧）
        // Event::Title(t) -> 写 title 并置 dirty（同步标签标题）
        // Event::ClipboardStore(_, text) -> 发消息给 UI 线程写剪贴板（OSC 52 仅写）
        // Event::Bell / Event::Wakeup / Event::ColorRequest -> 置 dirty / 回送颜色查询响应
        // OSC 7 working directory（具体 variant 名以锁定的 alacritty_terminal 0.26 源码为准）-> 写 cwd（SFTP Follow CWD 用）
    }
}
```

- 字节流喂入：后台从 `rus-term-core` 收到 PTY stdout/stderr `Bytes` 后，调用 `processor.feed(...)`（`alacritty_terminal::vte::ansi::Processor`）。注意在喂入前**旁路复制一份原始字节**用于会话日志落盘（如果开启日志，参照旧版行为）。
- 版本锁定：crates.io 当前最新 `alacritty_terminal` 为 `0.26.0`（已通过 crates.io API 查询确认）。M0 拉下源码后核对 `Term::new`、`resize`、`Event` 变体、`renderable_cells()` API 的实际签名并固定精确版本。

### 4.2 渲染流程（GPUI `Element` 四段式）

`TerminalElement` 实现 GPUI `Element`（`request_layout` / `prepaint` / `paint`）：

1. **`request_layout`**：返回填满所在分屏窗格的 `taffy` 布局尺寸；用当前主题 `font_size`（默认 13px，可 `Ctrl+=`/`Ctrl+-` 缩放）和等宽字体字形步进测量 `cell_w`，`cell_h = round(font_size * line_height_ratio)`（默认行高比 1.25 或按字体度量）。
2. **网格尺寸同步（几何变化时）**：
   - `cols = floor(content_width / cell_w)`，`rows = floor(content_height / cell_h)`（最小 2×1，留 4px 内边距）。
   - 当 `(cols, rows)` 与上次不同：`term.lock().resize(TermSize{...})` 更新本地网格，同时调用 `rus-term-core` 的 `session.resize(cols, rows)` 通知远端 PTY。拖动分屏条期间只在尺寸整数变化时触发，不会重复空发。
3. **`prepaint`（锁定网格，生成绘制计划）**：
   - `let mut term = term.lock();` 读取当前视口（含 `display_offset` 回滚偏移）的可见单元格。
   - 生成背景批：遍历行内连续相同非默认背景色的列区间，合并成 `Vec<(Bounds, Hsla)>` 背景矩形（比逐格画 quad 少 1–2 个数量级 draw call；Argus vendor 渲染器对合并 quad 批有专门优化）。
   - 生成文本 run：把连续 `(fg_color, flags_bold, flags_italic, flags_underline, flags_inverse)` 相同的单元格合并成一个字符串片段 `CellRun { col_start, cell_span, text, style }`。注意跳过被 2 列宽字符覆盖的尾随 spacer 列，宽字符按 `col_start` 的精确 X 坐标放置（使用 GPUI `TextSystem` 的自定义 `ShapedLine` 绘制并在必要时显式 `x` 偏移，确保中文与后续 ASCII 不错位——M1 必测「中文+ASCII 混排同行 200 次无漂移」）。
   - 生成覆盖层矩形：选区高亮、搜索匹配高亮（`Ctrl+F`）、关键字正则高亮（移植 `term-tools.ts` 的 `DEFAULT_HIGHLIGHT_RULES`，80ms 节流扫描可见行，作为颜色/背景覆盖层叠加而不改写网格颜色）、光标（Block / Beam / Underline，根据 DECSCUSR 光标样式模式显示）。
4. **`paint`**：按 `背景 quads → 选区/高亮 → ShapedLine 文本 → 光标 → 滚动条（可选细条）` 顺序绘制。支持 16 色 ANSI、256 色、TrueColor、inverse/bold/dim/italic/strikethrough。

### 4.3 键盘、IME 与鼠标交互规则

- **键盘映射（`KeyDownEvent`）**：
  - 普通可打印字符与组合修饰：`Ctrl+C`（有选区且配置「Ctrl+C 复制」时优先复制，否则发 `\x03`）、`Ctrl+V`（粘贴，带 bracketed-paste 包装 `\x1b[200~...\x1b[201~`）、`Ctrl+D`、方向键（区分光标正常模式与应用模式 `\x1bOA` vs `\x1b[A`）、Home/End/Insert/Delete/PgUp/PgDn、F1–F12、Backspace（按设置发 DEL `\x7f` 或 BS `\x08`）。
  - 修饰参数编码：xterm `modifyOtherKeys` 基本序列（如 `Alt+.`、`Ctrl+Arrow` 在 shell 行编辑中常用），实现于 `rus-term-terminal/src/input.rs` 并配 60+ 单元测试用例。
  - 窗格快捷键拦截顺序（由外层 Shell 先捕获，不发给 PTY）：`Ctrl+Shift+D/E` 分屏、`Alt+方向键` 切窗格、`Ctrl+Shift+T` 恢复标签、`Ctrl+Tab` / `Ctrl+Shift+Tab` 切标签、`Ctrl+F` 终端搜索、`Ctrl+K` 工作区模板、`Ctrl+Shift+L` 锁屏、`Ctrl+Alt+H` 跨机历史。避免与 Windows 终端/xterm 习惯冲突。
- **IME（中文输入法）**：
  - 必须支持中文输入：实现 GPUI 的 `EntityInputHandler`（或该平台 GPUI 版本提供的 `ime` / `TextInput` 回调接口，M0 核对 `vendor/gpui/src/input.rs` 与 Argus 的 `Win32_UI_TextServices` 使用点）接入 GPUI 窗口 IME 文本提交；组合串（preedit）在光标处浮层绘制，提交字符串直接经 PTY `write` 发送，**不进 `KeyDown` 字符分支以免重复输入**。M1 验收包含微软拼音输入中文并上屏。
- **鼠标**：
  - 点击窗格聚焦并把 `activePaneId` 切过去；点击 URL（OSC 8 或正则识别 `http(s)://` 且按住 Ctrl）调用系统默认浏览器打开。
  - 本地选择：左键拖选、双击选词、三击选行；`Ctrl+Shift+C` / 右键（按「右键粘贴」设置）复制选区到剪贴板，右键粘贴时读取剪贴板文本发送。
  - 鼠标透传：当远端开启鼠标上报模式（如 `tmux` `mouse on`、`vim`、`htop`）且未按住 `Shift` 时，把按下/移动/抬起/滚轮编码为 SGR 1006（优先）或 legacy 坐标序列发往 PTY；按住 `Shift` 强制本地框选（与 Phase 7 行为一致）。
  - 滚轮：无鼠标上报时滚动本地回滚缓冲（`scroll_display`），在 alternate screen（如 vim）下转换为方向键序列。

### 4.4 会话输入护栏的底层实现位置变化

- 旧 TS 版在 `session-view.ts` 里通过拦截用户输入拼出当前命令行缓冲，匹配 `DEFAULT_GUARD_PATTERNS` 弹确认框。
- 原生版在 `rus-term-view-logic/src/input_tracker.rs` 重写纯 Rust 行缓冲跟踪器：处理可打印字符、Backspace、`Ctrl+U`/`Ctrl+W`/`Ctrl+A`/`Ctrl+E`、Tab（保守失效清空，防补全后绕过检测）、方向键历史（保守标记需确认或清空缓冲），遇到回车 `\r` 前检查正则。
- 只对**人工键盘输入**做逐键缓冲护栏；`session.exec`、Snippet 批量下发、命令广播走各自的风险确认入口，不重复触发逐键拦截。

---

## 5. SSH 核心抽取（`engine` → `rus-term-core`）

### 5.1 现有耦合点（已核实源码）

`engine/src` 各模块功能已经完整，但与 WebSocket 传输层直接纠缠在类型签名里：

- `session.rs`（623 行）、`ssh.rs`（407 行）、`sftp.rs`（639 行）、`tunnels.rs`（570 行）、`stats.rs`（237 行）的函数大量接收 `out_tx: &mpsc::UnboundedSender<tokio_tungstenite::tungstenite::Message>`，输出要么是 JSON `Value`（`sftp.rs` 的 `list`/`mkdir` 等返回 `Result<Value, String>`），要么是手工拼的 5 字节头二进制帧（`FRAME_STDIN/STDOUT/STDERR = 0x01/0x02/0x03`）。
- `ssh.rs` 中的 `Prompter`（主机密钥确认、keyboard-interactive 2FA、加密私钥口令询问）通过 `out_tx` 发 JSON-RPC 请求事件，再由 `handler.rs` 里的 `HostKeyWaiters / KbdWaiters / PassWaiters`（oneshot map）接收 `hostkey.respond` / `auth.kbdinteractive.respond` 回复。
- `auth.rs`（365 行）本身相对干净：密码/公钥/加密私钥/keyboard-interactive/Agent（含 Windows OpenSSH 命名管道）已实现；`pageant` crate 是 `cfg(windows)` 依赖。
- `tunnels.rs` 使用 `tokio::net::TcpListener` 和 UDS，Windows 下 `tokio` 编译 `unix` 相关代码处需检查条件编译（跨平台 `cargo-xwin` 已编译通过，说明原作者已做 cfg 隔离；迁入 workspace 后用 MSVC target 原生复核）。
- `test_sshd.rs`（1100+ 行，位于 `engine/src/bin/`，feature `test-server`）内含 `run_shell_command` 与 `virtual_to_local`：用于自包含 E2E。M1 需要检查它在 Windows 本机跑时的 shell 调用（如 `sh -c` / `bash`），必要时让它在本机测试走 Windows 自带 OpenSSH 或 `cmd.exe` 分支，保证 Windows CI 自包含不依赖外部机器。

### 5.2 抽取方案（不推倒重写）

1. **创建 `crates/rus-term-core`**，将上述业务文件从 `engine/src/` 物理移动（`git mv` 保留历史）进来，`lib.rs` 统一导出：
   ```rust
   #[derive(Clone)]
   pub struct CoreHandle { inner: Arc<CoreInner> }

   pub enum CoreCommand { /* ConnectionOpen, PtyOpen, PtyWrite(Bytes), PtyResize, PtyClose,
                             Sftp*, Tunnel*, Stats*, Exec*, RespondHostKey, RespondAuth, ... */ }

   pub enum CoreEvent {
       PtyOutput { session_id: String, data: Bytes },
       PtyExit { session_id: String, code: Option<i32> },
       ConnectionLatency { connection_id: String, rtt_ms: f64 },
       ConnectionDisconnected { connection_id: String, reason: String },
       HostKeyPrompt { req_id: String, host: String, port: u16, fingerprint: String, algorithm: String },
       AuthPrompt { req_id: String, session_id: String, kind: AuthPromptKind, questions: Vec<String> },
       SftpProgress { transfer_id: String, done: u64, total: u64 },
       SftpDone { transfer_id: String, result: Result<SftpDoneInfo, String> },
       TunnelChanged, Stats { connection_id: String, sample: StatsSnapshot },
   }
   ```
2. **用类型化事件替换 `tungstenite::Message`**：
   - `send_binary(...)` / `send_error(...)` 改为向 `CoreEvent` channel（`tokio::sync::broadcast` 或每订阅者 `mpsc::Sender<CoreEvent>`）发送结构体。PTY 数据直接传 `bytes::Bytes`（零拷贝引用计数，比 `Vec<u8>` 再 base64/帧封装快得多）。
   - `Prompter` 内部保留原有 `oneshot::Sender` waiter map 机制不变，只是把「发 WS JSON 给前端」换成「发 `CoreEvent::HostKeyPrompt` / `AuthPrompt` 给订阅者」；前端回调用 `core.respond_hostkey(req_id, accept, remember)` 解对应的 oneshot。
   - `sftp.rs` 返回 `serde_json::Value` 的函数改为返回强类型 `SftpListResult` / `Vec<SftpEntry>`（只在并存期 WS 薄壳里序列化成原 JSON 形状）。
3. **`engine/` 变薄 WS 壳（并存期）**：
   - `engine/src/server.rs`（746 行，JSON-RPC `dispatch`）保留协议方法名和参数兼容，内部把 JSON 参数转成 `rus-term-core` 的类型化调用，把 `CoreEvent` 转回原来的 JSON 通知和 5 字节二进制帧。
   - 这样旧 Electron 前端不用改一行代码，且 `tests/e2e/*.py` 继续在共享的同一套 core 代码上跑回归——核心 bug 修一处，两边同时受益。
4. **取消的假设**：
   - 原生 GPUI 路径里**不再有** `RUS_TERM_AUTH_TOKEN`、stdout 读取端口、stdin EOF 防孤儿进程、引擎崩溃子进程自动重启逻辑。核心在进程内，App 退出时通过 RAII `Drop` 断开 SSH 句柄；Tokio runtime 退出前给 300ms 优雅 disconnect，超时强杀任务。
   - 断线自愈与重登逻辑从 `app/src/engine-bridge.ts` + `renderer.ts` 搬到 `src-gpui` 的会话控制器：监听 `ConnectionDisconnected` / `PtyExit`，清理失效 `Connection` 句柄，按保存的非密配置 + Vault 内凭据自动重连并恢复 `startupCommand` / tmux 接回。

---

## 6. 凭据、数据与文件格式兼容（重要：不能弄丢用户已存密码）

### 6.1 已核实的现有数据位置与加密格式

本机实际探测结果（只读取格式头，未打印任何明文秘密）：

- 用户目录存在两份 Electron `userData`：
  - **`%APPDATA%\RusTerm`**（打包版 productName，真实数据在此）：含 `connections.json`（2279 B）、`credentials.json`、`settings.json`、`snippets.json`、`snippet-packs.json`、`workspace.json`、`Local State`、`keys/*.bin`。
  - `%APPDATA%\rus-term-app`（开发态）：只有少量测试连接。
- `safeStorage` 密文实际格式：Electron 38 在 Windows 上启用了 Chromium `os_crypt` AES-GCM 方案，**不是**直接裸调 DPAPI 加密每个字符串：
  - `credentials.json` 的 `secretEnc` 和 `keys/*.bin` base64 解码后前缀均为 **`v10`**（`v10` + 12 字节 nonce + AES-256-GCM 密文与 16 字节 tag）。
  - 32 字节 AES 主密钥保存在同目录 `Local State` 的 `os_crypt.encrypted_key`（base64，解码后带 `"DPAPI"` 前缀，用 Windows `CryptUnprotectData` 解开）。

### 6.2 原生版加密方案与迁移规则

1. **新秘密的原生存储格式 `RT01`**：
   - 原生新写入/修改的密码与私钥口令用 Windows `CryptProtectData`（带应用专属 entropy `"RusTerm.NativeVault.v1"`，当前用户作用域）直接加密，base64 后加前缀 `"RT01:"` 区分，存放于 `native-vault.json`（结构：`{ version: 1, secrets: { [connUuidOrKeyId]: { secret?: string, passphrase?: string } } }`）。
   - 存放文件权限通过目录 ACL（用户私有目录）保护；锁屏（`Ctrl+Shift+L`）时立即清零内存中的已解密口令缓存（复用 `zeroize` crate），恢复锁定前的语义：批量执行与新连接需要密码而内存无缓存时拒绝执行，与 Phase 8 安全规则一致。
2. **旧数据一次性导入（非破坏性）**：
   - 首次启动原生版且检测到 `%APPDATA%\RusTerm\connections.json` 存在时，执行自动导入向导（或直接静默导入并写迁移报告日志）：
     a. 从 `Local State` 读 `os_crypt.encrypted_key`，去 `"DPAPI"` 头，`CryptUnprotectData` 解出 32B AES 密钥。
     b. 对 `connections.json` 的 `secretEnc/passphraseEnc`、`credentials.json` 的 `secretEnc` 做 AES-256-GCM 解密 → 立即转存为 `native-vault.json` 的 `RT01` 密文，与原 connection UUID 绑定。
     c. `keys/*.bin` 同样解出私钥明文，按原权限写入原生密钥库目录（或直接从原路径读入内存使用并加密入库）。
   - 解密用 Rust `aes-gcm` crate（纯 Rust，跨平台测试方便）+ `windows` crate 的 `CryptUnprotectData`；非当前用户/密钥缺失时优雅降级为「无密码连接」，提示用户重输一次，绝不 panic。
   - **并行期写冲突约定**：并存期内允许 Electron 与原生版同时安装，但**不建议两边同时修改同一连接的密码**。因为旧 Electron 只认 `v10`（safeStorage 自己写的），原生只把自有修改写进 `native-vault.json` 并优先读它（找不到 `native-vault.json` 条目时才回退解 Electron 密文）。非密字段（主机、端口、备注、分组、标签、`envLevel`、快捷键等）仍读写共享的 `connections.json`，保持两边都能看见新加的主机。
3. **其余 JSON 文件直接复用现有 schema**：
   - `settings.json`、`snippets.json`、`snippet-packs.json`、`workspace.json`、`command-history.json`、`workspace-presets.json`、`keys/index.json`：字段定义已存在于 `app/src/shared.ts` 与 `main.ts`，用 Rust `serde` struct（`#[serde(rename_all = "camelCase", default)]`）1:1 复刻并写兼容性测试（用脱敏样例 JSON 做 fixture 双向反序列化测试）。
4. **数据目录隔离（保护真实数据）**：
   - 原生版默认数据目录为 `%APPDATA%\RusTerm`（与打包版一致，保证平滑过渡）。
   - **开发与测试默认走隔离目录**：debug 构建或未打包启动时默认使用 `%LOCALAPPDATA%\RusTermDev`，或显式支持环境变量 `RUS_TERM_DATA_DIR` / CLI `--data-dir <path>`（参考 Argus 的 `ARGUS_TEST_DATA_ROOT` 隔离设计）。只有显式点「从旧版导入」时才读 `%APPDATA%\RusTerm`。
   - 所有 JSON 文件写入一律「写同目录 `.tmp` → 原子 rename 替换」（用 `windows` crate `MoveFileExW(..., MOVEFILE_REPLACE_EXISTING)` 或 Rust `fs::rename` 配合先删目标策略，封装统一 `atomic_write` 函数）。
5. **备份格式互通**：`app/src/vault-backup.ts` 使用 `scrypt(N, r, p, maxmem=64MiB)` 派生 32B key + AES-256-GCM + `timingSafeEqual`。原生版用 `scrypt` 与 `aes-gcm` crate 按 `vault-backup.ts` 中 envelope JSON 的字段名、salt/iv/tag base64 编码完全对齐实现，并用 Node 生成一份加密备份 fixture 在 Rust 测试里解密成功（证明双向兼容）。

---

## 7. 前端 TS 模块 → 原生模块迁移映射全表

下表把现有约 1.1 万行 TS 前端与 4500 行 Rust 引擎逐文件映射到目标位置，确保迁移范围无遗漏。

### 7.1 `engine/src/`（迁入 `rus-term-core`，`engine/` 留薄壳）

| 现有文件 | 行数 | 去向 | 改动要点 |
|---|---|---|---|
| `ssh.rs` / `auth.rs` / `handler.rs` | 407/365/240 | `rus-term-core/src/ssh.rs`, `auth.rs`, `handler.rs` | 保留 russh 配置/ProxyJump/ProxyCommand/Agent/known_hosts 逻辑；`Prompter` 改发 `CoreEvent` + oneshot |
| `hostkeys.rs` | 194 | `rus-term-core/src/hostkeys.rs` | `~/.ssh/known_hosts` 读写、哈希条目处理保持原样 |
| `session.rs` | 623 | `rus-term-core/src/session.rs` | 去掉 tungstenite `Message` 与 `0x01` 帧头，输出 `Bytes` 的 `CoreEvent::PtyOutput`；保留 `Connection` 引用计数模型 |
| `sftp.rs` | 639 | `rus-term-core/src/sftp.rs` | `Value` 返回改强类型 struct；保留 128 KiB 分块、cancel token、服务器到服务器 `transfer` 流式 SHA256 |
| `tunnels.rs` | 570 | `rus-term-core/src/tunnels.rs` | 逻辑基本原样迁移；Windows 下复核 UDS cfg |
| `stats.rs` | 237 | `rus-term-core/src/stats.rs` | 保留 `/proc` exec 采样与差分计算；返回 `StatsSnapshot` 结构体 |
| `protocol.rs` / `server.rs` / `main.rs` | 65/746/99 | 留在 `engine/` 作薄 WS 壳 | `server.rs` 只做 JSON-RPC ↔ `rus-term-core` 类型转换；`engine/src/bin/test_sshd.rs` 移至 `crates/rus-term-core/src/bin/` 供原生测试直接用 |

### 7.2 `app/src/`（迁移到 `rus-term-view-logic` / `rus-term-vault` / `src-gpui`）

| 现有 TS 文件 | 行数 | 原生去向 | 说明与优先级 |
|---|---|---|---|
| `split-layout.ts` | 182 | `rus-term-view-logic/src/split_layout.rs` | M2：二叉树 split/tab、ratio 夹取、几何方向找最近兄弟叶节点、序列化/反序列化 |
| `tmux.ts` | 237 | `rus-term-view-logic/src/tmux.rs` | M2：保留 Phase 7 全部细节（探测命令、`new-session ... \; set-option mouse on`、多窗格固化名、`list-sessions` attached 轮询） |
| `snippet-packs.ts` / `snippets-panel.ts` | 126/405 | `rus-term-view-logic/src/snippet_packs.rs` + `src-gpui/src/panels/snippets.rs` | M3：内置 `linux-ops` 19 条原样搬运、`snippet-packs.json`、风险正则（含 `curl/wget \| bash` → deploy 且强制 `noEnter`）、`mutate/deploy/prod` 确认流 |
| `term-tools.ts` | 110 | `rus-term-view-logic/src/term_tools.rs` + `terminal_element.rs` 高亮层 | M5（护栏部分提前到 M3）：国旗 emoji、`matchGuardPattern`、`DEFAULT_GUARD_PATTERNS`、80ms 节流正则高亮（不依赖 xterm marker，改为绘制层覆盖色） |
| `key-store.ts` / `credential-store.ts` | 334/125 | `rus-term-vault` + `src-gpui/src/panels/vault.rs` | M3：`keys/index.json` 引用计数与删除前检查 `usedBy`；`ssh-keygen.exe`（系统 `C:\Windows\System32\OpenSSH\ssh-keygen.exe` 已存在）做公钥派生/指纹或纯 Rust `ssh-key` crate；锁屏拒绝写 IPC 改为拒绝服务调用 |
| `vault-backup.ts` | 98 | `rus-term-vault/src/backup.rs` | M3：scrypt + AES-256-GCM，含 scrypt 参数上限防内存炸弹（maxmem 64MiB） |
| `history-panel.ts` + `main.ts` 历史段 | 121+ | `rus-term-view-logic/src/history.rs` + `panels/history.rs` | M3：`command-history.json`（上限 2000 条）、按 `connKey` 隔离持久化、口令参数脱敏为 `***` 不误伤 `-p 端口`（正则规则从 `main.ts` 逐条搬入单测）、`Ctrl+Alt+H` 跨机检索 |
| `session-view.ts` / `renderer.ts`（窗格与标签部分） | 562/2342 | `src-gpui/src/shell.rs`, `workspace_model.rs`（视图无关部分入 `rus-term-view-logic`） | M2：标签生命周期、分屏窗格焦点、单击复用标签 / Ctrl+点击强制新标签 / 右键菜单、并行恢复、断线重连提示、会话日志、OSC 标题同步标签名 |
| `sftp-panel.ts` / `sftp-edit.ts` | 850/150 | `src-gpui/src/panels/sftp.rs` + `core` | M4：路径栏+面包屑+列表、重命名/权限/删除确认、拖拽上传（GPUI 窗口 `FileDrop` 事件）、递归目录传输、同名冲突三选（覆盖/跳过/取消）、SFTP 按 `connectionId` 缓存、Follow CWD（OSC 7）、远端直编缓存目录 + 本地文件变更防抖 300ms 回传前核 SHA256（防远端同时被改覆盖）、服务器间直传 |
| `tunnel-panel.ts` | 407 | `src-gpui/src/panels/tunnels.rs` | M4：`-L/-R/-D` + UDS 表单、状态列表、随连接 `Profile.tunnels` 自动拉起与手动停止 |
| `stats-panel.ts` | 170 | `src-gpui/src/panels/stats.rs` | M4：CPU/内存/磁盘/网络/uptime 卡片与进度条（复用 Argus 风格，不引入复杂图表库） |
| `fleet-panel.ts` | 849 | `rus-term-view-logic/src/fleet.rs` + `src-gpui/src/panels/fleet.rs` | M5：命令广播（当前标签分屏或勾选会话）、Batch Exec 并发池上限 16（复用已连接 `connectionId` 或临时建连，导出 Markdown 报告）、Batch Push（并行 SFTP + 远端 `sha256sum`/`shasum` 核对） |
| `workspace-presets.ts` + Matrix | 67+ | `rus-term-view-logic/src/presets.rs` + `panels/matrix.rs` | M5：手动维护 `countryCode` 国旗 emoji / `tags` / `envLevel`（零联网）；Matrix 用 `stats.now` 轮询、磁盘 >90% / 持续高 CPU / 断连标红置顶、点击跳标签；`workspace-presets.json`（`Ctrl+K` 切换） |
| `theme.ts` / `styles.css` / `ui-dialog.ts` | 116/—/179 | `src-gpui/src/theme.rs`, `dialogs.rs` | M1/M3：CSS 不迁移，按 `docs/STYLE.md` 用 GPUI 样式 API + `resources/theme.json` 重写组件视觉（按钮、输入框、下拉、标签、右键菜单、modal、tooltip） |
| `main.ts` / `engine-bridge.ts` / `engine-client.ts` / `preload.ts` / `shared.ts` | 1473/844/193/199/573 | 类型入各 crate `model.rs`；进程/IPC 职责由架构直接取代 | `shared.ts` 的 `Profile`/`AppSettings`/`TunnelSpec` 等类型用 `serde` 转成 `rus-term-view-logic::model`；其余 Electron IPC/窗口/MessagePort/token/进程守护代码不迁移，随 M5 删除 |
| `settings-renderer.ts` / `settings.html` | 235 | `src-gpui/src/settings_view.rs` | M3：分区与现有设置页一致（外观 / 终端 / 安全护栏 / 密钥与凭据 / 备份与恢复），原生窗口内设置浮层或独立窗口（建议主窗内模态大浮层，少一套跨窗同步复杂度），配置修改即时生效并广播内部事件 |
| `minimal.ts` / `minimal.html` | 71 | 不迁移 | 旧无头/精简测试页，原生测试用 `gpui_test` 取代 |

---

## 8. 分阶段实施路线图（M0 → M5）与验收门禁

每个里程碑必须满足**可编译、有自动化测试、有实机验证**后才进入下一里程碑；不要在功能未闭环时并行摊大饼。每个里程碑完成后单独提交（Conventional Commits，英文 commit message，正文可注明原生迁移）。

### M0：本机工具链、Vendor 与最小窗口跑通（预计 1–2 天）

> **状态（2026-12-27）：已完成并通过验收。**
> - 本机已装 VS 2022 Build Tools（VCTools 14.44 + Win11 SDK 22621，含 `fxc.exe`）与 Rust `1.101.0` MSVC；`scripts/setup-msvc.ps1 -CheckOnly` 自检通过。
> - `vendor/` 三件套（Argus commit `d0b2cde1e01593b53fc82116d837f223a056379c`）已入库；`gpui-component` / `gpui-base` / `gpui-kit-assets` 在 `src-gpui/Cargo.toml` 锁死 `=1.0.0`（避免范围依赖漂移到 1.1.x 后 `ScrollDelta` 变体不匹配 vendor `gpui`）。
> - `russh`（rev `44cdd087`，`ring` 后端 + 原默认算法 feature）在本机 MSVC 2m26s 编译通过，构建日志确认**未调用 CMake / NASM / aws-lc-sys**。
> - 窗口验收注意：Argus 定制平台默认走 DirectComposition，未接 Mica 背景时会黑屏；启动时在 `application()` 前调用 `gpui_kit::request_windows_opaque_window()`（配 `WindowBackgroundAppearance::Opaque`）后实色背景正常绘制。实机已验证 1360×860 窗口、中文渲染、Cascadia Mono 字符串、深浅色切换即时生效、标题栏拖动及最小化/最大化/还原。
> - 门禁：`cargo build`、`cargo build --profile quick`、`cargo test -p rus-term-view-logic`、`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`node scripts/check-repo-hygiene.mjs` 全部通过。

**任务清单**
1. 编写 `scripts/setup-msvc.ps1` 下载并安装 VS 2022 Build Tools（VCTools + Win11 SDK）与 Rust `1.101.0-x86_64-pc-windows-msvc`；记录安装日志。
2. 创建根 `Cargo.toml`、根 `rust-toolchain.toml`（`1.101.0`）、`vendor/` 三目录复制 + `vendor/PROVENANCE.md` + 根 `resources/theme.json` 初稿。
3. 建立四个空骨架 crate（`rus-term-core`、`rus-term-vault`、`rus-term-view-logic`、`rus-term-terminal`）与 `src-gpui`。
4. `src-gpui` 用 `gpui_kit::application()` 弹出 1360×860 原生窗口，带自绘标题栏、深浅色主题切换按钮、Segoe UI / 微软雅黑中文标签文本、Cascadia Mono 测试字符串 `ssh user@host -p 22`。
5. 在 `rus-term-core` 上先做一次最小依赖验证：引入 `ring` 后端的 `russh` 能在本机 MSVC 下编译通过。

**验收门禁（全部通过才算完成）**
- `cargo build` 与 `cargo build --profile quick` 成功，产出 `target/debug/rus-term.exe`，不依赖任何 `../Argus` 路径或外部 DLL（仅系统 DLL）。
- 实机打开窗口：中文字体回退清晰、标题栏拖动/最大化/最小化正常、切换深色背景色即时生效。
- `cargo test -p rus-term-view-logic` 能跑通示例测试。
- `russh`（`ring` 后端）编译通过，确认没有因为缺 CMake/NASM 失败。

### M1：核心抽取 + 单连接终端垂直切片（预计 4–6 天）

**任务清单**
1. `engine/` 核心业务按第 5 章抽入 `rus-term-core`；`engine/` 改成 WS 薄壳，保持 JSON-RPC 协议与帧格式不变；删除 `engine/rust-toolchain.toml` 并入根 workspace。
2. `test_sshd` 移入 `rus-term-core/src/bin/test_sshd.rs`（feature `test-server`），修好 Windows 本机启动与 shell 执行兼容性；确保 `tests/e2e/` 现有 Python 测试仍然通过。
3. 完成 `crates/rus-term-terminal`：封装 `alacritty_terminal`、`TermSize`、键盘序列编码（`input.rs` 单测覆盖常用组合键）、OSC 标题/CWD/OSC 52 事件处理、回滚、鼠标编码。
4. 完成 `src-gpui/src/terminal_element.rs`：可见网格背景 quad + `ShapedLine` 文本绘制、光标、滚动、基本选区复制与粘贴（含 bracketed paste）。
5. 最小可用 UI：顶部连接输入栏（主机/端口/用户名/密码或私钥路径），连接状态显示；连接中触发 `HostKeyPrompt` / `AuthPrompt` 时弹原生模态框处理（指纹展示、记住写入 `known_hosts`、2FA 多轮问答、私钥口令）。

**验收门禁**
- 本机 `cargo test -p rus-term-terminal -p rus-term-core` 全绿（含自包含 `test_sshd` 启动后登录的集成测试）。
- 原 Python E2E（`tests/e2e/`）连新薄壳 `rus-term-engine.exe` 通过，证明抽取未破坏旧 Electron 路径。
- 原生窗口实机连 `test_sshd`：密码与密钥登录成功；`ls -la`、中文输出、ASCII 表格、`vim`/`nano`（或 `test_sshd` 模拟全屏 alternate screen 程序）、`htop` 式颜色渲染正常；拖窗口边框 resize 后远端 `stty size` 行列数匹配；Ctrl+C 中断命令有效；微软拼音输入中文上屏成功。

### M2：侧栏连接、标签、分屏与 tmux 接回（预计 4–5 天）

> **状态（2026-12-28）：已完成并通过验收。**
> - `rus-term-view-logic` 新增 `model.rs`、`split_layout.rs`、`tabs_model.rs`、`workspace.rs`、`tmux.rs`、`storage.rs`（纯逻辑无 GPUI 依赖），覆盖分屏树比例 0.15–0.85 钳制、几何导航、序列化往返、tmux 脚本生成、工作区脱敏与原子写入。
> - 原生 UI 拆分为 `shell.rs` + `shell/`（标签/窗格/侧栏回调/工作区恢复/断线重连）、`sidebar` / `right_toolbar` 面板、`tabs.rs`、`split_view.rs`（含分隔线拖动 overlay 与最大化）、`dialogs_modals.rs`（连接编辑、tmux 多会话选择、确认框）、`tmux_flow.rs`（启动命令 / tmux auto·create 探测 / 会话名固化接回 / 无 tmux 回退）。
> - 修复「信任并记住」后主线程卡死：根因是 `start_pane_boot` 在已持有 `ShellView` 可变借用的调用栈里再次 `weak.update(cx, ...)` 触发 GPUI EntityMap 二次租借 panic；改为直接传 `&mut ShellView` 解析启动配置。同时修复右键菜单同步开弹窗被 `PopupMenu::dismiss` 立即关闭、tmux 选择弹窗「新建」按钮未写入选择值的问题。
> - 自动化与实机验收：`cargo test --workspace --features rus-term-core/test-server` 全绿，`cargo clippy --workspace --all-targets --features rus-term-core/test-server -- -D warnings` 零告警；Windows 实机非侵入式 E2E（仅 `PostMessageW` 后台投递鼠标/键盘消息，不移动物理光标、不抢前台）38/38 通过（侧栏增删改查/克隆/搜索、信任主机密钥、启动命令、4 窗格共享连接、分割线拖动与钳制、最大化/还原、tmux 弹窗、重启恢复）；另在真实 OpenSSH + tmux 3.5a 环境完成接回冒烟验证。

**任务清单**
1. `rus-term-view-logic` 完成 `model.rs`（`Profile`/`TunnelSpec`/元数据字段）、`split_layout.rs`、`tmux.rs` 及高覆盖率单测（直接对照现有 TS 单测/行为写用例）。
2. 左侧连接栏：分组显示、搜索过滤（名称/主机/用户名/标签/国家码）、国旗 emoji、单击复用已有标签（断开则原地重连）、`Ctrl+点击` 或右键「新建标签打开」、右键菜单（连接 / 新标签连接 / 编辑 / 克隆 / 删除确认）、「+ 新建连接」编辑表单弹窗。
3. 标签系统：顶部标签条（或标题栏内标签区）、新建/关闭/重开（`Ctrl+Shift+T`）、拖拽调整顺序与分组标记、OSC 标题同步（可配置优先级）、双击重命名、并行恢复。
4. 二叉树分屏：分割线拖动调比例（0.15–0.85）、`Ctrl+Shift+D/E` 横纵分屏、`Alt+方向键` 几何导航、`Alt+Enter`/双击或按钮最大化当前窗格、每窗格共享底层 `Connection`（引用计数：关一个窗格不断其它窗格，最后一个引用释放才关 SSH）。
5. 工作区恢复：`workspace.json` 读写（不含口令、不回放盲目隧道监听）+ `settings.json` 中 `startupCommand`、`tmuxMode`（off/auto/create）探测与多窗格会话名固化接回、无 tmux 回退、断线自动重登（按配置开关）。

**验收门禁**
- `rus-term-view-logic` 分屏树/tmux 脚本生成单测全绿（含 ratio 边界、几何导航不越界、序列化往返无损）。
- 实机：一个 SSH 连接同时分出 4 个窗格互不干扰；关闭其中 2 个后 SFTP/其余 PTY 不受影响；全部关闭后 SSH 底层连接关闭；重启 `rus-term.exe` 后恢复标签与分屏布局并自动重连。

### M3：凭据库、安全护栏、指令包、历史与设置（预计 5–7 天）

> **状态（2026-12-29）：功能与自动化门禁完成，实机 E2E 尚未全绿。**
> - 已实现：DPAPI 原生凭据库与旧版数据导入、密钥库与加密备份、Agent/SSH 配置、认证重试、prod 护栏与锁屏、片段包与历史、五分区设置（`settings_view.rs` + `settings_view/`）。
> - 自动化：`cargo test --workspace --features rus-term-core/test-server`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all --check`、`node scripts/check-repo-hygiene.mjs` 全部通过。
> - 稳定性修复：`render()` 内不再同步调用 `focus_pane`（改为 `cx.defer`）；2FA/私钥口令弹窗补 `on_ok`，Enter 提交而非被当作取消；弹窗不得在 `Root` 挂载前打开。
> - **遗留问题（M3 实机验收未闭环，进入 M4 前需处理）**：
>   1. `scripts/e2e-m3-win.ps1` 最近一次（对应修复前构建）43 通过、14 失败，上述修复后未复测。
>   2. 护栏弹窗关闭后紧随输入的命令（`ssh -p 22 ...`、`rm -rf /tmp/nonexistent_m3` 确认路径）未写入 `command-history.json`，而之后的 `sshpass -p` 命令能写入；怀疑弹窗关闭后焦点未回终端或 `guard_in_flight` 未清除，尚无证据，需在 `ask_guard_confirm` / `guard_in_flight` 处加 `tracing` 日志后复现。「跨机搜索命中 `ssh -p 22`」是该问题的连带失败。
>   3. 片段面板点「+ 新建片段」后辅助功能树中找不到编辑器输入框（`Edit count=0`），导致保存新片段、卡片查找、片段运行 3 项连带失败；内置 `linux-ops` 数据层默认启用，UI 层原因未定位。
>   4. 正确 PIN 解锁超时：`verify_pin` 用 scrypt（`log_n=14`），debug 构建下耗时可能超过脚本 5 秒等待，未实测；DevVault「已连接」与 EncKeyRetry 连接成功两项超时无应用日志（`app.err`/`app.out` 为空），无法区分连接失败与检测时机问题。
>   5. E2E 脚本中「物理鼠标坐标未移动」「前台焦点未切换」「启动未抢前台」三项判定不可靠（脚本无相应调用，新进程启动本身会获得前台，也可能是用户手动操作），应改为仅记录不判失败。
>   6. `src-gpui/src/dialogs_extra.rs` 为 M2 遗留，1013 行超过 800 行硬上限，待拆分。
>   7. 实机 E2E 须遵守：不移动物理鼠标、不切换前台窗口，且应在卡死时先看日志而非反复重跑。

**任务清单**
1. `rus-term-vault`：DPAPI `RT01` 加解密、`native-vault.json`、旧版 `v10` AES-GCM（`Local State` + `CryptUnprotectData`）导入器、`keys/` 密钥库（导入私钥、生成新密钥、查看公钥/指纹、部署公钥到远端并检查 `usedBy` 引用）、`vault-backup.ts` 兼容的加密备份/恢复。
2. 安全弹窗与守卫：keyboard-interactive 多轮、私钥口令缓存与重试、prod 环境 `input_tracker.rs` 高危命令回车前拦截确认；锁屏（`Ctrl+Shift+L` 高斯模糊/深色遮罩 + 可选 4–16 位 PIN scrypt 校验）清空内存口令缓存并拒绝凭据写入与批量操作。
3. 命令片段面板：用户片段增删改、分组筛选、快捷键绑定、`{{host}}/{{user}}/{{port}}/{{name}}` 变量展开、`linux-ops` 内置包与本地 JSON 包导入/启停/卸载、只读包条目「仅插入 / 复制为我的片段」、`risk`/`confirm`/`noEnter` 统一 `run_snippet` 执行路径。
4. 历史面板：已提交指令按 `connKey` 持久化（含 `startupCommand`）、口令参数脱敏正则、锁屏不记录、按当前连接过滤与 `Ctrl+Alt+H` 跨机检索。
5. 原生设置界面（外观 / 终端 / 安全护栏 / 密钥与凭据 / 备份与恢复五个分区），设置改动即时应用到主题、终端字号/回滚行数/配色、复制粘贴行为、日志开关与护栏正则。
6. Agent（Windows OpenSSH 命名管道 + Pageant 已在 `core` 内）与 `~/.ssh/config` 别名/IdentityFile 导入/匹配设置界面。

**验收门禁**
- `rus-term-vault` 单测：DPAPI 往返、用 Node 生成 `v10` 测试密文与 `Local State` 后由 Rust 成功解出、备份 fixture 跨语言解密互认。
- 实机：从 `%APPDATA%\RusTerm`（测试副本）导入已有连接与密码后，无需重输密码直接连接成功；锁屏后再解锁，已存密码按安全策略要求验证；prod 会话输入 `rm -rf /tmp/x` 弹确认而普通片段确认逻辑不误伤 `-p 22`。

### M4：SFTP、隧道与服务器监控（预计 4–6 天）

**任务清单**
1. 右侧工具栏切换器：SFTP / 隧道 / 监控 / 片段 / 历史 / 协同（图标 + tooltip + 激活指示条，延续 Argus 侧栏样式）。
2. SFTP 面板完整能力：连接级缓存、面包屑路径与目录刷新、权限/重命名/新建目录/删除确认、本地文件对话框（`rfd` crate）上传下载、窗口文件拖放上传、递归目录传输与同名冲突三选、128 KiB 分块进度条与取消、完成/失败/清空历史；Follow CWD（OSC 7 开关）；远端文件直编（下载到隔离缓存目录 → 调系统默认编辑器打开 → `notify` crate 监听 300ms 防抖 → 比较远端 SHA256 未变则静默回传，变了先询问）；服务器到服务器 SFTP 直传入口。
3. 隧道面板：`-L` / `-R` / SOCKS5 `-D` / UDS 创建与停止，挂接独立 `connectionId` 或共享连接，`Profile.tunnels` 自动拉起与工作区不盲目重放规则。
4. 监控面板：`stats` 启停、CPU（差分计算）/内存/磁盘/网络速率/uptime 可视化与状态栏 RTT 延迟显示。

**验收门禁**
- 原生 SFTP 上传/下载一个 50 MB 随机文件 SHA256 完全一致，中途取消不残留句柄占用；拖拽本机文件夹递归上传成功；两个远端主机间直传不落本地磁盘。
- 开 `-L` 与 `-D` 隧道后通过本机端口实际 TCP/HTTP 请求穿透成功，关窗格不断隧道，删 Connection 或关 App 后本地监听端口全部释放。

### M5：多机协同、集群总览、打磨、打包与 Electron 退役（预计 5–8 天）

**任务清单**
1. 协同面板：多机命令广播（当前标签全窗格 / 手动勾选目标）、Batch Exec（并发池上限 16、复用已建 `Connection` 或按保存凭据临时建连、导出 Markdown 报告到文件）、Batch Push（并行 SFTP + 远端 `sha256sum`/`shasum` 校验），全部受锁屏护栏约束。
2. Fleet Matrix 总览与工作区模板（`Ctrl+K` 弹窗切换预设、模板内标签布局一键应用与重连）。
3. 终端收尾：搜索条（`Ctrl+F` 增量搜索 + 大小写/高亮）、关键字正则高亮（80ms 节流）、OSC 52 剪贴板写入开关、会话日志按窗格写入、Web 链接 Ctrl+点击打开、崩溃/异常日志 `tracing` 滚动落盘（`%LOCALAPPDATA%\RusTerm\logs`）与检查更新（GitHub Releases API，跳浏览器下载）。
4. Windows 原生打包：
   - `cargo build --release -p rus-term-desktop` 产出单文件 `rus-term.exe`（把主题与图标内嵌或放同级，无需 Node/Electron 运行时，目标包体积从 Electron 的 80–100 MB 降到约 20–35 MB）。
   - 使用 NSIS 制作安装包与便携版（复用 `makensis`，写 `packaging/rus-term.nsi`，生成 `RusTerm-Setup-<ver>.exe` 与 `RusTerm-<ver>-portable.exe`），安装包不携带 `rus-term-engine.exe`。
5. CI 与仓库切换：
   - GitHub Actions `windows-latest` 新 job：`rustup toolchain install 1.101.0 --profile minimal` + `cargo test --workspace` + `cargo build --release` + 自包含 `test_sshd` 集成测试 + NSIS 打包上传 artifact。
   - 发布原生正式版（版本号建议 `0.7.0`，与旧 `0.5.0` 安装包互斥/覆盖关系在 Release Note 写明，默认读取并导入 `%APPDATA%\RusTerm` 数据）。
   - **删除旧壳**：确认原生版验收达标后，删除 `app/`、`engine/`（WS 壳）、`docs/PROTOCOL.md`（归档说明移入 Git 历史）、旧 Electron 打包脚本与 Linux AppImage/deb 发布工作流，更新 `README.md`、`docs/PLAN.md`、`docs/STYLE.md`、`AGENTS.md`。

**验收门禁**
- 打包出的便携版在一台未装 Rust/Node/Electron 的干净 Windows 机器（或同机临时目录解压）直接双击运行，能导入旧配置并完成 SSH / SFTP / 分屏 / 批量执行全流程。
- 现有核心功能矩阵（第 7 章表中标明优先级的项）全部在原生版可用；GitHub Release `v0.7.0` 产物为原生 Windows NSIS + portable 两个安装包。

---

## 9. 测试与质量策略

1. **纯逻辑测试不碰 UI 线程**：`rus-term-view-logic`、`rus-term-terminal`、`rus-term-vault` 的测试用普通 `cargo test` 运行，秒级反馈。重点把 TS 阶段踩过的坑固化为 Rust 单测：
   - Snippet `curl | bash` 风险提升为 `deploy` 且强制 `noEnter`（含管道两侧空格/换行变体）。
   - 口令参数脱敏不误伤 `-p 端口`。
   - 分屏比例夹取 0.15–0.85、关闭叶节点后树合并、邻居几何导航。
   - `v10` 密文解密与备份信封跨语言兼容。
2. **终端仿真回归测试**：用 `alacritty_terminal` 在内存中回放录制好的 ANSI 字节流（中文宽字符、回车覆盖、颜色 SGR、alternate screen 切换、scroll region 滚动、OSC 标题），断言网格行列内容、光标位置与样式属性。
3. **GPUI 视图测试**：使用 `gpui_test`（`gpui` 0.3.0 `test-support` feature，Argus 已在用）测试窗格切换 action、弹窗回调、设置开关对 view model 的影响，不依赖脆弱的坐标点击。
4. **自包含 SSH E2E**：Rust 集成测试拉起 `test_sshd`（随机本地端口、临时密钥与 known_hosts，绝不改用户 `~/.ssh/authorized_keys`），直接通过 `rus-term-core` 测连接/认证/PTY/SFTP/隧道/tmux 命令脚本。Windows 下注意给 `test_sshd` 的命令执行器加 Windows 兼容分支（如检测 `sh` 不存在时用 `cmd /C` 或预置脚本映射）。
5. **实机冒烟脚本**：编写 `scripts/smoke-native.ps1`：编译 `--profile quick` → 在独立 `--data-dir` 临时目录启动 `rus-term.exe` → 检查窗口进程存活与日志无 `ERROR` → 关闭进程并确认没有残留子进程或端口监听。可借鉴 Argus 的 `--control-stdin` 测试控制口或 `gpui_platform_windows` `test-support` 做自动化。

---

## 10. 风险清单与应对预案

| 风险 | 概率/影响 | 应对措施 |
|---|---|---|
| `gpui-kit 1.0.0` 与 vendored 定制 `gpui 0.3.0` 编译组合问题 | 低 / 高 | 该组合正是 Argus 当前正在使用的（`Cargo.lock` 已核实 `gpui-kit 1.0.0` + `gpui 0.3.0`）；严格照抄 Argus 的精确版本号与 `[patch.crates-io]`，不擅自升级 `gpui-kit` |
| `russh` 的 `ring` 后端在部分默认算法（如特定 KEX/RSA 格式）下有隐藏依赖 | 中 / 中 | M0 第一件事做编译与算法实测；若确有缺失，回退 `aws-lc-rs` 并在 `scripts/setup-msvc.ps1` 中追加 CMake 与 NASM 安装，不阻塞主线 |
| `alacritty_terminal` 宽字符在 GPUI 文本整形下步进宽度与 2 列网格不一致 | 中 / 高 | `CellRun` 按显式列坐标布局而非让字符串自然连排；宽字符所在片段单独整形绘制于 `col_start * cell_w`；M1 设「中英混排 + 全角标点 + emoji 对齐 200 行不错位」专项验收 |
| 中文 IME 在自绘 Element 上的候选窗定位与组合串显示 | 中 / 高 | 使用 GPUI 内建 `input.rs` / EntityInputHandler 接口并向 `window` 报告光标矩形（IME composition window 定位依赖它）；M1 用微软拼音实机验收 |
| 并存期两边同时改 `%APPDATA%\RusTerm` 导致 JSON 相互覆盖 | 中 / 中 | 开发默认用隔离目录 + `RUS_TERM_DATA_DIR`；所有写入原子替换；原生密码写 `native-vault.json` 优先覆盖，不改旧 Electron 密文；文档明确提示勿两边同时改同一密码 |
| 全量功能迁移周期比预期长（尤其 SFTP/协同/隧道 UI） | 高 / 中 | 严格按 M0–M5 顺序闭环，每阶段都保持可运行；优先保证「连接 → 终端手感 → 分屏/恢复 → 凭据安全」核心日常路径（M0–M3），低频面板排到 M4–M5，避免半成品替代旧版 |
| 终端在 debug 构建下卡顿、误判渲染性能不达标 | 中 / 中 | 根 `Cargo.toml` 配置 `[profile.dev.package."*"] opt-level = 2` 并提供 `--profile quick`；性能测试一律以 `quick` 或 `release` 产物为准 |
| 新加密依赖（`aes-gcm` / `scrypt`）与现有 `russh` 的 RustCrypto 版本冲突 | 低 / 低 | Cargo 支持同 crate 多主版本并存；`scrypt`/`aes-gcm` 只用于 vault 模块，不污染 russh 内部类型 |
| 许可证与来源合规 | 低 / 中 | vendor 目录保留原 LICENSE 与 `ARGUS-PATCHES.md`；`vendor/PROVENANCE.md` 写明 Argus commit `d0b2cde...` 和 Apache-2.0；M0 核对 `gpui-kit`/`gpui-component` 许可证并在第三方许可清单中列明 |

---

## 11. 明确不做的事（迁移期防范围膨胀）

- 不开发第三方 JS/TS 插件运行时或脚本扩展市场。
- 不做 macOS/Linux 原生 GPUI 后端适配（不做跨平台抽象层，代码里不要为假想的多平台写多余 trait 包装；Windows 专用 API 直接在 `rus-term-vault` 和 `src-gpui` 使用，与 Argus 一致）。
- 不保留原生版与引擎的本地 TCP/WebSocket 通信；不为了「将来可能拆出去」提前设计网络协议层。
- 不引入 Electron / WebView2 来「内嵌某块复杂面板」过渡——那会重新拖回混合架构。复杂表格/表单用 GPUI 和 `gpui-kit` 直接画。
- 不在 M5 之前删除或大幅重构旧 `app/` TS 行为逻辑；它是并排比对正确性的参照物。
