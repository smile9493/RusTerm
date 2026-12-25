# RusTerm 引擎 ↔ 前端协议（v0）

状态：Phase 1 已实现（`engine.ping`、`session.*`、`hostkey.*`、二进制帧）。

## 传输

- 引擎启动后在 `127.0.0.1` 上监听**随机端口**的 WebSocket（仅回环，不对外）。
- 端口与令牌告知：引擎启动时向 **stdout** 打印一行 JSON（stderr 只打日志）：

```json
{"event":"listening","port":54321,"token":"3f2a…"}
```

- **握手鉴权**：令牌来自环境变量 `RUS_TERM_AUTH_TOKEN`（Electron 主进程随机生成并注入），未设置时引擎自生成。浏览器 WebSocket 不能自定义请求头，故令牌走 query：`ws://127.0.0.1:<port>/?token=<token>`。令牌不符直接以 **HTTP 401 拒绝握手**，不进入 WebSocket。
- **进程生命周期**：引擎监听 stdin，父进程关闭 stdin（Electron 退出/被杀）即自动退出，不留孤儿进程。因此主进程必须以 `pipe` 方式接管 stdin，不能用 `ignore`。
- 一条 WebSocket 连接可承载多个会话。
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

### session.open

发起 SSH 连接、完成认证并打开 PTY shell。`params`（camelCase）：

```json
{
  "id": "s1",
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

- `id`：前端指定的会话字符串 id，同一连接内唯一；为空或重复返回 `-32000`。
- `host`：可填 IP、主机名，或 `~/.ssh/config` 里的 Host **别名**（`useSshConfig` 默认 `true`，引擎用 `russh-config` 解析 `~/.ssh/config` 的 `HostName / User / Port / IdentityFile / ProxyJump / ProxyCommand / UserKnownHostsFile / StrictHostKeyChecking`；显式给的 `port`/`username`/`proxyJump` 覆盖 config，`port` 不传时取 config 值再回退 22）。
- `cols` 默认 80，`rows` 默认 24，`term` 默认 `xterm-256color`。
- `auth`（省略或 `{"type":"auto"}` 时按 Agent → IdentityFile / 默认私钥 → 键盘交互自动尝试）：
  - `{"type":"password","password":"..."}`
  - `{"type":"key","privateKeyPath":"..."}`（或 `"privateKey":"..."` PEM 文本），`passphrase?` 可选；加密私钥没给或口令错误时引擎发 **`auth.passphrase`** 事件弹窗要口令，最多 4 次
  - `{"type":"agent","fingerprint"?: "SHA256:..."}`：读取 SSH Agent 密钥签名认证。Windows 先试 OpenSSH Agent 命名管道（`\\.\pipe\openssh-ssh-agent`），再试 **Pageant**；Linux 用 `SSH_AUTH_SOCK`
  - `{"type":"keyboard-interactive"}`：键盘交互 / 2FA，走 **`auth.kbdinteractive`** 事件（多轮）
- `proxyJump`：显式指定跳板（`user@host:22`，多跳逗号分隔如 `hop1,hop2`）；优先级高于 ssh config。空字符串 `""` 表示不使用跳板（即使 config 里写了）。
- `proxy_command`（来自 ssh config `ProxyCommand`）也会被支持（支持 `%h %p %u` 展开）。
- `keepaliveSecs`：默认 30，`0` 关闭。开启时引擎周期发 `send_ping` 并上报 `session.latency`（RTT）。

成功结果：

```json
{"id": 2, "result": {"id": "s1", "channel": 1, "target": "root@192.168.2.10:22"}}
```

`channel` 为引擎分配的 u32 通道号（用于二进制帧，从 1 开始递增）。失败返回 `-32000`（`message` 说明 connect / auth / pty 哪一步失败）。

### session.write

向 PTY 写入文本（UTF-8）：`{"id": "s1", "data": "ls\n"}` → `result: {}`。

### session.resize

`{"id": "s1", "cols": 120, "rows": 40}` → `result: {}`（触发远端 `window-change`）。

### session.close

`{"id": "s1"}` → `result: {}`；引擎发送 EOF/close 并断开 SSH，随后推送 `session.exit`。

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

### session.latency

```json
{"event": "session.latency", "data": {"id": "s1", "rttMs": 4}}
```

按 `keepaliveSecs` 周期产生，`rttMs` 为 SSH `ping` 往返毫秒数。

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

## 阶段 3 扩展（后台 exec / SFTP / 隧道 / 监控）

同一 SSH 连接可被多个子系统共享：`SharedConn` 保存在会话表中，PTY、SFTP 子系统、隧道与后台 `exec` 复用同一条已认证连接（无需重复 TCP/SSH 握手）。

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
| `sftp.connect` | `{id, sessionId?}`（复用会话）或 `{id, host, port?, username?, auth?}` | `{id, cwd}`（`cwd` 为用户家目录） |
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
| `tunnel.start` | `{id, kind, sessionId?, listenHost?, listenPort?, targetHost?, targetPort?, remoteSocket?, localSocket?}` | `kind`：`local`（本地 `-L`，`direct-tcpip`）、`remote`（远端 `-R`，`tcpip_forward`）、`dynamic`（SOCKS5 `-D`，RFC 1928 CONNECT，基于 `direct-tcpip`）、`uds-local`（本地 Unix socket / TCP → 远端 socket / TCP）、`uds-remote`（远端 streamlocal forward） |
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
- 输入也可继续用文本帧 `session.write`，两条路等价。

## 版本

- `PROTOCOL_VERSION = 1`（`engine.ping` 返回 `protocol: 1`）。
- 不兼容变更时递增并更新本文档。
