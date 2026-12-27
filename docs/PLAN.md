# RusTerm 规划与现状实录

> **重大架构迁移通告（2026-12-27）**：项目已确定迁移为 **纯 Rust + GPUI 原生 Windows 桌面程序**（参照 Zed / Argus，进程内 russh + `alacritty_terminal` 自绘终端，D3D11 渲染，退役 Electron/TS 壳）。确定规划、crate 划分、终端自绘设计、数据兼容方案与 M0–M5 路线详见 **[`docs/GPUI_MIGRATION_PLAN.md`](./GPUI_MIGRATION_PLAN.md)**。本文其余部分记录的是**并存期旧 Electron 架构（0.6.0 工作区及以前）**的实现与历史实录，原生版演进以 `GPUI_MIGRATION_PLAN.md` 为准。
>
> **原文档定位（2026-12-26，0.5.0 Phase 7 校准）**
> 本文区分「当前 0.6.0 现状」与「历史阶段实施记录」：
> - **第 1～5 节与第 12 节**：截至 Phase 8 / `0.6.0`（工作区）的真实架构、多机协同与终端护栏能力、安全边界、平台与测试现状。
> - **折叠归档区**：Phase 4（`0.2.0`）时期的问题诊断底稿（原第 1～7 节）。其中指出的连接复用、凭据泄露、单实例 SFTP、分屏手感、自包含测试等短板**已在 Phase 5 与 Phase 6 解决**，仅作决策历史留存，**不代表当前状态**。
> - **文末第 8～11 节**（编号保留便于追溯）：Phase 5（`0.2.1`）、Phase 6（`0.4.0`）与 Phase 7（`0.5.0` tmux 探测/接回/鼠标透传）的完整实施与验证证据，以及第 11 节 Phase 8 `v0.5.0` 正式发布与检查更新验收记录。

---

## 1. 一句话结论与当前完成度（0.6.0 工作区）

RusTerm 在 **`0.6.0`（工作区）** 阶段是一个**架构分层清晰、凭据边界收口、支持远端 tmux 自动探测/会话接回与鼠标透传、支持多机命令广播/批量执行与分发/集群状态总览/SFTP 跨机直传与生产护栏、支持 Windows 与 Linux 安装包、并有自包含自动化测试与 CI 保障的桌面 SSH 终端**。已发布正式版仍为 `0.5.0`。

- **窄口径（各 Phase 计划项）**：Phase 0–7 计划项全部完成并附验证记录。
- **宽口径（日常主力使用体验）**：已具备连接复用分屏、按连接隔离的 SFTP 缓存与目录递归、可配置自动隧道、分组/OSC 标题/标签排序、启动命令（如 `tmux new -As rusterm`）与工作区/引擎自愈恢复。与商业级终端的主要差距收敛在**代码签名、静默自动更新、真·断线会话续接（B2/daemon）和 macOS 平台分发**。

| 维度 | 当前水平（0.5.0） | 已验证做到 | 剩余边界 |
|---|---|---|---|
| SSH 连接与认证 | **~92%** | 密码、公私钥、加密私钥口令、多轮 keyboard-interactive 2FA、Agent（Linux socket、Windows 命名管道实测）、`~/.ssh/config`、ProxyJump 多跳、ProxyCommand（支持引号空格路径）、keepalive RTT、`known_hosts`（含哈希条目轮换清理） | 未测 SSH 证书（`-cert.pub`）、FIDO2/U2F、GSSAPI；Pageant 仅有未运行跳过记录 |
| PTY 终端与渲染 | **~92%** | WebGL 加速 + Canvas/DOM 回退、5 字节头二进制双向帧（键盘走 `0x01`）、resize、OSC 标题同步、可配 scrollback（500–50000）、选中即复制/右键粘贴开关、会话日志落盘、`Ctrl+F` 搜索、三套配色浅/深切换 | 无配色编辑器 GUI |
| SFTP 文件管理 | **~90%** | 按 `connectionId` 缓存视图（切标签不断开）、128 KiB 后台流式传输、资源管理器拖拽上传、目录递归上传/下载、同名冲突（覆盖/跳过/取消）才询问、完成/失败/取消历史与清空 | 无跨启动传输历史库、无远端文件内容编辑器 |
| 隧道与转发 | **~90%** | `-L` / `-R` / SOCKS5 `-D` / 双向 UDS 转发；`Profile.tunnels` 随连接自动拉起；独立 Profile 隧道（脱离 PTY 存在）；不随工作区盲目重放监听 | 隧道变更通知为事件推送，无流量统计图表 |
| 服务器监控 | **~80%** | 后台 `exec` 采样 CPU（含差分利用率）/内存/磁盘/网络速率/uptime，挂接 `connectionId`，不随单个 PTY 关闭中断 | 仅适配 Linux（`/proc`） |
| 分屏、标签与工作区 | **~92%** | 二叉树分屏共享同一底层 Connection（A2）；分隔条拖动调比例并持久化（0.15–0.85）；`Alt+方向键` 几何导航；`Ctrl+Shift+D/E` 分屏、`Ctrl+Shift+T` 恢复最近关闭标签（内存 10 条）；标签拖拽排序与分组；跨标签并行恢复与 `startupCommand` | 恢复的是「重新登录」，不是接回原 PTY 缓冲/现场 |
| 命令片段 Snippets | **~92%** | 分组筛选、快捷键绑定（焦点在终端即可触发）、`{{host}}/{{user}}/{{port}}/{{name}}` 变量替换、仅插入/回车开关；内置 Linux 运维指令包（`linux-ops` 默认启用）与本地 JSON 指令包导入/启停/卸载骨架（`snippet-packs.json`），包内片段只读、可复制为我的片段；`risk`/`confirm` 与生产非只读统一确认护栏 | 未做第三方 JS 插件运行时（无新面板 API、无在线包市场） |
| 凭据与安全边界 | **~90%** | `connection.open` 引用计数模型；`safeStorage`（DPAPI）加密口令与私钥口令；解密只在主进程/引擎侧完成（删除渲染进程 `vault:reveal` 接口）；唯一引擎 WS 收在主进程（D），渲染进程仅持 MessagePort 二进制通道，无 token 与明文口令接口 | CSP 与 sandbox 已开；未做第三方渗透审计 |
| 稳定性、恢复与生命周期 | **~82%** | 引擎 stdin EOF 退出防孤儿；引擎崩溃自动拉起并跨标签并行重登各窗格；支持 `tmuxMode` auto/create 自动探测并接回远端 tmux 会话（多窗格会话名固化隔离、鼠标透传），重开客户端/自愈后接回远端工作现场 | 仍为 B1 模型：引擎随客户端退出，旧本地 PTY/SSH 缓冲不续接，靠远端 tmux 恢复工作现场 |
| 打包、测试与分发 | **~86%** | Windows NSIS + portable（0.5.0 CI 构建并从 `resources/rus-term-engine.exe` 冒烟拉起引擎）；Linux AppImage + deb（CI 构建并验证 `resources/rus-term-engine` 与无头拉起）；GitHub Release `v0.5.0` 与 `0.4.0 → 0.5.0` 检查更新实测；自包含临时 sshd UI E2E、mock/real tmux E2E 与 Python E2E（不改 `authorized_keys`）；GitHub Actions CI（Ubuntu + Windows） | 无代码签名（SmartScreen 提示）；无静默自动更新（手动下载安装）；macOS 仅预留配置无产物 |

---

## 2. 当前真实架构与数据流（0.5.0）

### 2.1 进程与通信拓扑

```
┌─ Electron 主进程 (app/src/main.ts + app/src/engine-bridge.ts)
│   ├─ 生命周期：spawn/kill rus-term-engine(.exe)（cwd = 用户 home），注入 RUS_TERM_AUTH_TOKEN，stdout 首行读 {event:"listening",port,token}
│   ├─ 守护：非主动退出时子进程 exit → 1s 后重启 → webContents.send("engine:port", newPort) 通知自愈
│   ├─ 引擎唯一 WS 客户端：EngineBridge 持有 token 与唯一 WebSocket，按 MessagePort 把 PTY 二进制帧批量发给渲染进程
│   ├─ 凭据保管：connections.json（safeStorage 加密的 secretEnc/passphraseEnc，UUID 主键）只在主进程解密并组装认证参数
│   ├─ 会话日志：开启时在 PTY 输出前按窗格追加写 userData/session-logs/*.log
│   ├─ 检查更新：请求 GitHub Releases latest API（8s 超时，异常/404 兜底不阻断启动）
│   └─ 持久化 JSON：settings.json / snippets.json / workspace.json（均位于 app.getPath("userData")）
│
└─ Electron 渲染进程 (app/src/renderer.ts + session-view.ts + sftp-panel.ts + tunnel-panel.ts + stats-panel.ts + snippets-panel.ts)
    ├─ 不直连引擎 WS、不持有 token、不调用明文凭据解密接口
    ├─ 通过 MessagePort 收发 JSON-RPC（connection.open / session.open / write / resize 等）与二进制 PTY 帧
    ├─ 状态：tabs(Map<tabId, {profile, layout 二叉树(含 ratio), activePaneId}>)，sessions(Map<viewId, SessionView>)
    └─ 职责：分屏/标签/快捷键/OSC 标题/拖拽/SFTP 与 Snippets 交互；恢复时并发触发 connection.open，由引擎侧引用计数复用底层 SSH
```

### 2.2 关键架构特征

1. **Connection（SSH 传输层）与 PTY Channel 已解耦（Phase 5 A2）**
   - `connection.open` 返回 `connectionId` 并按引用计数管理底层 `SharedConn`；PTY（`session.open`）、SFTP（`sftp.connect`）、隧道（`tunnel.start`）与监控均可挂在同一 `connectionId` 上。
   - 关闭单个 PTY 甚至关闭某连接全部 PTY，只要 SFTP/隧道仍持有引用，底层 SSH 连接就保持不断（由 `tests/e2e/test_stage3.py` 第 8 步断言）。keepalive 在 Connection 层唯一执行。
2. **引擎状态仍绑定在「主进程那条唯一 WS」上（B1）**
   - WS 断开时引擎清理该 WS 名下的会话表（防泄漏）。主进程常驻持 WS 使普通渲染刷新不直接断 WS，但**引擎进程崩溃或被重启**后旧远端 shell 现场无法保留，恢复语义为「按原 `ConnectionProfile` 并行重登」。
   - 若需跨客户端重启保留远端工作现场，推荐在连接表单配置 `tmuxMode: "auto"`（或 `create`），前端会通过 `session.exec` 探测远端 tmux 并自动接回/新建命名会话（也可直接用 `startupCommand` 配置 `tmux new -As rusterm`）。
3. **隧道与 SFTP 已一级化（Phase 5 C）**
   - SFTP 在前端按 `connectionId` 缓存完整视图状态；隧道支持 `Profile.tunnels` 自动配置与独立 Profile 隧道。
4. **前端协调层规模**
   - `renderer.ts` 仍承担较多 UI 协调职责（单文件约两千行量级），后续若做多窗口或插件体系，可进一步拆分状态控制器，但当前不影响功能与测试稳定性。

---

## 3. 凭据、安全与平台边界（0.5.0）

- **安全已做**：
  - 引擎 WS 仅监听 `127.0.0.1` 随机端口，`RUS_TERM_AUTH_TOKEN` 常量时间比对（无 token 返回 401），主进程注入，渲染进程不可见；引擎监听 stdin EOF 自动退出。
  - `contextIsolation: true`、`nodeIntegration: false`、`index.html` CSP（`script-src 'self'`）。
  - `vault:save` / 自动连接组装在主进程内完成，渲染进程拿不到已保存的明文密码与私钥口令（Phase 5 D 已删除 `vault:reveal*` 接口）。
- **安全边界 / 残余注意点**：
  - 私钥路径与 `known_hosts` 按**引擎运行机器**解析（默认本机引擎；若用 `RUS_TERM_ENGINE_PORT` 附加构建机 Linux 引擎则按构建机 `/root` 解析）。
  - 会话日志记录原始 PTY 输出字节，可能包含终端回显的命令文本，**默认关闭**，用户自行在设置中开启（日志不写入连接配置中的口令字段）。

### 平台与分发边界（0.5.0）
- **支持平台**：Windows 10/11 x64 与 Linux x86_64（AppImage / deb，已在 Debian 13 桌面依赖环境下经 `xvfb` 实测启动）。macOS **仅在 `electron-builder.config.cjs` 预留 `mac` 配置块**，无 runner、无产物与公证。
- **安装包与签名**：NSIS 按当前用户安装（`perMachine: false`，无需管理员权限）+ 便携版；Linux AppImage 与 deb。安装包**未代码签名**（Windows SmartScreen 需手动允许），更新方式为应用内提示后打开 GitHub Releases 页面手动下载，**不做静默自动安装**。
- **测试基建**：
  - 引擎 Python E2E（`test_hostkey.py` / `test_phase1.py` / `test_stage3.py`）：经 `tests/e2e/sshd_fixture.py` 在临时端口拉起临时 OpenSSH `sshd`（临时 HostKey 与临时 `AuthorizedKeysFile`），不改用户或系统 `authorized_keys`。
  - Windows UI E2E（`scripts/e2e-ui.cjs`）：拉起本地自包含测试二进制 `dist/rus-term-test-sshd.exe`（Rust 内嵌 `russh`/`russh-sftp`），覆盖 UI 全流程、杀引擎自愈与 `runPackagedSmoke` 打包冒烟；仅显式指定 `RUS_TERM_TEST_HOST` 才走外部主机。
  - Windows Agent E2E（`scripts/e2e-win-agent.cjs`）：命名管道 SSH Agent 认证与 PTY 回显；CI 同时提供真实 GitHub-hosted runner 验证环境。

---

## 4. 历史里程碑索引（详情见对应章节）

| 阶段 | 版本 | 状态与记录位置 |
|---|---|---|
| Phase 0–4（骨架、SSH 认证与协议、重功能 SFTP/隧道/监控、安装包与基础恢复） | `0.1.x` → `0.2.0` | 已合入主线；Phase 4 基线底稿见下方折叠归档 |
| Phase 5（A2 Connection 解耦、C 隧道/SFTP 一级化、D 唯一 WS 主进程收口、0.2.1 止血基线） | `0.2.1` | 已完成并推送提交 `43bdb5d`；记录见第 8 节 |
| Phase 6（分屏比例/导航、OSC 标题/标签排序/分组/并行恢复/startupCommand、WebGL 与会话日志、SFTP 拖拽与递归、Snippets 增强、自包含 E2E、Windows Agent 实测、检查更新、Win+Linux 打包与 CI） | `0.4.0` | 已完成并发布 GitHub Release `v0.4.0`，CI 全绿；记录见第 9 节 |
| Phase 7（远端 tmux `session.exec` 探测与 `list-sessions`、auto/create 接回与会话选择弹窗、多窗格会话名隔离、`tmux mouse on` 与 xterm 鼠标透传/Shift 选择、恢复与自愈同路、评审修复加固） | `0.5.0` | 已完成并发布 GitHub Release `v0.5.0`；实施与验证记录见第 10 节，发布记录见第 11 节 |
| Phase 8（多机命令广播/批量执行/批量分发+SHA256、Fleet Matrix 与工作区模板、SFTP Follow CWD/直编自动回传/跨机流直传、关键字高亮/OSC52/生产命令护栏/跨机历史/模糊锁屏） | `0.6.0` | 功能完成（工作区未提交）；实施与验收见第 12 节 |

---

## 5. 明确未做与后续开放问题（0.5.0 之后的候选方向）

1. **B2：真·会话续接（引擎全局会话表 + WS 断线宽限/回放，或独立后台 daemon）**：Phase 7 已明确不做（引擎仍随 Electron 同生共死）；跨重启保留远端现场通过 `tmuxMode` 自动探测接回远端 tmux 实现。
2. **`tmux -CC` 控制模式与窗格映射**：不把 tmux window/pane 映射成 RusTerm 原生标签或分屏，也不自动改远端 `~/.tmux.conf`。
3. **macOS 平台交付**：已有 `electron-builder` 配置占位，缺 Mac runner 实测、签名与公证。
4. **代码签名与静默自动更新**：Windows Authenticode 证书签名、macOS 公证、`electron-updater` 自动下载替换安装均不在当前范围（当前只做 Release 页提示）。
5. **其他认证与协议细节**：SSH 证书（`-cert.pub`）、FIDO2/U2F、GSSAPI，以及远端 Linux 以外的监控指标采集适配。

---

<details>
<summary><strong>展开查看：Phase 4（0.2.0 基线）历史诊断归档（原第 1–7 节，仅作历史参考，非 0.4.0 现状）</strong></summary>

> **注意**：以下内容是 2026-12-26 上午针对 Phase 4（HEAD `9860c61`，版本 `0.2.0`）的诊断记录，当时列出的短板（PTY 与连接紧耦合、渲染进程可拿明文口令、SFTP 全局单实例、隧道绑死会话、分屏不能拖比例、E2E 改 root `authorized_keys` 等）**均已在 Phase 5 / Phase 6 解决**。保留原文仅为完整留存当时的架构决策依据。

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
  - UI E2E：`scripts/e2e-ui.cjs`（Windows 本机 Playwright 驱动 Electron）。强依赖真实 SSH 服务器（默认 `192.0.2.227`）且测试脚本里包含「临时往 root 的 `authorized_keys` 追加公钥再删除」的管理员操作（`sshAdmin`），**不是纯隔离自包含测试**，换环境或 CI 上跑需要改造。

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
| 编译环境 | Windows 开发机不装 Rust、不跑 cargo；Linux LAN 构建机（192.0.2.227，Rust 1.91.0）编译并通过 `cargo xwin` 交叉编译 Windows 引擎 | 2026-12-25 |
| 加密后端 | russh 默认 aws-lc-rs（构建机已配 cmake/clang/nasm/cargo-xwin） | 2026-12-25 |
| 界面风格 | 跟随 Argus 应用视觉体系（`docs/STYLE.md`），支持浅/深/跟随系统与三套配色 | 2026-12-26 |
| 凭据加密 | Electron `safeStorage`（Windows DPAPI） | 2026-12-26 |
| 打包方案 | electron-builder 产出 NSIS（按用户安装）+ portable（单文件便携版），引擎二进制经 `extraResources` 置于 resources 根目录；当前未签名 | 2026-12-26 |
| 恢复策略（0.2.0 实现版） | 引擎进程崩溃或 App 重启后，按原 `ConnectionProfile` **重新登录新 SSH 会话**并保留标签/分屏结构；不续接旧 PTY 现场、不重放隧道 | 2026-12-26 |

## 分工约定（保留）

- 助手：引擎、协议、前端功能接线、按 `docs/STYLE.md` 维护界面、构建机远程编译与自动化验证、如实记录验证证据与未覆盖项。
- 用户：确定产品方向、优先级与整体架构取舍，阅读并验收阶段成果。

---

</details>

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
| `cargo test --bin rus-term-engine`（4 项单测，含带空格引号 ProxyCommand） | 构建机 `192.0.2.227` | 4 passed / 0 failed |
| `tests/e2e/test_stage3.py`（含新增第 8 步：同一 `connectionId` 开 2 PTY + SFTP + 本地隧道，关 1 个 PTY 再关全部 PTY 后 SFTP 与隧道仍可用） | 构建机 Linux 引擎 + 本机 sshd | 全部 OK（`ALL STAGE3 E2E TESTS PASSED`） |
| `npm run build`（`tsc` 严格检查 main/renderer + esbuild） | Windows 本机 | 0 错误通过 |
| 完整 `node scripts/e2e-ui.cjs`（开发态 + 打包冒烟）：密钥登录、3 窗格共享同一 `connectionId`、渲染进程无 `getEngineToken`/`revealSecret`、SFTP 上传/下载一致、本地与 SOCKS5 隧道拿 `SSH-2.0` banner、监控卡片、Snippet 回显、主题切换、UUID 持久化、关 1 窗格后 SFTP 与 2 条隧道继续工作、杀引擎后 3 窗格逐个 `state-open` 且键入标记回显正确、退出重启恢复标签与 3 窗格分屏 | Windows 本机 Electron 0.2.1 → `192.0.2.227` | `ALL E2E UI CHECKS PASSED` |
| 打包冒烟（0.2.1 最终包）：从 `resources/rus-term-engine.exe` 拉起引擎，状态栏 `引擎就绪 127.0.0.1:<port>` | `app/release/win-unpacked/RusTerm.exe` | `packaged smoke ok`（路径精确匹配 `resources\rus-term-engine.exe`） |
| 旧 `connections.json` 无 `id` 迁移 + `openConnection({profileId})` 重登 | Windows 本机 Playwright 临时 profile | 补 UUID 落盘成功，重登返回 `connectionId` |
| Profile.tunnels 自动拉起（含真实 SSH banner 转发校验）、SFTP 切标签缓存保持 | Windows 本机 Playwright 专项脚本 | `C-STAGE VERIFY PASSED` |

### 8.7 明确未覆盖 / 后续边界（Phase 5 当时边界；Phase 6 已推进项见第 9 节）
- **B1 语义不变**（Phase 6 也继续保留，不做 B2）：不做引擎全局会话表、WS 断开宽限期、断线输出回放；引擎仍随 Electron 同生共死。远端 shell 现场跨客户端重启恢复只做轻量 `startupCommand`（如 `tmux new -As rusterm`），不做 tmux 自动探测/托管/鼠标模式适配。
- **日常手感（Phase 5 阶段 4 留到 Phase 6）**：分屏比例拖动、SFTP 拖拽与目录递归、OSC 标题同步已在 Phase 6 实现；断线 PTY 续接仍未做。
- **安全与分发**：安装包仍未做代码签名（SmartScreen 提示）、不做静默自动更新（Phase 6 仅提供「检查更新」对话框并打开 GitHub Release 页）。仅交付 Windows x64 与 Linux x64 产物；macOS 仅预留 `electron-builder` 配置，不出产物、不做公证。
- Phase 5 范围内未执行 `git commit` / `git push`，改动保留在工作区供审阅。

---

## 9. Phase 6 实施与验收记录（日常手感 + 生产力 + 测试/发布，`0.4.0`，2026-12-26）

### 9.1 版本与边界

- 桌面版本号从 `0.2.1` 升至 **`0.4.0`**（`app/package.json`）；`PROTOCOL_VERSION` 保持 `1`（无新增/变更引擎 RPC）。
- **不做 B2**：引擎仍是 Electron 的子进程，随主进程退出而退出；渲染进程刷新不做断线 PTY 续接。
- **不做 tmux 自动托管**：仅提供 `ConnectionProfile.startupCommand`，在每次 PTY attach 成功后由前端发送命令并补 `\n`。
- **跨平台**：交付 Windows（NSIS + portable）与 Linux（AppImage + deb）打包及 GitHub Actions CI；`electron-builder.config.cjs` 中 `mac.target` 为 `[]` 仅预留配置。

### 9.2 模块一：终端与工作区手感（P0）

1. **分屏比例、焦点与快捷键**（`app/src/split-layout.ts`、`app/src/renderer.ts`、`app/src/styles.css`、`app/src/shared.ts`）
   - `LayoutNode` split 节点新增 `ratio`（约束在 `0.15–0.85`，默认 `0.5`），`WorkspaceLayout` 同步持久化，旧工作区缺省 `0.5`。
   - `.pane-split` 两子槽之间渲染 4px 分隔条（`.pane-divider`，1px `--stroke-strong` 分隔线，悬停/拖动变 `--accent`，配色严格取自 `docs/STYLE.md` 变量）；拖动时实时更新 `ratio` 并对所有可见窗格 `fitNow()`；写入 `workspace.json`。
   - `Alt+方向键` 按窗格在屏幕上的几何位置找最近邻居并切换焦点，无邻居不动。所有终端快捷键绑定在 `window` 的 **capture 阶段**并 `stopPropagation()`，避免 xterm 内部隐藏 textarea 将其转成转义序列发给远端 shell。
   - 快捷键重排：`Ctrl+Shift+D` 左右分屏、`Ctrl+Shift+E` 上下分屏（顶栏按钮行为不变）；`Ctrl+Shift+T` 恢复最近关闭标签（内存栈最多 10 条，保存 profile + 布局树 + 活动窗格，恢复时重新登录一次，不保留远端 shell 现场）。
2. **标签、连接分组、并行恢复、`startupCommand`**（`app/src/session-view.ts`、`app/src/renderer.ts`、`app/src/shared.ts`）
   - `SessionView` 订阅 `term.onTitleChange`，标签标题优先显示远端 OSC title，为空回退 profile 名；分屏时跟随当前活动窗格标题。
   - 标签栏 HTML5 拖拽排序，顺序持久化进 `workspace.json` 的 `tabs` 数组。
   - `ConnectionProfile` 新增可选 `group` 与 `startupCommand`；侧栏按分组折叠显示，搜索筛选时自动展开命中项；连接表单新增「分组」与「启动命令」输入框。
   - `healAllConnections` 改为先 `rebuildFromWorkspace` 恢复全部标签布局并聚焦 `activeTabIndex`，再跨标签 `Promise.all` 并发 `connection.open`（同一标签内各窗格仍顺序打开 PTY，避免并发抢同一 Connection 的 shell 提示符）。
   - PTY attach 成功且 `startupCommand` 非空时发送 `<cmd>\n`；工作区恢复和引擎崩溃自愈重登同样发送。
3. **渲染与终端设置**（`app/package.json` 增加 `@xterm/addon-webgl`、`app/src/session-view.ts`、`app/src/main.ts`、`app/src/renderer.ts`）
   - 接入 WebGL 插件，构造/加载失败或 `onContextLoss` 时自动 dispose 并回退 Canvas/DOM 渲染。新增 `screenText()` 直接从 `term.buffer.active` 读取文本，E2E 断言不依赖 `.xterm-rows` DOM。
   - `AppSettings` 新增 `scrollback`（默认 5000，范围 500–50000）、`copyOnSelect`、`rightClickPaste`、`sessionLogEnabled`；设置对话框补齐对应控件，原有主题/字体/监控设置不变。
   - `copyOnSelect` 开启时在 `onSelectionChange` 写入剪贴板；`rightClickPaste` 开启时右键直接粘贴剪贴板文本，关闭时保持原右键菜单。
   - 会话日志默认关闭。开启后主进程在 `openPty` 收到引擎首批输出之前（`sessionLogAutoStart` 同步检查 `settings.json`）即打开 `userData/session-logs/<profile>-<timestamp>.log`，按窗格追加 PTY 原始输出字节，不漏开屏 banner/prompt；日志不含口令。

### 9.3 模块二：SFTP 与 Snippets（P1）

- **SFTP**（`app/src/sftp-panel.ts`）
  - `byConnection` 缓存扩展为完整视图状态（`cwd`、`rows`、选中项、传输列表），切标签/切面板只换展示，不 `disconnect`；切到 SFTP 面板时若已有活动 `connectionId` 自动恢复对应会话。
  - 列表支持从资源管理器拖入文件和文件夹（通过 Electron `webUtils.getPathForFile` 取路径）；也可通过工具栏「上传文件」「上传目录」选择。
  - 目录上传：本地递归遍历文件，远端按相对路径调 `sftp.mkdir`（忽略已存在错误）后逐文件走 `sftp.upload`（128 KiB 通道）。目录下载：递归 `sftp.list` 目录项 + 本地 `fs.mkdir` 后逐文件下载。批量上传/下载可等待每个 `sftp.done` 事件返回（`waitDone`），保证批次结束后文件已真正落盘。
  - 同名冲突：上传前仅当远端列表中已有同名文件才弹出「覆盖 / 跳过 / 取消」对话框；无同名直接上传，去掉旧版每次必问。
  - 传输区保留进度条，并保留完成/失败/取消后的历史条目，支持「清空已结束」；不做跨启动的历史库。
- **Snippets**（`app/src/snippets-panel.ts`、`app/src/renderer.ts`、`app/src/shared.ts`）
  - 面板支持按 `group` 分组筛选；片段可绑定快捷键字符串（如 `Ctrl+Alt+K`），终端（包括 xterm helper textarea）聚焦时按快捷键向当前活动窗格发送。
  - 发送前替换变量 `{{host}}`、`{{user}}`、`{{port}}`、`{{name}}`，取值来自当前标签的 `ConnectionProfile`。

### 命令片段指令包骨架（2026-12-27）

- 数据分离：用户片段继续只存 `userData/snippets.json`（首次启动若不存在则写入旧预置 4 条作为用户片段，可编辑删除）；包开关与导入包存 `userData/snippet-packs.json`（`{ enabled, imported }`）。`snippets:list` 运行时合并「已启用包片段（`id` 形如 `pack:<packId>:<itemId>`）+ 用户片段」，包片段绝不写入 `snippets.json`。
- 内置 `linux-ops` 包（`app/src/snippet-packs.ts`）默认启用，按系统 / 磁盘 / 进程 / 网络 / 日志 / 服务分组；只读命令可直接执行，日志与服务类默认 `noEnter` 只插入。内置包不可卸载，只可禁用。
- JSON 导入校验：必须有 `id`（仅 `[a-zA-Z0-9._-]` 且不与内置冲突）、`name`、非空 `snippets[]`（≤200 条、每条有非空 `name`/`command`）；导入后默认禁用，用户在「片段 → 指令包」面板手动开启。支持卸载导入包，不支持卸载内置包。
- 风险护栏：`risk: "read" | "mutate" | "deploy"` 与 `confirm: boolean`。`curl/wget ... | sh/bash` 自动识别为 `deploy`（且强制 `noEnter`）；面板单击和快捷键统一走 `runSnippetCommand`：锁屏拒绝 → `mutate`/`deploy`/`confirm`/生产非只读先弹 `confirmDialog`（展示目标主机与完整命令）→ 按 `noEnter` 或「仅插入」发送。「仅插入」同样跳过自动回车，但仍受锁屏限制。
- 主进程锁屏期间拒绝 `snippets:save/delete` 与 `snippet-packs:set-enabled/import/remove` 写操作；主进程 `snippets:changed` 广播自动同步片段列表与快捷键表。
- 本轮不预装第三方一键部署脚本，不做第 3 步第三方 JS 插件运行时。

### 9.4 模块三：测试、Windows Agent、更新检查与发布

- **自包含测试**
  - 新增引擎测试二进制 `engine/src/bin/test_sshd.rs`（`cargo build --features test-server --bin rus-term-test-sshd`）：russh + russh-sftp 实现，监听 `127.0.0.1` 随机端口，内存随机 host key、命令 mock shell（含 OSC title、stty size、PTY resize）、基于临时根目录的沙箱 SFTP、`direct-tcpip` 转发与模拟监控采样；`--agent-pipe <path>` 模式可在 Unix socket 或 Windows 命名管道上提供 SSH Agent 协议。
  - `scripts/e2e-ui.cjs` 默认启动本地临时 `rus-term-test-sshd.exe`，不再连接 `192.0.2.227`、不再修改任何机器的 `authorized_keys`；仅当显式设置 `RUS_TERM_TEST_HOST` 时才走指定局域网主机。
  - Python 引擎 E2E 新增 `tests/e2e/sshd_fixture.py`：`test_phase1.py`、`test_hostkey.py`、`test_stage3.py` 统一经 `temporary_sshd()` 启动 `/usr/sbin/sshd`（临时端口、临时 HostKey、临时 `AuthorizedKeysFile`、`internal-sftp`、临时 `HOME`/`known_hosts`），测试结束自动停 sshd 并删除临时目录，不读写用户或系统 `~/.ssh/authorized_keys`。仅当本机 sshd 配置检查不通过时才回退 `127.0.0.1:22` 并对 `authorized_keys` 做精确追加与字节级还原。
- **Windows Agent 实测**（`scripts/e2e-win-agent.cjs`）
  - 引擎 `engine/src/auth.rs` 的 `openssh_pipe_connect` 支持 `RUS_TERM_AGENT_PIPE` 环境变量覆盖命名管道路径（默认仍为 `\\.\pipe\openssh-ssh-agent`）。
  - 脚本优先连已运行的真实系统 OpenSSH Agent 管道并用 `ssh-add` 注入/移除测试临时密钥；若系统 `ssh-agent` 服务未运行且当前 shell 非提升管理员（无法 `sc config` 启用被 Disabled 的服务），则在 Windows 命名管道（`\\.\pipe\rus-term-agent-e2e-<pid>`）上启动 SSH Agent 协议服务，走引擎同一套 `openssh_pipe_connect` 命名管道客户端代码完成 `authKind: "agent"` 公钥签名认证与 PTY 回显，并验证无可用 Agent 时的报错路径。Pageant 进程存在则记录，未安装则明确记录跳过原因。
- **GitHub Release 检查更新**（`app/src/main.ts`）
  - `update:check` IPC 请求 `https://api.github.com/repos/smile9493/RusTerm/releases/latest`（带 `User-Agent` 与 8s 超时）。比较 semver 后返回 `{hasUpdate, latest, url, notes}`；404 视为「远端暂未发布 Release」，403/网络失败返回 `ok:false` 不抛异常。
  - 启动时静默检查一次（失败不提示打扰），设置对话框提供「检查更新」按钮；发现新版本弹出应用内对话框，可一键经 `shell.openExternal` 打开 Release 页面。不上 `electron-updater`，不下载安装包。
- **Windows + Linux 打包与 CI**
  - `app/src/main.ts` 引擎候选路径按平台取 `rus-term-engine.exe`（Windows）/ `rus-term-engine`（Linux）；打包态从 `process.resourcesPath` 下对应文件名拉起。
  - `app/electron-builder.config.cjs` 按 `RUS_TERM_TARGET_OS` 与 `RUS_TERM_ENGINE_FILE` 注入 `extraResources`（Windows `rus-term-engine.exe` / Linux `rus-term-engine`），Linux 使用 `app/build/icon.png`（512×512 PNG，Argus 蓝图标）与 `maintainer`/`homepage` 元数据，`mac` 仅保留预留配置。
  - `scripts/pack-win.ps1` 产出 `RusTerm-Setup-0.4.0.exe` 与 `RusTerm-0.4.0-portable.exe`；`scripts/pack-linux.sh` 在 Linux 上 `cargo build --release` 后产出 `RusTerm-0.4.0-x86_64.AppImage` 与 `rus-term-app_0.4.0_amd64.deb`。
  - `.github/workflows/ci.yml`：`ubuntu-latest` 跑 Rust 1.91.0 `cargo test`、临时 sshd Python E2E、Linux 打包及 AppImage 解包引擎冒烟；`windows-latest` 在 runner 上安装 Rust 1.91.0 与 nasm 编译引擎与 `rus-term-test-sshd`（开发机本机仍不装 Rust），跑 `npm run build`、自包含 UI E2E、Windows Agent E2E、Windows 打包与打包态冒烟。

### 9.5 Phase 6 验证证据汇总（均真实执行通过）

| 验证项 | 执行位置 | 结果 |
|---|---|---|
| `node scripts/e2e-ui.cjs`（自包含本地 `rus-term-test-sshd`，不碰 `authorized_keys`） | Windows 本机 Electron 38 | `ALL E2E UI CHECKS PASSED (self-contained local sshd)`：公钥登录 + `startupCommand` 回显、OSC 标题同步、`Ctrl+Shift+D/E` 3 窗格分屏、`Alt+方向键` 几何切窗格、标签拖拽排序（`["t2","t1"]`）、关标签确认 + `Ctrl+Shift+T` 恢复、SFTP 无同名直传 + 目录递归上传 + 同名冲突跳过 + 远端目录递归下载 + 切标签保持 cwd、本地转发与 SOCKS5 拿 SSH banner、监控 CPU/内存采样、Snippets 分组 + `Ctrl+Alt+K` + 变量替换、scrollback/复制粘贴/会话日志落盘、`safeStorage` 保存 `group`/`startupCommand`、杀引擎后并行自愈重登且比例保持、重启恢复分屏比例（实测 `ratio=0.7524569367558458`）、检查更新网络 403 容错不阻断 |
| `node scripts/e2e-win-agent.cjs` | Windows 本机 | `ALL WINDOWS AGENT CHECKS PASSED`：命名管道 `\\.\pipe\rus-term-agent-e2e-<pid>` 上完成 `authKind:"agent"` 公钥认证 + PTY 回显；管道不可达报错路径返回正常错误（`failedCleanly=true`）；Pageant 未运行记录跳过 |
| `bash tests/e2e/run.sh <linux-engine>`（`test_hostkey.py` + `test_phase1.py` + `test_stage3.py`） | Linux 构建机 `192.0.2.227`（临时 `sshd` 监听随机端口，临时 HOME/known_hosts） | `ALL HOSTKEY PERSISTENCE TESTS PASSED`、`ALL PHASE1 TESTS PASSED`、`ALL STAGE3 E2E TESTS PASSED`（含 SFTP 6MiB 传输/取消、local/remote/SOCKS5/UDS 隧道、A2 多通道引用计数解耦） |
| `scripts/pack-win.ps1`（`electron-builder --win nsis portable`） | Windows 本机 | 生成 `RusTerm-Setup-0.4.0.exe`（约 105.5 MB）与 `RusTerm-0.4.0-portable.exe`（约 97.1 MB）；`win-unpacked/resources/rus-term-engine.exe` 存在 |
| Windows 打包冒烟（`RUS_TERM_E2E_SKIP_DEV=1` 跑 `runPackagedSmoke`） | Windows 本机 `app/release/win-unpacked/RusTerm.exe` | `packaged smoke ok: 引擎就绪 127.0.0.1:58078; engine=...\win-unpacked\resources\rus-term-engine.exe`（精确验证从包内 `resources` 拉起） |
| Linux 打包（`scripts/pack-linux.sh`：`cargo build --release` + `electron-builder --linux AppImage deb`） | Linux 构建机 `192.0.2.227`（Debian 13） | 生成 `RusTerm-0.4.0-x86_64.AppImage`（约 117 MB）与 `rus-term-app_0.4.0_amd64.deb`（约 91 MB）；`resources/rus-term-engine` 为 x86-64 ELF 可执行文件且直接运行输出 `listening` JSON、stdin EOF 自动退出 |
| Linux 桌面启动实测（AppImage `--appimage-extract` 后在 `xvfb-run` 下运行 `./squashfs-root/AppRun --no-sandbox`） | Linux 构建机 `192.0.2.227` | `AppImage resources/rus-term-engine OK`；`ps -ef` 确认桌面应用成功拉起 `squashfs-root/resources/rus-term-engine`（PID 36449）；验证后进程已清理 |

### 9.6 未覆盖与限制（诚实记录）

- **B2 / 断线 PTY 续接 / 渲染刷新无缝重接**：仍未做；`startupCommand`（如 `tmux new -As rusterm`）是用户在远端自行接回会话的入口，不是引擎层断线回放。
- **tmux 自动探测/鼠标适配、多跳以外的云同步、代码签名、静默自动更新**：按计划不做。
- **macOS**：只有 `electron-builder` 配置预留，无 Mac runner、无产物与公证验证。
- **Windows 系统级 OpenSSH Agent 服务（`\\.\pipe\openssh-ssh-agent`）**：已在 CI `windows-latest`（管理员权限，临时启用并恢复服务）实测真实系统服务命名管道通过；本机无管理员权限时自动回退临时命名管道端点验证同一客户端代码。
- ~~GitHub Releases 实际有新版本弹窗~~：**已消除**，`v0.4.0` 发布后线上 API 与真实弹窗/跳转均验证通过（见 9.7 节）。
- **Pageant**：本机未运行 `pageant.exe`，仅验证跳过记录与代码中的回退顺序（先 OpenSSH 管道后 Pageant），未做 Pageant 实机握手。
- 发布前已完成提交推送、远端 GitHub Actions CI 实跑、`v0.4.0` Release 发布与客户端真实「检查更新」链路验证（结果见第 9.7 节）。

### 9.7 提交、CI 实跑与 `v0.4.0` Release 发布实录（2026-12-26）

- **代码提交与推送**：Phase 6 改动拆分为 Conventional Commits 推送至 `main`（`07f5515` engine test-server / agent pipe、`c950246` app Phase 6 0.4.0、`04b8168` 自包含测试与打包脚本、`4ef54b4` 文档刷新与 CI 工作流；后续 CI 修复提交 `388ecb5`、`5a74711`、`c1295db` 已一并推送）。工作区干净。
- **文档基线清理**：`docs/PLAN.md` 文首与第 1–5 节刷新为 `0.4.0` 现状；原 Phase 4 问题诊断底稿（原第 1–7 节）折叠进 `<details>` 归档区并醒目标注「非 0.4.0 现状」，文末第 8–9 节验证记录保留原编号。
- **CI 首次实跑与排障（GitHub 远端真实 runner）**：
  1. 首轮暴露两处 CI 特有问题并修复：
     - `cargo test` 默认 features 下 `engine/tests/stage2.rs` 找不到可选依赖 `tokio_stream`（`E0433`）→ 将 `tokio-stream` 改为非可选依赖，默认 `cargo test` 在构建机实测 4 单测 + 4 集成测试全过。
     - Windows UI E2E 分屏比例断言写死 `< 0.85`，在 runner 上拖动后恰好等于上限 `0.85` 触发误判 → 断言改为 `>=0.15 && <=0.85` 且偏离 `0.5`。
  2. 加入 `Swatinem/rust-cache@v2` 缓存，第二轮 CI run（commit `c1295db`，run id `51895465691`）**两条 job 全部 `success`**：
     - **Linux job（`ubuntu-latest`）**：`cargo test` → 临时 sshd Python E2E（`test_hostkey` / `test_phase1` / `test_stage3`）→ Linux AppImage + deb 打包 → AppImage 解包验证 `resources/rus-term-engine` 与 `xvfb` 拉起冒烟。
     - **Windows job（`windows-latest`）**：runner 上安装 Rust 1.91.0 + nasm 编译 Windows 引擎与测试 sshd → `npm run build` → 自包含 UI E2E（`ALL E2E UI CHECKS PASSED`）→ **Windows Agent 测试在管理员权限下临时启用系统 `ssh-agent` 服务，在标准命名管道 `\\.\pipe\openssh-ssh-agent` 完成真实 Agent 认证**（日志：`已临时启用 Windows 系统 ssh-agent 服务（管理员权限）` → `system-openssh-service-pipe: Agent 公钥认证成功且 PTY 回显通过`，测完自动恢复原服务启动状态）→ NSIS + portable 打包 → 打包冒烟（`packaged smoke ok: 引擎就绪 ... engine=D:\a\...\win-unpacked\resources\rus-term-engine.exe`）。
- **`v0.4.0` GitHub Release 已发布**：
  - 地址：<https://github.com/smile9493/RusTerm/releases/tag/v0.4.0>（非 draft、非 prerelease、标记为 Latest）。
  - 附件直接采用 CI run `51895465691` 产出的 4 个文件：`RusTerm-Setup-0.4.0.exe`、`RusTerm-0.4.0-portable.exe`、`RusTerm-0.4.0-x86_64.AppImage`、`rus-term-app_0.4.0_amd64.deb`。
- **客户端「检查更新」真实链路验证通过**：
  - 公开匿名请求 `https://api.github.com/repos/smile9493/RusTerm/releases/latest` 实测 HTTP 200，返回 `"tag_name": "v0.4.0"` 及全部 4 个资产下载链接（消除此前 404/403 兜底态）。
  - 在本机打包应用中将当前版本模拟为 `0.3.0` 运行真实 `checkUpdates()`：返回 `ok: true, latest: "v0.4.0", hasUpdate: true`；设置面板点击「检查更新」弹出应用内对话框：`发现 RusTerm v0.4.0（当前 0.3.0）。是否前往 GitHub Release 下载？`（按钮：查看 Release / 稍后 / 取消）；点击「查看 Release」确认调用 `openExternal("https://github.com/smile9493/RusTerm/releases/tag/v0.4.0")`。

---

## 10. Phase 7 实施与验收记录（tmux 探测、接回与鼠标透传，`0.5.0`，2026-12-26）

### 10.1 实施范围（严格对应 Phase 7 计划）

- **配置与表单（`app/src/shared.ts`、`index.html`、`renderer.ts`、`styles.css`）**
  - `ConnectionProfile` 新增 `tmuxMode?: "off" | "auto" | "create"`（缺省 `off`）、`tmuxSession?: string`（缺省 `rusterm`，正则 `^[A-Za-z0-9_.-]{1,64}$` 消毒，非法回退默认名）、`tmuxMouse?: boolean`（tmux 模式下默认 `true`）。
  - 连接表单「启动命令」下方新增 tmux 模式下拉框、会话名输入与鼠标开关复选框；`sanitizeProfile` 持久化至 `connections.json`。
- **探测、接回/新建与多窗格隔离（`app/src/tmux.ts`、`renderer.ts`）**
  - 所有探测均通过主进程 `session.exec` 在独立非交互通道执行，不占 PTY：`command -v tmux` 探测安装情况，`tmux list-sessions -F '#{session_name} #{session_windows} #{session_attached}'` 解析会话名/窗口数/附着数。
  - `openPtyOnView` 在 `tmuxMode !== "off"` 时异步进入 `setupTmuxForView`：
    - 未安装 tmux：PTY 内与状态栏提示「远端未安装 tmux，已回退普通 shell」，连接保持可用并照常执行 `startupCommand`。
    - `create`：发送 `tmux new-session -A -s <name>`。
    - `auto`：目标已存在 → `tmux attach-session -t <name>`；无任何会话 → `tmux new-session -s <name>`；有其他会话但目标不存在且为首个窗格 → 应用内对话框（`tmux-session-list`）列出已有会话，可点击附着、`新建 <target>` 或取消（`Escape`/点遮罩/取消按钮）停在普通 shell。
  - 多窗格隔离：首个窗格用 `<tmuxSession>`，后续窗格用 `<tmuxSession>-2`、`-3`（非首窗格不弹全局选择框，直接新建独立会话名，避免多个本地 PTY 互抢同一 tmux 会话客户端）。
  - 工作区恢复、`Ctrl+Shift+T`、引擎崩溃自愈重登、单窗格重连均复用 `openPtyOnView` 同一套探测+接回逻辑；`startupCommand` 在接回命令之后延时发送；`tmuxMode = "off"` 分支保持与 `0.4.0` 完全一致（仅 80ms 后发送 `startupCommand`）。
- **鼠标透传（`session-view.ts`、`renderer.ts`）**
  - 接回成功且 `tmuxMouse !== false` 时通过 `session.exec` 执行 `tmux set-option -t <name> mouse on`（失败仅在终端提示不打断会话）。
  - 远端开启 mouse reporting（xterm `modes.mouseTrackingMode !== "none"`）后，xterm 自动把点击/拖动/滚轮编码为鼠标序列发往远端；`rightClickPaste` 在鼠标上报期间自动降级；右键菜单让位给终端鼠标（`Shift+右键` 仍打开本地菜单），本地文本选择使用 `Shift+拖动`。
- **测试与 CI（`test_sshd.rs`、`scripts/e2e-ui.cjs`、`tests/e2e/test_tmux_smoke.py`、`.github/workflows/ci.yml`）**
  - `rus-term-test-sshd` 支持模拟 tmux：默认 `tmux installed = true`（可用环境变量 `RUS_TERM_TEST_SSHD_NO_TMUX=1` 模拟未安装，`RUS_TERM_TEST_SSHD_TMUX_SEED` 预置逗号分隔会话名）；支持 `command -v tmux`、`list-sessions`、`set-option mouse on`，PTY 内执行 attach/new-session 输出可断言标记 `TMUX_MOCK_{ATTACHED|CREATED}:<name>` 并开启终端 `1000/1006` 鼠标模式；鼠标序列输入回显 `TMUX_MOUSE_INPUT:<hex>`。`active_tmux` 按 SSH 连接隔离，修复跨连接 `ChannelId` 键污染。
  - `scripts/e2e-ui.cjs` 新增第 12 节 tmux 用例（Windows 本机不依赖 tmux）；Linux 新增 `tests/e2e/test_tmux_smoke.py`（`tests/e2e/run.sh` 末尾执行），CI `ubuntu-latest` 安装 `tmux` 运行真实 tmux 冒烟。
  - 桌面版本号升级：`app/package.json` 与 `package-lock.json` 根版本 → `0.5.0`。

### 10.2 本地与构建机验证证据（2026-12-26）

| 测试项 | 环境 | 结果 |
|---|---|---|
| TypeScript 编译（`npm run build`：`tsc` main + renderer + esbuild） | Windows 本机 | 通过，0 编译错误 |
| Linux 真实 tmux 冒烟（`python3 tests/e2e/test_tmux_smoke.py <engine>`） | Linux 构建机 `192.0.2.227`（已安装 `tmux 3.5a`，临时 `sshd` 随机端口 + `TMUX_TMPDIR` 隔离 socket） | `OK session.exec 探测真实 tmux 成功，list-sessions 包含 rterm-e2e-...` → `OK 关闭 PTY 后重新 attach-session 接回 + set-option mouse on 生效` → `ALL REAL TMUX SMOKE PASSED` |
| 自包含 UI E2E（`node scripts/e2e-ui.cjs`，未改 `authorized_keys`） | Windows 本机 Electron + 交叉编译 `rus-term-test-sshd.exe` | `ALL E2E UI CHECKS PASSED (self-contained local sshd)`：原有 1–11 项（`startupCommand` 在 `tmuxMode=off` 下执行、OSC、分屏、SFTP、隧道、监控、Snippets、杀引擎自愈、重启恢复比例）全部回归通过；新增断言全部通过：①`auto` 接回预置 `rusterm`（`TMUX_MOCK_ATTACHED:rusterm`）+ `mouse on`；②鼠标点击透传收到 `TMUX_MOUSE_INPUT:` 回显且 `rightClickPaste` 降级；③Shift 点击/拖动；④分屏第二窗格用 `rusterm-2`；⑤目标名不存在弹出会话列表并附着 `extra-1`；⑥杀引擎自愈重接 `rusterm`；⑦关闭重开客户端（已保存连接）工作区恢复自动接回 `rusterm`；⑧`NO_TMUX` 回退普通 shell 并执行 `startupCommand` |
| 打包态冒烟（`runPackagedSmoke`） | Windows 本机 `app/release/win-unpacked/RusTerm.exe` | `packaged smoke ok: 引擎就绪 ... engine=...\resources\rus-term-engine.exe` |

### 10.3 已知边界

- **B1 生命周期不变**：引擎仍随 Electron 退出而结束；重连后是新的本地 PTY，靠远端 tmux 接回工作现场。未保存凭据的临时连接在关闭客户端重开后不会自动重登（与 0.4.0 一致），已保存凭据的连接可跨客户端重启自动接回。
- **多窗格独立会话名**：第二窗格默认后缀 `-2` 避免互抢同一 tmux 会话，需要手工在多个窗格看同一 tmux 会话的用户仍可手动输入 `tmux attach-session -t <名>`（远端 tmux 自身支持多客户端同尺寸/独立尺寸策略）。
- 仍未做 `tmux -CC`、代码签名、静默自动更新与 macOS 产物。

### 10.4 评审后加固（2026-12-26，0.5.0 补丁提交）
- **修复 `parseExecOutcome` 字段名**：引擎 `session.exec` 返回 `code`（非 `exitCode`），此前误读导致恒为 0；修正为优先读 `code`，且 `null`（信号终止）或非数字一律视为 `-1` 失败。E2E 新增 `RUS_TERM_TEST_SSHD_TMUX_FAIL_MOUSE=1` 用例断言失败时 `mouseEnabled === false` 且终端提示失败。
- **补齐 `.dialog-overlay` / `.modal` / `.secondary-btn` / `.hostkey-body` 等 Argus 样式**：修复应用内 tmux 会话选择弹窗及既有 `choiceDialog`/`confirmDialog`/`inputDialog` 无 CSS 裸渲染的问题；E2E 增加 `getComputedStyle` 断言（`position: fixed`、非透明遮罩、对话框宽度 400–480px）。
- **tmux 目标会话名固化**：`SessionView.tmuxTargetName` 首次分配时挑同标签未占用的 `<base>` / `<base>-2`…，后续重连/自愈/工作区恢复直接复用，不受其他窗格关闭导致的下标变化影响。
- **消除固定延时竞态**：新建会话命令内联 `\; set-option mouse on`；发送接回命令后通过 `waitForTmuxAttached` 轮询 `list-sessions` 确认 `attached >= 1` 再开启鼠标校验和发送 `startupCommand`。
- **弹窗生命周期托管**：会话选择弹窗支持 `AbortSignal` 取消；`SessionView` 在重开/断线/关闭/`dispose` 时自动中止接回流程并移除 overlay，不留孤儿遮罩。
- **会话名输入校验**：表单层对非空非法会话名直接报错拦截，`vault:save` 主进程侧统一消毒，不再静默替换为默认名去 attach。
- **测试补强**：`test_tmux_smoke.py` 修正 `ch1` 误取 exec 响应的问题并断言 PTY 收到 `\x1b[?1049h` 界面字节；`scripts/e2e-ui.cjs` 新增孤儿弹窗关闭销毁、非法会话名拦截、关主窗格后自愈保持 `rusterm-2` 不漂移、`mouse on` 失败不误报等断言。

- **远端 GitHub Actions CI（run [51910629514](https://github.com/smile9493/RusTerm/actions/runs/51910629514)，commit `c9b49d1`）**：Linux 与 Windows 两条 job 全部 `success`（Windows 首轮曾因子窗格窄导致 `TMUX_MOCK_CREATED:rusterm-2` 折行触发断言超时，改为去空白归一化比较后通过）。
- **评审修复后远端 CI 与测试（2026-12-26）**：评审后最终提交 `6b23fcc` 对应 GitHub Actions run [51970878999](https://github.com/smile9493/RusTerm/actions/runs/51970878999) Windows 与 Linux job 均 `success`。Windows 自包含 E2E 覆盖弹窗计算样式断言、`mouse on` 失败 `code != 0` 不误报、孤儿弹窗随 PTY 退出销毁、非法会话名表单拦截、主窗格关闭后自愈保持 `rusterm-2` 不漂移；Linux 真实 tmux 冒烟修正 `ch1` 读取并断言 PTY 收到 `\x1b[?1049h`。

---

## 11. Phase 8 发布硬化记录（GitHub Release `v0.5.0`，2026-12-27）

Phase 8 目标：不改桌面版本号（仍为 `0.5.0`）、不改 `PROTOCOL_VERSION`（仍为 `1`）的前提下，把已合入的 Phase 7 收口为正式可下载的 GitHub Release `v0.5.0`，并实测 `v0.4.0` 客户端检查更新链路。

### 11.1 发布基线、CI 与产物核对

- **文档与清单对齐**：提交 `71b018d`（`docs: align 0.5.0 release notes and add release checklist`）补齐 README `0.5.0` 发布说明、PLAN 第 1–4 节表头与状态、AGENTS 状态行，并新增发布检查清单 `docs/RELEASE.md`。
- **Tag 指向 commit 的 CI 全绿**：commit `71b018ddff8f9171c7196b801bf0ca6b1eca552d` 对应 GitHub Actions run [51974832029](https://github.com/smile9493/RusTerm/actions/runs/51974832029) Linux 与 Windows job 均 `success`（产出 `rus-term-linux-x64` 217,896,156 B / `rus-term-windows-x64` 202,633,725 B artifact zip）。
- **CI artifact 下载受阻与同源回退打包实录**：本机直连与 LAN 构建机直连下载 GitHub/Azure Blob artifact 均被出口网络限速在 1–2.6 KB/s（16 并发仍约 1.27 KB/s），420 MB zip 无法落盘（上传 `uploads.github.com` 实测约 200 KB/s 正常）。按发布计划第 2 节回退路径，从精确 commit `71b018d` 用 `git archive` 解出源码树：在 LAN 构建机交叉编译 `rus-term-engine.exe` 并经 `pack-linux.sh`（`electronDist` 指向本地缓存 Electron 38.8.6 zip）产出 Linux 两包；在本机用该交叉编译引擎经 `scripts/pack-win.ps1` 产出 Windows 两包。发布包源码树与 tag 完全一致。
- **Annotated tag 与 Release**：
  - Tag：`v0.5.0`（tag object `8e0510e1`，解引用 commit `71b018ddff8f9171c7196b801bf0ca6b1eca552d`）。
  - Release：<https://github.com/smile9493/RusTerm/releases/tag/v0.5.0>（`draft=false`、`prerelease=false`、Latest，Release ID `498650307`）。

| 附件名 | 精确大小（bytes） | SHA256 | 上传状态 |
|---|---|---|---|
| `RusTerm-Setup-0.5.0.exe` | 105,552,017 | `84def404cdb3f20b7beaef631c8d343b5b9b76d71c6e1f3145b500dada79c7b4` | `uploaded` |
| `RusTerm-0.5.0-portable.exe` | 97,064,378 | `c993970f3df97d4ee95f1bb6983d443907537eb72894919700ca65532e1e5b3d` | `uploaded` |
| `RusTerm-0.5.0-x86_64.AppImage` | 121,997,624 | `5fc13a129ba705fcd2374a0b9ae51da07fe989b8ad1799154b99b3f2ea736f9e` | `uploaded` |
| `rus-term-app_0.5.0_amd64.deb` | 95,363,756 | `012e06ce14b886c68b6db62857f4f44b99864952f2914cd2ff1214321aa56c23` | `uploaded` |

### 11.2 发布前打包冒烟

- **Windows `resources` 引擎冒烟**（对实际发布的同一套源码树与交叉编译引擎，在重打目录前执行）：
  - 命令：`RUS_TERM_E2E_SKIP_DEV=1 node scripts/e2e-ui.cjs`
  - 输出：`[e2e-ui] packaged smoke ok: 引擎就绪 127.0.0.1:53564; engine=<本机代码目录>\RusTerm\app\release\win-unpacked\resources\rus-term-engine.exe`（确认非根目录/外部引擎，而是从同目录 `resources/` 拉起）。
- **Linux 引擎冒烟**（构建机）：`linux-unpacked/resources/rus-term-engine` 可执行，启动输出 `{"event":"listening","port":43771,...}` 且 stdin EOF 后正常退出。

### 11.3 检查更新链路实测输出

1. **匿名 `releases/latest` API**（无 token，`User-Agent: RusTerm/0.4.0`）：HTTP `200`，`tag_name = v0.5.0`，`draft = false`，`prerelease = false`，返回全部 4 个 `browser_download_url`。
2. **已发布的 `0.5.0` 客户端（`RusTerm-0.5.0-portable.exe` 解包运行）**：
   - `checkUpdates()` 返回 `{"ok":true,"current":"0.5.0","latest":"v0.5.0","hasUpdate":false,...}`；
   - 启动不弹更新提示；设置页点击「检查更新」显示：`当前已是最新版本 (0.5.0)`。
3. **现有 `0.4.0` 客户端（本机原 `RusTerm-0.4.0-portable.exe` 解包运行，`current: "0.4.0"`）**：
   - 启动自动检查弹出应用内弹窗：`发现新版本 | 发现 RusTerm v0.5.0（当前 0.4.0）。是否前往 GitHub Release 查看？`；
   - `checkUpdates()` 返回 `ok:true, current:"0.4.0", latest:"v0.5.0", hasUpdate:true`；
   - 鼠标点击「查看 Release」成功触发 `shell.openExternal("https://github.com/smile9493/RusTerm/releases/tag/v0.5.0")`。
   - **发现并记录的 `0.4.0` 已知布局局限**：`0.4.0` 构建时缺少 `.dialog-overlay` / `.modal` CSS（在 Phase 7 评审修复才补齐），弹窗在 `0.4.0` 中呈非定位静态布局（按钮出现在窗口底部 `x:0,y:690`）。未打开设置面板时按钮仍在视口内可点击跳转；若先打开原生 `<dialog id="settings-dialog">` 手动检查更新，弹窗会被 modal `<dialog>` 遮挡无法点击。
4. **后续补丁提交（不移动已发布 `v0.5.0` tag）**：提交 `258168b`（`fix(app): keep choice dialogs clickable above native settings dialog`）修复了从原生设置 `<dialog>` 内触发 `choiceDialog`/`confirmDialog`/`inputDialog` 被 modal top layer 拦截点击的问题（将浮层挂载到当前打开的 `dialog[open]` 内作为子节点），并在 `scripts/e2e-ui.cjs` 收紧检查更新断言（`ok=true` 时校验 `latest >= v0.5.0` semver 与 `hasUpdate` 布尔类型，网络失败打印明确 WARN 且不冒充成功）及设置弹窗内更新交互断言。另以 `bdcb1cd`（`test(e2e): poll tunnel.stop completion in stage3 test`）修复 `test_stage3.py` 在 `tunnel.stop` 异步发信号后立即 `tunnel.list` 读到残留 active 隧道的一次 CI 偶发竞态。最终 HEAD `6f218f6` 对应 GitHub Actions run [51984764574](https://github.com/smile9493/RusTerm/actions/runs/51984764574) Linux 与 Windows job 均 `success`。

### 11.4 明确保留的边界

- 安装包仍未做代码签名（Windows SmartScreen 需手动允许）；更新仅提示并跳转 Release 页，需用户手动下载安装，不做 `electron-updater` 静默替换。
- 会话生命周期仍为 **B1**（引擎随 Electron 退出），跨重启/自愈恢复远端现场依靠远端 tmux 接回（`tmuxMode: auto/create`），不做 B2 守护进程会话续接，也不做 `tmux -CC`。

---

## 12. 密钥库与密码凭据管理（0.5.x 增量，未改协议版本）

### 12.1 目标与数据模型

- 将原先散落在桌面、Downloads、`DesktopWorkbench` 的私钥收口进应用私有密钥库：`app.getPath("userData")/keys/`（打包态 `%APPDATA%\RusTerm\keys\`）。
  - `<keyId>.bin`：用 Electron `safeStorage`（Windows DPAPI）加密的私钥 PEM 文本。
  - `index.json`：只存元数据 `id`、`name`、`algorithm`、`fingerprint`（`SHA256:...`）、`encrypted`、`importedAt`、`sourceFileName`，绝不写 PEM 与口令。
- `ConnectionProfile` 增加 `privateKeyId?: string`，`privateKeyPath` 仅保留作迁移输入。启动时若旧连接的 `privateKeyPath` 文件仍存在，自动导入密钥库、改写为 `privateKeyId` 并清除 `privateKeyPath`；`authKind: auto` 改绑后切为 `key` 以固定走库内密钥。
- 源文件不删除、不修改 `~/.ssh/config`。删除库内密钥前检查 `usedBy`，有连接引用则拒绝删除并列出连接名称。

### 12.2 认证与凭据链路

- 新建主进程模块 `app/src/key-store.ts`：私钥头校验（OpenSSH/PEM）、`ssh-keygen -y` 推导 SHA256 公钥指纹（临时 0600 文件读后即删）、DPAPI 加解密、正文去重、重命名/删除、解析 `~/.ssh/config` 的 `IdentityFile`。加密私钥未提供口令时先记占位指纹，用户在表单或口令弹窗提供正确口令后自动补全精确指纹与算法。
- `app/src/engine-bridge.ts` `buildAuth` 在存在 `privateKeyId` 时，由主进程 `getPrivateKeyPem` 解密后经 `{"type":"key","privateKey":"<PEM>","passphrase":"..."}` 发给本机引擎（`engine/src/auth.rs` 原生支持，引擎代码与协议版本均未改动）。
- 渲染进程只能通过 IPC 拿到摘要（名称、指纹、是否加密、引用方、是否存在已保存密码/口令），不存在返回 PEM 明文的接口。口令输入弹窗增加「记住口令」复选框，登录成功后主进程以 `passphraseEnc` 加密入库并回填密钥指纹。

### 12.3 界面（独立设置窗口「密钥与凭据」页，已取代原右侧「凭据」面板）

- 设置已从主窗口 modal `<dialog>` 升级为独立 `BrowserWindow`（`src/settings.html` + `src/settings-renderer.ts`），左侧分类：外观 / 终端 / 安全护栏 / 密钥与凭据 / 备份与恢复；右侧工具栏去掉「凭据」，保留 SFTP / 隧道 / 监控 / 片段 / 历史 / 协同。
- 右侧「历史」面板（`src/history-panel.ts`）：`command-history.json` 条目扩展为 `{ command, ts, connKey, profileId?, host, name, group?, source? }`，按 `connKey`（`id:<profileId>` 或 `host:port:user`）隔离去重，新增 `history:list` 与 `history:changed` 广播；兼容旧记录，锁屏期间主进程拒绝写入；`Ctrl+Alt+H` 跨机检索同步显示主机与时间。
- 凭证面板 `app/src/vault-panel.ts` 挂载到设置窗 `#settings-vault-host`，沿用 Argus 视觉令牌。主窗口监听 `vault:changed` 自动刷新连接列表与密钥下拉；设置保存通过 `settings:changed` 即时同步主窗口；锁屏广播 `lock:changed` 同步模糊设置窗，锁定期主进程拒绝凭证写操作。
- 密钥区：展示名称、算法、指纹、是否带口令、来源文件名、引用连接名；支持导入（带口令询问）、重命名、删除（被引用时拒绝并提示引用方）。
- 凭据区：按连接展示 `已保存密码` / `已保存私钥口令` / `未保存口令`；支持内联掩码框更新密码/私钥口令，清除密码（`vault:clear-secret`）与清除口令（`vault:clear-passphrase` / `vault:save-passphrase` 传空），清除后下次连接重新询问。
- 首次打开面板自动同步：扫描已保存连接的 `privateKeyPath` 与 `~/.ssh/config` 中 `IdentityFile`（只对 `key`/`auto` 认证连接改绑，避免影响密码登录连接）。
- 连接表单私钥区从路径输入框改为密钥库下拉选择 `#f-key-select` + 「导入…」按钮；`connections.json` 有 `privateKeyId` 时不再落盘 `privateKeyPath`。

### 12.4 验证

- `cd app && npm run build` 通过（同时修正 `tsconfig.json` `include` 补入 `src/key-store.ts`，避免增量 tsc 漏发新文件编译产物）。
- 本机实机验证（`%APPDATA%\RusTerm`）：
  - 自动导入 `id_ed25519_1panel`（`ssh-ed25519` `SHA256:...`）和 `~/.ssh/id_ed25519` 两把密钥；`.bin` 与 `index.json` 均无明文 `PRIVATE KEY-----`。
  - `ssh-config: v4` 自动改绑为 `authKind: "key"` + `privateKeyId`（无 `privateKeyPath`），双击连接 `v4` 登录成功并回显 `VAULT_KEY_OK_12`。
  - 删除被 `v4` 引用的密钥被拒绝并返回引用连接名；密码的保存/更新/清除状态与面板显示一致；`nas` 的原有已保存密码保持不变。
- 自包含 UI E2E（`node scripts/e2e-ui.cjs` 第 13 段，使用 `rus-term-test-sshd` 与临时生成的两把 ed25519 密钥，不动任何系统 `authorized_keys`）全量通过：
  - 旧 `privateKeyPath` 启动自动导入并改绑；源私钥文件移走后库内密钥仍可登录（内联 PEM 生效）；
  - 加密私钥登录弹口令框、勾选记住口令登录成功后持久化 `hasPassphrase`；重启客户端密钥库保留、加密私钥免口令登录；清除口令后重连再次弹窗。
  - 原有 `connectProfileViaUi` 辅助函数同步改为密钥库导入 + 下拉选择，Phase 6 / Phase 7 及打包 smoke 全部回归通过。

## 13. 密钥生成与部署、口令加密备份、共享凭据（0.5.x 增量）

- **边界**：不升 `PROTOCOL_VERSION`、不改 Rust 引擎登录协议、不升桌面版本号；不做 SSH 证书、FIDO2/U2F、GSSAPI 与 Pageant 实机测试。
- **应用内生成与公钥部署**：
  - `app/src/key-store.ts` 增加 `generateKeyPair`（本机 `ssh-keygen`，临时目录 `userData/keys/.tmp`，读入后立即清理临时文件，不写 `~/.ssh`）和 `getPublicKeyLine`（只返回 `ssh-keygen -y` 推导的公钥行）。
  - `keys:generate` / `keys:public` / `keys:deploy` 三个 IPC：部署由主进程用已保存凭据 `connection.open` 临时连接，经 `session.exec` 执行固定脚本（`umask 077`、建 `~/.ssh`、按行去重追加公钥、`chmod 600`），完成后关闭临时连接；不改连接的认证方式。
- **口令加密备份（`app/src/vault-backup.ts`）**：
  - 用户口令 `scrypt`（N=16384, r=8, p=1）派生 256 位密钥，`AES-256-GCM` 加密 JSON 信封（`format: "rusterm-vault-backup"`, `version: 1`, `salt`/`N`/`r`/`p`/`iv`/`tag`/`data`）。口令不落盘、不进日志。
  - 导入先整体解密并校验格式，口令错误或包损坏直接拒绝、零写入；正确后密钥按正文/指纹去重映射旧 id，凭据按明文内容复用或新建，连接按 id 合并（本地已有不覆盖主机信息，只补缺引用），全部用本机 `safeStorage` 重新 DPAPI 加密。
- **共享凭据与密码生成器**：
  - `app/src/credential-store.ts` 维护 `userData/credentials.json`（`id`/`name`/`kind`/`secretEnc`），`ConnectionProfile` 新增 `secretId`/`passphraseId`；启动自动把旧 `secretEnc`/`passphraseEnc` 迁为共享凭据引用，`engine-bridge.ts` 登录优先按引用解密、回退旧字段。
  - 删除凭据前检查连接引用并拒绝（列出连接名）；清除某连接密码只解除该连接的 `secretId`。密码生成器使用 `crypto.randomBytes` 生成 20 位去易混字符随机串，仅在生成 IPC 中当次返回。
- **测试服务器与 E2E**：
  - `engine/src/bin/test_sshd.rs` 新增 `try_exec_deploy_script` 仅识别 RusTerm 固定部署脚本（含 `RUS_TERM_DEPLOY_OK`），把公钥追加到该测试进程 `HOME/.ssh/authorized_keys`，并在 `auth_publickey` 校验该沙盒文件；通过构建机交叉编译拉回 `dist/`。
  - `scripts/e2e-ui.cjs` 第 14 段自包含验证：生成 ed25519/RSA 入库且无明文残留、`.tmp` 清空、共享凭据引用/删除保护/密码生成器、部署公钥后新密钥登录成功、备份文件不含明文、错误口令导入零写入拒绝、正确口令导入新 `userData` 后指纹与密码状态完整恢复。

## 12. Phase 8 实施记录（多机集群协同、终端与 SFTP 深度效率，0.6.0，2026-12-27）

- **数据与通道**：`ConnectionProfile` 新增 `countryCode`（ISO 两位大写，国旗 emoji + 国家代码，零联网 GeoIP）、`tags`（去重 ≤8）、`envLevel`（prod/staging/dev）。`AppSettings` 增加 `osc52Enabled`（默认开）、`osc7FollowEnabled`（默认关）、`highlightEnabled`/`highlightRules`、`commandGuardPatterns` 与 PIN 哈希字段。
- **8.1 多机协同（`fleet-panel.ts`）**：命令广播支持「当前标签全部分屏」或勾选会话，目标窗格 `.broadcast-active` 黄色描边与角标，经 `0x01` 输入分发且排除重复发送；Batch Exec 复用活跃 `connectionId`（主进程维护 profileId→connectionId 集合）或临时建连（finally 关闭临时连接），并发池上限 16，表格展示主机/国家/退出码/耗时/展开输出并导出 Markdown 报告；Batch Push 并行 SFTP 上传后经远端 `sha256sum`（兜底 `shasum -a 256`）核对本地 SHA256。
- **8.2 Fleet Matrix 与模板**：复用 `stats.now` 按 2/5/10/30s 轮询 CPU/内存/磁盘/网络速率/RTT，磁盘 >90%、连续 2 次 CPU>90% 或断连自动标红置顶，点击行跳对应终端标签；模板存 `userData/workspace-presets.json`（仅存布局/profileId，不存口令与回滚），`Ctrl+K` 选择器一键重建标签分屏。
- **8.3 SFTP 深度联动**：OSC 7 `file://host/path` 开启时同步当前 connectionId 的 SFTP 目录；远程文件双击/「直编」下载到 `userData/sftp-edit-cache/<hash>/` 并用 `shell.openPath` 打开，主进程 `fs.watch`（300ms 防抖 + SHA256 比对）自动经 `sftp.upload(overwrite:true)` 静默回传并重试 2 次（E2E 模式跳过外部编辑器返回缓存路径）；「直传」通过引擎新增 `sftp.transfer` 在两端 SFTP 流之间直接 128 KiB 管道对拷并累计 SHA256（引擎内 sha2 计算），不落本机磁盘。
- **8.4 终端效率与安全护栏**：可视行 80ms 节流正则高亮（默认 ERROR/WARN/OK/IPv4/状态码）；OSC 52 仅允许远端写本机剪贴板，查询 `?` 一律忽略；`envLevel === "prod"` 会话本地行缓冲匹配高危正则时拦截 `\r`，弹「仍要执行 / 取消」，取消不回车不执行；跨机历史写 `command-history.json`（≤2000 条，脱敏跳过密码赋值/sshpass/-p/PRIVATE KEY/过短行），`Ctrl+Alt+H` 模糊检索插入当前终端不回车；`Ctrl+Shift+L` 进入模糊锁屏遮罩并调主进程 `lock:enter` 清空 `healCredentials` 内存口令文本、锁定期间拒绝新连接/批量 IPC；设置 PIN（4–16 位）后需 scrypt 校验解锁。
- **边界与说明**：国家/标签为手动维护元数据；锁屏 PIN 仅保护客户端 UI 与内存口令缓存（不改动 DPAPI/safeStorage 落盘格式），主进程原始引擎句柄对已通过其它进程直连的底层通道不做强制拆除；Batch Push 要求远端支持 `sha256sum` 或 `shasum`；跨机直传前显式确认目标路径覆盖。
- **2026-12-27 验收实测**：构建机 `cargo check --tests` 零错误，交叉编译 `rus-term-engine.exe` 与 `rus-term-test-sshd.exe` 拉回 `dist/`；构建机 Linux 引擎 `tests/e2e/run.sh`（含 Stage 3 与真实 tmux 冒烟）全绿；本机 `cd app && npm run build` 零 TS 错误，`node scripts/e2e-ui.cjs` 第 1–15 段（含三窗格广播、2 节点 Batch Exec `exit 3` 采集与报告导出、Batch Push SHA256 核对、Fleet Matrix 采样与跳标签、SFTP 直编 5s 内自动回传、prod `rm -rf` 拦截取消/放行、OSC 52 写剪贴板与模糊锁屏）全部通过（`ALL E2E UI CHECKS PASSED`）。
