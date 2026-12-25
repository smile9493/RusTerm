import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import type { EngineClient } from "./engine-client";
import type { ConnectionProfile } from "./shared";

export type SessionState = "connecting" | "open" | "closed";

/** 一个标签页对应的终端会话 */
export class SessionView {
  readonly el: HTMLDivElement;
  private term: Terminal;
  private fit = new FitAddon();
  private channel: number | null = null;
  private detachBinary: (() => void) | null = null;
  private observer: ResizeObserver | null = null;
  state: SessionState = "connecting";
  exitCode: number | null = null;

  constructor(
    readonly id: string,
    public profile: ConnectionProfile,
    private client: EngineClient,
    container: HTMLElement,
  ) {
    this.el = document.createElement("div");
    this.el.className = "term-wrap";
    container.appendChild(this.el);

    this.term = new Terminal({
      cursorBlink: true,
      fontSize: 14,
      fontFamily: "Cascadia Mono, Consolas, monospace",
      theme: { background: "#111318", foreground: "#e6e6e6" },
      scrollback: 5000,
    });
    this.term.loadAddon(this.fit);
    // 必须在可见容器里 open，否则 xterm 量到 0 尺寸会渲染出错行
    this.term.open(this.el);
    this.el.hidden = true;

    this.term.onData((data) => this.client.notify("session.write", { id: this.id, data }));
    this.term.onResize(({ cols, rows }) =>
      this.client.notify("session.resize", { id: this.id, cols, rows }),
    );

    this.observer = new ResizeObserver(() => this.fitNow());
    this.observer.observe(this.el);
  }

  fitNow(): void {
    try {
      this.fit.fit();
    } catch {
      // 容器不可见时 fit 会抛错，忽略
    }
  }

  get size(): { cols: number; rows: number } {
    return { cols: this.term.cols, rows: this.term.rows };
  }

  notice(text: string): void {
    this.term.write(`\r\n\x1b[90m${text}\x1b[0m\r\n`);
  }

  attach(channel: number): void {
    this.channel = channel;
    this.state = "open";
    this.detachBinary = this.client.onBinary((chan, data) => {
      if (chan === this.channel) this.term.write(data);
    });
    this.fitNow();
    this.term.focus();
  }

  fail(message: string): void {
    this.term.writeln(`\r\n\x1b[31m连接失败: ${message}\x1b[0m`);
    this.state = "closed";
    this.exitCode = null;
  }

  markClosed(code: number | null): void {
    this.state = "closed";
    this.exitCode = code;
    this.detachBinary?.();
    this.detachBinary = null;
    this.term.write("\r\n\x1b[90m[会话已结束]\x1b[0m\r\n");
  }

  show(): void {
    this.el.hidden = false;
    this.fitNow();
    this.term.focus();
  }

  hide(): void {
    this.el.hidden = true;
  }

  dispose(): void {
    this.detachBinary?.();
    this.observer?.disconnect();
    this.term.dispose();
    this.el.remove();
  }
}
