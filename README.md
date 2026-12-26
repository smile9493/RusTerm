# RusTerm

基于 [russh](https://github.com/Eugeny/russh)（Rust SSH 内核）+ TypeScript 前端的桌面 SSH 终端。

## 架构

```
┌──────────────────┐   WebSocket 127.0.0.1    ┌──────────────┐   SSH    ┌──────────┐
│ Electron / TS    │ ◀──────────────────────▶ │  Rust 引擎    │ ◀──────▶ │ 远端主机  │
│ (xterm.js 渲染)  │  JSON-RPC + 二进制帧      │  (russh)     │          │          │
└──────────────────┘                          └──────────────┘          └──────────┘
```

- `engine/`：Rust 引擎，russh 负责 SSH 握手/认证/通道/PTY，以本地 WebSocket 暴露给前端
- `app/`：Electron + TypeScript + xterm.js，负责终端渲染与交互；主进程拉起引擎子进程
- 内核：Eugeny/russh v0.67.1（commit `44cdd087752f990b02e32ed6558c39050d3bc715`）

## 开发环境

本机（Windows）**不安装 Rust**；Rust 编译全部在局域网构建机 `192.168.2.227`（Debian 13）完成，编译中间产物只留在构建机上。

构建机已就绪：

| 项 | 值 |
|---|---|
| 系统 | Debian 13 (trixie) x86_64，8 核 / 7.8G 内存 / 206G 空闲 |
| Rust | rustup，1.91.0（russh 固定）+ stable |
| 系统依赖 | build-essential、cmake、pkg-config |
| crates 镜像 | rsproxy.cn |
| 内核源码 | `/root/work/russh` |
| 访问 | `ssh -i ~/.ssh/rterm_1panel root@192.168.2.227` |

## 构建流程

```bash
# 引擎：一条命令同步 + 编译（构建机执行 cargo build --release）
scripts/build-engine.sh

# 前端：本地构建（纯 JS/TS，不需要 Rust）
cd app && npm install && npm run build && npm start

# UI E2E（Phase 6 起完全自包含：自动拉起本地临时 rus-term-test-sshd，监听 127.0.0.1 随机端口，
# 不修改任何机器的 ~/.ssh/authorized_keys，也不默认连接 192.168.2.227）
# 前置：dist/rus-term-engine.exe（或 Linux 的 dist/rus-term-engine）与 dist/rus-term-test-sshd(.exe) 已就位
node scripts/e2e-ui.cjs

# 如需对手工指定的局域网主机做回归（旧模式），显式设置：
#   RUS_TERM_TEST_HOST=192.168.2.227 node scripts/e2e-ui.cjs

# Windows OpenSSH Agent 命名管道端到端认证（Pageant 进程在跑则记录，未安装自动跳过）：
node scripts/e2e-win-agent.cjs

# 引擎侧 Python E2E（Linux 本机 / 构建机执行，自动启动临时 sshd 于随机端口，使用临时 host key 与临时 authorized_keys）：
tests/e2e/run.sh ./engine/target/release/rus-term-engine
```

改前端时可以不依赖本机的 Windows 引擎：`scripts/remote-engine.sh` 会在构建机启动 Linux 引擎并建 SSH 隧道，然后 `cd app && RUS_TERM_ENGINE_PORT=<脚本打印的端口> npm start` 附加上去（注意 known_hosts 与 `privateKeyPath` 按构建机的路径解析）。

手动方式：

```bash
# 1. 本机提交并推送
git push origin main

# 2. 构建机上拉取并编译（长任务用 nohup）
ssh -i ~/.ssh/rterm_1panel root@192.168.2.227 \
  'cd /root/work/RusTerm && git pull && cd engine && cargo build --release'

# 3. 拉回产物
scp -i ~/.ssh/rterm_1panel root@192.168.2.227:/root/work/RusTerm/engine/target/release/rus-term-engine ./dist/
```

未推送的改动可直接 tar + scp 上传到 `/root/work/`。

## 文档

- [AGENTS.md](AGENTS.md)：协作规则、构建机信息、约定
- [docs/PLAN.md](docs/PLAN.md)：分阶段规划
- [docs/RELEASE.md](docs/RELEASE.md)：发布检查清单（CI、产物核对、打包冒烟、GitHub Release 与检查更新验收）
- [docs/STYLE.md](docs/STYLE.md)：界面风格参考（提取自 Argus 应用视觉体系）

## 安装与打包（0.5.0，支持 Windows + Linux；macOS 仅预留配置）

当前版本：`0.5.0`（桌面端版本号，见 `app/package.json`）。安装包**未代码签名**，Windows SmartScreen 可能提示「Windows 已保护你的电脑」，选「更多信息」→「仍要运行」即可。

### Windows（NSIS 安装包 + 便携版）

Windows 开发机不编译 Rust。先把构建机交叉编译产出的引擎放到 `dist/rus-term-engine.exe`，再打包：

```powershell
# 构建机交叉编译后拉回
scp -i ~/.ssh/rterm_1panel root@192.168.2.227:/root/work/RusTerm/engine/target/x86_64-pc-windows-msvc/release/rus-term-engine.exe dist/

# 本机打包（需已 cd app && npm install）
powershell -ExecutionPolicy Bypass -File scripts/pack-win.ps1
```

产物在 `app/release/`：

- `RusTerm-Setup-0.5.0.exe`：NSIS 安装包（按用户安装，开始菜单快捷方式）
- `RusTerm-0.5.0-portable.exe`：便携版，单文件直接运行

两者都会从 `resources/rus-term-engine.exe` 拉起引擎（已由 `scripts/e2e-ui.cjs` 末尾的 `runPackagedSmoke` 断言验证）。

### Linux（AppImage + deb）

在 Linux 构建机或 CI 的 `ubuntu-latest` 上执行（脚本内部会运行 `cargo build --release`、复制 `rus-term-engine` 到 `dist/`、`npm run build` 并执行 `electron-builder --linux AppImage deb`）：

```bash
bash scripts/pack-linux.sh
```

产物在 `app/release/`：

- `RusTerm-0.5.0-x86_64.AppImage`
- `rus-term-app_0.5.0_amd64.deb`

打包后应用从 `resources/rus-term-engine` 拉起 Linux 引擎。桌面环境缺少系统 OpenSSH 时也不影响 SSH 连接（引擎自带 russh 协议栈）。

### CI 与 macOS 预留

`.github/workflows/ci.yml` 定义两条流水线（不编 macOS）：

- `ubuntu-latest`：`cargo test`、引擎临时 `sshd` E2E、Linux AppImage/deb 打包、无头拉起引擎冒烟。
- `windows-latest`：CI runner 上用 Rust 1.91.0 编译 Windows 引擎与 `rus-term-test-sshd`（不改变「本机开发机不装 Rust」约定）、`npm run build`、自包含 UI E2E、Windows Agent 命名管道 E2E、NSIS/便携版打包及 `resources` 冒烟。

`electron-builder.config.cjs` 中保留了 `mac` 配置块（`target: []`），待有 Mac runner 后再开启 macOS 构建与公证。

## 0.5.0 发布说明

正式版 GitHub Release：<https://github.com/smile9493/RusTerm/releases/tag/v0.5.0>

- **tmux 自动探测与接回**：连接表单支持「不使用 / 自动探测并接回（`auto`）/ 直接新建或附着（`create`）」。目标会话已存在则 `attach-session` 接回，多会话选择弹窗支持附着已有、新建目标或取消停在普通 shell；远端无 tmux 时自动回退普通 shell 并提示。
- **多窗格隔离与跨重连接续**：同一标签多个 tmux 窗格自动分配并固化独立会话名（`<名>`、`<名>-2`…），关闭其它窗格、引擎自愈或重开客户端后仍接回原会话。新建会话内联 `\; set-option mouse on` 并轮询 `list-sessions` 确认 `attached` 后再发 `startupCommand`。
- **鼠标透传与本地选择**：tmux 开启鼠标后单击/拖动/滚轮直接透传给远端 tmux，`Shift+拖动` 本地选择、`Shift+右键` 本地菜单；远端未开启鼠标或接回失败时不误报鼠标状态。
- **评审修复要点**：修复 `session.exec` 返回字段 `code` 误读导致退出码恒为 0 的问题；补齐 Argus `.dialog-overlay` / `.modal` / `.secondary-btn` 样式（含 `box-sizing: border-box`）；弹窗 `AbortSignal` 随断线/关窗格自动销毁不留孤儿遮罩；非法会话名在表单层明确拦截而非静默改名；接回时清理残留 DECSET 鼠标模式。
- **产物（4 个）**：`RusTerm-Setup-0.5.0.exe`、`RusTerm-0.5.0-portable.exe`、`RusTerm-0.5.0-x86_64.AppImage`、`rus-term-app_0.5.0_amd64.deb`。
- **未签名提示**：安装包均未代码签名，Windows SmartScreen 需选「更多信息 → 仍要运行」，Linux AppImage 需 `chmod +x`。
- **生命周期与更新边界**：仍为 **B1**（引擎随客户端退出，重连靠远端 tmux 接回工作现场，不做 B2 守护进程会话续接）；检查更新仅弹窗提示并跳转 Release 页，**需手动下载安装**，不做静默替换。`PROTOCOL_VERSION` 保持 `1`。

## 0.2.0 发布说明

- 安装：NSIS 按用户安装，或直接运行便携版。
- 未签名：SmartScreen 可能拦截，需手动允许。
- 引擎自愈：引擎进程退出后窗口保留，各窗格按原连接重新登录；旧 SSH 会话不会续上。
- 工作区恢复会保留：上次的标签、分屏布局、活动标签。已保存连接会用保管库凭据重新登录。
- 工作区恢复不会保留：终端回滚内容、未保存密码连接的口令（恢复为断开，需点「重新连接」）、端口转发 / 隧道。

## 状态

- [x] 仓库初始化、构建机就绪、russh 编译验证通过
- [x] Phase 0：工程骨架（engine 骨架 + WebSocket 冒烟通过；app 最小窗口可启动；PROTOCOL v0；远程构建脚本）
- [x] Phase 1：引擎核心（session.open/write/resize/close、密码+密钥认证、主机密钥确认、二进制帧、退出事件；E2E 测试通过）
- [x] Phase 2：Electron 前端接线（连接表单、标签页、终端输入输出、resize、hostkey 弹窗、safeStorage 凭据）；界面已按 Argus 风格重做
- [x] Phase 3：SFTP、隧道转发、分屏、片段、主题/搜索、服务器监控
- [x] Phase 4：可安装、可恢复（NSIS / 便携版、引擎自愈、工作区还原；0.2.0）
- [x] Phase 5：Connection 与 PTY 解耦（A2）、隧道/SFTP 一级化（C）、唯一 WS 收到主进程 + MessagePort（D）；0.2.1
- [x] Phase 6：日常手感与生产力（分屏比例/Alt 导航/Ctrl+Shift+T、OSC 标题/标签拖拽/分组/并行恢复/`startupCommand`、WebGL/会话日志、SFTP 拖拽与目录递归、Snippets 增强）+ 自包含测试 + Windows/Linux 打包与 CI + GitHub Release 检查更新（0.4.0）
- [x] Phase 7：tmux 探测、接回与鼠标透传（`tmuxMode` auto/create、多会话选择弹窗、多窗格独立会话名、`mouse on` 透传与 Shift 选择、无 tmux 回退、恢复/自愈同路接回；0.5.0）

## tmux 会话接回与鼠标（0.5.0）

连接表单的「tmux 接入」区域提供三个选项（默认关闭，旧连接行为完全不变）：

| 字段 | 说明 |
|---|---|
| **tmux 接入模式** | `不使用 tmux`（默认）/ `自动探测并接回已有会话`（`auto`）/ `直接新建 / 附着指定会话`（`create`） |
| **tmux 会话名** | 默认 `rusterm`；只允许字母、数字、`_`、`-`、`.`（非法输入在表单层提示拦截，不会静默改用其它会话名） |
| **接回 tmux 后开启鼠标** | 默认开启；在远端通过 `session.exec` 执行 `tmux set-option -t <会话名> mouse on` |

- **auto 模式决策**：远端未安装 tmux → 保持普通 shell 可用并在终端/状态栏提示回退；目标会话已存在 → `tmux attach-session -t <名>` 接回；远端无任何会话 → `tmux new-session -s <名>`；远端有**其他**会话但目标名不存在 → 弹出应用内对话框列出已有会话（显示窗口数与连接数），可选择附着已有会话、新建目标会话或取消停在普通 shell。
- **恢复与自愈同路**：`create` 模式发 `tmux new-session -A -s <名>`。工作区恢复（关闭重开客户端）、引擎崩溃自愈、`Ctrl+Shift+T` 恢复关闭标签均走同一套探测+接回流程，重新连上远端 tmux 会话而不是新开空 shell（跨客户端重启自动恢复需连接已保存凭据）。
- **`startupCommand` 兼容**：tmux 模式下 `startupCommand` 在确认目标会话已被远端 tmux 附着后发送，可在 tmux 内部继续执行命令（如 `htop`）；新建会话使用 `tmux new-session -s <名> \; set-option mouse on` 消除冷启动竞态。
- **多窗格隔离与名字固化**：同一标签启用 tmux 的多个分屏窗格首次分配 `<会话名>`、`<会话名>-2`、`-3` 并固化在窗格上；关闭其它窗格或引擎自愈重连后仍接回原分配会话，不会漂移抢名。关闭标签/断线会自动销毁未决的会话选择弹窗。
- **鼠标与本地选择**：远端 tmux 开启鼠标后，单击切换 pane、拖动和滚轮直接透传给 tmux 处理；本地文本选择使用 **`Shift+拖动`**（xterm 标准惯例），`Shift+右键` 可打开本地菜单（鼠标模式下 `rightClickPaste` 自动降级为右键交给终端）。
- **边界（明确不做）**：仍采用 B1 生命周期模型（引擎随 Electron 退出，重连后靠远端 tmux 接回现场），不做 B2 引擎守护进程会话续接；不做 `tmux -CC` 控制模式，不把 tmux window/pane 映射为 RusTerm 原生标签或分屏；不自动修改远端 `~/.tmux.conf`。
