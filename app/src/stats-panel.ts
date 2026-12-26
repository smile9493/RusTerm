import type { AppSettings, BridgeApi, ServerStats } from "./shared";

function el<K extends keyof HTMLElementTagNameMap>(tag: K, className?: string, text?: string): HTMLElementTagNameMap[K] {
  const n = document.createElement(tag);
  if (className) n.className = className;
  if (text !== undefined) n.textContent = text;
  return n;
}

function pctText(v?: number | null): string {
  return v === undefined || v === null ? "…" : `${v.toFixed(1)}%`;
}

function rateText(v?: number | null): string {
  if (v === undefined || v === null) return "—";
  if (v < 1024) return `${Math.round(v)} B/s`;
  if (v < 1048576) return `${(v / 1024).toFixed(1)} KB/s`;
  return `${(v / 1048576).toFixed(2)} MB/s`;
}

function uptimeText(secs: number): string {
  const d = Math.floor(secs / 86400);
  const h = Math.floor((secs % 86400) / 3600);
  const m = Math.floor((secs % 3600) / 60);
  return d > 0 ? `${d}天${h}时` : h > 0 ? `${h}时${m}分` : `${m}分`;
}

export class StatsPanel {
  private monitoredId: string | null = null;
  private lastLabel = "";
  private enabled: boolean;
  private intervalSec: number;
  private lastStats = new Map<string, ServerStats>();
  private subtitleEl: HTMLDivElement;
  private bodyEl: HTMLDivElement;
  private toggleBtn: HTMLButtonElement;

  constructor(
    container: HTMLElement,
    private getApi: () => BridgeApi | null,
    settings: AppSettings,
  ) {
    this.enabled = settings.statsEnabled;
    this.intervalSec = settings.statsIntervalSec;
    const root = el("div", "stats-panel");
    container.appendChild(root);

    const head = el("div", "panel-head");
    head.appendChild(el("h3", undefined, "服务器状态"));
    this.toggleBtn = el("button", "text-btn", this.enabled ? "监控中" : "已暂停");
    this.toggleBtn.type = "button";
    this.toggleBtn.onclick = () => {
      this.setEnabled(!this.enabled);
    };
    head.appendChild(this.toggleBtn);
    this.subtitleEl = el("div", "stats-subtitle", "通过后台 exec 采样，不占用终端通道。");
    this.bodyEl = el("div", "stats-body");
    root.append(head, this.subtitleEl, this.bodyEl);
    this.renderEmpty();
  }

  applySettings(settings: AppSettings): void {
    this.intervalSec = settings.statsIntervalSec;
    this.setEnabled(settings.statsEnabled);
  }

  private setEnabled(enabled: boolean): void {
    this.enabled = enabled;
    this.toggleBtn.textContent = this.enabled ? "监控中" : "已暂停";
    if (!this.enabled && this.monitoredId) {
      const old = this.monitoredId;
      this.monitoredId = null;
      void this.getApi()?.statsCall("stats.stop", old).catch(() => {});
      this.renderEmpty();
    }
  }

  /** 绑定到 Connection：切换同标签的不同窗格不重启监控；关闭单个 PTY 也不停止 */
  setActiveConnection(connectionId: string | null, label: string | undefined, isOpen: boolean): void {
    if (!this.enabled) return;
    this.lastLabel = label ?? "";
    if (!connectionId || !isOpen) {
      this.renderEmpty();
      return;
    }
    if (this.monitoredId === connectionId) return;
    if (this.monitoredId) {
      void this.getApi()?.statsCall("stats.stop", this.monitoredId).catch(() => {});
    }
    this.monitoredId = connectionId;
    this.subtitleEl.textContent = `${label ?? connectionId} · 后台 exec 采样`;
    const cached = this.lastStats.get(connectionId);
    if (cached) this.renderStats(cached);
    else this.renderEmpty();
    const api = this.getApi();
    if (api) {
      api.statsCall("stats.start", connectionId, this.intervalSec).catch((err) => {
        this.subtitleEl.textContent = `状态监控启动失败：${String(err)}`;
      });
      api.statsCall("stats.now", connectionId)
        .then((raw) => {
          const st = raw as ServerStats;
          this.lastStats.set(connectionId, st);
          if (this.monitoredId === connectionId) this.renderStats(st);
        })
        .catch(() => {});
    }
  }

  resetAfterEngineLoss(): void {
    this.monitoredId = null;
    this.lastStats.clear();
    this.renderEmpty();
  }

  private renderEmpty(): void {
    this.bodyEl.replaceChildren(el("div", "conn-empty", "暂无采样数据。状态信息通过引擎后台 `session.exec` 独立通道读取。"));
  }

  private renderStats(st: ServerStats): void {
    this.bodyEl.replaceChildren();
    const grid = el("div", "stat-cards");
    grid.append(
      this.meterCard("CPU", pctText(st.cpuPercent), st.cpuPercent ?? 0, st.load.length ? `负载 ${st.load.map((l) => l.toFixed(2)).join(" ")}` : ""),
      this.meterCard("内存", pctText(st.mem.percent), st.mem.percent ?? 0, `${(st.mem.usedKb / 1048576).toFixed(2)} / ${(st.mem.totalKb / 1048576).toFixed(2)} GB`),
      this.meterCard("根分区磁盘", pctText(st.disk.percent), st.disk.percent ?? 0, `可用 ${(st.disk.availableKb / 1048576).toFixed(1)} GB`),
    );
    this.bodyEl.appendChild(grid);

    const meta = el("div", "stat-meta");
    const addRow = (k: string, v: string) => {
      const r = el("div", "stat-meta-row");
      r.append(el("span", "stat-k", k), el("span", "stat-v mono", v));
      meta.appendChild(r);
    };
    addRow("网络 ↓ / ↑", `${rateText(st.net.rxBytesPerSec)} / ${rateText(st.net.txBytesPerSec)}`);
    addRow("运行时长", uptimeText(st.uptimeSecs));
    addRow("进程数", String(st.procs));
    addRow("系统", st.uname || "—");
    this.bodyEl.appendChild(meta);
  }

  private meterCard(title: string, value: string, pct: number, sub: string): HTMLDivElement {
    const card = el("div", "stat-card");
    const top = el("div", "stat-card-top");
    top.append(el("span", "stat-card-title", title), el("strong", "stat-card-value mono", value));
    const track = el("div", "progress-track");
    const bar = el("div", `progress-bar${pct > 90 ? " warn" : ""}`);
    bar.style.width = `${Math.max(0, Math.min(100, pct)).toFixed(1)}%`;
    track.appendChild(bar);
    card.append(top, track, el("div", "stat-card-sub mono", sub));
    return card;
  }

  handleEvent(evt: { event: string; data: Record<string, unknown> }): void {
    if (evt.event === "server.stats") {
      const st = evt.data as unknown as ServerStats;
      // 服务端 payload 的 id 就是传入监控的 connectionId
      const key = st.id === this.monitoredId ? st.id : this.findKeyForPayload(st);
      if (key) this.lastStats.set(key, st);
      if (this.enabled && this.monitoredId && st.id === this.monitoredId) this.renderStats(st);
      else if (this.enabled && this.monitoredId && key === this.monitoredId) this.renderStats({ ...st, id: key });
    }
  }

  private findKeyForPayload(st: ServerStats): string | null {
    if (this.monitoredId && st.id === this.monitoredId) return this.monitoredId;
    return null;
  }
}
