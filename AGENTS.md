# RusTerm — 协作规则（AGENTS.md）

## 项目定位

RusTerm：基于 russh（Rust SSH 内核）+ TypeScript 前端的桌面 SSH 终端。
架构为**方案 B：独立 Rust 引擎进程 + Electron/TS 外壳**。

## 目标结构

```
RusTerm/
  engine/        # Rust 引擎：russh 封装，本地 WebSocket 服务（SSH 连接/认证/PTY/转发）
  app/           # Electron + TypeScript + xterm.js 前端（主进程拉起引擎子进程）
  docs/          # 规划、协议与界面风格（PLAN.md、PROTOCOL.md、STYLE.md）
```

## 硬性约束

1. **本机（Windows 开发机）不安装 Rust 工具链、不跑 cargo**。所有 Rust 编译在 LAN 构建机完成，`target/` 等中间产物只留在构建机上。
2. 构建机：`root@192.168.2.227`（Debian 13 trixie，8C/7.8G/206G），SSH 密钥 `~/.ssh/rterm_1panel`，连接参数 `-o IdentitiesOnly=yes -o BatchMode=yes`。
   - 内核源码：`/root/work/russh`（Eugeny/russh v0.67.1，commit `44cdd087752f990b02e32ed6558c39050d3bc715`）
   - Rust：rustup，1.91.0（russh `rust-toolchain.toml` 固定）+ stable；crates 镜像 rsproxy.cn（`/root/.cargo/config.toml`）
   - 系统依赖：build-essential、cmake、pkg-config（aws-lc-rs 编译必需）
3. 密钥、口令、私钥**不入库、不进日志、不写进文档**；示例配置只写占位符。
4. 产物二进制通过 scp 拉回本机；不在仓库里提交二进制。

## 远程构建流程

1. 本机改代码 → `git push`（`https://github.com/smile9493/RusTerm.git`，`main` 分支）
2. 构建机同步：`git clone/pull`，或未推送改动用 tar + scp 上传到 `/root/work/`
3. SSH 触发编译，长任务用 `nohup ... > build.log 2>&1 &` + 轮询日志
4. `scp` 拉回产物

示例（在本机 Git Bash 执行）：

```bash
SSH="ssh -i ~/.ssh/rterm_1panel -o IdentitiesOnly=yes -o BatchMode=yes root@192.168.2.227"
$SSH 'cd /root/work/RusTerm && git pull && cd engine && cargo build --release'
```

Windows 目标交叉编译（已配置可用）：

```bash
# 一次性环境准备（构建机）
rustup target add x86_64-pc-windows-msvc        # 必须在 engine/ 目录内执行，才会装到 1.91.0
apt-get install -y clang lld llvm nasm          # cc-rs 需要 llvm-ar，aws-lc-sys 需要 nasm
cargo install cargo-xwin

# 每次构建（首次会自动下载 MSVC CRT/SDK 到 ~/.cache/xwin）
cd /root/work/RusTerm/engine && cargo xwin build --release --target x86_64-pc-windows-msvc

# 拉回本机（dist/ 已在 .gitignore 中，主进程按此路径查找）
scp -i ~/.ssh/rterm_1panel root@192.168.2.227:/root/work/RusTerm/engine/target/x86_64-pc-windows-msvc/release/rus-term-engine.exe dist/
```

坑位记录：`rustup target add` 在仓库外执行只会装进默认工具链（stable），而 `engine/rust-toolchain.toml` 固定 1.91.0，缺失 std 会报 `E0463 can't find crate for core`。

## 约定

- 提交信息：Conventional Commits，英文，一个提交一件事（如 `feat(engine): open ssh session`、`docs: add plan`）
- 文档用中文；代码标识符、协议字段用英文
- Rust：edition 2024，toolchain 1.91.0（与 russh 对齐）；错误处理 `thiserror`/`anyhow`；日志 `tracing`
- TS：strict；Electron + xterm.js；Node 24 / npm
- 引擎 ↔ 前端：WebSocket over `127.0.0.1`（随机端口，端口经 stdout 告知主进程），JSON-RPC 控制消息 + 二进制帧承载 PTY 数据
- 不提前抽象：按 `docs/PLAN.md` 阶段推进，先跑通「连接 → 打字 → resize → 断开」
- 界面风格跟随 Argus 应用视觉体系，细则见 `docs/STYLE.md`；改 UI 前先读该文档，不另起配色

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
  - 测试：`tests/e2e/test_stage3.py`（引擎 WS 层）与 `node scripts/e2e-ui.cjs`（Windows 本机 Playwright 驱动 Electron 全流程，SSH 密钥默认取 `~/.ssh/rterm_1panel`，可用 `RTERM_SSH_KEY` 覆盖）
 - Phase 4 完成（0.2.0）：打包态从 `resources/rus-term-engine.exe` 拉起引擎；引擎崩溃后自动重连并按原配置重新登录各窗格（保留分屏树）；退出后用 `userData/workspace.json` 恢复标签与分屏布局（不含口令、不保留回滚、不重放隧道）；`electron-builder` 产出未签名 NSIS 安装包与便携版（`scripts/pack-win.ps1`）
 - Phase 5 完成（0.2.1，2026-12-26，工作区未提交）：止血基线（`runPackagedSmoke`、逐窗格自愈回显断言、`connections.json` UUID 主键迁移、二进制 `0x01` 键盘帧、ProxyCommand 引号切分）→ A2 Connection 解耦（`connection.open/close`、引用计数、唯一 keepalive、PTY/SFTP/隧道/监控挂 `connectionId`）→ C 隧道/SFTP 一级化（Profile.tunnels 自动隧道、独立 Profile 隧道、SFTP 按 connectionId 缓存）→ D 唯一 WS 收到主进程（`engine-bridge.ts` + `MessageChannelMain` 合批传输，删除 token 与明文口令接口）
- Phase 6 完成（0.4.0，2026-12-26）：分屏比例拖动/Alt 切窗格/`Ctrl+Shift+T`（分屏改 `Ctrl+Shift+D/E`）、OSC 标题/标签拖拽/分组/并行恢复/`startupCommand`、WebGL 回退与 scrollback/复制粘贴/会话日志、SFTP 拖拽/目录递归/同名冲突/历史、Snippets 分组快捷键变量；测试改自包含临时 sshd（`engine/src/bin/test_sshd.rs` + `tests/e2e/sshd_fixture.py`，不碰 `authorized_keys`），Windows Agent 命名管道实测 `scripts/e2e-win-agent.cjs`；检查更新与 Windows NSIS/portable + Linux AppImage/deb 打包 CI（macOS 仅预留配置）
- **Phase 7 完成（0.5.0，2026-12-26 功能完成，2026-12-27 发布硬化）**：`tmuxMode` auto/create 探测接回、多会话选择弹窗、多窗格会话名固化隔离（`view.tmuxTargetName`）、`new-session ... \; set-option mouse on` 内联开启 + `list-sessions` attached 轮询确认、`session.exec` `code` 退出码核对、xterm 鼠标透传与 Shift 选择、无 tmux 回退、恢复/自愈同路接回；补齐 Argus `.dialog-overlay`/`.modal`/`.secondary-btn` 样式与弹窗 `AbortSignal` 生命周期清理；Linux 真实 tmux 冒烟与 Windows/Linux CI 全部通过；GitHub Release `v0.5.0` 已发布（含 NSIS/portable/AppImage/deb 4 个未签名附件，`0.4.0` 检查更新链路已实测，发布检查清单见 `docs/RELEASE.md`）
- **Phase 8 完成（0.6.0，2026-12-27，工作区未提交）**：多机协同面板（命令广播到当前标签分屏或勾选会话、Batch Exec 并发池 16 复用/临时建连并导出报告、Batch Push 并行 SFTP + 远端 sha256sum/shasum 核对）；连接元数据手动维护 countryCode（国旗 emoji + ISO 码）/ tags / envLevel（零联网 GeoIP）；Fleet Matrix 集群总览（stats.now 轮询 CPU/内存/磁盘/网络/RTT，磁盘 >90% 或持续高 CPU/断连标红置顶、点击跳标签）与工作区模板（userData/workspace-presets.json，Ctrl+K 切换标签布局与重连，不存口令/回滚）；SFTP Follow CWD（OSC 7）、远程文件直编（sftp-edit-cache + fs.watch 300ms 防抖 + SHA256 静默回传）、服务器到服务器 SFTP 流式直传（引擎 sftp.transfer，不落本机磁盘）；关键字正则高亮、OSC 52 仅写剪贴板、envLevel=prod 高危命令拦截确认（取消不发回车）、跨机脱敏历史（Ctrl+Alt+H）、Ctrl+Shift+L 高斯模糊锁屏（可选 4–16 位 PIN scrypt 存 settings.json，锁定时清空主进程 healCredentials 内存口令并拒绝批量/新连接 IPC）；PROTOCOL_VERSION 仍为 1
- **设置子窗口、凭证迁出与按连接历史（2026-12-27）**：设置从内嵌 #settings-dialog 改为独立 BrowserWindow（src/settings.html + src/settings-renderer.ts，左侧「外观/终端/安全护栏/密钥与凭据/备份与恢复」）；右侧工具栏去掉「凭据」，保留 SFTP/隧道/监控/片段/历史/协同；`vault:changed`/`settings:changed`/`lock:changed` 跨窗同步，锁屏模糊设置窗并拒绝凭证写操作，文件对话框挂到发起窗口。右侧「历史」面板（`history-panel.ts`）按 `connKey` 隔离持久化已提交指令（含 `startupCommand`），口令参数脱敏为 `***` 而不误伤 `-p 端口`，锁屏不记录；`Ctrl+Alt+H` 跨机检索显示主机与时间。侧栏单击连接复用已有标签（断开在原地重连），右键菜单或 `Ctrl+点击` 才强制新标签打开。
- **命令片段指令包骨架（2026-12-27，工作区未提交）**：内置 `linux-ops` 包（`src/snippet-packs.ts`，系统/磁盘/进程/网络/日志/服务，默认启用，日志与服务类 `noEnter` 只插入）；状态独立存 `userData/snippet-packs.json`（`{ enabled, imported }`），运行时合并进 `listSnippets`，不改写 `snippets.json` 用户片段；导入本地 JSON 包校验 `id/name/snippets`（≤200 条）后默认禁用，面板可启停/卸载导入包（内置包只能禁用）。片段新增 `risk: read|mutate|deploy` 与 `confirm`：`curl/wget | bash` 自动升为 `deploy` 并强制 `noEnter`；面板单击与快捷键统一走 `runSnippetCommand`（锁屏拒绝、`mutate/deploy/confirm`/prod 非只读弹确认、尊重 `noEnter` 与「仅插入」）；锁屏拒绝片段与包写入 IPC。UI E2E 与本地 `win-unpacked` 打包均已验证。
