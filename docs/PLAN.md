# RusTerm 规划

架构：方案 B —— 独立 Rust 引擎进程（russh）+ Electron/TypeScript 前端（xterm.js）。

## 阶段 1 底座（2026-12-26 验收）

最小端到端闭环：打开窗口 → 填 IP/账号/密码 → xterm.js 里敲命令 + 窗口缩放。

- [x] 进程与鉴权：主进程 spawn 引擎并注入 `RUS_TERM_AUTH_TOKEN`（32 字节随机），读 stdout 的 `{event,port,token}`；引擎监听 **stdin EOF 自动退出**（实测 rc=0、无孤儿进程）；WS 握手缺令牌或错令牌一律 **HTTP 401** 拒绝
- [x] 双平面协议：Text Frame 走 JSON-RPC；Binary Frame 帧头 **5 字节** = `[frame_type u8][channel_id u32 BE]`，`0x01` PTY_STDIN（TS→Rust）、`0x02` PTY_STDOUT、`0x03` PTY_STDERR（Rust→TS），`0x04..` 保留；`<5` 字节视为协议错误，未知类型或空 payload 忽略
- [x] 单通道终端：引擎侧口令认证 + `request_pty` + `request_shell` + `window_change`；前端 `app/src/minimal.html` 为最简单终端（顶部一条表单 + 一个 xterm + FitAddon），用 `npm run start:minimal` 或 `electron . --minimal` 启动，不影响已有的侧栏/标签界面

验收证据（Windows 本机 → 192.168.2.227:22，CDP 驱动）：状态 `已连接（通道 1）`；二进制输入帧送达（远端 `rterm-min1=MINIMAL_OK`）；缩放生效（`stty size` 41×135 → 49×175）；`exit` 后 `会话结束 code=0`。

## 阶段 2 核心能力（2026-12-26 落地）

- [x] **安全与交互式回调**：`check_server_key` oneshot（首次信任/变更告警 + `remember` 持久化 + 哈希条目清理）✅；`keyboard-interactive` oneshot 多轮表单（`auth.kbdinteractive` / `.respond`，`echo=false` 走密码框，120/180s 超时）✅；加密私钥未给口令或口令错时弹窗要口令并重试（`auth.passphrase` / `.respond`）✅
- [x] **配置与认证**：`russh-config` 读取本机 `~/.ssh/config`（别名解析 User/HostName/Port/IdentityFile/ProxyJump/ProxyCommand/UserKnownHostsFile/StrictHostKeyChecking，显式参数覆盖）✅；公钥 + 加密私钥 ✅；SSH Agent（Windows OpenSSH 命名管道 + Pageant；Linux `SSH_AUTH_SOCK`）✅；ProxyJump 多跳链（`direct-tcpip` 通道流 → `connect_stream`，支持逗号分隔与 config 递归）+ ProxyCommand ✅
- [x] **连接体验**：多标签页/多会话（前端已有 + 引擎按连接隔离）✅；keepalive `send_ping` 测 RTT 推 `session.latency`（默认 30s，状态栏显示）✅；异常断开发 `session.disconnected`（随后发 `session.exit`），前端提示可点「重新连接」✅
- 集成测试 `engine/tests/stage2.rs`（4 组全过）：两轮 2FA（含 echo 标志断言）+ keepalive + 断线、两跳 ProxyJump + config 别名 + IdentityFile 自动认证、Agent（SSH_AUTH_SOCK）+ 指纹筛选、加密私钥口令重试。Pageant/OpenSSH 命名管道在 Windows 本机缺运行中的 agent（服务被禁用、未开 Pageant），仅验证了无 agent 时的报错路径。

## 里程碑

### Phase 0 — 工程骨架（完成 2026-12-25）
- [x] `engine/`：Cargo 项目（依赖 russh v0.67.1，edition 2024，toolchain 1.91.0）
  - WebSocket 服务 + `engine.ping`，已通过握手/ping/未知方法/非法 JSON 冒烟测试
- [x] `app/`：Electron + TypeScript + xterm.js 最小窗口（主进程拉起引擎、状态栏、终端）
- [x] `docs/PROTOCOL.md`：引擎 ↔ 前端 WebSocket 协议 v0 定义
- [x] 远程构建脚本：`scripts/build-engine.sh`（同步 → 构建机编译 → 打印产物路径）

注：Windows 引擎二进制要到 Phase 4（cargo-xwin）才产出；当前 `app` 在 Windows 本机启动时会显示 engine not running。

### Phase 1 — 引擎核心（完成 2026-12-25）
- [x] 启动本地 WebSocket 服务（127.0.0.1 随机端口，stdout 输出端口）
- [x] SSH 连接：密码 + 公钥（`privateKeyPath` / `privateKey`，RSA 自动协商 hash），known_hosts 校验（已知自动放行，未知/变更需 `hostkey.respond`）
- [x] known_hosts 持久化：`hostkey.respond` 的 `remember`（默认 `true`）在确认后写回 `~/.ssh/known_hosts`，下次免确认；密钥变更时先删旧行再写新条目，避免反复触发 KeyChanged
- [x] 会话：`session.open` / `session.write` / `session.resize` / `session.close`（`hostkey.respond`）
- [x] PTY 双向数据（输出走二进制帧）、`session.exit` 退出码、`session.error` 事件
- [x] 多会话管理（按连接维护会话表 + 通道号；WS 断开自动回收会话）
- [x] 构建机本机 sshd 端到端测试通过（未知主机确认 / 密码 / 密钥 / resize / exit / 错误密码 / 已知主机 / 无效会话）

### Phase 2 — Electron 前端（功能完成 2026-12-25，界面按 Argus 风格重做 2026-12-26）
- [x] 主进程拉起/守护引擎子进程（异常退出自动重启），端口经 IPC 下发
- [x] 连接管理：主机/端口/用户/认证方式表单 + 标签页多会话 + 空状态
- [x] 凭据安全存储：`safeStorage`（Windows DPAPI）加密落盘 `connections.json`，连接时按名称解密
- [x] xterm.js 终端：键盘输入 → `session.write`、`onResize` → `session.resize`、二进制帧 → `term.write`、滚屏与复制粘贴
- [x] 主机密钥指纹确认对话框（含 `changed` 密钥变更告警）
- [x] `session.exit` 后标签页显示退出码并提供「重新连接」
- [x] 界面视觉与交互：侧栏已保存连接、标签指示条、连接 / 主机密钥对话框、状态栏；风格见 `docs/STYLE.md`
- [x] 修复 xterm 辅助输入框露出，以及连接首行 `zzzz` 残影
- [x] 本机可附加外部引擎：`RUS_TERM_ENGINE_PORT` + `scripts/remote-engine.sh`

### Phase 3 — 重功能扩展与前端产品化（完成 2026-12-26）
- [x] **SFTP 文件管理**：接入 `russh-sftp` v4，复用 SSH 会话 `SharedConn` 启动 SFTP 子系统；前端只传本地/远端路径并订阅 `sftp.progress` / `sftp.done` 事件，128 KiB 流式分块上传/下载在 Rust 引擎内异步执行。支持列目录、新建目录、重命名、删除、权限修改、传输取消与进度条面板
- [x] **隧道与转发面板**：本地转发 `direct-tcpip`（`-L`）、远端转发 `tcpip_forward`（`-R`，含 `forwarded-tcpip` 回调）、本地/远端 Unix Domain Socket（`direct-streamlocal` / `streamlocal-forward`），以及基于 `direct-tcpip` 的动态 SOCKS5（`-D`，RFC 1928 CONNECT）
- [x] **连接配置持久化（本地加密）**：`safeStorage`（Windows DPAPI）加密连接口令与私钥口令（`secretEnc` / `passphraseEnc`），设置与命令片段持久化到 `userData`
- [x] **分屏**：二叉分割布局树（`split-layout.ts`）支持左右/上下分屏嵌套与复制连接，独立窗格焦点高亮，关闭窗格自动合并兄弟分支，标签页隔离
- [x] **命令片段（Snippets）**：新增、编辑、删除、筛选；单击插入并执行、「仅插入」填入当前终端、支持不自动回车
- [x] **主题配色与搜索**：应用内浅/深/跟随系统切换（`data-theme-mode` 覆盖 + `nativeTheme` 联动）；Argus 经典 / One Dark / Solarized 配色方案、字号字体调节；`@xterm/addon-search` 终端搜索条（`Ctrl+F`）
- [x] **后台 exec 驱动的服务器状态侧边栏**：复用会话连接后台 `exec` 采样 `/proc`（CPU 差分、内存、磁盘、网络速率、负载/运行时长），`server.stats` 事件驱动监控卡片，不占用终端通道
- [x] **验证**：构建机 `tests/e2e/test_stage3.py` 全过（exec、监控、SFTP 6MB 上传下载/进度/取消、本地/远端/SOCKS5/UDS 隧道）；Windows 本机 `cargo xwin` 二进制 + `scripts/e2e-ui.cjs`（Playwright 驱动 Electron）实测分屏 3 窗格、SFTP UI 上传/下载一致、隧道 SOCKS5 握手拿到远端 SSH banner、状态栏数据、Snippet 回显与 One Dark 深色主题切换全过
- [x] 已有快捷键：Ctrl+T 新建、Ctrl+W 关闭、Ctrl+Tab 切换标签；Ctrl+Shift+T 左右分屏

### Phase 4 — 可安装、可恢复（0.2.0）
- [x] 构建机交叉编译 Windows 引擎：`cargo xwin build --release --target x86_64-pc-windows-msvc`（Phase 2 已产出；打包时放入 `dist/rus-term-engine.exe`）
- [x] 打包态从 `process.resourcesPath/rus-term-engine.exe` 拉起引擎；开发态仍走 `RUS_TERM_ENGINE` / `dist/` / cargo 产物
- [x] 引擎崩溃后主进程约 1s 重启；渲染进程重连 WS，保留标签与窗格，按原配置重新 `session.open`（旧 PTY 不能续上）
- [x] 退出后写入 `userData/workspace.json`（标签 + 布局，不含口令）；再启动恢复标签数与窗格数。已保存连接走 vault 重登；未保存的密码连接停在「重新连接」
- [x] electron-builder：Windows x64 NSIS 安装包 + 便携版；`scripts/pack-win.ps1`；产物在 `app/release/`
- [x] 版本号 0.2.0 与更新说明（见 README）
- [x] UI E2E：`scripts/e2e-ui.cjs`（引擎被杀后窗口保留并重新登录；同一 userData 恢复标签/窗格；打包冒烟确认 resources 引擎与状态栏端口）

恢复范围：保留标签与分屏树，按原连接配置重新登录。不保留终端回滚，不自动重放隧道。

## 协议草案（v0）

传输：WebSocket（JSON 文本帧做控制，二进制帧做 PTY 数据）。

控制消息（客户端 → 引擎）：
- `session.open {id, host, port, username, auth: {password | privateKey}, cols, rows}`
- `session.write {id, data}`（小数据；大数据走二进制帧）
- `session.resize {id, cols, rows}`
- `session.close {id}`
- `hostkey.respond {id, accept}`

事件（引擎 → 客户端）：
- `session.opened {id}`、`session.data {id, data}`（或二进制帧）、`session.exit {id, code}`、`session.error {id, message}`
- `hostkey.verify {id, host, fingerprint}`

## 分工

- 助手：引擎、协议、前端功能接线、按 `docs/STYLE.md` 维护界面、构建与自动化验证
- 用户：提出界面方向与验收；当前风格基准是 Argus 应用视觉体系

改样式前先看 `docs/STYLE.md` 与 `app/src/styles.css`。功能逻辑集中在 `app/src/renderer.ts`、`app/src/session-view.ts`，与样式解耦。

## 关键决策

| 决策 | 结论 | 日期 |
|---|---|---|
| 内核 | Eugeny/russh v0.67.1（commit 44cdd087） | 2026-12-25 |
| 架构 | B：独立 Rust 引擎 + Electron/TS 前端 | 2026-12-25 |
| 编译环境 | LAN 构建机 192.168.2.227，本地不装 Rust | 2026-12-25 |
| 加密后端 | russh 默认 aws-lc-rs（构建机已装 cmake/gcc） | 2026-12-25 |
| 界面风格 | 跟随 Argus 应用视觉体系（`docs/STYLE.md`），浅色 / 深色跟随系统 | 2026-12-26 |
| 本机联调 | 可用 SSH 隧道附加构建机引擎；Windows 引擎仍走 cargo-xwin | 2026-12-26 |
