export type EngineEvent = { event: string; data: Record<string, unknown> };

type Pending = {
  resolve: (value: unknown) => void;
  reject: (reason: Error) => void;
};

export type BinaryListener = (channel: number, data: Uint8Array) => void;
export type EventListener = (evt: EngineEvent) => void;

/** 二进制帧类型，与引擎侧 session.rs 一致；0x04..0xFF 保留 */
export const FRAME_STDIN = 0x01;
export const FRAME_STDOUT = 0x02;
export const FRAME_STDERR = 0x03;

/** 构造前端 → 引擎的键盘输入二进制帧：[0x01][channel u32 BE][UTF-8 payload] */
export function encodeStdinFrame(channel: number, data: string): Uint8Array {
  const payload = new TextEncoder().encode(data);
  const frame = new Uint8Array(5 + payload.length);
  frame[0] = FRAME_STDIN;
  new DataView(frame.buffer).setUint32(1, channel, false);
  frame.set(payload, 5);
  return frame;
}

let nextId = 1;

/** 引擎 WebSocket 客户端：JSON-RPC 请求 + 事件 + 二进制帧按 channel 分发 */
export class EngineClient {
  private ws: WebSocket | null = null;
  private pending = new Map<string, Pending>();
  private binary = new Set<BinaryListener>();
  private events = new Set<EventListener>();
  private connectWait: Promise<void> | null = null;

  constructor(private readonly port: number) {}

  /** 令牌由主进程注入引擎，渲染进程通过 preload 桥取回；浏览器 WebSocket 不能带自定义头，故走 query */
  private async resolveToken(): Promise<string> {
    const bridge = (
      window as unknown as { rusTerm?: { getEngineToken?: () => Promise<string | null> } }
    ).rusTerm;
    return (await bridge?.getEngineToken?.()) ?? "";
  }

  async connect(): Promise<void> {
    // 主进程重启引擎会换 token；每次真正建连都重新向主进程取，避免沿用旧令牌。
    if (this.ws && this.ws.readyState === WebSocket.OPEN) return;
    if (this.ws && this.ws.readyState === WebSocket.CONNECTING && this.connectWait) {
      return this.connectWait;
    }
    if (this.ws && this.ws.readyState !== WebSocket.CLOSED) {
      this.ws.close();
      this.ws = null;
    }

    const token = await this.resolveToken();
    this.connectWait = new Promise<void>((resolve, reject) => {
      const ws = new WebSocket(`ws://127.0.0.1:${this.port}/?token=${encodeURIComponent(token)}`);
      this.ws = ws;
      ws.binaryType = "arraybuffer";
      ws.onopen = () => {
        this.ws = ws;
        resolve();
      };
      ws.onerror = () => reject(new Error(`无法连接引擎端口 ${this.port}（令牌无效或引擎未启动）`));
      ws.onclose = () => {
        if (this.ws === ws) this.ws = null;
        for (const p of this.pending.values()) p.reject(new Error("连接引擎失败"));
        this.pending.clear();
        this.onCloseHandlers.forEach((h) => h());
      };
      ws.onmessage = (event) => this.handle(event.data);
    }).finally(() => {
      this.connectWait = null;
    });
    return this.connectWait;
  }

  private handle(data: unknown): void {
    if (data instanceof ArrayBuffer) {
      // 帧头 5 字节：[u8 类型][u32 通道 BE]；stdout 与 stderr 都送进终端
      if (data.byteLength < 5) return;
      const view = new DataView(data);
      const kind = view.getUint8(0);
      if (kind !== FRAME_STDOUT && kind !== FRAME_STDERR) return;
      const channel = view.getUint32(1, false);
      const payload = new Uint8Array(data, 5);
      if (payload.byteLength === 0) return;
      this.binary.forEach((listener) => listener(channel, payload));
      return;
    }

    let msg: Record<string, unknown>;
    try {
      msg = JSON.parse(String(data)) as Record<string, unknown>;
    } catch {
      return;
    }

    if (typeof msg.event === "string") {
      const evt = { event: msg.event, data: (msg.data ?? {}) } as EngineEvent;
      this.events.forEach((listener) => listener(evt));
      return;
    }

    const id = msg.id;
    if (id === undefined) return;
    const key = String(id);
    const pending = this.pending.get(key);
    if (!pending) return;
    this.pending.delete(key);
    if (msg.error) {
      const err = msg.error as { code?: number; message?: string };
      pending.reject(new Error(`${err.message ?? "引擎错误"} (code ${err.code ?? "?"})`));
    } else {
      pending.resolve(msg.result);
    }
  }

  request<T = unknown>(method: string, params: Record<string, unknown>): Promise<T> {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      return Promise.reject(new Error("引擎连接未就绪"));
    }
    const id = nextId++;
    return new Promise<T>((resolve, reject) => {
      this.pending.set(String(id), { resolve: resolve as (v: unknown) => void, reject });
      this.ws!.send(JSON.stringify({ id, method, params }));
    });
  }

  /** 高频且不关心回执的调用（键盘输入、resize）不带 id，避免每键一次响应 */
  notify(method: string, params: Record<string, unknown>): void {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) return;
    this.ws.send(JSON.stringify({ method, params }));
  }

  sendBinary(frame: Uint8Array): void {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) return;
    this.ws.send(frame);
  }

  onBinary(listener: BinaryListener): () => void {
    this.binary.add(listener);
    return () => this.binary.delete(listener);
  }

  onEvent(listener: EventListener): () => void {
    this.events.add(listener);
    return () => this.events.delete(listener);
  }

  private onCloseHandlers: Set<() => void> = new Set();

  onClose(handler: () => void): () => void {
    this.onCloseHandlers.add(handler);
    return () => this.onCloseHandlers.delete(handler);
  }

  get connected(): boolean {
    return this.ws?.readyState === WebSocket.OPEN;
  }

  get listenPort(): number {
    return this.port;
  }

  close(): void {
    const ws = this.ws;
    this.ws = null;
    ws?.close();
  }
}

export type OpenSessionParams = {
  id: string;
  host: string;
  port?: number;
  username?: string;
  auth?:
    | { type: "password"; password: string }
    | { type: "key"; privateKeyPath?: string; privateKey?: string; passphrase?: string }
    | { type: "agent"; fingerprint?: string }
    | { type: "keyboard-interactive" }
    | { type: "auto" };
  useSshConfig?: boolean;
  keepaliveSecs?: number;
  proxyJump?: string;
  cols: number;
  rows: number;
};

export type OpenSessionResult = { id: string; channel: number; target?: string };
