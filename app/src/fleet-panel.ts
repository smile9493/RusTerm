import type { BatchExecRow, BatchPushRow, BridgeApi, ConnectionProfile, ServerStats, StoredProfileSummary, WorkspacePreset, WorkspaceState } from "./shared";
import { flagEmoji } from "./term-tools";
import { confirmDialog, inputDialog } from "./ui-dialog";

type HostItem = { key: string; label: string; group: string; countryCode: string; tags: string[]; profileId?: string; connectionId?: string };

function el<K extends keyof HTMLElementTagNameMap>(tag: K, cls?: string, text?: string): HTMLElementTagNameMap[K] {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text !== undefined) n.textContent = text;
  return n;
}

export class FleetPanel {
  private root: HTMLDivElement;
  private subTabBar: HTMLDivElement;
  private pages: Record<string, HTMLDivElement> = {};
  private activeSub = "ops";
  private hosts: HostItem[] = [];
  private fetchedProfiles: StoredProfileSummary[] = [];

  private allProfiles(): StoredProfileSummary[] {
    const base = this.callbacks.getProfiles();
    if (!this.fetchedProfiles.length) return base;
    const seen = new Set(base.map((p) => p.id));
    return [...base, ...this.fetchedProfiles.filter((p) => !seen.has(p.id))];
  }
  private checked = new Set<string>();
  private filterEl!: HTMLInputElement;

  // Broadcast
  private bcastMode = "none";
  private bcastOn = false;
  private bcastStatus!: HTMLSpanElement;

  // Exec / Push
  private execCmd!: HTMLTextAreaElement;
  private execTable!: HTMLDivElement;
  private execResults: BatchExecRow[] = [];
  private lastExecCommand = "";
  private pushLocal!: HTMLInputElement;
  private pushRemote!: HTMLInputElement;
  private pushResultsEl!: HTMLDivElement;

  // Matrix
  private matrixBody!: HTMLDivElement;
  private matrixTimer: ReturnType<typeof setInterval> | null = null;
  private matrixIntervalMs = 5000;
  private matrixRows = new Map<string, { row: HTMLDivElement; cpuHigh: number; error: boolean; stat?: ServerStats }>();
  private matrixPinnedIds = new Set<string>();
  private matrixSelectedIds = new Set<string>();
  private matrixSourceMode = "connected";

  // Presets
  private presetsListEl!: HTMLDivElement;

  constructor(
    private container: HTMLElement,
    private getApi: () => BridgeApi | null,
    private callbacks: {
      getProfiles: () => StoredProfileSummary[];
      getOpenSessionTargets: () => Array<{ sessionId: string; connectionId: string; label: string; profileId?: string; profile?: ConnectionProfile }>;
      getTabsLayoutWorkspace: () => WorkspaceState;
      setBroadcastState: (mode: "none" | "tab" | "custom", sessionIds: string[]) => void;
      onJumpToConnection: (connectionId?: string, profile?: ConnectionProfile) => void;
      applyWorkspacePreset: (ws: WorkspaceState) => Promise<void>;
      onStatus: (msg: string) => void;
    },
  ) {
    this.root = el("div", "fleet-panel");
    this.container.appendChild(this.root);
    this.subTabBar = el("div", "fleet-subtabs");
    const defs = [
      { id: "ops", label: "协同运维" },
      { id: "matrix", label: "集群总览" },
      { id: "presets", label: "工作区模板" },
    ];
    for (const d of defs) {
      const b = el("button", "fleet-subtab" + (d.id === "ops" ? " active" : ""), d.label) as HTMLButtonElement;
      b.type = "button";
      b.dataset.fleetTab = d.id;
      b.onclick = () => this.selectSub(d.id);
      this.subTabBar.appendChild(b);
      const p = el("div", "fleet-subpage");
      p.id = `fleet-page-${d.id}`;
      p.hidden = d.id !== "ops";
      this.pages[d.id] = p;
      this.root.appendChild(p);
    }
    this.root.prepend(this.subTabBar);
    this.buildOps();
    this.buildMatrix();
    this.buildPresets();
  }

  selectSub(id: string): void {
    this.activeSub = id;
    for (const b of this.subTabBar.querySelectorAll<HTMLButtonElement>("button")) {
      b.classList.toggle("active", b.dataset.fleetTab === id);
    }
    for (const [k, p] of Object.entries(this.pages)) p.hidden = k !== id;
    if (id === "matrix") {
      void this.pollMatrix();
      this.restartMatrixTimer();
    } else if (this.matrixTimer) {
      clearInterval(this.matrixTimer);
      this.matrixTimer = null;
    }
    if (id === "presets") void this.refreshPresets();
  }

  private selectStyle(): string {
    return "padding:5px 6px;border:1px solid var(--stroke-strong);border-radius:4px;background:var(--control);color:var(--ink);font-size:12px;";
  }

  private btn(text: string, cls = "secondary-btn", onClick?: () => void, id?: string): HTMLButtonElement {
    const b = el("button", cls, text) as HTMLButtonElement;
    b.type = "button";
    if (id) b.id = id;
    if (onClick) b.onclick = onClick;
    return b;
  }

  private rebuildHostList(): HostItem[] {
    const seen = new Set<string>();
    const out: HostItem[] = [];
    for (const t of this.callbacks.getOpenSessionTargets()) {
      out.push({
        key: `c:${t.connectionId}`,
        label: t.label,
        group: t.profile?.group ?? "",
        countryCode: t.profile?.countryCode ?? "",
        tags: t.profile?.tags ?? [],
        ...(t.profileId ? { profileId: t.profileId } : {}),
        connectionId: t.connectionId,
      });
      seen.add(t.connectionId);
    }
    for (const p of this.allProfiles()) {
      if (p.id && out.some((x) => x.profileId === p.id)) continue;
      out.push({
        key: p.id ? `p:${p.id}` : `n:${p.name}`,
        label: p.name,
        group: p.group ?? "",
        countryCode: p.countryCode ?? "",
        tags: p.tags ?? [],
        ...(p.id ? { profileId: p.id } : {}),
      });
    }
    void seen;
    this.hosts = out;
    return out;
  }

  private buildHostPicker(onChange?: () => void, container?: HTMLElement): HTMLDivElement {
    const box = el("div", "fleet-host-picker") as HTMLDivElement;
    box.style.cssText = "max-height:170px;overflow:auto;border:1px solid var(--stroke);border-radius:4px;padding:6px;margin:6px 0;display:flex;flex-direction:column;gap:4px;";
    const render = () => {
      const hosts = this.rebuildHostList();
      box.replaceChildren();
      const q = (this.filterEl?.value || "").trim().toLowerCase();
      for (const h of hosts) {
        const hay = `${h.label} ${h.group} ${h.countryCode} ${h.tags.join(" ")}`.toLowerCase();
        if (q && !hay.includes(q)) continue;
        const lab = el("label");
        lab.style.cssText = "display:flex;align-items:center;gap:6px;font-size:12px;cursor:pointer;color:var(--ink);";
        const cb = document.createElement("input");
        cb.type = "checkbox";
        cb.checked = this.checked.has(h.key);
        cb.dataset.hostKey = h.key;
        cb.onchange = () => {
          if (cb.checked) this.checked.add(h.key); else this.checked.delete(h.key);
          onChange?.();
        };
        const flag = h.countryCode ? flagEmoji(h.countryCode) : "";
        lab.append(cb, document.createTextNode(`${flag ? flag + " " : ""}${h.countryCode ? `[${h.countryCode}] ` : ""}${h.label}${h.group ? `（${h.group}）` : ""}`));
        box.appendChild(lab);
      }
      if (!box.children.length) box.appendChild(el("div", "conn-empty", "无匹配主机（可在左侧新建或先打开会话）"));
    };
    render();
    (box as HTMLDivElement & { _render?: () => void })._render = render;
    if (container) container.appendChild(box);
    return box;
  }

  private selectedTargets(): Array<{ profileId?: string; connectionId?: string; label: string; countryCode?: string }> {
    const hosts = this.rebuildHostList().filter((h) => this.checked.has(h.key));
    return hosts.map((h) => ({
      ...(h.profileId ? { profileId: h.profileId } : {}),
      ...(h.connectionId ? { connectionId: h.connectionId } : {}),
      label: h.label,
      ...(h.countryCode ? { countryCode: h.countryCode } : {}),
    }));
  }

  // ---- 8.1 协同运维 ----
  private buildOps(): void {
    const page = this.pages.ops;

    // 广播
    const bcSec = el("div", "fleet-section");
    bcSec.appendChild(el("h4", undefined, "命令广播（Broadcast Input）"));
    const bcRow = el("div");
    bcRow.style.cssText = "display:flex;gap:6px;flex-wrap:wrap;align-items:center;margin:6px 0;";
    const modeSel = document.createElement("select");
    modeSel.id = "broadcast-mode";
    modeSel.style.cssText = this.selectStyle();
    for (const [v, t] of [["none", "关闭广播"], ["tab", "广播到当前标签全部分屏"], ["custom", "广播到勾选会话"]]) {
      const o = document.createElement("option");
      o.value = v; o.textContent = t; modeSel.appendChild(o);
    }
    const toggleBtn = this.btn("开启广播", "secondary-btn", () => {
      this.bcastMode = modeSel.value;
      this.bcastOn = !this.bcastOn;
      if (!this.bcastOn) { this.bcastMode = "none"; modeSel.value = "none"; }
      this.callbacks.setBroadcastState(this.bcastMode as "none" | "tab" | "custom", this.bcastMode === "custom" ? [...this.checked] : []);
      toggleBtn.textContent = this.bcastOn ? "关闭广播" : "开启广播";
      this.bcastStatus.textContent = this.bcastOn ? (this.bcastMode === "tab" ? "正在广播：当前标签全部分屏" : "正在广播：勾选目标") : "广播已关闭";
      document.getElementById("app")?.classList.toggle("broadcasting", this.bcastOn);
    }, "broadcast-toggle-btn");
    modeSel.onchange = () => {
      if (this.bcastOn) {
        this.bcastMode = modeSel.value;
        this.callbacks.setBroadcastState(this.bcastMode as "none" | "tab" | "custom", this.bcastMode === "custom" ? [...this.checked] : []);
        this.bcastStatus.textContent = `广播模式已切换：${modeSel.selectedOptions[0]?.textContent}`;
      }
    };
    this.bcastStatus = el("span", "fleet-muted", "广播已关闭");
    this.bcastStatus.id = "broadcast-status";
    bcRow.append(modeSel, toggleBtn, this.bcastStatus);
    bcSec.appendChild(bcRow);
    page.appendChild(bcSec);

    // 主机筛选与多选
    const hostSec = el("div", "fleet-section");
    hostSec.appendChild(el("h4", undefined, "目标主机（按国家/分组/标签筛选）"));
    this.filterEl = document.createElement("input");
    this.filterEl.placeholder = "筛选分组 / 国家码 / 标签 / 名称";
    this.filterEl.style.cssText = "width:100%;box-sizing:border-box;margin:4px 0;";
    this.filterEl.oninput = () => this.refreshHostPickers();
    hostSec.appendChild(this.filterEl);
    this.hostPickerOps = this.buildHostPicker();
    hostSec.appendChild(this.hostPickerOps);
    page.appendChild(hostSec);

    // Batch Exec
    const execSec = el("div", "fleet-section");
    execSec.appendChild(el("h4", undefined, "批量脚本执行（Batch Exec）"));
    this.execCmd = document.createElement("textarea");
    this.execCmd.id = "batch-exec-command";
    this.execCmd.rows = 2;
    this.execCmd.placeholder = "输入在目标主机并发执行的命令，如 uname -a";
    this.execCmd.style.cssText = "width:100%;box-sizing:border-box;font-family:monospace;font-size:12px;margin:4px 0;";
    execSec.appendChild(this.execCmd);
    const execBtns = el("div");
    execBtns.style.cssText = "display:flex;gap:6px;margin-bottom:6px;flex-wrap:wrap;";
    execBtns.append(
      this.btn("并发执行", "primary-btn", () => void this.runBatchExec(), "batch-exec-run-btn"),
      this.btn("导出执行报告", "secondary-btn", () => void this.exportExecReport(), "batch-exec-export-btn"),
    );
    execSec.appendChild(execBtns);
    this.execTable = el("div", "fleet-table-wrap") as HTMLDivElement;
    this.execTable.id = "batch-exec-results";
    execSec.appendChild(this.execTable);
    page.appendChild(execSec);

    // Batch Push
    const pushSec = el("div", "fleet-section");
    pushSec.appendChild(el("h4", undefined, "批量文件分发（Batch Push + SHA256）"));
    const pushRow1 = el("div");
    pushRow1.style.cssText = "display:flex;gap:4px;margin:4px 0;";
    this.pushLocal = document.createElement("input");
    this.pushLocal.id = "batch-push-local";
    this.pushLocal.placeholder = "选择本地脚本/配置/证书";
    this.pushLocal.style.cssText = "flex:1;min-width:0;";
    pushRow1.append(this.pushLocal, this.btn("浏览…", "secondary-btn", () => {
      void this.getApi()?.pickFile("选择要分发的文件").then((f) => { if (f) this.pushLocal.value = f; });
    }));
    this.pushRemote = document.createElement("input");
    this.pushRemote.id = "batch-push-remote-dir";
    this.pushRemote.value = "/tmp";
    this.pushRemote.placeholder = "远端目标目录，如 /tmp";
    this.pushRemote.style.cssText = "width:100%;box-sizing:border-box;margin:4px 0;";
    pushSec.append(pushRow1, this.pushRemote, this.btn("并行分发并校验 SHA256", "primary-btn", () => void this.runBatchPush(), "batch-push-run-btn"));
    this.pushResultsEl = el("div", "fleet-table-wrap") as HTMLDivElement;
    this.pushResultsEl.id = "batch-push-results";
    pushSec.appendChild(this.pushResultsEl);
    page.appendChild(pushSec);
  }

  private hostPickerOps!: HTMLDivElement;

  private refreshHostPickers(): void {
    const r = (this.hostPickerOps as HTMLDivElement & { _render?: () => void })._render;
    r?.();
    for (const box of this.pages.matrix.querySelectorAll<HTMLDivElement>(".fleet-host-picker")) {
      (box as HTMLDivElement & { _render?: () => void })._render?.();
    }
  }

  /** 切到右侧面板「协同」或打开页面时调用，刷新已保存连接与活跃会话 */
  onShown(): void {
    void this.reloadProfiles();
  }

  private async reloadProfiles(): Promise<void> {
    const api = this.getApi();
    if (api) {
      this.fetchedProfiles = await api.listConnections().catch(() => this.fetchedProfiles);
    }
    this.refreshHostPickers();
    if (this.activeSub === "matrix") void this.pollMatrix();
    if (this.activeSub === "presets") void this.refreshPresets();
  }

  private async runBatchExec(): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    const command = this.execCmd.value.trim();
    const targets = this.selectedTargets();
    if (!command || !targets.length) { this.callbacks.onStatus("请勾选目标主机并输入批量命令"); return; }
    this.lastExecCommand = command;
    this.execTable.textContent = `正在对 ${targets.length} 台主机并发执行…`;
    this.execResults = await api.batchExec(targets, command).catch((e) => [{ name: "批量执行", code: -1, durationMs: 0, stdout: "", stderr: "", error: String(e) }]);
    this.renderExecTable();
  }

  private renderExecTable(): void {
    this.execTable.replaceChildren();
    const table = el("table", "fleet-table");
    table.innerHTML = `<thead><tr><th>主机</th><th>国家</th><th>退出码</th><th>耗时</th><th>展开</th></tr></thead>`;
    const tbody = el("tbody");
    for (const r of this.execResults) {
      const tr = el("tr");
      tr.dataset.exitCode = String(r.code);
      const codeCell = el("td", r.code === 0 ? "fleet-ok" : "fleet-bad", String(r.code ?? "-"));
      tr.append(
        el("td", undefined, r.name),
        el("td", undefined, r.countryCode ? `${flagEmoji(r.countryCode)} ${r.countryCode}` : "-"),
        codeCell,
        el("td", undefined, `${r.durationMs}ms`),
      );
      const tdToggle = el("td");
      const detailTr = el("tr");
      const tdDetail = el("td") as HTMLTableCellElement;
      tdDetail.colSpan = 5;
      tdDetail.hidden = true;
      const pre = el("pre", "fleet-pre", [r.stdout, r.stderr, r.error].filter(Boolean).join("\n") || "（无输出）");
      tdDetail.appendChild(pre);
      detailTr.appendChild(tdDetail);
      const b = this.btn("详情", "text-btn", () => { tdDetail.hidden = !tdDetail.hidden; });
      tdToggle.appendChild(b);
      tr.appendChild(tdToggle);
      tbody.append(tr, detailTr);
    }
    table.appendChild(tbody);
    this.execTable.appendChild(table);
  }

  private async exportExecReport(): Promise<void> {
    const api = this.getApi();
    if (!api || !this.execResults.length) { this.callbacks.onStatus("暂无可导出的批量执行结果"); return; }
    const lines = [
      `# RusTerm 批量执行报告`,
      ``,
      `- 时间：${new Date().toLocaleString()}`,
      `- 命令：\`${this.lastExecCommand}\``,
      ``,
      `| 主机 | 国家 | 退出码 | 耗时(ms) |`,
      `| --- | --- | --- | --- |`,
      ...this.execResults.map((r) => `| ${r.name} | ${r.countryCode || "-"} | ${r.code} | ${r.durationMs} |`),
      ``,
      ...this.execResults.flatMap((r) => [`## ${r.name}`, "```text", r.stdout, r.stderr, r.error || "", "```", ""]),
    ];
    const res = await api.exportTextReport(`batch-exec-${Date.now()}.md`, lines.join("\n"));
    if (res.ok) this.callbacks.onStatus(`报告已导出：${res.filePath}`);
  }

  private async runBatchPush(): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    const localPath = this.pushLocal.value.trim();
    const remoteDir = this.pushRemote.value.trim() || "/tmp";
    const targets = this.selectedTargets();
    if (!localPath || !targets.length) { this.callbacks.onStatus("请选择分发文件并勾选目标主机"); return; }
    this.pushResultsEl.textContent = `正在向 ${targets.length} 台主机分发并校验 SHA256…`;
    const rows: BatchPushRow[] = await api.batchPush(targets, localPath, remoteDir).catch((e) => [{ name: "批量分发", ok: false, bytes: 0, error: String(e) }]);
    this.pushResultsEl.replaceChildren();
    const table = el("table", "fleet-table");
    table.innerHTML = `<thead><tr><th>主机</th><th>结果</th><th>SHA256</th><th>大小</th></tr></thead>`;
    const tb = el("tbody");
    for (const r of rows) {
      const tr = el("tr");
      tr.dataset.pushOk = String(r.ok);
      tr.title = r.error || "";
      tr.append(
        el("td", undefined, r.name),
        el("td", r.ok ? "fleet-ok" : "fleet-bad", r.ok ? "成功" : `失败：${r.error || ""}`),
        el("td", r.sha256Ok ? "fleet-ok" : "fleet-bad", r.sha256Ok ? "一致" : "不一致/未校验"),
        el("td", undefined, `${r.bytes} B`),
      );
      tb.appendChild(tr);
    }
    table.appendChild(tb);
    this.pushResultsEl.appendChild(table);
  }

  // ---- 8.2 Fleet Matrix ----
  private buildMatrix(): void {
    const page = this.pages.matrix;
    page.appendChild(el("h4", undefined, "集群状态总览（Fleet Matrix）"));
    const bar = el("div");
    bar.style.cssText = "display:flex;gap:6px;flex-wrap:wrap;margin:4px 0 8px;align-items:center;";
    const srcSel = document.createElement("select");
    srcSel.id = "matrix-source";
    srcSel.style.cssText = this.selectStyle();
    for (const [v, t] of [["connected", "所有已连接会话"], ["selected", "勾选主机"]]) {
      const o = document.createElement("option"); o.value = v; o.textContent = t; srcSel.appendChild(o);
    }
    srcSel.onchange = () => { this.matrixSourceMode = srcSel.value; void this.pollMatrix(); };
    const intervalSel = document.createElement("select");
    intervalSel.id = "matrix-interval";
    intervalSel.style.cssText = this.selectStyle();
    for (const s of [2, 5, 10, 30]) {
      const o = document.createElement("option"); o.value = String(s); o.textContent = `${s}s`; if (s === 5) o.selected = true; intervalSel.appendChild(o);
    }
    intervalSel.onchange = () => { this.matrixIntervalMs = Number(intervalSel.value) * 1000; this.restartMatrixTimer(); };
    bar.append(srcSel, el("span", "fleet-muted", "轮询间隔"), intervalSel, this.btn("立即刷新", "secondary-btn", () => void this.pollMatrix(), "matrix-refresh-btn"));
    page.appendChild(bar);

    const box = el("div", "fleet-table-wrap") as HTMLDivElement;
    box.id = "fleet-matrix";
    const table = el("table", "fleet-table matrix-table");
    table.innerHTML = `<thead><tr><th>名称</th><th>国家</th><th>CPU</th><th>内存</th><th>根磁盘</th><th>网络 RX/TX</th><th>RTT</th></tr></thead>`;
    this.matrixBody = el("tbody");
    this.matrixBody.id = "fleet-matrix-body";
    table.appendChild(this.matrixBody);
    box.appendChild(table);
    page.appendChild(box);
    page.appendChild(el("div", "fleet-muted", "提示：磁盘 > 90% 或连续高 CPU、断连节点将自动标红置顶；点击行跳转到对应终端标签。"));
    const picker = el("div");
    this.buildHostPicker(() => { if (this.matrixSourceMode === "selected") void this.pollMatrix(); }, picker);
    page.appendChild(picker);
  }

  private restartMatrixTimer(): void {
    if (this.matrixTimer) clearInterval(this.matrixTimer);
    this.matrixTimer = setInterval(() => {
      if (this.container.offsetParent !== null && !this.pages.matrix.hidden) void this.pollMatrix();
    }, this.matrixIntervalMs);
  }

  private matrixPolling = false;

  private async pollMatrix(): Promise<void> {
    if (this.matrixPolling) return;
    this.matrixPolling = true;
    try { await this.pollMatrixInner(); } finally { this.matrixPolling = false; }
  }

  private async pollMatrixInner(): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    const openTargets = this.callbacks.getOpenSessionTargets();
    const chosen: Array<{ connectionId?: string; profileId?: string; label: string; countryCode?: string; profile?: ConnectionProfile }> = [];
    if (this.matrixSourceMode === "selected") {
      for (const h of this.rebuildHostList().filter((x) => this.checked.has(x.key))) {
        const prof = h.profileId ? this.allProfiles().find((p) => p.id === h.profileId) as unknown as ConnectionProfile | undefined : undefined;
        chosen.push({
          ...(h.connectionId ? { connectionId: h.connectionId } : {}),
          ...(h.profileId ? { profileId: h.profileId } : {}),
          label: h.label,
          ...(h.countryCode ? { countryCode: h.countryCode } : {}),
          ...(prof ? { profile: prof } : {}),
        });
      }
    } else {
      const seen = new Set<string>();
      for (const t of openTargets) {
        if (seen.has(t.connectionId)) continue;
        seen.add(t.connectionId);
        chosen.push({ connectionId: t.connectionId, label: t.label, ...(t.profile?.countryCode ? { countryCode: t.profile.countryCode } : {}), ...(t.profile ? { profile: t.profile } : {}) });
      }
      try {
        for (const extra of await api.listConnectedTargets()) {
          if (seen.has(extra.connectionId)) continue;
          seen.add(extra.connectionId);
          const prof = extra.profileId ? this.allProfiles().find((p) => p.id === extra.profileId) as unknown as ConnectionProfile | undefined : undefined;
          chosen.push({ connectionId: extra.connectionId, label: prof?.name || extra.label, ...(prof?.countryCode ? { countryCode: prof.countryCode } : {}), ...(prof ? { profile: prof } : {}) });
        }
      } catch { /* ignore */ }
    }
    const activeCids = new Set<string>();
    const stamp = Date.now();
    await Promise.all(chosen.map(async (c) => {
      let cid = c.connectionId;
      if (!cid && c.profileId) {
        try {
          const opened = await api.openConnection({ profileId: c.profileId });
          cid = opened.connectionId;
        } catch { cid = undefined; }
      }
      if (!cid) return;
      activeCids.add(cid);
      let entry = this.matrixRows.get(cid);
      if (!entry) {
        const row = el("div"); // placeholder removed below
        void row;
        entry = { row: document.createElement("tr"), cpuHigh: 0, error: false };
        entry.row.onclick = () => this.callbacks.onJumpToConnection(cid, c.profile);
        this.matrixRows.set(cid, entry);
      }
      const tr = entry.row;
      tr.dataset.connId = cid;
      try {
        const t0 = performance.now();
        const s = await api.statsNow(cid);
        const rtt = Math.round(performance.now() - t0);
        const cpu = s.cpuPercent ?? 0;
        const mem = s.mem.percent ?? 0;
        const disk = s.disk.percent ?? 0;
        entry.cpuHigh = cpu > 90 ? entry.cpuHigh + 1 : 0;
        const alert = disk > 90 || entry.cpuHigh >= 2 || (entry as { error?: boolean }).error;
        (entry as { alert?: boolean }).alert = alert;
        tr.className = alert ? "matrix-alert" : "";
        tr.replaceChildren();
        const flag = c.countryCode ? flagEmoji(c.countryCode) : "";
        tr.append(
          el("td", undefined, c.label),
          el("td", undefined, flag ? `${flag} ${c.countryCode}` : "-"),
          el("td", cpu > 90 ? "fleet-bad" : "", `${cpu.toFixed(1)}%`),
          el("td", undefined, `${mem.toFixed(1)}%`),
          el("td", disk > 90 ? "fleet-bad" : "", `${disk.toFixed(1)}%`),
          el("td", undefined, `${Math.round((s.net.rxBytesPerSec ?? 0) / 1024)}K/${Math.round((s.net.txBytesPerSec ?? 0) / 1024)}K`),
          el("td", undefined, `${rtt}ms`),
        );
      } catch {
        (entry as { alert?: boolean }).alert = true;
        tr.className = "matrix-alert";
        tr.replaceChildren(el("td", undefined, c.label));
        const tdErr = el("td", "fleet-bad", "节点断连或采样失败（已置顶）");
        tdErr.colSpan = 6;
        tr.appendChild(tdErr);
        void (entry.row as HTMLTableRowElement);
      }
    }));
    void stamp;
    // 告警置顶排序渲染（清理已不属于本次目标集合的行）
    for (const cid of [...this.matrixRows.keys()]) {
      if (!activeCids.has(cid)) this.matrixRows.delete(cid);
    }
    const entries = [...this.matrixRows.values()];
    entries.sort((a, b) => Number(Boolean((b as { alert?: boolean }).alert)) - Number(Boolean((a as { alert?: boolean }).alert)));
    this.matrixBody.replaceChildren();
    for (const e of entries) this.matrixBody.appendChild(e.row as HTMLTableRowElement);
  }

  // ---- 工作区模板 ----
  private buildPresets(): void {
    const page = this.pages.presets;
    page.appendChild(el("h4", undefined, "场景化工作区模板"));
    const bar = el("div");
    bar.style.cssText = "display:flex;gap:6px;margin:6px 0;flex-wrap:wrap;";
    bar.append(
      this.btn("保存当前为模板", "primary-btn", () => void this.saveCurrentPreset(), "preset-save-current-btn"),
      this.btn("切换模板（Ctrl+K）", "secondary-btn", () => this.openPresetSwitcher()),
    );
    page.appendChild(bar);
    this.presetsListEl = el("div", "presets-list") as HTMLDivElement;
    this.presetsListEl.id = "workspace-presets-list";
    page.appendChild(this.presetsListEl);
    void this.refreshPresets();
  }

  private async saveCurrentPreset(): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    const name = await inputDialog("保存工作区模板", `模板 ${new Date().toLocaleDateString()}`);
    if (!name) return;
    await api.saveWorkspacePreset({ name, workspace: this.callbacks.getTabsLayoutWorkspace() });
    await this.refreshPresets();
  }

  async refreshPresets(): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    const list = await api.listWorkspacePresets().catch(() => [] as WorkspacePreset[]);
    this.presetsListEl.replaceChildren();
    for (const p of list) {
      const row = el("div", "preset-item");
      row.style.cssText = "display:flex;align-items:center;justify-content:space-between;padding:6px;border-bottom:1px solid var(--stroke);gap:6px;";
      const label = el("span", undefined, `${p.name}（${p.workspace.tabs.length} 标签）`);
      const btns = el("div");
      btns.style.cssText = "display:flex;gap:4px;";
      btns.append(
        this.btn("应用", "primary-btn", () => { void this.callbacks.applyWorkspacePreset(p.workspace); }),
        this.btn("删除", "secondary-btn", async () => {
          if (!(await confirmDialog("删除模板", `确定删除模板「${p.name}」吗？`, "删除"))) return;
          await api.deleteWorkspacePreset(p.id);
          await this.refreshPresets();
        }),
      );
      row.append(label, btns);
      this.presetsListEl.appendChild(row);
    }
    if (!list.length) this.presetsListEl.appendChild(el("div", "conn-empty", "暂无模板，点击上方「保存当前为模板」创建"));
  }

  openPresetSwitcher(): void {
    if (document.getElementById("preset-switcher-overlay")) return;
    const overlay = el("div", "dialog-overlay") as HTMLDivElement;
    overlay.id = "preset-switcher-overlay";
    const modal = el("div", "modal") as HTMLDivElement;
    modal.style.width = "520px";
    modal.appendChild(el("h2", undefined, "切换工作区模板（Ctrl+K）"));
    const search = document.createElement("input");
    search.placeholder = "搜索模板名称…";
    search.style.cssText = "width:100%;box-sizing:border-box;margin-bottom:10px;";
    const listEl = el("div");
    listEl.style.cssText = "max-height:340px;overflow:auto;display:flex;flex-direction:column;gap:6px;";
    modal.append(search, listEl);
    const closeBtn = this.btn("关闭", "secondary-btn", () => overlay.remove());
    const actions = el("div", "modal-actions");
    actions.appendChild(closeBtn);
    modal.appendChild(actions);
    overlay.appendChild(modal);
    document.body.appendChild(overlay);

    let items: WorkspacePreset[] = [];
    const render = () => {
      const q = search.value.trim().toLowerCase();
      listEl.replaceChildren();
      for (const p of items.filter((x) => !q || x.name.toLowerCase().includes(q))) {
        const b = this.btn(`${p.name}（${p.workspace.tabs.length} 个标签）`, "secondary-btn", async () => {
          overlay.remove();
          await this.callbacks.applyWorkspacePreset(p.workspace);
        });
        b.style.cssText = "text-align:left;width:100%;justify-content:flex-start;";
        listEl.appendChild(b);
      }
      if (!listEl.children.length) listEl.appendChild(el("div", "conn-empty", "无匹配模板"));
    };
    void this.getApi()?.listWorkspacePresets().then((list) => { items = list; render(); });
    search.onkeydown = (e) => { if (e.key === "Escape") overlay.remove(); };
    setTimeout(() => search.focus(), 20);
  }
}
