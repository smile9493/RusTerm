import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import type { EngineClient } from "./engine-client";
import type { ConnectionProfile } from "./shared";

export type SessionState = "connecting" | "open" | "closed";

const TERM_THEME_LIGHT = {
  background: "#f3f3f3",
  foreground: "#1b1c22",
  cursor: "#0067c0",
  cursorAccent: "#f3f3f3",
  selectionBackground: "#c5ddf2",
  black: "#1b1c22",
  red: "#c42b1c",
  green: "#1f9d55",
  yellow: "#c27a00",
  blue: "#0067c0",
  magenta: "#6a52ec",
  cyan: "#0a8bbd",
  white: "#5b5f6d",
  brightBlack: "#8e92a0",
  brightRed: "#d4655a",
  brightGreen: "#3d9140",
  brightYellow: "#a36b00",
  brightBlue: "#1975c5",
  brightMagenta: "#7b68ee",
  brightCyan: "#0a8bbd",
  brightWhite: "#1b1c22",
};

const TERM_THEME_DARK = {
  background: "#202020",
  foreground: "#f1f2f6",
  cursor: "#4cc2ff",
  cursorAccent: "#202020",
  selectionBackground: "#1d4a66",
  black: "#2b2b2b",
  red: "#ff6a5c",
  green: "#4fd18b",
  yellow: "#f4b446",
  blue: "#4cc2ff",
  magenta: "#9b8cff",
  cyan: "#46cff4",
  white: "#a9adbb",
  brightBlack: "#6f7384",
  brightRed: "#ff8b80",
  brightGreen: "#93dd8f",
  brightYellow: "#f4b446",
  brightBlue: "#6ccdff",
  brightMagenta: "#b3a6ff",
  brightCyan: "#46cff4",
  brightWhite: "#f1f2f6",
};

function currentTermTheme() {
  return window.matchMedia("(prefers-color-scheme: dark)").matches ? TERM_THEME_DARK : TERM_THEME_LIGHT;
}

/** 一个标签页对应的终端会话 */
export class SessionView {
  readonly el: HTMLDivElement;
  private term: Terminal;
  private fit = new FitAddon();
  private channel: number | null = null;
  private detachBinary: (() => void) | null = null;
  private observer: ResizeObserver | null = null;
  private themeMedia = window.matchMedia("(prefers-color-scheme: dark)");
  private onThemeChange = (): void => {
    this.term.options.theme = currentTermTheme();
  };
  private mask: HTMLDivElement;
  private maskText: HTMLParagraphElement;
  private retryBtn: HTMLButtonElement;
  state: SessionState = "connecting";
  exitCode: number | null = null;
  onRetry: (() => void) | null = null;
  onCloseRequest: (() => void) | null = null;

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
      fontSize: 13,
      fontFamily: "Cascadia Mono, Cascadia Code, Consolas, monospace",
      theme: currentTermTheme(),
      scrollback: 5000,
      allowProposedApi: false,
    });
    this.term.loadAddon(this.fit);
    // 必须在可见容器里 open，否则 xterm 量到 0 尺寸会渲染出错行
    this.term.open(this.el);

    this.mask = document.createElement("div");
    this.mask.className = "session-mask";
    const card = document.createElement("div");
    card.className = "session-card";
    this.maskText = document.createElement("p");
    this.maskText.textContent = "正在连接 ...";
    const actions = document.createElement("div");
    actions.className = "dialog-actions";
    this.retryBtn = document.createElement("button");
    this.retryBtn.type = "button";
    this.retryBtn.className = "primary";
    this.retryBtn.textContent = "重新连接";
    this.retryBtn.hidden = true;
    this.retryBtn.onclick = () => this.onRetry?.();
    const closeBtn = document.createElement("button");
    closeBtn.type = "button";
    closeBtn.textContent = "关闭";
    closeBtn.onclick = () => this.onCloseRequest?.();
    actions.append(this.retryBtn, closeBtn);
    card.append(this.maskText, actions);
    this.mask.append(card);
    this.el.append(this.mask);

    this.el.hidden = true;

    this.term.onData((data) => this.client.notify("session.write", { id: this.id, data }));
    this.term.onResize(({ cols, rows }) =>
      this.client.notify("session.resize", { id: this.id, cols, rows }),
    );

    this.observer = new ResizeObserver(() => this.fitNow());
    this.observer.observe(this.el);
    this.themeMedia.addEventListener("change", this.onThemeChange);
    void document.fonts.ready.then(() => this.fitNow());
  }

  fitNow(): void {
    if (this.el.hidden) return;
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
    this.detachBinary?.();
    this.channel = channel;
    this.state = "open";
    this.mask.hidden = true;
    this.detachBinary = this.client.onBinary((chan, data) => {
      if (chan === this.channel) this.term.write(data);
    });
    this.fitNow();
    this.focus();
  }

  /** 引擎重启后换上新的 WS 客户端，保留当前 xterm 与回滚内容 */
  setClient(client: EngineClient): void {
    this.detachBinary?.();
    this.detachBinary = null;
    this.channel = null;
    this.client = client;
  }

  prepareEngineRestart(notice: string): void {
    this.detachBinary?.();
    this.detachBinary = null;
    this.channel = null;
    this.state = "connecting";
    this.mask.hidden = true;
    this.notice(notice);
  }

  markEngineLost(): void {
    this.detachBinary?.();
    this.detachBinary = null;
    this.channel = null;
    this.state = "closed";
    this.exitCode = null;
    this.showMask("与引擎断开，等待重新连接", true);
  }

  awaitCredentials(): void {
    this.detachBinary?.();
    this.detachBinary = null;
    this.channel = null;
    this.state = "closed";
    this.exitCode = null;
    this.showMask("缺少凭据，请点击重新连接", true);
  }

  /** 启动恢复：未保存的密码连接没有落盘口令，停在断开态等用户点重新连接 */
  markRestoredDisconnected(): void {
    this.detachBinary?.();
    this.detachBinary = null;
    this.channel = null;
    this.state = "closed";
    this.exitCode = null;
    this.showMask("已断开，请点击重新连接", true);
  }

  fail(message: string): void {
    this.term.writeln(`\r\n\x1b[31m连接失败: ${message}\x1b[0m`);
    this.state = "closed";
    this.exitCode = null;
    this.showMask(`连接失败：${message}`, true);
  }

  markClosed(code: number | null): void {
    this.state = "closed";
    this.exitCode = code;
    this.detachBinary?.();
    this.detachBinary = null;
    this.term.write("\r\n\x1b[90m[会话已结束]\x1b[0m\r\n");
    const suffix = code === null ? "" : `，退出码 ${code}`;
    this.showMask(`会话已结束${suffix}`, true);
  }

  show(): void {
    this.el.hidden = false;
    this.fitNow();
    if (this.state === "open") this.focus();
  }

  focus(): void {
    this.term.focus();
    requestAnimationFrame(() => this.term.focus());
  }

  hide(): void {
    this.el.hidden = true;
  }

  copySelection(): boolean {
    const text = this.term.getSelection();
    if (!text) return false;
    void navigator.clipboard.writeText(text);
    return true;
  }

  pasteClipboard(): void {
    void navigator.clipboard.readText().then((text) => {
      if (text) this.term.paste(text);
    });
  }

  hasSelection(): boolean {
    return this.term.hasSelection();
  }

  dispose(): void {
    this.detachBinary?.();
    this.observer?.disconnect();
    this.themeMedia.removeEventListener("change", this.onThemeChange);
    this.term.dispose();
    this.el.remove();
  }

  private showMask(text: string, retry: boolean): void {
    this.mask.hidden = false;
    this.maskText.textContent = text;
    this.retryBtn.hidden = !retry;
  }
}
