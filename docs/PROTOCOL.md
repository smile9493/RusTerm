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
  "cols": 120,
  "rows": 32,
  "term": "xterm-256color"
}
```

- `id`：前端指定的会话字符串 id，同一连接内唯一；为空或重复返回 `-32000`。
- `port` 默认 22，`cols` 默认 80，`rows` 默认 24，`term` 默认 `xterm-256color`。
- `auth.type = "password"`：`{type, password}`。
- `auth.type = "key"`：`{type, privateKeyPath, passphrase?}` 或 `{type, privateKey, passphrase?}`（`privateKey` 为 OpenSSH/PEM 私钥文本）。

成功结果：

```json
{"id": 2, "result": {"id": "s1", "channel": 1}}
```

`channel` 为引擎分配的 u32 通道号（用于二进制帧）。失败返回 `-32000`（`message` 说明 connect / auth / pty 哪一步失败）。

### session.write

向 PTY 写入文本（UTF-8）：`{"id": "s1", "data": "ls\n"}` → `result: {}`。

### session.resize

`{"id": "s1", "cols": 120, "rows": 40}` → `result: {}`（触发远端 `window-change`）。

### session.close

`{"id": "s1"}` → `result: {}`；引擎发送 EOF/close 并断开 SSH，随后推送 `session.exit`。

### hostkey.respond

回应主机密钥确认：`{"id": "s1", "accept": true, "remember": true}` → `result: {}`；没有待确认请求时返回 `-32000`。

- `remember` 可省略，**默认 `true`**：接受的同时写入 `~/.ssh/known_hosts`。
- `remember: false`：仅本次信任，不写盘，下次连接仍会询问。
- `remember: true` 与 `changed: true`（密钥变更）同时出现时，引擎会先**删除该主机的旧条目**再写入新公钥，避免旧条目导致后续每次连接都判定为变更。删除同时覆盖 `|1|` 哈希形式的旧条目（按 OpenSSH 的 HMAC-SHA1 方式比对主机名）。

## 事件

### hostkey.verify

```json
{"event": "hostkey.verify", "data": {
  "id": "s1", "host": "192.168.2.10", "port": 22,
  "fingerprint": "SHA256:...", "algorithm": "ssh-ed25519",
  "known": false, "changed": false
}}
```

主机密钥流程：

1. 引擎用**引擎进程所在机器**的 `~/.ssh/known_hosts` 校验。
2. 已知且一致 → 自动接受，不发事件（记住过的主机会走到这里）。
3. 未知（`known:false, changed:false`）或已变更（`known:false, changed:true`）→ 引擎暂停握手，推送 `hostkey.verify`，等待 `hostkey.respond`；`accept:false` 或 120s 超时 → 握手失败，`session.open` 返回 `-32000`。
4. 写入失败（如目录不可写）只记引擎日志，不阻断已确认的连接。

### session.exit

```json
{"event": "session.exit", "data": {"id": "s1", "code": 0}}
```

远端 shell 退出、通道关闭或前端 `session.close` 后触发。`code` 为退出码，未拿到退出状态时为 `null`。

### session.error

```json
{"event": "session.error", "data": {"id": "s1", "message": "..."}}
```

会话运行期错误（如写入失败）。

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
