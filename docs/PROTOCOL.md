# RusTerm 引擎 ↔ 前端协议（v0）

状态：草案（Phase 0）。当前引擎仅实现 `engine.ping`；`session.*` 为 Phase 1 目标。

## 传输

- 引擎启动后在 `127.0.0.1` 上监听**随机端口**的 WebSocket（仅回环，不对外）。
- 端口告知：引擎启动时向 **stdout** 打印一行 JSON（stderr 只打日志）：

```json
{"event":"listening","port":54321}
```

- 一条 WebSocket 连接可承载多个会话（Phase 1 起）。
- **文本帧**：JSON 控制消息（请求/响应/事件）。
- **二进制帧**：PTY 数据流，格式见「二进制帧」。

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
{"id": 1, "error": {"code": -32601, "message": "unknown method: foo"}}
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
| -32600 | 非法请求（缺 method 等） |
| -32601 | 方法不存在 |
| -32602 | 参数错误 |
| -32603 | 引擎内部错误 |

## 方法（v0）

| 方法 | 方向 | 说明 |
|---|---|---|
| `engine.ping` | C→E | 存活检测，返回 `{protocol, version}`（已实现） |
| `session.open` | C→E | 发起 SSH 连接并打开 PTY 会话（Phase 1） |
| `session.write` | C→E | 向会话写入数据（小数据；大数据用二进制帧） |
| `session.resize` | C→E | 调整 PTY 尺寸 `{id, cols, rows}` |
| `session.close` | C→E | 主动关闭会话 |
| `hostkey.respond` | C→E | 回应主机密钥确认 `{id, accept}` |

### session.open 参数（Phase 1）

```json
{
  "id": "s1",
  "host": "192.168.2.10",
  "port": 22,
  "username": "root",
  "auth": {"type": "password", "password": "..."},
  "cols": 120,
  "rows": 32
}
```

`auth.type`：`password` | `key`（`privateKey` + 可选 `passphrase`）。
`id` 由前端指定，会话内唯一；同一连接内不得重复。

### 事件（Phase 1）

| 事件 | data | 说明 |
|---|---|---|
| `session.opened` | `{id}` | 认证完成、PTY 已开 |
| `session.data` | `{id, data}` | 小数据文本帧；大数据走二进制帧 |
| `session.exit` | `{id, code}` | 远端 shell 退出 / 通道关闭 |
| `session.error` | `{id, message}` | 连接/认证/通道错误 |
| `hostkey.verify` | `{id, host, fingerprint}` | 未知主机密钥，需 `hostkey.respond` |

主机密钥流程：遇到未知/变更的 host key 时，引擎不自动接受，先发 `hostkey.verify`，等待前端 `hostkey.respond {id, accept}` 后再继续或断开。

## 二进制帧（Phase 1）

方向双向。格式：

```
+------------------+------------------+
| session id (4B)  | payload (N B)    |
+------------------+------------------+
```

- session id：大端 u32，由引擎为每个会话分配并在 `session.opened` 中给出（与前端字符串 id 的映射由引擎维护）。
- payload：PTY 原始字节（输入或输出）。
- 文本帧 `session.data` 仅用于极小数据；正常输出统一走二进制帧。

## 版本

- `PROTOCOL_VERSION = 1`（v0 草案期，引擎 `engine.ping` 返回 `protocol: 1`）。
- 不兼容变更时递增并更新本文档。
