# RusTerm 规划与现状实录

> **本文档定位（2026-12-26 校准）**
> 本文原先按里程碑打勾，导致「代码写了 / 测试过了 / 产品好用」三件事混在一起。现把本文重写为**事实底稿 + 待决策清单**，供后续讨论下一阶段计划和整体架构使用。
> - `[x]` 仅表示有代码实现且经过对应层级验证；**不等于**达到商业终端产品的打磨度。
> - 「产品完成度」区分**窄口径（Phase 0–4 计划项）**与**宽口径（作为日常主力 SSH 终端交付）**：当前窄口径约 **85%**，宽口径约 **72%–78%**（详见第 1 节）。
> - 核查基线：`main` HEAD = `9860c61`（合并 Phase 4 之后），版本号 `0.2.0`。本次核查实际运行了 `npm run build`（严格类型检查 + esbuild 通过）与 `node scripts/e2e-ui.cjs`（Windows 本机 Electron → `192.168.2.227:22`，全部通过）。`app/release/` 当前不存在，打包产物未在本次核查中重新生成或实测。
>
> **最新状态（2026-12-26 Phase 5 完成后更新，版本 `0.2.1`）**：下方第 1～7 节保留的是 Phase 4 基线的历史实录，其中关于「PTY 与连接紧耦合」「前端持 token 直连 WS」「`vault:reveal` 泄露明文口令」「SFTP 全局单实例」「隧道强制绑会话」「`connections.json` 以 name 为主键」「缺打包冒烟与逐窗格自愈断言」等短板**已在 Phase 5 中按 A2 / B1 / C / D 落地解决**（详见文末「Phase 5 实施与验收记录」）。

---

## 1. 一句话结论与真实完成度

RusTerm 目前的真实定位是：**内核协议栈扎实、重型功能齐全、有可用安装包配置与故障恢复闭环的 Windows x64 Beta 产品（`0.2.0`）**。
它已经远超「玩具 Demo」，可以稳定连服务器敲命令、传文件、开隧道、看监控；但还不是一个在**生命周期管理、连接复用模型、跨平台分发、凭据隔离、日常交互手感**上收敛的成熟产品。而后续「整体架构」该怎么调，恰恰取决于你如何取舍下面第 6 节的结构性问题。

### 分维度完成度（基于代码事实）

| 维度 | 当前水平 | 已验证做到 | 主要短板 / 边界 |
|---|---|---|---|
| SSH 连接与认证 | **~90%** | russh 密码、公私钥、加密私钥口令重试、keyboard-interactive 多轮 2FA、Agent（Linux `SSH_AUTH_SOCK` 已测；Windows 命名管道/Pageant 仅测了无 agent 报错路径）、`~/.ssh/config` 解析、ProxyJump 多跳（`direct-tcpip` 隧道）与 ProxyCommand、keepalive RTT、`known_hosts`（含哈希条目轮换清理） | 未测 SSH 证书（`-cert.pub`）、FIDO2/U2F、GSSAPI；ProxyCommand 仅按空格分词不支持引号内空格路径（`ssh.rs:272`） |
| PTY 终端与渲染 | **~85%** | xterm.js + FitAddon、5 字节帧头二进制输出（`0x02` stdout / `0x03` stderr）、`resize` → `window_change`、滚屏复制粘贴、右键菜单、`Ctrl+F` 搜索（含结果计数与上下条跳转）、Argus/One Dark/Solarized 配色与浅深切换 | 终端输入走 JSON 文本 `session.write`（`session-view.ts:104`），**二进制 `0x01` 输入帧引擎虽支持但前端没用**；无 xterm webgl 加速插件（未引依赖）；标签标题不跟随远端 OSC title |
| SFTP 文件管理 | **~80%** | `russh-sftp` v4、128 KiB 后台流式上传/下载、`sftp.progress`/`sftp.done`、取消、列目录、mkdir/rename/remove/chmod；E2E 验证过 6MB 传输与 UI 上传/下载字节一致 | **前端单实例 SFTP 会话全局只有一个**（`sftp-panel.ts` 切会话先 `disconnectCurrent`），不能同时浏览两台机器；无拖拽上传、无目录递归传输、无传输队列/历史；UI 上传前弹确认框而非检查同名冲突 |
| 隧道与转发 | **~85%（协议层）/ ~65%（产品层）** | `direct-tcpip`(`-L`)、`tcpip_forward`(`-R`)、基于 `direct-tcpip` 的 SOCKS5(`-D`)、双向 Unix socket；E2E 验证本地转发与 SOCKS5 能拿到远端 SSH banner | 引擎支持独立隧道连接，**前端强制要求选一个已打开会话**（`tunnel-panel.ts:177` 无 session 直接 return）；会话退出会连带杀掉该会话上的隧道（`session.rs:368`）；隧道不随工作区/连接保存，重启后不重放 |
| 服务器监控 | **~75%** | 后台 `exec` 采样 `/proc/stat`、`/proc/meminfo`、`/proc/net/dev`、`df -Pk /`、uptime/loadavg，推送 `server.stats`；卡片 + 百分比进度条 | 仅适配 Linux（`/proc`）；CPU 首次采样无差分基准时显示 `…`；网卡速率口径为全机器非 lo 接口总和；监控绑定单个会话 id，该会话 PTY 一关监控即停 |
| 分屏与布局 | **~75%** | 二叉树 `split-layout.ts`（左右/上下嵌套、复制连接、焦点高亮、关闭合并兄弟分支）、标签隔离、工作区恢复分屏结构 | **分隔条不能拖动调比例**（固定 `flex:1`）；分屏「复制连接」实际是**重新发起一次完整 SSH 登录**，不是同一 SSH 连接开新 PTY channel；关闭标签无确认、无 `Ctrl+Shift+T` 恢复（`Ctrl+Shift+T` 被分屏占用） |
| 命令片段 Snippets | **~85%** | 预置 4 条 + 增删改查、筛选、单击执行 / 仅插入、可选不自动回车、JSON 持久化 | 无分组/标签分类、无快捷键绑定、无变量占位替换（如 `{{host}}`） |
| 凭据与数据持久化 | **~75%** | `safeStorage`（Windows DPAPI）加密 `secretEnc`/`passphraseEnc` 落盘 `connections.json`；`settings.json` / `snippets.json` / `workspace.json` 分离 | **渲染进程可直接调用 `vault:reveal` / `vault:reveal-passphrase` 拿明文口令**（XSS 时可直接拖库）；`vault:save` 以 `name` 作为唯一键，重名即覆盖；连接列表无分组/文件夹/搜索之外的组织 |
| 稳定性、恢复与生命周期 | **~70%** | 引擎监听 stdin EOF 退出防孤儿；引擎被杀后 1s 自动拉起，主进程推 `engine:port`，渲染端重连 WS 并重新 `session.open`（E2E 实测杀进程后 3 窗格重登成功）；退出写 `workspace.json`，重启恢复标签/分屏树 | **恢复的是「新登录」而非原会话**：丢回滚、丢正在跑的程序、隧道/SFTP/监控全不自动恢复；**WS 断开（即便引擎进程没死）也会触发引擎端清空全部会话**（`server.rs:140`） |
| 打包与分发 | **~65%（配置就绪）/ 本次未复验产物** | `package.json` 配好 electron-builder（NSIS oneClick 按用户安装 + portable），`extraResources` 把 `dist/rus-term-engine.exe` 放到 `resources/` 根目录，主进程 `app.isPackaged` 时从 `process.resourcesPath` 找引擎；有 `icon.ico` 与 `pack-win.ps1` | **未代码签名**（SmartScreen 必拦）；仅 Windows x64；无自动更新；`PLAN.md` 声称 E2E 有「打包冒烟确认 resources 引擎」，**实际合并后脚本没有这段**（见第 2 节核查记录） |

---

## 2. 里程碑执行记录与核查（已完成阶段，保留证据）

### Phase 0 — 工程骨架（完成 2026-12-25）
- `[x]` `engine/`：Cargo 项目（russh v0.67.1，`44cdd087752f990b02e32ed6558c39050d3bc715`，edition 2024，toolchain 1.91.0），本地 WS 服务 + `engine.ping`。
- `[x]` `app/`：Electron + TypeScript + xterm.js 窗口（主进程拉起引擎）。
- `[x]` 远程构建脚本 `scripts/build-engine.sh`（tar 同步 + 构建机 cargo + scp 拉回）与 `scripts/test-engine.sh`（构建机一键编译 + 跑 `tests/e2e/`）。

### Phase 1 / 阶段 1 底座（完成 2026-12-25 ~ 2026-12-26）
- `[x]` 双平面协议：WS Text Frame 承载 JSON-RPC（带 `id` 请求-响应；无 `id` 的 `notify` 不产生响应，用于键盘输入与 resize）；Binary Frame 帧头 5 字节 `[type u8][channel u32 BE]`。引擎 WS 鉴权 `?token=`（常量时间比对，不符返回 HTTP 401），stdin EOF 自动退出。
- `[x]` `session.open/write/resize/close`、`hostkey.verify/respond`（`remember` 默认 true 写回 `~/.ssh/known_hosts`，密钥变更先删旧行）、`session.exit` / `session.error`。
- `[x]` `app/src/minimal.html`（`npm run start:minimal` 或 `--minimal`）保留为无侧栏极简验证入口。
- 证据：`tests/e2e/test_phase1.py`、`tests/e2e/test_hostkey.py` 在构建机本机 sshd 全过。

### 阶段 2 核心能力（完成 2026-12-26）
- `[x]` 2FA keyboard-interactive 多轮表单（`auth.kbdinteractive` / `.respond`）、加密私钥口令重试（`auth.passphrase` / `.respond`）、`russh-config` 读取 ssh config（显式参数覆盖 config）、ProxyJump 多跳 + ProxyCommand、SSH Agent、keepalive `session.latency`、断线 `session.disconnected` + `session.exit`。
- 证据：`engine/tests/stage2.rs` 4 组测试在构建机通过（两轮 2FA、两跳 ProxyJump + config 别名、Agent、加密私钥重试）。Windows Agent 命名管道 / Pageant **未在真实运行中的 agent 上验证过**。

### 阶段 3 — 重功能扩展与前端产品化（完成 2026-12-26）
- `[x]` SFTP（`engine/src/sftp.rs`）、隧道与 SOCKS5（`engine/src/tunnels.rs`）、后台 exec 监控（`engine/src/stats.rs`）。
- `[x]` 前端四工具面板、加密持久化（含私钥口令）、二叉树分屏、Snippets、主题配色、终端搜索。
- 证据：`tests/e2e/test_stage3.py` 在构建机全过；本次核查在 Windows 本机运行合并后的 `scripts/e2e-ui.cjs` **全过**（密钥登录构建机 → 3 窗格分屏 → SFTP 上传下载一致 → 本地转发与 SOCKS5 拿到 `SSH-2.0` banner → 监控卡片数据 → Snippet 回显 `E2E_SNIPPET_OK_42` → One Dark 深色切换 → safeStorage 校验）。
  - *小注*：阶段 3 期间发现并已修复 `hidden` 属性被 `display:flex` 覆盖、`#tabs-host` 拦截空状态点击、Electron 不支持 `window.prompt`（改用 `app/src/ui-dialog.ts` 应用内弹窗）三个问题。当前渲染层已纳入 `tsconfig.renderer.json` 严格类型检查。

### Phase 4 — 可安装、可恢复（`0.2.0`，代码合入完成，部分声明需修正）
- `[x]` 打包态引擎路径解析：主进程 `app.isPackaged` 时优先查 `process.resourcesPath/rus-term-engine.exe`；开发态依次查 `RUS_TERM_ENGINE` 环境变量、engine target 目录、`dist/`。
- `[x]` 打包配置与脚本：`app/package.json`（`version: 0.2.0`、`appId: com.rusterm.app`、NSIS + portable、`extraResources` 打包 `../dist/rus-term-engine.exe` 到 resources 根目录、`build/icon.ico`）与 `scripts/pack-win.ps1`。
- `[x]` 引擎崩溃自愈：`main.ts` 监听子进程 exit（非 `quitting` 时 1s 后重启，启动 cwd 固定为系统 home）；渲染端 `onEnginePort` → `healEngine(port)`（带队列串行化 `enqueueEngineWork`）重连 WS 并按 `resumeAfterHeal` 集合重新 `session.open`。
- `[x]` 工作区恢复：`userData/workspace.json` 保存标签（`ConnectionProfile` 无口令）、布局树（`paneKey` 映射）、活动标签索引；`before-quit` 时通过 `executeJavaScript` 调 `window.rusTermFlushWorkspace()` 刷盘后退出。已保存密码连接用 vault 口令重登；未保存密码连接标记为断开（`markRestoredDisconnected`）。
- **本次核查发现的「文档勾选 vs 仓库现状」偏差（重要）**：
  1. **打包产物当前未在仓库工作区**：`app/release/` 不存在。打包配置在代码层面自洽（引擎放 resources 根目录与 `main.ts` 查找路径一致；`main.js` 仅依赖 Node 内置模块与本地 `./shared`，`files` 排除 `node_modules` 不会导致运行缺依赖），但**合并后的当前 HEAD 尚未在本机重新打包实测**。
  2. **「打包冒烟」测试在合并时丢失**：提交 `8f2573a` 曾加入一段 `runPackagedSmoke`（测 `app/release/` 下便携版/unpacked 拉起 `resources` 引擎），但随后合并提交 `9860c61`（`merge: bring in Phase 4...`）解决冲突时保留了阶段 3 的 `e2e-ui.cjs` 主体，只手工合入了「杀引擎自愈 + 工作区恢复」两段（当前 426 行），**丢失了 `runPackagedSmoke`**。当前 `scripts/e2e-ui.cjs` 头部注释仍只写到阶段 3；其第 8 步（杀引擎自愈）只断言「窗格总数不变且存在 `.tab.open` 标签」，**没有逐个断言所有 3 个窗格在引擎重启后都重新连上**。本次实测中 3 个窗格确实都重登成功了，但脚本本身的断言偏松，未来回归时可能漏报「只重连上一部分窗格」的问题。

---

## 3. 当前真实架构与数据流（供整体架构讨论）

### 3.1 进程与通信拓扑

```
┌─ Electron 主进程 (app/src/main.ts, Node)
│   ├─ 生命周期：spawn/kill rus-term-engine.exe（cwd = 用户 home），注入 RUS_TERM_AUTH_TOKEN，stdout 首行读 {event:"listening",port}
│   ├─ 守护：非退出状态下子进程 exit → 1s 后重启 → webContents.send("engine:port", newPort)
│   ├─ 持久化（全部同步读写 JSON 文件，位于 app.getPath("userData")）：
│   │     connections.json（DPAPI 加密的 secretEnc/passphraseEnc + 明文 ConnectionProfile）
│   │     settings.json / snippets.json / workspace.json
│   └─ IPC（contextBridge → window.rusTerm，contextIsolation:true, nodeIntegration:false, CSP 限制 script-src 'self'）
│
└─ Electron 渲染进程 (app/src/renderer.ts, 约 1490 行单文件协调器)
    ├─ EngineClient：唯一一条到引擎的 WebSocket（ws://127.0.0.1:<port>/?token=...）
    │     - JSON-RPC request（带 id，pending Map）/ notify（无 id，无回执）
    │     - 事件分发 handleEvent；二进制帧按 channel(u32) 分发给对应 SessionView
    └─ 状态：sessions(Map<viewId, SessionView>)、tabs(Map<tabId, {profile, layout 二叉树, activePaneId}>)
            resumeAfterHeal(Set<viewId>)、sessionSecrets(Map<viewId, 口令缓存>)
```

**关键架构特征（也是约束来源）：**

1. **引擎状态绑定在「单条 WebSocket 连接」上，而非引擎进程全局**（`engine/src/server.rs:96`）
   - 每次 `handle_connection` 都新建独立的 `ConnectionState`（`sessions`、`sftps`、`tunnels`、`stats_monitors`、认证 waiters、`next_channel`）。
   - WS 连接一断开（`incoming` 循环结束），走到 `server.rs:140`：**主动 Close 掉该 WS 名下所有会话、关闭全部隧道、SFTP、监控**。
   - 推论：
     - 前端**刷新页面 / 重载渲染进程**会立刻杀掉后端所有 SSH 会话与隧道。
     - 同一引擎不支持两个独立前端窗口同时挂载会话（第二个窗口若误连同一引擎并关闭，或同 WS 断掉，只影响各自 ConnectionState——目前前端也只支持单窗口，多开 Electron 实例会各自 spawn 一个引擎）。
     - 所谓「WS 断开后重连恢复会话」在当前架构下**不可能保留旧会话**，因为旧会话已随旧 WS 被清理，重连后必然是新登录。
2. **`session`（PTY 会话）与 `SharedConn`（底层 SSH 连接）耦合过紧**（`engine/src/session.rs`）
   - `session.open` 每次都会**新建一条独立 SSH 连接**（`ssh::establish`），塞进 `SessionHandle.conn: Arc<SharedConn>`。
   - 一个窗格 = 一条独立 TCP/SSH 连接 + 一个 PTY channel。分屏「复制连接」也是新开一条 SSH 连接。
   - SFTP（传 `sessionId`）和隧道（传 `sessionId`）以及监控（`stats.start` 传会话 id）虽然复用 `sessionHandle.conn`，但它们的生命周期**依附于这个 PTY 会话**：
     - `session_task` 结束时（用户敲 `exit`、点关闭窗格、或 SSH 断开），执行 `conn.disconnect_all()`（`session.rs:378`），**会把挂在同一个 `SharedConn` 上的 SFTP 子系统和其他 PTY/exec 通道一起断开**（对 PTY 直接 `exit` 的场景：远端 shell 退出后引擎主动 `disconnect_all`，SFTP 随之中断）。
     - 会话结束还会主动 `stop` 所有 `session_id` 匹配的隧道（`session.rs:368`）。
     - 每个复用 `conn` 的会话各自跑一个 `keepalive` ping 定时器，共用一条连接时可能并发 ping。
3. **前端状态组织是「视图即会话」**（`renderer.ts`）
   - `SessionView` 同时承担了「UI 终端格子（xterm DOM、搜索条、遮罩）」和「SSH 会话身份（`id`、认证参数、`session.open`）」两种职责。
   - `renderer.ts` 膨胀到约 1491 行，承担了连接表单、标签树、分屏树、引擎连接管理、自愈重登、工作区序列化/反序列化、主机密钥/2FA/口令弹窗、快捷键分发等全部协调工作。继续加功能（多窗口、会话脱离视图、标签拖拽）时这里会成为主要改动瓶颈。
4. **恢复语义的真实边界**
   - 当前所有「恢复」（引擎崩溃自愈、重开 App 恢复工作区）本质是：**按 `ConnectionProfile` 重新做一次 `session.open`，把新 `channel` 挂到原来的 `SessionView`（xterm 实例被复用，但终端缓冲在 `markClosed`/重启遮罩流程中保留的只是旧显示文本，新 shell 从干净提示符开始）**。
   - 不恢复：远端 shell 现场、隧道、独立转发监听、SFTP 目录与传输队列、监控订阅（监控在 `resetToolPanelsAfterHeal` 中被重置）。

---

## 4. 凭据、安全与平台边界实录

### 安全现状
- **已做**：WS 仅监听 `127.0.0.1` 随机端口 + 32 字节随机 token；Electron 开启 `contextIsolation`、关闭 `nodeIntegration`；`index.html` 带 CSP（`default-src 'self'`、`script-src 'self'`，允许 `connect-src ws://127.0.0.1:*`）；口令使用 DPAPI 加密落盘；私钥口令支持加密保存。
- **未做 / 存在风险**：
  - **明文口令对渲染进程开放**：`window.rusTerm.revealSecret(name)` / `revealPassphrase(name)` 直接把解密后的明文字符串返回到渲染上下文，且 `renderer.ts` 把当前会话口令缓存在 JS Map（`sessionSecrets` / `secretPassCache`）。虽然 CSP 禁止外链脚本，但任何 XSS 或 DevTools 执行都能取出所有已保存密码。收口方向是由主进程持有凭据并直接调用引擎/代发 `session.open`。
  - **私钥路径与 known_hosts 按「引擎运行机器」解析**：本机 Windows 引擎读 `C:\Users\<user>\.ssh`；若用 `RUS_TERM_ENGINE_PORT` 附加到构建机上的 Linux 引擎，`~/.ssh/config`、私钥路径、`known_hosts` 都在构建机 `/root/` 下，前端填写本机 `C:\...` 私钥路径会失败（README 已提示，但 UI 无区分提示）。
  - **日志与审计**：引擎日志 `tracing` 输出到 stderr 由主进程透传；无应用内日志查看面板，无敏感信息脱敏专项审计（目前日志未打印口令/私钥内容）。

### 平台与分发边界
- **目标平台事实**：目前只支持 **Windows 10/11 x64**。
  - 引擎交叉编译依赖 Linux 构建机的 `cargo xwin`（MSVC SDK 缓存于构建机 `~/.cache/xwin`），本机 Windows 无 Rust 工具链是硬性规则。
  - 代码内非 Windows 分支（`cfg(unix)`、macOS `window-all-closed` 判断、`minimal` 等）存在，但 macOS / Linux 桌面打包链完全未配置、未测试。
- **安装包与签名**：NSIS `oneClick: true, perMachine: false`（按当前用户安装，无需管理员权限），便携版单文件运行。`forceCodeSigning: false`，无证书签名，分发给他人必遇 SmartScreen。无 `electron-updater`。
- **测试基建现状**：
  - 引擎集成测试：`engine/tests/stage2.rs`（Rust 内嵌 sshd/mock 或本机 sshd）+ `tests/e2e/test_phase1.py`、`test_hostkey.py`、`test_stage3.py`（在构建机跑）。
  - UI E2E：`scripts/e2e-ui.cjs`（Windows 本机 Playwright 驱动 Electron）。强依赖真实 SSH 服务器（默认 `192.168.2.227`）且测试脚本里包含「临时往 root 的 `authorized_keys` 追加公钥再删除」的管理员操作（`sshAdmin`），**不是纯隔离自包含测试**，换环境或 CI 上跑需要改造。

---

## 5. 面向日常使用的真实缺口（非架构层，按痛感排序）

以下问题不涉及大改架构也能补，但直接影响「能否当主力工具天天用」：

1. **分屏交互**：分隔条不可拖动（`flex:1` 写死）、无键盘在窗格间切换的快捷键（`Alt+方向键` 等未绑定）、分屏菜单键 `Ctrl+Shift+T` 占用「重开标签」习惯键位。
2. **标签与连接管理**：标签不显示远端 OSC 窗口标题（执行 `vim`/`ssh` 时标签不变）；标签不可拖拽排序；已保存连接无分组/文件夹（连接一多列表平铺难找）；连接以 `name` 为主键，改名等价于新建+丢失原口令。
3. **SFTP 日常手感**：不支持从系统资源管理器拖拽文件到面板上传；不支持目录上传下载；全局只有一个 SFTP 视图，切到别的会话浏览文件会把当前 SFTP 断开，无法两台机器互传或对照目录；上传前总是弹确认对话框而非「同名才询问」。
4. **隧道持久化**：隧道不能保存为配置（下次连接某主机时自动启动 `-L` 或 SOCKS5）；不能脱离终端 PTY 独立启动隧道（UI 强制绑定打开中的会话）。
5. **终端体验细节**：无选中即复制 / 右键直接粘贴的可配置项（当前右键弹菜单，快捷键 `Ctrl+Shift+C/V`）；无配色方案自定义编辑器；无会话日志记录（把终端输出存本地文件）；`xterm` 回滚行数固定 5000，大日志刷出后往前翻找不到。
6. **恢复体验细节**：重开 App 时恢复会话是**逐个标签、逐个窗格串行 `await restorePane`**（`renderer.ts:1402`），标签窗格多的时候启动恢复很慢，全部连完才切到 `activeTabIndex`（不过循环内每次建 tab 就 render 了一次）；引擎重启时 `resumeAfterHeal` 也只给「曾经连上过且没 exit」的会话自动重登，被重登的密码连接如果走 2FA/未保存口令会静默失败或停在遮罩。

---

## 6. 留给下一阶段决策的「整体架构」开放问题（不预设答案）

下面这些问题决定了下一阶段是「在现有骨架上继续补功能」，还是「先做一次核心模型重构再补功能」。请你阅读后拍板：

### 问题 A：SSH 连接（Transport/Connection）与终端会话（Channel/Session）要不要解耦？
- **现状**：一个 PTY 会话 = 一条独立 SSH TCP 连接；SFTP/隧道/监控是挂在某个 PTY 会话的 `SharedConn` 上的「附属品」，PTY 一关附属品全部陪葬。
- **可选方向**：
  - A1. 维持现状（简单直接、隔离性好，单台机器开 5 个分屏就是 5 条 TCP 连接）。
  - A2. 引入一等公民 `Connection`（按 host/user/port/认证缓存复用底层 `russh::client::Handle`，引用计数管理生命周期）；PTY channel、SFTP client、隧道、exec 监控都从属于 `Connection` 而非某个 PTY。好处是同一主机分屏/开 SFTP 零额外握手、关终端不断 SFTP；代价是要重写 `session.rs` 连接归属与关闭语义、keepalive 上移、连接断开时的批量事件通知。

### 问题 B：引擎状态的生命周期归 WS 连接管，还是归引擎进程管？
- **现状**：`ConnectionState` 跟随 WS 连接创建和销毁，WS 一断全部会话清空。
- **影响**：只要保持现状，就永远做不到「前端刷新/崩溃重载后接回原 PTY」，也不适合做「后台常驻连接管理器 / 多窗口共享引擎」。
- **可选方向**：
  - B1. 维持「1 个前端窗口 ↔ 1 条 WS ↔ 1 套会话表」绑定（模型简单，断 WS 即清理资源）。
  - B2. 会话/隧道注册表提升为引擎全局（或 `engine.attach(clientId)` 认领/订阅机制），WS 断开只解绑事件推送目标，SSH 会话在宽限期（grace period）内保持存活，允许重连后 `session.attach` 接回并补发断线期间的缓冲。这是实现「真·会话续接（而非重新登录）」和多窗口的前提，工程量明显大于 B1。
  - 注：即便做 B2，引擎**进程**被杀时内存中的 SSH 会话照样死；要跨进程保留只能把引擎做成独立后台 daemon（脱离 Electron 生命周期）或依赖远端 `tmux` 集成。

### 问题 C：隧道与 SFTP 的定位是「会话附属工具」还是「独立一级资源」？
- **现状**：引擎协议支持隧道脱离会话（传 `host` 建独立连接），但前端锁死必须选会话；隧道配置不持久化、不随工作区恢复。
- **决策点**：是否把隧道做成「跟随 ConnectionProfile 的自动启动配置」（连接即开 `-L`/`-D`）以及「全局独立隧道列表」（不依赖终端开着）？SFTP 是否支持多标签/多主机并行浏览？

### 问题 D：凭据边界要不要收口到主进程 + 引擎直连？
- 若收口：渲染进程只持有 `profileId`，`vault` 解密与 `session.open` 认证参数组装全在主进程完成（渲染进程只通过 IPC 让主进程帮忙开 SSH 会话），渲染进程 JS 永远碰不到明文密码；同时消灭前端缓存口令的 Map。这会改动现在「渲染进程直连引擎 WS 发 `session.open`」的数据通路（控制面走主进程代理，数据面 PTY 帧仍直连引擎 WS，或全部走主进程转发）。

### 问题 E：下一阶段的优先级重心放在哪？
从投入产出看，可选项有三类（可组合，但建议排主次）：
1. **架构小重构**：问题 A（Connection 与 PTY 解耦）+ 问题 C（隧道配置化）+ 问题 D（凭据收口）。动引擎核心模型但边界清晰，直接提升日常使用逻辑自洽性。
2. **真·会话韧性**：问题 B（引擎全局会话表 + WS 断线重连 attach），或引入远端 tmux 自动接入实现「重启客户端不丢远端 shell 现场」。
3. **纯产品打磨与发布质量**：打包冒烟测试补回并修好合并遗留的断言、隧道/SFTP 拖拽与队列、分屏分隔条拖动、标签分组/排序/OSC 标题、自包含 E2E（去掉往远端 root `authorized_keys` 写公钥的依赖）、签名与自动更新（或仅手动检查更新）。

---

## 7. 历史关键决策记录

| 决策 | 结论 | 日期 |
|---|---|---|
| SSH 内核 | Eugeny/russh v0.67.1（commit `44cdd087752f990b02e32ed6558c39050d3bc715`） | 2026-12-25 |
| 进程架构 | 方案 B：独立 Rust 引擎进程 + Electron/TS 前端，WebSocket over 127.0.0.1 通信 | 2026-12-25 |
| 编译环境 | Windows 开发机不装 Rust、不跑 cargo；Linux LAN 构建机（192.168.2.227，Rust 1.91.0）编译并通过 `cargo xwin` 交叉编译 Windows 引擎 | 2026-12-25 |
| 加密后端 | russh 默认 aws-lc-rs（构建机已配 cmake/clang/nasm/cargo-xwin） | 2026-12-25 |
| 界面风格 | 跟随 Argus 应用视觉体系（`docs/STYLE.md`），支持浅/深/跟随系统与三套配色 | 2026-12-26 |
| 凭据加密 | Electron `safeStorage`（Windows DPAPI） | 2026-12-26 |
| 打包方案 | electron-builder 产出 NSIS（按用户安装）+ portable（单文件便携版），引擎二进制经 `extraResources` 置于 resources 根目录；当前未签名 | 2026-12-26 |
| 恢复策略（0.2.0 实现版） | 引擎进程崩溃或 App 重启后，按原 `ConnectionProfile` **重新登录新 SSH 会话**并保留标签/分屏结构；不续接旧 PTY 现场、不重放隧道 | 2026-12-26 |

## 分工约定（保留）

- 助手：引擎、协议、前端功能接线、按 `docs/STYLE.md` 维护界面、构建机远程编译与自动化验证、如实记录验证证据与未覆盖项。
- 用户：确定产品方向、优先级与整体架构取舍，阅读并验收阶段成果。

---

## 8. Phase 5 实施与验收记录（0.2.1，完成 2026-12-26）

本阶段按已拍板的 **A2 / B1 / C / D / E** 顺序落地：先 0.2.1 止血基线，再做 A2 Connection 解耦，紧跟 C 隧道/SFTP 一级化，最后做 D 凭据与协议收口。按计划边界**未执行 git commit / push**。

### 8.1 阶段 0：止血基线（0.2.1）
- `[x]` **打包冒烟恢复**：`scripts/e2e-ui.cjs` 恢复 `runPackagedSmoke`，优先探测 `app/release/win-unpacked/RusTerm.exe`（与 NSIS 安装目录同构，Playwright 可直接驱动；portable 自解压子进程与启动器 PID 不同，可用 `RUS_TERM_E2E_PACKAGED` 显式指定）。断言引擎子进程可执行路径确实落在该产物的 `resources/rus-term-engine.exe`，无产物时打印原因跳过，有产物失败即退出非零。
- `[x]` **0.2.1 重新打包并实测**：构建机 `cargo xwin build --release --target x86_64-pc-windows-msvc` 产出拉回 `dist/rus-term-engine.exe`；本机 `scripts/pack-win.ps1` 生成 `app/release/RusTerm-Setup-0.2.1.exe`（NSIS）与 `RusTerm-0.2.1-portable.exe`。
- `[x]` **收紧杀引擎自愈断言**：第 8 步逐个断言 3 个窗格均回到 `.pane-title.state-open`，并在每个窗格内键入唯一标记 `RTERM_HEAL_<i>_...` 验证出现输入回显与 echo 输出各一次（窄窗格去空白匹配，避免折行误报）。
- `[x]` **`connections.json` 主键 UUID**：`ConnectionProfile.id` 落盘；`vault:list/save/delete/save-passphrase` 均按 `id` 定位（保留 name 兼容查找）；`readVault` 启动时为缺 `id` 的旧条目补 UUID 并原样保留 `secretEnc`/`passphraseEnc` 密文写回。同名连接可并存、改名不丢口令。
- `[x]` **键盘输入二进制 `0x01`**：D 完成后产品路径为渲染进程 `ptyWrite` → `MessagePort` → 主进程封装 `[0x01][channel u32 BE][UTF-8]` 发引擎 WS；`session.write` JSON 文本接口保留仅作兼容。
- `[x]` **ProxyCommand 引号切分**：`engine/src/ssh.rs` 新增 `split_proxy_command`，支持单/双引号、反斜杠转义（`user\ name`、带空格路径）、`%h/%p/%u/%%` 展开，拒绝换行注入与未闭合引号；单测 `ssh::tests::proxy_command_handles_quoted_paths_and_escapes` 通过。

### 8.2 阶段 1：A2，Connection 与 PTY 解耦
- `[x]` **引擎 `Connection` 一等公民**（`engine/src/session.rs`）：
  - 新增 `connection.open` / `connection.close`，`ConnectionState` 增加 `connections: HashMap<String, Arc<Connection>>`。
  - `Connection` 持有 `Arc<SharedConn>`（`russh::client::Handle` 等），`Drop` 时释放底层连接；PT、SFTP、隧道、监控各自持 `Arc<Connection>` 引用。
  - 每条 Connection 唯一 keepalive 任务，推送 `connection.latency`（兼容同步发 `session.latency`）与 `connection.disconnected`。
  - `session.open` 支持 `connectionId`：只在该 Connection 上开 PTY channel，返回 `channel` 与 `connectionId`。`session_task` 结束只关闭本 PTY，**删除了「会话退出 `disconnect_all`」与「按 sessionId 杀隧道」逻辑**。
  - 兼容旧 `session.open`（自带 `host`/`auth`）内部走隐式 Connection 供测试脚本使用；产品主进程路径统一走 `connection.open` → `session.open({connectionId})`。
  - `sftp.connect`、`tunnel.start`、`stats.*` 全部支持 `connectionId` 参数并保留 `sessionId` 兼容解析。
- `[x]` **前端标签级复用 Connection**：
  - 一个标签维护一条 `connectionId`；分屏「复制连接」直接在同一 `connectionId` 上 `openPty`，**不再重新登录**。
  - 关闭单个窗格只 `pty.close` 该 PTY；关闭标签（或关闭标签最后一个窗格）时若该 Connection 上仍有 SFTP 或运行中隧道，先弹确认再 `closeConnection`。
  - 工作区恢复与引擎崩溃自愈（B1）均按标签重开 Connection，再为各窗格开 PTY。

### 8.3 阶段 2：C，隧道与 SFTP 一级化
- `[x]` **隧道独立与 Profile 自动隧道**：
  - `TunnelPanel` 下拉支持选择活动标签的 `conn:<connectionId>` 复用 Connection，或选择已保存 `profile:<id>` 由主进程建立专用 Connection 运行隧道（停止该隧道时主进程释放专用 Connection）。不再强制要求选择已打开 PTY。
  - `ConnectionProfile.tunnels?: TunnelSpec[]` 持久化进 `connections.json`（不含口令）。面板支持「保存到 Profile 并启动」与列表项「存入 Profile」；连接 Profile 及工作区/自愈重开 Connection 时自动重放 `Profile.tunnels`（按 `kind+listenHost+listenPort` 去重，避免重复监听冲突）。手动隧道不写 Profile 则不自动重放。
- `[x]` **SFTP 按 `connectionId` 隔离**：`SftpPanel` 用 `byConnection: Map<connectionId, ...>` 缓存会话，切换标签只切换展示，不断开其它标签的 SFTP；仅在关闭标签或显式断开时 `sftp.disconnect`。关闭单个 PTY 不影响 SFTP。
- `[x]` **监控绑定 `connectionId`**：`StatsPanel` 以标签 `connectionId` 启停监控，单个 PTY 关闭不再停止监控。

### 8.4 阶段 3：D，唯一 WS 收到主进程 + MessagePort 数据面
- `[x]` **主进程独占引擎 WS**：新增 `app/src/engine-bridge.ts`，由主进程持有 token 并连接 `ws://127.0.0.1:<port>/?token=`。`getEngineToken` 与 `getEnginePort` 从渲染桥中移除，`getEngineState` 只返回 `{running, port}` 状态。
- `[x]` **删除明文口令接口**：删除 IPC `vault:reveal`、`vault:reveal-passphrase`，渲染桥 `window.rusTerm` 不再暴露 `revealSecret` / `revealPassphrase`。`connection:open` 接受 `{profileId}` 或 `{profile, secret?, passphrase?}`；主进程用 `safeStorage` 解密 DPAPI 密文组装 `auth` 后发引擎。未保存连接的临时口令与自愈重登凭据只在主进程 `EngineBridge` 内存 Map（`healCredentials`）中持有，渲染进程不再有 `sessionSecrets` / `secretPassCache`。
- `[x]` **表单口令不回填**：编辑已保存连接时口令/私钥口令输入框留空，提示「留空则使用已加密保存的凭据」，留空保存不会清空原 `secretEnc`/`passphraseEnc`。
- `[x]` **交互事件转发**：`hostkey.verify`、`auth.kbdinteractive`、`auth.passphrase` 由主进程经 `engine:hostkey-verify` / `engine:auth-kbd` / `engine:auth-passphrase` 推给渲染弹窗，回应经对应 IPC 写回引擎 WS。
- `[x]` **数据面 `MessageChannelMain`**：每个 PTY 建一对 `MessagePortMain`，引擎 `0x02/0x03` 帧在主进程按 `channel → sessionId` 路由，按 **8ms 窗口或 64KiB** 合批后 `postMessage` 给渲染进程 `xterm.write`；键盘输入经 `port.postMessage` 回主进程组 `0x01` 帧发引擎。`openPty` 响应前的极早期输出在主进程 `earlyOutput` 暂存，避免首行丢失。`pty:resize` / `pty:close` 走 IPC 转发。

### 8.5 Phase 5 顺带修复的存量交互缺陷（在严格 E2E 中暴露）
1. **未分屏根窗格高度塌陷**：单窗格时 `.pane-leaf` 直接挂在非 flex 的 `.tab-panes` 下，`flex:1` 不生效导致窗格只有标题栏高（26px），xterm 实际只有 1 行，任何回显都被滚出视口。补 `.tab-panes > .pane-leaf { position:absolute; inset:0 }`。
2. **点击窗格后键盘输入丢失焦点**：`mousedown` 内同步 `term.focus()` 被浏览器默认动作在 mouseup 时重置为 `BODY`；`activatePane` / 自愈末尾 `renderTabsAndPanes()` 重建容器又会卸载刚聚焦的 textarea；`SessionView.focus()` 中 rAF 二次 `focus()` 会跨窗格抢焦点。已改为：`mousedown` `preventDefault()` 接管焦点、激活窗格原地切换 `.focused` class、去掉 rAF 二次抢焦点、非活动窗格 attach 不自动聚焦。
3. **窗格标题状态不及时刷新**：`SessionView.state` 变更但 `.pane-title` class 未同步，现增加 `syncPaneTitles()` 原地更新 class。
4. **`connectSaved` 未传 `newTab: true`**：点击侧栏已存连接会在当前标签原地覆盖 layout 造成旧 PTY 孤儿，已改为总是新开标签。
5. **编辑已存连接留空口令误清空已存私钥口令**：已改为仅在填写非空时更新 `passphraseEnc`。

### 8.6 验证证据汇总（均在本机或构建机真实执行通过）
| 验证项 | 执行位置 | 结果 |
|---|---|---|
| `cargo test --bin rus-term-engine`（4 项单测，含带空格引号 ProxyCommand） | 构建机 `192.168.2.227` | 4 passed / 0 failed |
| `tests/e2e/test_stage3.py`（含新增第 8 步：同一 `connectionId` 开 2 PTY + SFTP + 本地隧道，关 1 个 PTY 再关全部 PTY 后 SFTP 与隧道仍可用） | 构建机 Linux 引擎 + 本机 sshd | 全部 OK（`ALL STAGE3 E2E TESTS PASSED`） |
| `npm run build`（`tsc` 严格检查 main/renderer + esbuild） | Windows 本机 | 0 错误通过 |
| 完整 `node scripts/e2e-ui.cjs`（开发态 + 打包冒烟）：密钥登录、3 窗格共享同一 `connectionId`、渲染进程无 `getEngineToken`/`revealSecret`、SFTP 上传/下载一致、本地与 SOCKS5 隧道拿 `SSH-2.0` banner、监控卡片、Snippet 回显、主题切换、UUID 持久化、关 1 窗格后 SFTP 与 2 条隧道继续工作、杀引擎后 3 窗格逐个 `state-open` 且键入标记回显正确、退出重启恢复标签与 3 窗格分屏 | Windows 本机 Electron 0.2.1 → `192.168.2.227` | `ALL E2E UI CHECKS PASSED` |
| 打包冒烟（0.2.1 最终包）：从 `resources/rus-term-engine.exe` 拉起引擎，状态栏 `引擎就绪 127.0.0.1:<port>` | `app/release/win-unpacked/RusTerm.exe` | `packaged smoke ok`（路径精确匹配 `resources\rus-term-engine.exe`） |
| 旧 `connections.json` 无 `id` 迁移 + `openConnection({profileId})` 重登 | Windows 本机 Playwright 临时 profile | 补 UUID 落盘成功，重登返回 `connectionId` |
| Profile.tunnels 自动拉起（含真实 SSH banner 转发校验）、SFTP 切标签缓存保持 | Windows 本机 Playwright 专项脚本 | `C-STAGE VERIFY PASSED` |

### 8.7 明确未覆盖 / 后续边界（未纳入本阶段或留待后续）
- **B1 语义不变**：不做引擎全局会话表、WS 断开宽限期、断线输出回放；渲染进程刷新页面时当前行为是由主进程持有引擎 WS（刷新不直接断 WS，但渲染侧 PTY 视图重建与旧 port 回收尚未做无缝重接，计划明确留到后续）。远端 shell 现场跨客户端重启恢复留待 tmux 集成。
- **日常手感（Phase 5 阶段 4，计划只定边界）未做**：分屏分隔条拖动调比例、SFTP 拖拽上传与目录递归传输、标签跟随远端 OSC 标题。
- **安全与分发**：安装包仍未做代码签名（SmartScreen 提示）、无自动更新；仅打包验证 Windows x64。`session.open` 的旧式自带 `host/auth` 兼容入口仍在引擎中（供测试脚本用），主进程产品代码已全部走 `connection.open`。
- 本计划范围内**未执行 `git commit` / `git push`**，改动保留在工作区供审阅。
