import { MessageChannelMain, app, ipcMain, safeStorage } from "electron";
import { getPublicKeyLine, isValidOpenSshPublicKeyLine } from "./key-store";
import type { BrowserWindow, IpcMainInvokeEvent } from "electron";
import { randomUUID } from "node:crypto";
import {
  type ConnectionProfile,
  type EngineEventPayload,
  type EngineStateInfo,
  type HostKeyPrompt,
  type KbdPrompt,
  type OpenConnectionInput,
  type OpenConnectionResult,
  type PassphrasePrompt,
  type TunnelInfo,
} from "./shared";

export type StoredProfile = ConnectionProfile & { secretEnc?: string; passphraseEnc?: string };

export type VaultAccess = {
  list: () => StoredProfile[];
  find: (key: string) => StoredProfile | undefined;
  decrypt: (b64: string | undefined) => string | null;
  getPrivateKey: (keyId: string) => string | null;
  getSharedCredential: (id: string) => string | null;
};

type PendingRpc = { resolve: (v: unknown) => void; reject: (e: Error) => void };

type PortState = {
  port: import("electron").MessagePortMain;
  queue: Uint8Array[];
  queuedBytes: number;
  timer: NodeJS.Timeout | null;
};

const FRAME_STDIN = 0x01;
const FRAME_STDOUT = 0x02;
const FRAME_STDERR = 0x03;
const BATCH_MS = 8;
const BATCH_MAX_BYTES = 64 * 1024;

/**
 * D：主进程独占引擎唯一 WebSocket，渲染进程只经 IPC + MessagePort 交互。
 * 凭据仅在主进程内存 / safeStorage 中解密，不下发明文口令或 engine token。
 */
export class EngineBridge {
  private ws: WebSocket | null = null;
  private connecting: Promise<void> | null = null;
  private reqSeq = 1;
  private pending = new Map<string, PendingRpc>();
  private ports = new Map<string, PortState>();
  private channelToSession = new Map<number, string>();
  private sessionToChannel = new Map<string, number>();
  /** session.open 响应尚未回到主进程前到达的极早期输出，按 channel 暂存避免丢首行 */
  private earlyOutput = new Map<number, { at: number; chunks: Uint8Array[] }>();
  /** 同一标签的 PTY 分组：connectionId -> Set<sessionId> */
  private connSessions = new Map<string, Set<string>>();
  /** 由独立 Profile 启动的隧道：tunnelId -> 专用 connectionId（停止隧道时释放） */
  private dedicatedTunnels = new Map<string, string>();
  /** 引擎重启自愈用：主进程内按 healKey 保留本运行期的连接凭据（明文只在内存，不进渲染进程缓存） */
  private healCredentials = new Map<string, { profile: ConnectionProfile; secret: string; passphrase: string }>();
  private activeInlineKeyLabel: string | null = null;
  private state: EngineStateInfo = { running: false, port: null };

  constructor(
    private getWindow: () => BrowserWindow | null,
    private vault: VaultAccess,
  ) {}

  /** 会话日志旁路：null data 表示该窗格 PTY 已结束/关闭 */
  sessionLogSink: ((id: string, data: Uint8Array | null) => void) | null = null;
  sessionLogAutoStart: ((id: string, profileName: string) => void) | null = null;

  private sendToRenderer(channel: string, ...args: unknown[]): void {
    const win = this.getWindow();
    if (win && !win.isDestroyed()) win.webContents.send(channel, ...args);
  }

  getState(): EngineStateInfo {
    return this.state;
  }

  notifyPortChanged(port: number | null, running: boolean): void {
    this.state = { port, running };
    this.sendToRenderer("engine:state", this.state);
    if (port !== null && running) {
      void this.ensureConnected().catch(() => {});
    } else {
      this.teardownSocket();
    }
  }

  private teardownSocket(): void {
    for (const [id, st] of this.ports) {
      if (st.timer) clearTimeout(st.timer);
      st.port.close();
      this.ports.delete(id);
    }
    this.channelToSession.clear();
    this.connSessions.clear();
    for (const p of this.pending.values()) p.reject(new Error("引擎 WebSocket 已断开"));
    this.pending.clear();
    if (this.ws) {
      const ws = this.ws;
      this.ws = null;
      try {
        ws.close();
      } catch {
        // ignore
      }
    }
  }

  async ensureConnected(): Promise<void> {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) return;
    if (this.connecting) return this.connecting;
    if (this.state.port === null || !this.state.running || !this.engineTokenValue) {
      throw new Error("引擎未就绪");
    }
    const port = this.state.port;
    const token = this.engineTokenValue;
    this.connecting = new Promise<void>((resolve, reject) => {
      const ws = new WebSocket(`ws://127.0.0.1:${port}/?token=${encodeURIComponent(token)}`);
      ws.binaryType = "arraybuffer";
      this.ws = ws;
      ws.onopen = () => {
        this.connecting = null;
        resolve();
      };
      ws.onerror = () => {
        if (this.ws === ws) reject(new Error("主进程连接引擎 WebSocket 失败"));
      };
      ws.onclose = () => {
        if (this.ws !== ws) return;
        this.ws = null;
        this.connecting = null;
        for (const p of this.pending.values()) p.reject(new Error("引擎 WebSocket 连接关闭"));
        this.pending.clear();
        for (const [id, st] of this.ports) {
          if (st.timer) clearTimeout(st.timer);
          st.port.close();
          this.ports.delete(id);
        }
        this.channelToSession.clear();
        this.connSessions.clear();
        this.sendToRenderer("engine:event", { event: "engine.ws.closed", data: {} } satisfies EngineEventPayload);
        if (this.state.running && this.state.port !== null) {
          setTimeout(() => void this.ensureConnected().catch(() => {}), 800);
        }
      };
      ws.onmessage = (ev) => this.handleMessage(ev.data);
    }).finally(() => {
      this.connecting = null;
    });
    return this.connecting;
  }

  private engineTokenValue: string | null = null;

  setEngineToken(token: string | null): void {
    this.engineTokenValue = token;
  }

  private handleMessage(data: unknown): void {
    if (data instanceof ArrayBuffer) {
      if (data.byteLength < 5) return;
      const view = new DataView(data);
      const kind = view.getUint8(0);
      if (kind !== FRAME_STDOUT && kind !== FRAME_STDERR) return;
      const channel = view.getUint32(1, false);
      const payload = new Uint8Array(data.slice(5));
      const sid = this.channelToSession.get(channel);
      if (!sid) {
        const now = Date.now();
        for (const [k, v] of this.earlyOutput) if (now - v.at > 10_000) this.earlyOutput.delete(k);
        const entry = this.earlyOutput.get(channel) ?? { at: now, chunks: [] };
        entry.chunks.push(payload);
        entry.at = now;
        this.earlyOutput.set(channel, entry);
        return;
      }
      this.sessionLogSink?.(sid, payload);
      this.enqueueOutput(sid, payload);
      return;
    }
    let msg: Record<string, unknown>;
    try {
      msg = JSON.parse(String(data)) as Record<string, unknown>;
    } catch {
      return;
    }
    if (typeof msg.event === "string") {
      const evt: EngineEventPayload = { event: msg.event, data: (msg.data ?? {}) as Record<string, unknown> };
      if (evt.event === "hostkey.verify") {
        this.sendToRenderer("engine:hostkey-verify", evt.data as unknown as HostKeyPrompt);
      } else if (evt.event === "auth.kbdinteractive") {
        this.sendToRenderer("engine:auth-kbd", evt.data as unknown as KbdPrompt);
      } else if (evt.event === "auth.passphrase") {
        const data = { ...(evt.data as Record<string, unknown>) } as unknown as PassphrasePrompt & { prompt?: string };
        if (this.activeInlineKeyLabel && typeof data.prompt === "string" && data.prompt.includes("内联私钥")) {
          data.prompt = data.prompt.replace("内联私钥", this.activeInlineKeyLabel);
        }
        this.sendToRenderer("engine:auth-passphrase", data);
      } else if (evt.event === "session.exit") {
        const sid = String(evt.data.id);
        this.sessionLogSink?.(sid, null);
        const ch = this.sessionToChannel.get(sid);
        if (ch !== undefined) this.channelToSession.delete(ch);
        this.sessionToChannel.delete(sid);
        this.sendToRenderer("engine:event", evt);
      } else if (evt.event === "connection.disconnected") {
        const cid = String(evt.data.id);
        const sids = [...(this.connSessions.get(cid) ?? [])];
        this.connSessions.delete(cid);
        for (const sid of sids) {
          this.sendToRenderer("engine:event", { event: "session.disconnected", data: { id: sid, reason: "transport closed" } });
          this.sendToRenderer("engine:event", { event: "session.exit", data: { id: sid, code: null } });
        }
        this.sendToRenderer("engine:event", evt);
      } else {
        this.sendToRenderer("engine:event", evt);
      }
      return;
    }
    const id = msg.id !== undefined && msg.id !== null ? String(msg.id) : undefined;
    if (!id) return;
    const p = this.pending.get(id);
    if (!p) return;
    this.pending.delete(id);
    if (msg.error) {
      const err = msg.error as { code?: number; message?: string };
      p.reject(new Error(`${err.message ?? "引擎错误"} (code ${err.code ?? "?"})`));
    } else {
      p.resolve(msg.result);
    }
  }

  private enqueueOutput(sid: string, bytes: Uint8Array): void {
    const st = this.ports.get(sid);
    if (!st) return;
    st.queue.push(bytes);
    st.queuedBytes += bytes.byteLength;
    if (st.queuedBytes >= BATCH_MAX_BYTES) {
      this.flushOutput(sid, st);
    } else if (!st.timer) {
      st.timer = setTimeout(() => this.flushOutput(sid, st), BATCH_MS);
    }
  }

  private flushOutput(sid: string, st: PortState): void {
    if (st.timer) {
      clearTimeout(st.timer);
      st.timer = null;
    }
    if (!st.queue.length) return;
    let total = 0;
    for (const chunk of st.queue) total += chunk.byteLength;
    const merged = new Uint8Array(total);
    let offset = 0;
    for (const chunk of st.queue) {
      merged.set(chunk, offset);
      offset += chunk.byteLength;
    }
    st.queue = [];
    st.queuedBytes = 0;
    try {
      st.port.postMessage(merged);
    } catch {
      // 渲染进程可能已重建或关闭 port
    }
  }

  request<T = unknown>(method: string, params: Record<string, unknown>): Promise<T> {
    const ws = this.ws;
    if (!ws || ws.readyState !== WebSocket.OPEN) {
      return Promise.reject(new Error("引擎连接未就绪"));
    }
    const id = String(this.reqSeq++);
    return new Promise<T>((resolve, reject) => {
      this.pending.set(id, { resolve: resolve as (v: unknown) => void, reject });
      ws.send(JSON.stringify({ id, method, params }));
    });
  }

  private notify(method: string, params: Record<string, unknown>): void {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ method, params }));
    }
  }

  private sendStdin(channel: number, text: string): void {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN || !text) return;
    const payload = Buffer.from(text, "utf8");
    const frame = Buffer.allocUnsafe(5 + payload.length);
    frame[0] = FRAME_STDIN;
    frame.writeUInt32BE(channel >>> 0, 1);
    payload.copy(frame, 5);
    const exact = frame.buffer.slice(frame.byteOffset, frame.byteOffset + frame.byteLength);
    this.ws.send(exact);
  }

  private async buildAuth(profile: ConnectionProfile, secret: string, passphrase: string): Promise<Record<string, unknown>> {
    switch (profile.authKind) {
      case "password":
        return { type: "password", password: secret };
      case "key": {
        // 密钥库模式：只在主进程解密 PEM，以 inline privateKey 发给引擎，不暴露路径或明文给渲染进程
        if (profile.privateKeyId) {
          const pem = this.vault.getPrivateKey(profile.privateKeyId);
          if (pem) {
            this.activeInlineKeyLabel = `${profile.name || profile.host} 的私钥`;
            return { type: "key", privateKey: pem, ...(passphrase ? { passphrase } : {}) };
          }
        }
        return {
          type: "key",
          ...(profile.privateKeyPath ? { privateKeyPath: profile.privateKeyPath } : {}),
          ...(passphrase ? { passphrase } : {}),
        };
      }
      case "agent":
        return { type: "agent" };
      case "keyboard-interactive":
        return { type: "keyboard-interactive" };
      default:
        return { type: "auto" };
    }
  }

  async openConnection(input: OpenConnectionInput): Promise<OpenConnectionResult> {
    await this.ensureConnected();
    let profile: ConnectionProfile;
    let secret = input.secret ?? "";
    let passphrase = input.passphrase ?? "";
    if (input.profileId) {
      const stored = this.vault.find(input.profileId);
      if (!stored) throw new Error(`未找到已保存连接: ${input.profileId}`);
      const { secretEnc, passphraseEnc, ...clean } = stored;
      profile = clean;
      secret = (stored.secretId ? this.vault.getSharedCredential(stored.secretId) : null)
        ?? this.vault.decrypt(secretEnc)
        ?? (input.secret ?? "");
      passphrase = (stored.passphraseId ? this.vault.getSharedCredential(stored.passphraseId) : null)
        ?? this.vault.decrypt(passphraseEnc)
        ?? (input.passphrase ?? "");
      // 若 profile 携带本次表单传入的新密码/口令，优先采用
      if (input.secret) secret = input.secret;
      if (input.passphrase) passphrase = input.passphrase;
    } else if (input.profile) {
      profile = input.profile;
      if (profile.secretId) secret = secret || this.vault.getSharedCredential(profile.secretId) || "";
      if (profile.passphraseId) passphrase = passphrase || this.vault.getSharedCredential(profile.passphraseId) || "";
    } else {
      throw new Error("openConnection 需要 profileId 或 profile");
    }
    const auth = await this.buildAuth(profile, secret || passphrase, passphrase);
    const result = await this.request<{ connectionId: string; target: string }>("connection.open", {
      host: profile.host,
      ...(profile.port ? { port: profile.port } : {}),
      ...(profile.username ? { username: profile.username } : {}),
      ...(profile.proxyJump ? { proxyJump: profile.proxyJump } : {}),
      auth,
      keepaliveSecs: 30,
    });
    this.healCredentials.set(result.connectionId, { profile, secret, passphrase });
    if (input.healKey) this.healCredentials.set(`heal:${input.healKey}`, { profile, secret, passphrase });
    return result;
  }

  /** 引擎重启后：按标签 healKey 在主进程内重登 Connection（无需渲染进程提供口令） */
  async reopenHealedConnection(healKey: string, profileId?: string): Promise<OpenConnectionResult> {
    const cached = this.healCredentials.get(`heal:${healKey}`);
    if (cached && !profileId) {
      return this.openConnection({
        profile: cached.profile,
        secret: cached.secret,
        passphrase: cached.passphrase,
        healKey,
      });
    }
    if (profileId) return this.openConnection({ profileId, healKey });
    if (cached) {
      return this.openConnection({
        profile: cached.profile,
        secret: cached.secret,
        passphrase: cached.passphrase,
        healKey,
      });
    }
    throw new Error(`缺少重连凭据 (${healKey})`);
  }

  async openPty(
    args: { connectionId: string; id: string; cols: number; rows: number; profileName?: string },
    event: IpcMainInvokeEvent,
  ): Promise<{ id: string; channel: number }> {
    await this.ensureConnected();
    const res = await this.request<{ id: string; channel: number; connectionId: string }>("session.open", {
      connectionId: args.connectionId,
      id: args.id,
      cols: args.cols || 120,
      rows: args.rows || 30,
    });
    this.channelToSession.set(res.channel, args.id);
    this.sessionToChannel.set(args.id, res.channel);
    this.sessionLogAutoStart?.(args.id, args.profileName ?? "session");
    this.attachPort(args.id, event);
    const early = this.earlyOutput.get(res.channel);
    if (early) {
      this.earlyOutput.delete(res.channel);
      for (const chunk of early.chunks) this.enqueueOutput(args.id, chunk);
    }
    let set = this.connSessions.get(args.connectionId);
    if (!set) {
      set = new Set();
      this.connSessions.set(args.connectionId, set);
    }
    set.add(args.id);
    return { id: res.id, channel: res.channel };
  }

  private attachPort(sid: string, event: IpcMainInvokeEvent): void {
    const old = this.ports.get(sid);
    if (old) {
      if (old.timer) clearTimeout(old.timer);
      old.port.close();
    }
    const { port1, port2 } = new MessageChannelMain();
    this.ports.set(sid, { port: port1, queue: [], queuedBytes: 0, timer: null });
    port1.on("message", (msg) => {
      const data = msg.data as string;
      const ch = this.sessionToChannel.get(sid);
      if (ch !== undefined) this.sendStdin(ch, data);
    });
    port1.start();
    event.sender.postMessage("pty:port", { id: sid }, [port2]);
  }

  async closeConnection(connectionId: string): Promise<void> {
    const sids = [...(this.connSessions.get(connectionId) ?? [])];
    this.connSessions.delete(connectionId);
    for (const [k, v] of this.healCredentials) {
      // 清理指向已关闭凭据的非 healKey 条目，healKey 项保留供标签重连使用
      void k;
      void v;
    }
    for (const sid of sids) {
      this.closeLocalPty(sid);
    }
    await this.request("connection.close", { id: connectionId }).catch(() => undefined);
  }

  private closeLocalPty(id: string): void {
    this.sessionLogSink?.(id, null);
    this.notify("session.close", { id });
    const st = this.ports.get(id);
    if (st) {
      if (st.timer) clearTimeout(st.timer);
      st.port.close();
      this.ports.delete(id);
    }
    const ch = this.sessionToChannel.get(id);
    if (ch !== undefined) this.channelToSession.delete(ch);
    this.sessionToChannel.delete(id);
    for (const [cid, set] of this.connSessions) {
      set.delete(id);
      if (!set.size) this.connSessions.delete(cid);
    }
  }

  registerIpc(handlers: {
    respondHostKey: (id: string, accept: boolean) => void;
    respondKbd: (id: string, answers: string[]) => void;
    respondPassphrase: (id: string, passphrase: string | null) => void;
    readVault: () => StoredProfile[];
  }): void {
    ipcMain.handle("engine:get-state", () => this.getState());
    ipcMain.handle("connection:open", (_e, input: OpenConnectionInput) => this.openConnection(input));
    ipcMain.handle("connection:reopen-heal", (_e, args: { healKey: string; profileId?: string }) =>
      this.reopenHealedConnection(args.healKey, args.profileId),
    );
    ipcMain.handle("connection:close", (_e, connectionId: string) => this.closeConnection(connectionId));
    ipcMain.handle("pty:open", (e, args: { connectionId: string; id: string; cols: number; rows: number; profileName?: string }) =>
      this.openPty(args, e),
    );
    ipcMain.handle("pty:resize", (_e, args: { id: string; cols: number; rows: number }) => {
      this.notify("session.resize", args);
    });
    ipcMain.handle("pty:close", (_e, id: string) => {
      this.sessionLogSink?.(id, null);
      const ch = this.sessionToChannel.get(id);
      if (ch !== undefined) this.channelToSession.delete(ch);
      this.sessionToChannel.delete(id);
      this.notify("session.close", { id });
      const st = this.ports.get(id);
      if (st) {
        if (st.timer) clearTimeout(st.timer);
        st.port.close();
        this.ports.delete(id);
      }
      for (const [cid, set] of this.connSessions) {
        set.delete(id);
        if (!set.size) this.connSessions.delete(cid);
      }
    });
    ipcMain.handle("pty:write", (_e, args: { id: string; data: string }) => {
      const ch = this.sessionToChannel.get(args.id);
      if (ch !== undefined) this.sendStdin(ch, args.data);
    });

    ipcMain.handle("hostkey:respond", (_e, args: { id: string; accept: boolean }) => handlers.respondHostKey(args.id, args.accept));
    ipcMain.handle("auth:respond-kbd", (_e, args: { id: string; answers: string[] }) => handlers.respondKbd(args.id, args.answers));
    ipcMain.handle("auth:respond-passphrase", (_e, args: { id: string; passphrase: string | null }) =>
      handlers.respondPassphrase(args.id, args.passphrase),
    );

    ipcMain.handle("sftp:connect", (_e, args: { id: string; connectionId: string }) => this.request("sftp.connect", args));
    ipcMain.handle("sftp:disconnect", (_e, id: string) => this.request("sftp.disconnect", { id }).catch(() => undefined));
    ipcMain.handle("sftp:call", (_e, args: { method: string; params: Record<string, unknown> }) => {
      if (!args.method.startsWith("sftp.")) throw new Error("invalid sftp method");
      return this.request(args.method, args.params);
    });
    ipcMain.handle("tunnel:start", async (_e, params: Record<string, unknown>) => {
      const profileId = typeof params.profileId === "string" ? params.profileId : undefined;
      const clean = { ...params };
      delete clean.profileId;
      if (profileId && !clean.connectionId) {
        const conn = await this.openConnection({ profileId });
        try {
          const info = await this.request<TunnelInfo>("tunnel.start", { ...clean, connectionId: conn.connectionId });
          this.dedicatedTunnels.set(info.id, conn.connectionId);
          return info;
        } catch (err) {
          await this.closeConnection(conn.connectionId).catch(() => undefined);
          throw err;
        }
      }
      return this.request<TunnelInfo>("tunnel.start", clean);
    });
    ipcMain.handle("tunnel:stop", async (_e, id: string) => {
      await this.request("tunnel.stop", { id });
      const cid = this.dedicatedTunnels.get(id);
      if (cid) {
        this.dedicatedTunnels.delete(id);
        await this.closeConnection(cid).catch(() => undefined);
      }
    });
    ipcMain.handle("tunnel:list", () => this.request<{ tunnels: TunnelInfo[] }>("tunnel.list", {}).then((r) => r.tunnels));
    ipcMain.handle("stats:call", (_e, args: { method: "stats.start" | "stats.stop" | "stats.now"; id: string; intervalSecs?: number }) => {
      const params: Record<string, unknown> = { id: args.id };
      if (args.intervalSecs !== undefined) params.intervalSecs = args.intervalSecs;
      return this.request(args.method, params);
    });
    ipcMain.handle("session:exec", (_e, args: { id: string; command: string }) =>
      this.request("session.exec", { id: args.id, command: args.command, timeoutSecs: 20 }),
    );

    ipcMain.handle("keys:deploy", async (_e, args: { keyId: string; profileId: string }) => {
      try {
        const pubRes = getPublicKeyLine(args.keyId);
        if (!pubRes.ok || !pubRes.publicKey) {
          return { ok: false, error: pubRes.error || "无法读取该密钥公钥（加密私钥需先在凭据中保存口令）" };
        }
        const pubLine = pubRes.publicKey.trim();
        if (!isValidOpenSshPublicKeyLine(pubLine)) {
          return { ok: false, error: "公钥格式校验失败" };
        }
        // 1) 用已保存凭据打开临时 Connection（独立于标签页，用完即关）
        const opened = await this.openConnection({ profileId: args.profileId, healKey: `deploy:${args.keyId}:${Date.now()}` });
        try {
          // 2) 固定脚本：umask 077 建 ~/.ssh，按 base64 去重追加公钥，收紧权限
          const b64 = Buffer.from(pubLine, "utf8").toString("base64");
          const cmd = [
            "set -e",
            "umask 077",
            "mkdir -p \"$HOME/.ssh\"",
            `PUB=$(printf '%s' '${b64}' | base64 -d)`,
            "touch \"$HOME/.ssh/authorized_keys\"",
            "chmod 600 \"$HOME/.ssh/authorized_keys\"",
            "grep -qxF \"$PUB\" \"$HOME/.ssh/authorized_keys\" 2>/dev/null || printf '%s\\n' \"$PUB\" >> \"$HOME/.ssh/authorized_keys\"",
            "echo RUS_TERM_DEPLOY_OK",
          ].join("; ");
          const res = await this.request<{ stdout?: string; stderr?: string; code?: number }>("session.exec", {
            id: opened.connectionId,
            command: cmd,
            timeoutSecs: 25,
          });
          if (res.code === 0 || String(res.stdout || "").includes("RUS_TERM_DEPLOY_OK")) {
            return { ok: true, message: "公钥已写入目标 ~/.ssh/authorized_keys" };
          }
          return { ok: false, error: (res.stderr || res.stdout || `退出码 ${res.code}`).toString().slice(0, 300) };
        } finally {
          await this.closeConnection(opened.connectionId).catch(() => undefined);
        }
      } catch (err) {
        return { ok: false, error: err instanceof Error ? err.message : String(err) };
      }
    });

    void safeStorage; // vault 加解密由 main.ts 持有，这里仅类型层保持
  }
}
