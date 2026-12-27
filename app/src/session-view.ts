import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon } from "@xterm/addon-search";
import { WebglAddon } from "@xterm/addon-webgl";
import "@xterm/xterm/css/xterm.css";
import type { BridgeApi, AppSettings, ConnectionProfile } from "./shared";
import { connKeyForProfile } from "./shared";
import { termPalette, resolveThemeMode } from "./theme";
import { KeywordHighlighter, compileGuardPatterns, matchGuardPattern } from "./term-tools";
import { confirmDialog } from "./ui-dialog";

export type SessionState = "connecting" | "open" | "closed";

/** 一个终端会话视图，可被放进标签页或分屏格子 */
export class SessionView {
  readonly el: HTMLDivElement;
  private term: Terminal;
  private search: SearchAddon;
  private fit = new FitAddon();
  private channel: number | null = null;
  private detachBinary: (() => void) | null = null;
  private observer: ResizeObserver | null = null;
  private searchBar!: HTMLDivElement;
  private searchInput!: HTMLInputElement;
  private searchCount!: HTMLSpanElement;
  private settings: AppSettings;
  private webgl: WebglAddon | null = null;
  private highlighter: KeywordHighlighter | null = null;
  private inputLineBuf = "";
  private guardPending = false;
  /** 广播开启且本窗格属于广播目标组时回调（参数为本窗格与原始输入），由外层负责分发到其它目标 */
  onBroadcastInput: ((sourceView: SessionView, data: string) => void) | null = null;
  onCwdChange: ((path: string) => void) | null = null;
  private oscTitle = "";
  private logging = false;
  private mask: HTMLDivElement;
  private maskText: HTMLParagraphElement;
  private retryBtn: HTMLButtonElement;
  state: SessionState = "connecting";
  exitCode: number | null = null;
  onRetry: (() => void) | null = null;
  onCloseRequest: (() => void) | null = null;
  onOscTitle: ((title: string) => void) | null = null;
  /** 分屏格获得焦点时回调（用于高亮当前格子） */
  onActivate: (() => void) | null = null;
  /** 自定义关闭文案 */
  customCloseNotice = true;
  historyLocked = false;

  constructor(
    readonly id: string,
    public profile: ConnectionProfile,
    private client: BridgeApi,
    container: HTMLElement,
    settings: AppSettings,
  ) {
    this.settings = { ...settings };
    this.el = document.createElement("div");
    this.el.className = "term-wrap";
    this.el.dataset.sessionViewId = id;
    container.appendChild(this.el);

    this.term = new Terminal({
      cursorBlink: true,
      fontSize: settings.fontSize,
      fontFamily: settings.fontFamily,
      theme: termPalette(resolveThemeMode(settings.themeMode), settings.themeName),
      scrollback: Math.min(50000, Math.max(500, settings.scrollback || 5000)),
      allowProposedApi: true,
    });
    this.term.loadAddon(this.fit);
    this.search = new SearchAddon();
    this.term.loadAddon(this.search);
    // 必须在可见容器里 open，否则 xterm 量到 0 尺寸会渲染出错行
    this.term.open(this.el);
    this.enableWebgl();

    this.term.onTitleChange((title) => {
      this.oscTitle = title.trim();
      this.onOscTitle?.(this.oscTitle);
    });

    this.term.onSelectionChange(() => {
      if (!this.settings.copyOnSelect) return;
      const sel = this.term.getSelection();
      if (sel) void navigator.clipboard.writeText(sel).catch(() => undefined);
    });

    this.term.attachCustomKeyEventHandler((ev) => {
      if (ev.ctrlKey && !ev.shiftKey && ev.key.toLowerCase() === "f") {
        ev.preventDefault();
        this.showSearch();
        return false;
      }
      if (ev.key === "Escape" && !this.searchBar.hidden) {
        this.hideSearch();
        return false;
      }
      return true;
    });

    this.buildSearchBar();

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

    this.highlighter = new KeywordHighlighter(this.term);
    this.highlighter.configure(settings.highlightEnabled, settings.highlightRules);

    this.term.parser.registerOscHandler(7, (data) => {
      // file://host/path
      const m = data.match(/^file:\/\/[^/]*(\/.*)$/);
      if (m && this.settings.osc7FollowEnabled) this.onCwdChange?.(decodeURIComponent(m[1]));
      return true;
    });
    this.term.parser.registerOscHandler(52, (data) => {
      if (this.settings.osc52Enabled === false) return true;
      const semi = data.indexOf(";");
      if (semi < 0) return true;
      const payload = data.slice(semi + 1);
      if (!payload || payload === "?") return true; // 禁止远端读取本机剪贴板
      try {
        const text = new TextDecoder().decode(Uint8Array.from(atob(payload), (c) => c.charCodeAt(0)));
        void navigator.clipboard.writeText(text).catch(() => undefined);
      } catch {}
      return true;
    });

    this.term.onData((data) => this.handleUserData(data));
    this.term.onResize(({ cols, rows }) => {
      if (this.state === "open") void this.client.ptyResize(this.id, cols, rows).catch(() => undefined);
    });
    this.el.addEventListener("mousedown", (ev) => {
      const target = ev.target as HTMLElement | null;
      // 搜索框等内部输入控件保持原生焦点行为，其余区域交给终端接管
      if (target && (target.tagName === "INPUT" || target.tagName === "BUTTON")) return;
      ev.preventDefault();
      this.onActivate?.();
      this.focus();
    });

    this.observer = new ResizeObserver(() => this.fitNow());
    this.observer.observe(this.el);
    void document.fonts.ready.then(() => this.fitNow());
  }

  private buildSearchBar(): void {
    this.searchBar = document.createElement("div");
    this.searchBar.className = "term-search";
    this.searchBar.hidden = true;

    this.searchInput = document.createElement("input");
    this.searchInput.type = "search";
    this.searchInput.placeholder = "在终端中查找 (Enter 下一个, Shift+Enter 上一个)";
    this.searchCount = document.createElement("span");
    this.searchCount.className = "term-search-count";

    const prev = document.createElement("button");
    prev.type = "button";
    prev.textContent = "↑";
    prev.title = "上一个";
    prev.onclick = () => this.search.findPrevious(this.searchInput.value);

    const next = document.createElement("button");
    next.type = "button";
    next.textContent = "↓";
    next.title = "下一个";
    next.onclick = () => this.search.findNext(this.searchInput.value);

    const close = document.createElement("button");
    close.type = "button";
    close.textContent = "×";
    close.title = "关闭搜索 (Esc)";
    close.onclick = () => this.hideSearch();

    this.searchInput.addEventListener("input", () => {
      if (!this.searchInput.value) {
        this.search.clearDecorations();
        this.searchCount.textContent = "";
      } else {
        this.search.findNext(this.searchInput.value, { incremental: true });
      }
    });
    this.searchInput.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter") {
        ev.preventDefault();
        if (ev.shiftKey) this.search.findPrevious(this.searchInput.value);
        else this.search.findNext(this.searchInput.value);
      } else if (ev.key === "Escape") {
        ev.preventDefault();
        this.hideSearch();
      }
    });
    this.search.onDidChangeResults((res) => {
      this.searchCount.textContent =
        res.resultCount > 0 || res.resultIndex >= 0 ? `${res.resultIndex + 1}/${res.resultCount}` : "0/0";
    });

    this.searchBar.append(this.searchInput, this.searchCount, prev, next, close);
    this.el.appendChild(this.searchBar);
  }

  showSearch(): void {
    this.searchBar.hidden = false;
    this.searchInput.focus();
    this.searchInput.select();
  }

  hideSearch(): void {
    this.searchBar.hidden = true;
    this.search.clearDecorations();
    this.term.focus();
  }

  private enableWebgl(): void {
    if (this.webgl) return;
    try {
      const addon = new WebglAddon();
      addon.onContextLoss(() => {
        addon.dispose();
        if (this.webgl === addon) this.webgl = null;
      });
      this.term.loadAddon(addon);
      this.webgl = addon;
    } catch {
      this.webgl = null;
    }
  }

  /** tmux 接回状态（仅前端可观测标记，不影响终端语义） */
  tmuxSessionName: string | null = null;
  tmuxMouseEnabled = false;
  /** 首次分配后固化的目标会话名：重连/自愈保持不变，不受其它窗格关闭影响 */
  tmuxTargetName: string | null = null;
  /** 当前一次 tmux 探测/接回/选择流程的中止控制器（关闭/断线/重开自动中止） */
  tmuxAbort: AbortController | null = null;

  cancelTmuxSetup(): void {
    this.tmuxAbort?.abort();
    this.tmuxAbort = null;
  }

  /** 远端（如 tmux）是否开启了鼠标上报 */
  get mouseTrackingActive(): boolean {
    return this.state === "open" && this.term.modes.mouseTrackingMode !== "none";
  }

  get rightClickPasteEnabled(): boolean {
    // tmux 鼠标开启期间右键交给终端，不直接触发本地粘贴
    return this.settings.rightClickPaste && !this.mouseTrackingActive;
  }

  get title(): string {
    return this.oscTitle || this.profile.name;
  }

  get hasWebgl(): boolean {
    return this.webgl !== null;
  }

  /** 读取当前屏幕及最近回滚文本（渲染器无关，WebGL/Canvas/DOM 均适用） */
  screenText(lines = 120): string {
    const buf = this.term.buffer.active;
    const start = Math.max(0, buf.baseY + buf.cursorY - lines);
    const out: string[] = [];
    for (let i = start; i <= buf.baseY + buf.cursorY && i < buf.length; i++) {
      const line = buf.getLine(i);
      if (line) out.push(line.translateToString(true));
    }
    return out.join("\n");
  }

  applySettings(settings: AppSettings): void {
    this.settings = { ...settings };
    this.term.options.theme = termPalette(resolveThemeMode(settings.themeMode), settings.themeName);
    this.term.options.fontFamily = settings.fontFamily;
    this.term.options.fontSize = settings.fontSize;
    this.term.options.scrollback = Math.min(50000, Math.max(500, settings.scrollback || 5000));
    this.highlighter?.configure(settings.highlightEnabled, settings.highlightRules);
    this.fitNow();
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

  private dispatchGuarded(data: string): void {
    if (this.onBroadcastInput) {
      this.onBroadcastInput(this, data);
      return;
    }
    this.sendInput(data);
  }

  handleUserData(data: string): void {
    if (this.state !== "open" || this.historyLocked) return;
    const lines = this.consumeInputLine(data);
    for (const line of lines) this.recordHistory(line, "user");
    if (this.profile.envLevel === "prod" && !this.guardPending && lines.length > 0) {
      const cmd = lines[lines.length - 1];
      const hit = matchGuardPattern(cmd, compileGuardPatterns(this.settings.commandGuardPatterns));
      if (hit) {
        this.guardPending = true;
        this.inputLineBuf = "";
        this.dispatchRaw("\x15");
        void confirmDialog("生产环境高危命令确认", `当前为生产（prod）会话，命令命中安全护栏：\n\n${cmd}\n\n确定仍要执行吗？`, "仍要执行")
          .then((ok) => {
            this.guardPending = false;
            if (ok) {
              this.dispatchGuarded(cmd);
              this.dispatchGuarded("\r");
            }
            this.focus();
          })
          .catch(() => { this.guardPending = false; });
        return;
      }
    }
    this.dispatchGuarded(data);
  }

  private consumeInputLine(data: string): string[] {
    const submitted: string[] = [];
    for (const ch of data) {
      if (ch === "\r" || ch === "\n") {
        const cmd = this.inputLineBuf.trim();
        this.inputLineBuf = "";
        if (cmd) submitted.push(cmd);
      } else if (ch === "\x03" || ch === "\x15") {
        this.inputLineBuf = "";
      } else if (ch === "\x7f" || ch === "\b") {
        this.inputLineBuf = this.inputLineBuf.slice(0, -1);
      } else if (ch >= " " && ch.charCodeAt(0) !== 0x1b) {
        this.inputLineBuf = (this.inputLineBuf + ch).slice(-500);
      }
    }
    return submitted;
  }

  private recordHistory(command: string, source: "user" | "startup"): void {
    if (this.historyLocked || this.state !== "open") return;
    void this.client.addHistoryCommand({
      ...(this.profile.id ? { profileId: this.profile.id } : {}),
      connKey: connKeyForProfile(this.profile),
      host: this.profile.host,
      name: this.profile.name || this.profile.host,
      ...(this.profile.group ? { group: this.profile.group } : {}),
      command,
      source,
    }).catch(() => undefined);
  }

  /** 程序注入命令（startupCommand 等）并记为 startup 来源 */
  sendStartupCommand(command: string): void {
    if (this.state !== "open" || !command) return;
    for (const line of this.consumeInputLine(`${command}\r`)) this.recordHistory(line, "startup");
    this.client.ptyWrite(this.id, `${command}\r`);
  }

  /** 直接写入本窗格（不触发广播回调，避免循环分发） */
  dispatchRaw(data: string): void {
    if (this.state !== "open" || !data) return;
    for (const line of this.consumeInputLine(data)) this.recordHistory(line, "user");
    this.client.ptyWrite(this.id, data);
  }

  setBroadcastHighlight(active: boolean): void {
    this.el.classList.toggle("broadcast-active", active);
  }

  appendHistoryText(text: string): void {
    this.sendInput(text);
  }

  sendInput(data: string): void {
    if (this.state !== "open" || !data) return;
    this.client.ptyWrite(this.id, data);
  }

  sendCommand(text: string): void {
    if (this.state !== "open") return;
    this.sendInput(text);
    this.focus();
  }

  notice(text: string): void {
    this.term.write(`\r\n\x1b[90m${text}\x1b[0m\r\n`);
  }

  attach(channel: number, autoFocus = true): void {
    this.cancelTmuxSetup();
    // 新 PTY 是新终端状态：清掉上一个会话残留的鼠标上报与 alternate screen，避免旧 DECSET 泄漏到新 shell
    this.term.write("\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1049l");
    this.detachBinary?.();
    this.channel = channel;
    this.state = "open";
    this.mask.hidden = true;
    if (this.settings.sessionLogEnabled && !this.logging) {
      this.logging = true;
      void this.client.sessionLogStart(this.id, this.profile.name || this.profile.host).catch(() => {
        this.logging = false;
      });
    }
    this.detachBinary = this.client.onPtyOutput(this.id, (data) => {
      this.term.write(data);
    });
    this.fitNow();
    if (autoFocus) this.focus();
  }

  /** 引擎重启后重置输出订阅状态，保留 xterm 回滚 */
  setClient(client: BridgeApi): void {
    this.detachBinary?.();
    this.detachBinary = null;
    this.channel = null;
    this.client = client;
  }

  prepareEngineRestart(notice: string): void {
    this.cancelTmuxSetup();
    this.detachBinary?.();
    this.detachBinary = null;
    this.channel = null;
    this.state = "connecting";
    this.mask.hidden = true;
    this.notice(notice);
  }

  markEngineLost(): void {
    this.cancelTmuxSetup();
    this.detachBinary?.();
    this.detachBinary = null;
    this.channel = null;
    this.state = "closed";
    this.exitCode = null;
    this.showMask("与引擎断开，等待重新连接", true);
  }

  awaitCredentials(): void {
    this.cancelTmuxSetup();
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
    this.cancelTmuxSetup();
    this.term.writeln(`\r\n\x1b[31m连接失败: ${message}\x1b[0m`);
    this.state = "closed";
    this.exitCode = null;
    this.showMask(`连接失败：${message}`, true);
  }

  markClosed(code: number | null): void {
    this.cancelTmuxSetup();
    if (this.state === "closed") return;
    this.state = "closed";
    this.exitCode = code;
    this.detachBinary?.();
    this.detachBinary = null;
    if (this.customCloseNotice) this.term.write("\r\n\x1b[90m[会话已结束]\x1b[0m\r\n");
    const suffix = code === null ? "" : `，退出码 ${code}`;
    this.showMask(`会话已结束${suffix}`, true);
  }

  show(focus = false): void {
    this.el.hidden = false;
    this.fitNow();
    if (focus && this.state === "open") this.term.focus();
  }

  focus(): void {
    this.term.focus();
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
    this.cancelTmuxSetup();
    this.highlighter?.dispose();
    this.highlighter = null;
    this.detachBinary?.();
    if (this.logging) {
      this.logging = false;
      void this.client.sessionLogStop(this.id).catch(() => undefined);
    }
    this.webgl?.dispose();
    this.webgl = null;
    this.observer?.disconnect();
    this.term.dispose();
    this.el.remove();
  }

  private showMask(text: string, retry: boolean): void {
    this.mask.hidden = false;
    this.maskText.textContent = text;
    this.retryBtn.hidden = !retry;
  }
}
