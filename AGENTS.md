# RusTerm — 协作规则（AGENTS.md）

## 项目定位

RusTerm：SSH 桌面终端。
- **历史架构（并存期保留，M5 退役）**：方案 B，独立 Rust 引擎进程（russh + 本地 WebSocket）+ Electron/TS + xterm.js 外壳（`engine/` + `app/`）。
- **当前主迁移方向（2026-12-27 起）**：Zed / Argus 式纯原生 Rust + GPUI Windows 桌面程序（单进程、进程内 russh、alacritty_terminal + GPUI 自绘终端网格、D3D11 渲染）。**M0 已完成**：本机 MSVC 1.101.0 工具链、`vendor/` GPUI 三件套与根 workspace、4 个骨架 crate、`src-gpui` 原生窗口（1360×860 自绘标题栏、深浅色切换、`russh` ring 后端编译通过）均已落地并通过 M0 门禁。

## 目标结构

```
RusTerm/
  src-gpui/               # 目标原生 GPUI 桌面端（rus-term.exe 主程序）
  crates/                 # rus-term-core（SSH/SFTP/隧道核心）、rus-term-vault、rus-term-view-logic、rus-term-terminal
  vendor/                 # 来自 Argus 的 gpui / gpui_platform_windows / gpui_renderer_d3d11（D3D11 定制补丁版）
  engine/                 # 并存期保留：薄 WS JSON-RPC 壳（复用 rus-term-core），M5 删除
  app/                    # 并存期保留：旧 Electron + TS 前端（行为对照基准，冻结新功能），M5 删除
  docs/                   # GPUI_MIGRATION_PLAN.md（主路线）、PLAN.md、PROTOCOL.md、STYLE.md
```

## 硬性约束

1. **本机（Windows 开发机）允许并已获准安装 Rust 工具链（1.101.0-x86_64-pc-windows-msvc）与 MSVC Build Tools，允许本机直接运行 cargo 编译与测试**。原生 GPUI 版本一律本机 MSVC 构建。
2. **本仓库托管在公开 GitHub**：所有提交进仓库的文件（包括 `AGENTS.md`、脚本、测试、文档、commit message）**禁止包含真实内网 IP/主机名、真实私钥文件名、口令/token、个人绝对路径（如 `C:\Users\<真名>`、本机代码盘根目录绝对路径）或本机私有配置**。本机私有的 Argus 路径、旧远程构建机连接信息写在不入库的 `AGENTS.local.md`（已在 `.gitignore` 忽略，若存在则开工前读取）或环境变量 `RTERM_BUILD_HOST` / `RTERM_SSH_KEY`。
3. 密钥、口令、私钥**不入库、不进日志、不写进文档**；示例 IP 只用 RFC 5737 保留段（`192.0.2.x` / `198.51.100.x` / `203.0.113.x`）或 `example.invalid`；测试一律用自包含临时 `test_sshd`。
4. 不在仓库里提交编译产物二进制（`target/`、`dist/`、`*.exe` 等不入库）；原生 vendor 纯源码除外。安装包只上传 GitHub Release 附件，绝不提交进 Git。
5. **代码风格与反冗余硬规则**见 `docs/DEVELOPMENT.md`：普通 Rust 文件 ≤ 400 行（硬上限 800 行）、函数 ≤ 100 行、行宽 ≤ 120 字符；禁止死代码、注释掉的旧实现、散落的魔法色值和提前抽象。

## Git 提交、合并与推送纪律

- **一个 commit 一件事**：Conventional Commits 英文标题（≤72 字符），格式化/重命名与功能逻辑改动分开提交；严禁 `git add -A` 后不看 diff 直接 commit，必须逐个核对 `git add <路径>` 并检查 `git diff --staged`。
- **commit 前跑卫生检查**：执行 `node scripts/check-repo-hygiene.mjs --staged`，拦截私钥、token、内网 IP、个人路径与二进制；改了 Rust 时跑 `cargo fmt --all --check` 与 `cargo clippy --workspace --all-targets -- -D warnings`。
- **该合并工作区就合并，不必频繁 push**：开发过程中在本机正常 commit、整理本地分支、把工作区收干净；**不要求每次改动都 push 到公开远程**。只在阶段里程碑完成、提 PR/合入 `main`、或需要备份时推送。
- **合入 `main` 前先整理**：把分支上的 `wip`/`fix` 零散提交在本地整理（rebase/squash）成少量清晰的逻辑提交，通过 PR 或本地 `--no-ff` 合并到 `main`；**绝不 force push 改写公开 `main` 历史**。

### 原生 GPUI 迁移铁律（详见 `docs/GPUI_MIGRATION_PLAN.md`）

- **动手写原生代码前先读 `docs/GPUI_MIGRATION_PLAN.md`**，严格按 M0 → M5 阶段门禁推进，不跳阶段摊大饼。
- GPUI 依赖使用仓库内 `vendor/` 的 Argus 定制三件套（`gpui` 0.3.0、`gpui_platform_windows` 0.3.0、`gpui_renderer_d3d11` 0.3.0，`[patch.crates-io]` 指向 `vendor/...`）+ `gpui-kit = "=1.0.0"`；**禁止写 `path = "../Argus/..."` 引用兄弟目录**。
- 原生版只做 Windows x64；终端解析用 `alacritty_terminal`（vendored 源码核对后锁版本），绘制由 GPUI 自绘。
- 原生版进程内调用 `rus-term-core`（Tokio 后台线程 + async channel 回传 UI），**不再使用 WebSocket / JSON-RPC / token / 子进程守护**；WS 只保留在并存期 `engine/` 薄壳供旧 Electron 使用。
- 原生代码中**不得新增对 Electron 的依赖或内嵌 WebView 面板**；纯逻辑放 `rus-term-view-logic` / `rus-term-terminal` / `rus-term-vault`（不依赖 GPUI），便于单测。
- 开发与自动化测试默认使用隔离数据目录（`RUS_TERM_DATA_DIR` 或 `--data-dir`，debug 默认 `%LOCALAPPDATA%\RusTermDev`），不要直接污染真实 `%APPDATA%\RusTerm`；导入旧数据只读不写旧密文。

## 本机开发与可选远程构建流程

原生 GPUI 版本与并存期引擎均支持**本机 MSVC 直接构建**（首选）：

```powershell
# 引擎与测试（并存期）
cargo build --manifest-path engine/Cargo.toml
# 原生 GPUI 桌面端（M0 建立根 workspace 后）
cargo build --profile quick
cargo test --workspace
```

旧流程需要 Linux 构建机时，连接参数只从环境变量读取（不要把真实 IP/密钥名写进任何入库文件；本机参数见本地 `AGENTS.local.md`）：

```bash
export RTERM_BUILD_HOST="user@build.example"   # 必填，不设则脚本拒绝执行
export RTERM_SSH_KEY="$HOME/.ssh/id_ed25519"
scripts/build-engine.sh                        # 同步 engine 到构建机编译
scripts/test-engine.sh                         # 编译并在构建机跑 E2E
scripts/remote-engine.sh                       # 启动远端引擎并通过 SSH 隧道映射到本机
```

`scripts/build-engine.sh` / `test-engine.sh` / `remote-engine.sh` 支持用 `RTERM_BUILD_DIR` 覆盖远端目录（默认 `~/work/RusTerm`）。

## 约定

- 文档与代码注释用中文；代码标识符、协议字段用英文；commit message 用英文
- Rust：edition 2024，原生 workspace toolchain 1.101.0（GPUI vendor 要求 ≥1.100.0）；错误处理 `thiserror`/`anyhow`；日志 `tracing`
- TS（仅并存期旧 `app/` 维护）：strict；Electron + xterm.js；Node 24 / npm
- 原生 UI ↔ SSH 核心：同进程 Rust 类型化 API + Tokio channel（后台 Tokio Runtime 不阻塞 GPUI 前台）；并存期旧链路才走 WebSocket JSON-RPC
- 不提前抽象：按 `docs/GPUI_MIGRATION_PLAN.md` 的 M0–M5 阶段推进，先跑通「原生窗口 + 单连接终端垂直切片」
- 界面风格跟随 Argus 应用视觉体系，细则见 `docs/STYLE.md`；改原生 UI 前先读该文档并落为 `resources/theme.json` token，不另起配色

## 当前状态（2026-12-26）

- 构建机就绪，`cargo build --release -p russh` 实测通过（1m18s，含 aws-lc-rs）
- Phase 0 完成：`engine/` 骨架（WS 服务 + engine.ping）、`app/` 最小窗口（Electron + xterm.js）、`docs/PROTOCOL.md`、`scripts/build-engine.sh`
- Phase 1 完成：`session.open/write/resize/close`、`hostkey.verify/respond`、密码+公钥认证、二进制帧输出、`session.exit/error` 事件；构建机本机 sshd E2E 测试全部通过
- Phase 2 功能完成：Electron 前端已接引擎（连接表单、标签页、xterm 输入输出、resize、主机密钥确认弹窗、safeStorage 凭据保管）；Windows 引擎经 cargo-xwin 产出并在本机实测通过
- 界面已按 Argus 应用风格重做：侧栏连接列表、标签指示条、空状态、对话框与状态栏；浅色 / 深色跟随系统。细则见 `docs/STYLE.md`
- 已修：补上 xterm.css，辅助输入框不再露在左上角；连接首行不再出现 `zzzz` 残影
- 本机无 Windows 引擎时，可用 `scripts/remote-engine.sh` + `RUS_TERM_ENGINE_PORT` 附加构建机引擎
- 引擎 WS 鉴权已做：主进程注入 `RUS_TERM_AUTH_TOKEN`，WS 握手需带 `?token=`，不符返回 401；引擎监听 stdin EOF 自动退出
- 主机密钥持久化已做：接受（`hostkey.respond` 的 `remember` 默认 `true`）会写回 `~/.ssh/known_hosts`；`scripts/test-engine.sh` 可在构建机一键编译并跑 `tests/e2e/`（known_hosts 与 Phase 1 回归）
- 阶段 2 核心能力已做：2FA keyboard-interactive 多轮弹窗、加密私钥口令弹窗、`russh-config` 读取 `~/.ssh/config` 别名/IdentityFile/ProxyJump/ProxyCommand、Agent（Windows 命名管道 + Pageant，Linux SSH_AUTH_SOCK）、多跳 ProxyJump 隧道、keepalive RTT 显示、断线事件与重连提示
- 阶段 3 已完成（2026-12-26）：
  - SFTP：`russh-sftp` 集成（`engine/src/sftp.rs`），与 PTY 共享 `SharedConn` SSH 连接；上传下载 128 KiB 分块在引擎后台执行，前端只传路径并收 `sftp.progress` / `sftp.done`
  - 隧道与转发（`engine/src/tunnels.rs`）：本地 `direct-tcpip`（`-L`）、远端 `tcpip_forward`（`-R`）、动态 SOCKS5（`-D`，RFC 1928 基于 `direct-tcpip`）、双向 Unix socket 转发；右侧「隧道」面板管理
  - 服务器监控（`engine/src/stats.rs`）：后台 `session.exec` 采样 `/proc`（CPU/内存/磁盘/网络速率/uptime），推送 `server.stats`，不影响交互终端
  - 前端：连接口令与私钥口令 `safeStorage` 加密持久化、二叉树分屏（`split-layout.ts`）、Snippets 命令片段、应用内浅/深/跟随系统主题切换 + Argus/One Dark/Solarized 配色、终端搜索（`Ctrl+F`）、右侧四面板工具栏（SFTP / 隧道 / 监控 / 片段）
  - 测试：`tests/e2e/test_stage3.py`（引擎 WS 层）与 `node scripts/e2e-ui.cjs`（Windows 本机 Playwright 驱动 Electron 全流程，默认自包含 `test_sshd`；仅显式指定 `RUS_TERM_TEST_HOST` 时连外部主机，密钥用 `RTERM_SSH_KEY` 指定）
 - Phase 4 完成（0.2.0）：打包态从 `resources/rus-term-engine.exe` 拉起引擎；引擎崩溃后自动重连并按原配置重新登录各窗格（保留分屏树）；退出后用 `userData/workspace.json` 恢复标签与分屏布局（不含口令、不保留回滚、不重放隧道）；`electron-builder` 产出未签名 NSIS 安装包与便携版（`scripts/pack-win.ps1`）
 - Phase 5 完成（0.2.1，2026-12-26，工作区未提交）：止血基线（`runPackagedSmoke`、逐窗格自愈回显断言、`connections.json` UUID 主键迁移、二进制 `0x01` 键盘帧、ProxyCommand 引号切分）→ A2 Connection 解耦（`connection.open/close`、引用计数、唯一 keepalive、PTY/SFTP/隧道/监控挂 `connectionId`）→ C 隧道/SFTP 一级化（Profile.tunnels 自动隧道、独立 Profile 隧道、SFTP 按 connectionId 缓存）→ D 唯一 WS 收到主进程（`engine-bridge.ts` + `MessageChannelMain` 合批传输，删除 token 与明文口令接口）
- Phase 6 完成（0.4.0，2026-12-26）：分屏比例拖动/Alt 切窗格/`Ctrl+Shift+T`（分屏改 `Ctrl+Shift+D/E`）、OSC 标题/标签拖拽/分组/并行恢复/`startupCommand`、WebGL 回退与 scrollback/复制粘贴/会话日志、SFTP 拖拽/目录递归/同名冲突/历史、Snippets 分组快捷键变量；测试改自包含临时 sshd（`engine/src/bin/test_sshd.rs` + `tests/e2e/sshd_fixture.py`，不碰 `authorized_keys`），Windows Agent 命名管道实测 `scripts/e2e-win-agent.cjs`；检查更新与 Windows NSIS/portable + Linux AppImage/deb 打包 CI（macOS 仅预留配置）
- **Phase 7 完成（0.5.0，2026-12-26 功能完成，2026-12-27 发布硬化）**：`tmuxMode` auto/create 探测接回、多会话选择弹窗、多窗格会话名固化隔离（`view.tmuxTargetName`）、`new-session ... \; set-option mouse on` 内联开启 + `list-sessions` attached 轮询确认、`session.exec` `code` 退出码核对、xterm 鼠标透传与 Shift 选择、无 tmux 回退、恢复/自愈同路接回；补齐 Argus `.dialog-overlay`/`.modal`/`.secondary-btn` 样式与弹窗 `AbortSignal` 生命周期清理；Linux 真实 tmux 冒烟与 Windows/Linux CI 全部通过；GitHub Release `v0.5.0` 已发布（含 NSIS/portable/AppImage/deb 4 个未签名附件，`0.4.0` 检查更新链路已实测，发布检查清单见 `docs/RELEASE.md`）
- **Phase 8 完成（0.6.0，2026-12-27，工作区未提交）**：多机协同面板（命令广播到当前标签分屏或勾选会话、Batch Exec 并发池 16 复用/临时建连并导出报告、Batch Push 并行 SFTP + 远端 sha256sum/shasum 核对）；连接元数据手动维护 countryCode（国旗 emoji + ISO 码）/ tags / envLevel（零联网 GeoIP）；Fleet Matrix 集群总览（stats.now 轮询 CPU/内存/磁盘/网络/RTT，磁盘 >90% 或持续高 CPU/断连标红置顶、点击跳标签）与工作区模板（userData/workspace-presets.json，Ctrl+K 切换标签布局与重连，不存口令/回滚）；SFTP Follow CWD（OSC 7）、远程文件直编（sftp-edit-cache + fs.watch 300ms 防抖 + SHA256 静默回传）、服务器到服务器 SFTP 流式直传（引擎 sftp.transfer，不落本机磁盘）；关键字正则高亮、OSC 52 仅写剪贴板、envLevel=prod 高危命令拦截确认（取消不发回车）、跨机脱敏历史（Ctrl+Alt+H）、Ctrl+Shift+L 高斯模糊锁屏（可选 4–16 位 PIN scrypt 存 settings.json，锁定时清空主进程 healCredentials 内存口令并拒绝批量/新连接 IPC）；PROTOCOL_VERSION 仍为 1
- **设置子窗口、凭证迁出与按连接历史（2026-12-27）**：设置从内嵌 #settings-dialog 改为独立 BrowserWindow（src/settings.html + src/settings-renderer.ts，左侧「外观/终端/安全护栏/密钥与凭据/备份与恢复」）；右侧工具栏去掉「凭据」，保留 SFTP/隧道/监控/片段/历史/协同；`vault:changed`/`settings:changed`/`lock:changed` 跨窗同步，锁屏模糊设置窗并拒绝凭证写操作，文件对话框挂到发起窗口。右侧「历史」面板（`history-panel.ts`）按 `connKey` 隔离持久化已提交指令（含 `startupCommand`），口令参数脱敏为 `***` 而不误伤 `-p 端口`，锁屏不记录；`Ctrl+Alt+H` 跨机检索显示主机与时间。侧栏单击连接复用已有标签（断开在原地重连），右键菜单或 `Ctrl+点击` 才强制新标签打开。
- **命令片段指令包骨架（2026-12-27，工作区未提交）**：内置 `linux-ops` 包（`src/snippet-packs.ts`，系统/磁盘/进程/网络/日志/服务，默认启用，日志与服务类 `noEnter` 只插入）；状态独立存 `userData/snippet-packs.json`（`{ enabled, imported }`），运行时合并进 `listSnippets`，不改写 `snippets.json` 用户片段；导入本地 JSON 包校验 `id/name/snippets`（≤200 条）后默认禁用，面板可启停/卸载导入包（内置包只能禁用）。片段新增 `risk: read|mutate|deploy` 与 `confirm`：`curl/wget | bash` 自动升为 `deploy` 并强制 `noEnter`；面板单击与快捷键统一走 `runSnippetCommand`（锁屏拒绝、`mutate/deploy/confirm`/prod 非只读弹确认、尊重 `noEnter` 与「仅插入」）；锁屏拒绝片段与包写入 IPC。UI E2E 与本地 `win-unpacked` 打包均已验证。
