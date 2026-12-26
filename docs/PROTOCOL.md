# RusTerm 引擎 ↔ 前端协议（v0 / Phase 5 扩展）

状态：Phase 5 已实现（`connection.open/close`、`connectionId` 绑定 PTY/SFTP/隧道/监控、唯一 WS 收口在 Electron 主进程）。保留对旧 `session.open`（自带 `host`/`auth`）的兼容入口，供测试脚本使用。

## 传输与进程拓扑（Phase 5 / D）

- 引擎启动后在 `127.0.0.1` 上监听**随机端口**的 WebSocket（仅回环，不对外）。
- 端口与令牌告知：引擎启动时向 **stdout** 打印一行 JSON（stderr 只打日志）：

    ```json
{"event":"listening","port":54321,"token":"3f2a…"}
```

- **握手鉴权**：令牌来自环境变量 `RUS_TERM_AUTH_TOKEN`（Electron 主进程随机生成并注入），未设置时引擎自生成。浏览器 WebSocket 不能自定义请求头，故令牌走 query：`ws://127.0.0.1:<port>/?token=<token>`。令牌不符直接以 **HTTP 401 拒绝握手**，不进入 WebSocket。
- **唯一 WS 客户端（D）**：自 0.2.1 / Phase 5 起，**只有 Electron 主进程（`app/src/engine-bridge.ts`）连接这条 WebSocket**，并持有 `RUS_TERM_AUTH_TOKEN`。渲染进程不再连接引擎 WS，也拿不到 token。
- **渲染进程 ↔ 主进程边界**：
  - 控制面：`contextBridge` 暴露的 `window.rusTerm`（IPC invoke/handle），凭据以 `profileId` 引用由主进程从 `safeStorage` 解密组装，或直接传本次表单口令给主进程内存使用；**不提供任何解密明文口令或读取 token 的 IPC**。
  - 数据面：每个 PTY 一对 `MessageChannelMain`。引擎二进制输出帧 `0x02/0x03` 经主进程按 `channel` 映射到 sessionId 后短窗口合批（8 ms 或 64 KiB 阈值）经 `MessagePort` 发往渲染进程；渲染进程键盘输入经 `MessagePort` 回到主进程封装为 `0x01` 帧发给引擎。`pty.resize` / `pty.close` 走 IPC。
- **进程生命周期**：引擎监听 stdin，父进程关闭 stdin（Electron 退出/被杀）即自动退出，不留孤儿进程。因此主进程必须以 `pipe` 方式接管 stdin，不能用 `ignore`。
- **B1 边界维持不变**：引擎每条 WebSocket 对应一套独立的 `ConnectionState`（`connections`、`sessions`、`sftps`、`tunnels`、`stats_monitors`、认证 waiters、`next_channel`）。这条 WS 断开时，引擎关闭其名下全部 PTY、隧道、SFTP、监控，并清空 `connections` 表释放 Connection 引用（外部引用计数归零时断开底层 SSH）。
- **文本帧**：JSON 控制消息（请求/响应/事件）。
- **二进制帧**：PTY 字节流，格式见「二进制帧」。

## 控制消息（JSON）

请求（前端 → 引擎）：

```json
{"id": 1, "method": "engine.ping", "params": {}}
```

成功响应：

```json
{"id": 1, "result": {"protocol": 1, "version": "0.1.0"}}
```

错误响应：

```json
{"id": 2, "error": {"code": -32000, "message": "authentication rejected by server"}}
```

事件（引擎 → 前端，无 `id`）：

```json
{"event": "session.exit", "data": {"id": "s1", "code": 0}}
```

`id` 为任意 JSON 值（数字或字符串），引擎原样回传；`params` 可省略。

### 错误码

| code | 含义 |
|---|---|
| -32700 | 非法 JSON |
| -32601 | 方法不存在 |
| -32602 | 参数错误 / 未知会话 id |
| -32603 | 引擎内部错误 |
| -32000 | 会话操作失败（连接/认证/PTY/主机密钥等，看 `message`） |

## 方法

### engine.ping

`params: {}` → `result: {protocol: 1, version: "0.1.0"}`

### connection.open（Phase 5 / A2）

建立一条独立的逻辑 SSH 连接（解析目标、跳板与认证、握手），在 WS 对应的 `connections` 表中注册 `Arc<Connection>`。`params`（camelCase）：

```json
{
  "host": "192.168.2.10",
  "port": 22,
  "username": "root",
  "auth": {"type": "password", "password": "..."},
  "useSshConfig": true,
  "keepaliveSecs": 30,
  "proxyJump": "user@jump:22"
}
```

字段含义与下方 `session.open` 的同名参数一致（`auth` / ssh config / ProxyJump / ProxyCommand 等）。成功返回：

```json
{"connectionId": "0a99...", "id": "0a99...", "target": "root@192.168.2.10:22"}
```

- 每条 Connection **只运行一个 keepalive 任务**，周期推送 `connection.latency`（同时推送 `connection.disconnected` 表示底层连接断开；兼容旧测试另发 `session.latency`）。
- **引用计数与生命周期**：`Connection` 由 `Arc` 持有。`connections` 表、打开的 PTY `session_task`、SFTP 实例、隧道、监控任务各自持有引用。关闭某一个 PTY 或调用 `session.close` **只关闭该 PTY channel**，不会断开 Connection，也不影响同 Connection 上的 SFTP、其它 PTY 或隧道。只有最后一个引用释放（例如 `connection.close` 移除表项且所有通道都关闭）时才真正 `disconnect` 底层 SSH 连接。

### connection.close（Phase 5 / A2）

`{"id": "<connectionId>"}` → `result: {}`。将该 Connection 从当前 WS 的 `connections` 表移除（释放表内引用；仍被 PTY/SFTP/隧道持有的引用在各自关闭时释放）。

### session.open

在既有 Connection 上打开 PTY shell（新协议路径），或兼容地自带认证参数隐式创建 Connection（旧测试路径）。`params`（camelCase）：

```json
{
  "id": "s1",
  "connectionId": "0a99-...",
  "host": "192.168.2.10",
  "port": 22,
  "username": "root",
  "auth": {"type": "password", "password": "..."},
  "useSshConfig": true,
  "keepaliveSecs": 30,
  "proxyJump": "user@jump:22",
  "cols": 120,
  "rows": 32,
  "term": "xterm-256color"
}
```

- `id`：调用方指定的会话字符串 id，同一 WS 内唯一；为空或重复返回 `-32000`。
- `connectionId`（Phase 5 新路径）：指向同一 WS 内已 `connection.open` 的连接；传了 `connectionId` 后**忽略 `host`/`auth` 等建连参数**，直接在该 Connection 上开新 PTY channel，不再做 SSH 握手。分屏「复制连接」即多次以同一 `connectionId` 调 `session.open`。
- 兼容旧路径：不传 `connectionId` 而传 `host` 时，引擎内部隐式执行一次 `connection.open`（`implicit = true`）；当该隐式 Connection 下所有 PTY 都退出且无其它外部强引用时自动清理表项。产品路径（主进程）一律先 `connection.open` 再 `session.open({connectionId})`。
- `host`：可填 IP、主机名，或 `~/.ssh/config` 里的 Host **别名**（`useSshConfig` 默认 `true`，引擎用 `russh-config` 解析 `~/.ssh/config` 的 `HostName / User / Port / IdentityFile / ProxyJump / ProxyCommand / UserKnownHostsFile / StrictHostKeyChecking`；显式给的 `port`/`username`/`proxyJump` 覆盖 config，`port` 不传时取 config 值再回退 22）。
- `cols` 默认 80，`rows` 默认 24，`term` 默认 `xterm-256color`。
- `auth`（省略或 `{"type":"auto"}` 时按 Agent → IdentityFile / 默认私钥 → 键盘交互自动尝试）：
  - `{"type":"password","password":"..."}`
  - `{"type":"key","privateKeyPath":"..."}`（或 `"privateKey":"..."` PEM 文本），`passphrase?` 可选；加密私钥没给或口令错误时引擎发 **`auth.passphrase`** 事件弹窗要口令，最多 4 次
    - **密钥库私钥（`privateKeyId`）**：RusTerm 桌面端（Phase 5 后主进程收口 WebSocket）的连接只保存 `privateKeyId`。主进程在 `connection.open` 前从 `userData/keys/<keyId>.bin` 用 `safeStorage` 解密 PEM，通过上述内联 `privateKey` 字段发给引擎（不传库内路径）；`passphrase` 来自连接上加密保存的 `passphraseEnc` 或用户本次弹窗输入。协议与 `PROTOCOL_VERSION` 不变。
  - `{"type":"agent","fingerprint"?: "SHA256:..."}`：读取 SSH Agent 密钥签名认证。Windows 先试 OpenSSH Agent 命名管道（`\\.\pipe\openssh-ssh-agent`），再试 **Pageant**；Linux 用 `SSH_AUTH_SOCK`
  - `{"type":"keyboard-interactive"}`：键盘交互 / 2FA，走 **`auth.kbdinteractive`** 事件（多轮）
- `proxyJump`：显式指定跳板（`user@host:22`，多跳逗号分隔如 `hop1,hop2`）；优先级高于 ssh config。空字符串 `""` 表示不使用跳板（即使 config 里写了）。
- `proxy_command`（来自 ssh config `ProxyCommand`）也会被支持（支持 `%h %p %u` 展开）。
- `keepaliveSecs`：默认 30，`0` 关闭。开启时引擎周期发 `send_ping` 并上报 `session.latency`（RTT）。

成功结果：

```json
{"id": 2, "result": {"id": "s1", "channel": 1, "connectionId": "0a99-...", "target": "root@192.168.2.10:22"}}
```

`channel` 为引擎分配的 u32 通道号（用于二进制帧，从 1 开始递增）。失败返回 `-32000`（`message` 说明 connect / auth / pty 哪一步失败）。

### session.write

向 PTY 写入文本（UTF-8）：`{"id": "s1", "data": "ls\n"}` → `result: {}`。

### session.resize

`{"id": "s1", "cols": 120, "rows": 40}` → `result: {}`（触发远端 `window-change`）。

### session.close

`{"id": "s1"}` → `result: {}`；引擎只对该 PTY channel 发送 EOF/close，随后推送 `session.exit`。**不再**调用 `disconnect_all()` 或按 `sessionId` 停止隧道（Phase 5 A2 起）。

### hostkey.respond

回应主机密钥确认：`{"id": "<promptId>", "accept": true, "remember": true}` → `result: {}`；没有待确认请求时返回 `-32000`。`id` 填 `hostkey.verify` 事件里的 `data.id`（每个弹窗唯一；`sessionId` 字段才是会话 id）。

- `remember` 可省略，**默认 `true`**：接受的同时写入 `known_hosts`（遵循 ssh config 的 `UserKnownHostsFile`）。
- `remember: false`：仅本次信任，不写盘，下次连接仍会询问。
- `remember: true` 与 `changed: true`（密钥变更）同时出现时，引擎会先**删除该主机的旧条目**再写入新公钥，避免旧条目导致后续每次连接都判定为变更。删除同时覆盖 `|1|` 哈希形式的旧条目（按 OpenSSH 的 HMAC-SHA1 方式比对主机名）。
- 若 ssh config `StrictHostKeyChecking no`，该目标不校验主机密钥。

### auth.kbdinteractive.respond

回应 2FA / 键盘交互表单：`{"id": "<promptId>", "responses": ["654321"]}` → `result: {}`；用户取消传 `{"id": "<promptId>", "responses": null}`（引擎中止认证并报错）。

### auth.passphrase.respond

回应加密私钥口令：`{"id": "<promptId>", "passphrase": "..."}` → `result: {}`；取消传 `passphrase: null`。

## 事件

### hostkey.verify

```json
{"event": "hostkey.verify", "data": {
  "id": "s1:hk:1", "sessionId": "s1", "host": "192.168.2.10", "port": 22,
  "fingerprint": "SHA256:...", "algorithm": "ssh-ed25519",
  "known": false, "changed": false
}}
```

主机密钥流程：

1. 引擎用**引擎进程所在机器**的 `~/.ssh/known_hosts`（或 ssh config 指定的 `UserKnownHostsFile`）校验。
2. 已知且一致 → 自动接受，不发事件（记住过的主机会走到这里）。
3. 未知（`known:false, changed:false`）或已变更（`known:false, changed:true`）→ 引擎暂停握手，推送 `hostkey.verify`，等待 `hostkey.respond`；`accept:false` 或 120s 超时 → 握手失败，`session.open` 返回 `-32000`。
4. `id` 是**本次弹窗的唯一 promptId**（多级 ProxyJump 时同一 `sessionId` 会有多次不同 promptId 的确认），回复时 `hostkey.respond` 的 `id` 原样传它。
5. 写入失败（如目录不可写）只记引擎日志，不阻断已确认的连接。

### session.exit

```json
{"event": "session.exit", "data": {"id": "s1", "code": 0}}
```

远端 shell 退出、通道关闭或前端 `session.close` 后触发。`code` 为退出码，未拿到退出状态时为 `null`。

### auth.kbdinteractive

```json
{"event": "auth.kbdinteractive", "data": {
  "id": "s1:kbd:1", "sessionId": "s1",
  "name": "Demo 2FA", "instructions": "enter otp then pin",
  "prompts": [{"prompt": "OTP code: ", "echo": false}]
}}
```

多轮时引擎发一轮、等一轮应答后再发下一轮。`echo: false` 时前端应以密码框隐藏输入。挂起超时 180s。

### auth.passphrase

```json
{"event": "auth.passphrase", "data": {"id": "s1:pass:2", "sessionId": "s1", "prompt": "输入私钥口令（...）"}}
```

### connection.latency / session.latency

```json
{"event": "connection.latency", "data": {"id": "<connectionId>", "rttMs": 4}}
```

按 Connection 的 `keepaliveSecs` 周期产生，`rttMs` 为 SSH `ping` 往返毫秒数。每条 Connection 只产生一条周期 ping；为兼容旧客户端同步发送 `session.latency`（字段相同，`id` 为 `connectionId`）。

### connection.disconnected

```json
{"event": "connection.disconnected", "data": {"id": "<connectionId>", "reason": "transport closed"}}
```

底层 SSH 传输断开时推送；主进程会将属于该 `connectionId` 的各 PTY 转为 `session.disconnected` / `session.exit` 通知渲染进程，由渲染进程走 B1 重新登录流程。

### session.disconnected

```json
{"event": "session.disconnected", "data": {"id": "s1", "reason": "transport closed", "rttMs": 4}}
```

非主动关闭（未收到退出状态且非 `session.close`）断开时发送，前端据此提示重连；随后仍会发送 `session.exit`。

### session.error

```json
{"event": "session.error", "data": {"id": "s1", "message": "..."}}
```

会话运行期错误（如写入失败）。

## 阶段 3 / Phase 5 扩展（后台 exec / SFTP / 隧道 / 监控）

底层 SSH 连接由独立 `Connection` 持有。`sftp.connect`、`tunnel.start`、`stats.*`、`session.exec` 的关联参数统一支持 **`connectionId`**（挂在指定 `connectionId` 上，与该连接上其它平级通道互不影响生命周期），并保留兼容参数：

- `connectionId`（Phase 5 推荐）：复用已打开的 Connection；若传入的 id 不在 `connections` 表但在 `sessions` 表里，引擎也会按该 PTY 所属的 `connectionId` 解析（兼容直接传 PTY `sessionId`）。
- `sessionId`（旧参数名兼容）：等价于关联到该 PTY 所属 Connection。
- 不传 `connectionId` 也不传 `sessionId` 而提供 `host`/`auth`：独立建连（例如脱离终端 PTY 的独立隧道）。

| 方法 | Phase 5 参数要点 | 返回 / 说明 |
|---|---|---|
| `sftp.connect` | `{id, connectionId?}`（或 `{id, sessionId?}` 或 `{id, host, ...}`） | `{id, cwd}`；SFTP 实例持有 `Arc<Connection>`，关闭任一 PTY 不会断开它 |
| `tunnel.start` | `{id, kind, connectionId?, ...}` 或 `{id, kind, host, auth, ...}` | 挂到指定 `connectionId` 或独立 Connection；关闭关联 PTY 不停止隧道 |
| `stats.start` / `stats.now` / `stats.stop` | `{id: <connectionId>, intervalSecs?}`（`id` 也兼容会话 id） | 监控挂在 `connectionId` 上，不随单个 PTY 退出而停止 |
| `session.exec` | `{id, command, timeoutSecs?}` | 在指定 PTY 的 Connection 上另开非交互 exec 通道执行命令 |

### session.exec — 非交互命令执行

复用已打开会话的 SSH 连接另开 exec 通道，不影响交互式 PTY：

```json
{"method": "session.exec", "params": {"id": "s1", "command": "uptime", "timeoutSecs": 15}}
```

响应：`{"stdout": "...", "stderr": "...", "code": 0}`。读取到通道 `Close` 才结束（SSH 服务端常先发 `Eof` 再发 `ExitStatus`）。

### SFTP 文件管理（russh-sftp）

前端只传本地/远端路径并接收进度事件，文件流读写与分块（128 KiB）均在 Rust 引擎内完成。

| 方法 | 参数 | 返回 |
|---|---|---|
| `sftp.connect` | `{id, connectionId?}`（或兼容 `sessionId?`）或 `{id, host, port?, username?, auth?}` | `{id, cwd}`（`cwd` 为用户家目录） |
| `sftp.disconnect` | `{id}` | `{}` |
| `sftp.list` | `{id, path}` | `{cwd, entries: [...]}`，`cwd` 为规范化后的路径 |
| `sftp.mkdir` | `{id, path}` | `{}` |
| `sftp.rename` | `{id, oldPath, newPath}` | `{}` |
| `sftp.remove` | `{id, path, isDir}` | `{}` |
| `sftp.chmod` | `{id, path, mode}` | `{}` |
| `sftp.upload` | `{id, localPath, remotePath, overwrite?}` | `{id, total}`（`id` 即传输 ID，异步后台传输） |
| `sftp.download` | `{id, localPath, remotePath}` | `{id, total}`（异步后台传输） |
| `sftp.cancel` | `{id}`（传输 ID） | `{}` |

传输事件（引擎 → 前端，`id` 均为传输 ID）：

- `sftp.progress`：`{id, direction: "upload"|"download", transferred, total}`
- `sftp.done`：成功 `{id, ok: true, bytes, localPath, remotePath}`，失败 `{id, ok: false, error}`

### 隧道与转发（tunnel.*）

复用会话连接或独立连接建立转发：

| 方法 | 参数 | 说明 |
|---|---|---|
| `tunnel.start` | `{id, kind, connectionId?, sessionId?, listenHost?, listenPort?, targetHost?, targetPort?, remoteSocket?, localSocket?}`（或 `host` 独立建连） | `kind`：`local`（本地 `-L`，`direct-tcpip`）、`remote`（远端 `-R`，`tcpip_forward`）、`dynamic`（SOCKS5 `-D`，RFC 1928 CONNECT，基于 `direct-tcpip`）、`uds-local`（本地 Unix socket / TCP → 远端 socket / TCP）、`uds-remote`（远端 streamlocal forward） |
| `tunnel.stop` | `{id}` | 停止监听/转发并清理远端监听（调用 `cancel_tcpip_forward` 等） |
| `tunnel.list` | `{}` | `{tunnels: TunnelInfo[]}` |

- `TunnelInfo`：`{id, kind, listenHost?, listenPort?, targetHost?, targetPort?, remoteSocket?, localSocket?, sessionId?, state, error?}`
- 事件：
  - `tunnel.opened`：携带完整 `TunnelInfo`
  - `tunnel.state`：`{id, state, error?}`，`state` 变化或 `closed` 时推送
- 远端主动连入的转发连接在 `SessionHandler.server_channel_open_forwarded_tcpip` 和 `server_channel_open_forwarded_streamlocal` 回调中按远端端口 / socket 路径查表后桥接到本地目标。

### 服务器状态侧边栏（后台 exec 采样）

通过复用会话的 `session.exec` 定期执行 `/proc` 采样命令（CPU jiffies 差分、`/proc/meminfo`、`df -Pk /`、`/proc/net/dev`、uptime/loadavg），不占用交互式 PTY。

- `stats.start {sessionId, intervalSecs?}`（间隔 2–300 秒，默认 5s）：启动周期采样并推送 `server.stats`
- `stats.now {sessionId}`：立即采样一次并返回指标对象
- `stats.stop {sessionId}`：停止该会话的周期采样

## 二进制帧

方向：**双向**。5 字节定长帧头，Big-Endian。

| 偏移 | 长度 | 字段 | 类型 | 说明 |
|---|---|---|---|---|
| `0` | 1 B | `frame_type` | `u8` | `0x01` PTY_STDIN（TS→Rust）、`0x02` PTY_STDOUT（Rust→TS）、`0x03` PTY_STDERR（Rust→TS），`0x04..0xFF` 保留 |
| `1..5` | 4 B | `channel_id` | `u32` (BE) | 引擎分配的通道 ID，从 `1` 开始递增，`0` 保留 |
| `5..` | N B | `payload` | `[u8]` | 原始终端字节流（不做 UTF-8 校验；长度由 WS 帧边界决定，无需额外 length 字段） |

- 帧总长度 `< 5` 视为协议错误：引擎记 warn 后丢弃该帧，不关闭连接。
- 收到未定义的 `frame_type` 或空 `payload` 直接忽略。
- 远端 `ExtendedData` 中 `ext == 1`（stderr）发 `0x03`，其余发 `0x02`。
- 输入也可继续用文本帧 `session.write`，两条路在引擎侧等价（都投递 `SessionCmd::Data`）。**自 Phase 5 起产品默认路径走二进制 `0x01`**：渲染进程键盘输入经 `MessagePort` 到主进程，主进程封装 `0x01` 二进制帧发往引擎 WS；`session.write` 仅留给兼容调用方。
- ProxyCommand 参数切分（Phase 0.2.1 修复）：支持单引号、双引号与反斜杠转义（含带空格可执行文件路径），保留 `%h`/`%p`/`%u`/`%%` 展开，拒绝包含换行符或引号未闭合的命令。

## Phase 6（0.4.0）协议说明：无新增引擎 RPC

Phase 6 未新增、未修改任何引擎 JSON-RPC 方法、事件或二进制帧格式，`PROTOCOL_VERSION` 仍为 `1`。新增的用户可感知行为均在前端（主进程 / 渲染进程）实现：

- **`Profile.startupCommand`（启动命令）**：属于前端连接配置，不传给 `session.open` / `connection.open`。前端在 PTY `attach` 成功并收到 `session.open` 成功后，经现有二进制 `0x01`（或 `session.write`）向该 PTY 发送 `<startupCommand>\n`（例如 `tmux new -As rusterm`）。工作区恢复与引擎自愈重登后同样在前端重发；引擎侧不感知该字段。
- **SFTP 目录递归与同名冲突策略**：目录遍历、远端 `sftp.mkdir`（已存在忽略）与「覆盖 / 跳过 / 取消」判断全部在前端编排，底层仍复用 `sftp.upload` / `sftp.download`（128 KiB 分块）与 `overwrite` 参数。无同名冲突时前端不再弹确认框。
- **会话日志落盘**：PTY 原始输出字节（`0x02` / `0x03` 帧载荷）在主进程侧旁路追加写入 `userData/session-logs/`（默认关闭），不经过引擎新增接口，也不记录任何口令/凭据字段。

## Phase 7（0.5.0）协议说明：无新增引擎 RPC（tmux 探测与接回）

Phase 7 同样**未新增、未修改**任何引擎 JSON-RPC 方法、事件或二进制帧格式，`PROTOCOL_VERSION` 仍为 `1`。tmux 探测、鼠标开关均通过现有 `session.exec` 完成，接回命令通过现有 PTY 输入（`0x01` 帧）发送：

1. **探测（`session.exec`，挂接在 `connectionId` 上）**
   - `command -v tmux`：退出码非 0 或 `stdout` 为空 → 前端提示「远端未安装 tmux，已回退普通 shell」并保持普通交互 shell。
   - `tmux list-sessions -F '#{session_name} #{session_windows} #{session_attached}'`：解析每行 `<name> <windows> <attached>`；无会话（退出码 1）按空列表处理。
   - 开启鼠标：新建会话时通过 `tmux new-session -s <name> \; set-option mouse on` 内联开启，并在确认会话已 attached 后通过 `session.exec` 执行 `tmux set-option -t <name> mouse on`（幂等，核对 `code === 0`，失败仅在终端提示，不打断 PTY）。
2. **接回 / 新建（前端向已 attach 的 PTY 发送命令）**
   - `tmuxMode = "create"`：发送 `tmux new-session -A -s <name>\r`。
   - `tmuxMode = "auto"`：目标会话已存在 → `tmux attach-session -t <name>\r`；无任何会话 → `tmux new-session -s <name>\r`；存在其他会话但目标不存在 → 弹出应用内会话选择对话框（可附着已有会话、新建目标会话或取消留在普通 shell）。
   - 同一标签多个启用 tmux 的分屏窗格：首次分配未被占用的 `<tmuxSession>` / `<tmuxSession>-2` / `-3` 并固化在窗格 `tmuxTargetName` 上，重连/自愈不按当前叶子下标重算；非主窗格不弹全局选择框，直接新建独立会话名。
   - `startupCommand` 在 PTY 发出接回命令并经 `list-sessions` 轮询确认目标会话 `attached >= 1` 后发送；`tmuxMode` 缺省 `"off"` 时保持 0.4.0 行为。
3. **鼠标透传与本地交互**

   远端 tmux 进入 mouse mode 后向 xterm 发送 DECSET `1000`/`1002`/`1003`/`1006`，xterm 自动把点击/拖动/滚轮编码为鼠标序列经 PTY 传给 tmux：
   - 普通点击/滚轮交给远端 tmux（本地右键菜单在鼠标上报模式下让位给终端，`Shift+右键` 仍可打开本地菜单；`rightClickPaste` 在鼠标模式下自动降级）。
   - 本地文本选择使用 `Shift+拖动`；鼠标上报期间 `copyOnSelect` 不干扰远端鼠标选择。
   - 工作区恢复、引擎自愈重登、`Ctrl+Shift+T`、单窗格重连均复用同一 `openPtyOnView` 探测与接回路径。

## 版本

- `PROTOCOL_VERSION = 1`（`engine.ping` 返回 `protocol: 1`）。
- 不兼容变更时递增并更新本文档。

## Phase 8（0.6.0）协议说明：仅新增向后兼容方法，PROTOCOL_VERSION 仍为 1

| 方法 | 参数 | 结果 |
|---|---|---|
| `sftp.transfer` | `{id, sftpId, remotePath, dstConnectionId, dstRemotePath, overwrite?}` | `{id, total}`（异步服务器到服务器流式对拷，128 KiB 分块、边传边算 SHA256，不落本地磁盘；进度与完成复用 `sftp.progress` / `sftp.done`，done 额外携带 `sha256` 与 `direction: "transfer"`，支持 `sftp.cancel`） |

- 广播输入、Batch Exec / Batch Push、Follow CWD（OSC 7）、OSC 52 写剪贴板、关键字正则高亮、生产命令护栏、工作区模板与 PIN 模糊锁屏全部在 Electron 主进程 / 渲染进程内编排，复用现有 `session.exec`、`sftp.upload`、`stats.now` 与二进制 `0x01` 帧，引擎 `PROTOCOL_VERSION` 保持 `1` 不变。
