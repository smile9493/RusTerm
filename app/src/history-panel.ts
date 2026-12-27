import type { BridgeApi, ConnectionProfile } from "./shared";
import { connKeyForProfile } from "./shared";

function el<K extends keyof HTMLElementTagNameMap>(tag: K, className?: string, text?: string): HTMLElementTagNameMap[K] {
  const n = document.createElement(tag);
  if (className) n.className = className;
  if (text !== undefined) n.textContent = text;
  return n;
}

function formatTime(ts: number): string {
  const d = new Date(ts);
  const today = new Date();
  const sameDay = d.toDateString() === today.toDateString();
  const hm = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false });
  if (sameDay) return hm;
  return `${d.getMonth() + 1}/${d.getDate()} ${hm}`;
}

export class HistoryPanel {
  private root: HTMLDivElement;
  private titleEl: HTMLElement;
  private filterInput: HTMLInputElement;
  private listEl: HTMLDivElement;
  private hintEl: HTMLDivElement;
  private active: { profile: ConnectionProfile } | null = null;
  private refreshTimer: ReturnType<typeof setTimeout> | null = null;

  constructor(
    container: HTMLElement,
    private getApi: () => BridgeApi | null,
    private insertToActive: (command: string) => boolean,
  ) {
    this.root = el("div", "history-panel");
    const head = el("div", "panel-head");
    this.titleEl = el("h3", undefined, "指令历史");
    const refreshBtn = el("button", "text-btn", "刷新");
    refreshBtn.type = "button";
    refreshBtn.onclick = () => void this.refresh();
    head.append(this.titleEl, refreshBtn);

    this.filterInput = document.createElement("input");
    this.filterInput.type = "search";
    this.filterInput.className = "panel-filter";
    this.filterInput.placeholder = "筛选当前连接的指令";
    this.filterInput.dataset.testid = "history-filter";
    this.filterInput.oninput = () => void this.render();

    this.hintEl = el("div", "panel-hint", "记录当前 SSH 连接里提交的指令，用于事后排查。");
    this.listEl = el("div", "history-list");
    this.listEl.dataset.testid = "history-list";
    this.root.append(head, this.filterInput, this.hintEl, this.listEl);
    container.appendChild(this.root);
  }

  setActiveConnection(profile: ConnectionProfile | undefined): void {
    const prevKey = this.active ? connKeyForProfile(this.active.profile) : "";
    const nextKey = profile ? connKeyForProfile(profile) : "";
    if (prevKey === nextKey && this.active?.profile.name === profile?.name) return;
    this.active = profile ? { profile: { ...profile } } : null;
    void this.render();
  }

  notifyChanged(): void {
    if (this.refreshTimer !== null) clearTimeout(this.refreshTimer);
    this.refreshTimer = setTimeout(() => {
      this.refreshTimer = null;
      void this.render();
    }, 200);
  }

  refresh(): Promise<void> {
    return this.render();
  }

  private async render(): Promise<void> {
    const api = this.getApi();
    this.listEl.replaceChildren();
    if (!api || !this.active) {
      this.titleEl.textContent = "指令历史";
      this.hintEl.textContent = "未选择连接。打开一个 SSH 会话后，这里会列出该连接的指令记录。";
      return;
    }
    const p = this.active.profile;
    this.titleEl.textContent = `${p.name || p.host}`;
    this.hintEl.textContent = `${p.username || "ssh"}@${p.host}:${p.port ?? 22} · 点击「插入」填入终端（不自动回车）`;
    const rows = await api.listHistoryCommands({
      ...(p.id ? { profileId: p.id } : {}),
      connKey: connKeyForProfile(p),
      query: this.filterInput.value,
      limit: 300,
    });
    if (rows.length === 0) {
      const empty = el("div", "history-empty", "该连接还没有指令记录。在终端里执行命令后会自动出现在这里。");
      this.listEl.appendChild(empty);
      return;
    }
    for (const r of rows) {
      const card = el("div", "history-item");
      card.dataset.historyCommand = r.command;
      const meta = el("div", "history-meta");
      meta.appendChild(el("span", undefined, formatTime(r.ts)));
      if (r.source === "startup") meta.appendChild(el("span", "history-badge", "启动"));
      const cmd = el("div", "history-cmd", r.command);
      cmd.title = r.command;
      const actions = el("div", "history-actions");
      const copyBtn = el("button", "row-btn", "复制");
      copyBtn.type = "button";
      copyBtn.onclick = () => { void navigator.clipboard.writeText(r.command); };
      const insertBtn = el("button", "row-btn", "插入");
      insertBtn.type = "button";
      insertBtn.onclick = () => {
        if (this.insertToActive(r.command)) return;
        this.hintEl.textContent = "当前没有已连接的终端可插入";
      };
      actions.append(copyBtn, insertBtn);
      card.append(meta, cmd, actions);
      this.listEl.appendChild(card);
    }
  }
}
