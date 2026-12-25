export type EngineEvent = { event: string; data: Record<string, unknown> };

type Pending = {
  resolve: (value: unknown) => void;
  reject: (reason: Error) => void;
};

export type BinaryListener = (channel: number, data: Uint8Array) => void;
export type EventListener = (evt: EngineEvent) => void;

let nextId = 1;

/** 引擎 WebSocket 客户端：JSON-RPC 请求 + 事件 + 二进制帧按 channel 分发 */
export class EngineClient {
  private ws: WebSocket | null = null;
  private pending = new Map<string, Pending>();
  private binary = new Set<BinaryListener>();
  private events = new Set<EventListener>();
  private openWait: Promise<void> | null = null;

  constructor(private readonly port: number) {}

  connect(): Promise<void> {
    if (this.ws && this.ws.readyState <= WebSocket.OPEN) return Promise.resolve();
    this.openWait = new Promise((resolve, reject) => {
      const ws = new WebSocket(`ws://127.0.0.1:${this.port}`);
      ws.binaryType = "arraybuffer";
      ws.onopen = () => {
        this.ws = ws;
        resolve();
      };
      ws.onerror = () => reject(new Error(`无法连接引擎端口 ${this.port}`));
      ws.onclose = () => {
        this.ws = null;
        for (const p of this.pending.values()) p.reject(new Error("连接引擎失败"));
        this.pending.clear();
        this.onCloseHandlers.forEach((h) => h());
      };
      ws.onmessage = (event) => this.handle(event.data);
    });
    return this.openWait;
  }

  private handle(data: unknown): void {
    if (data instanceof ArrayBuffer) {
      const bytes = new Uint8Array(data);
      if (bytes.byteLength < 4) return;
      const view = new DataView(data);
      const channel = view.getUint32(0, false);
      const payload = bytes.subarray(4);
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

  close(): void {
    this.ws?.close();
    this.ws = null;
  }
}

export type OpenSessionParams = {
  id: string;
  host: string;
  port: number;
  username: string;
  auth:
    | { type: "password"; password: string }
    | { type: "key"; privateKeyPath: string; passphrase?: string };
  cols: number;
  rows: number;
};

export type OpenSessionResult = { id: string; channel: number };
