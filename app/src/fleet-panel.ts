import type { BatchExecRow, BatchPushRow, BridgeApi, ConnectionProfile, ServerStats, StoredProfileSummary, WorkspacePreset, WorkspaceState } from "./shared";
import { flagEmoji } from "./term-tools";
import { confirmDialog, inputDialog } from "./ui-dialog";

type HostItem = {
  key: string;
  label: string;
  group: string;
  countryCode: string;
  tags: string[];
  profileId?: string;
  connectionId?: string;
};

type MatrixEntry = {
  row: HTMLTableRowElement;
  cpuHigh: number;
  error: boolean;
  alert?: boolean;
};

function el<K extends keyof HTMLElementTagNameMap>(tag: K, cls?: string, text?: string): HTMLElementTagNameMap[K] {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text !== undefined) n.textContent = text;
  return n;
}

function formatSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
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
  private bcastCard!: HTMLDivElement;
  private bcastDot!: HTMLSpanElement;
  private bcastHint!: HTMLDivElement;

  // Host pickers
  private opsPickerCount!: HTMLSpanElement;
  private matrixPickerCount!: HTMLSpanElement;

  // Exec / Push
  private execCmd!: HTMLTextAreaElement;
  private execTable!: HTMLDivElement;
  private execSummary!: HTMLSpanElement;
  private execResults: BatchExecRow[] = [];
  private lastExecCommand = "";
  private pushLocal!: HTMLInputElement;
  private pushRemote!: HTMLInputElement;
  private pushResultsEl!: HTMLDivElement;
  private pushSummary!: HTMLSpanElement;

  // Matrix
  private matrixBody!: HTMLTableSectionElement;
  private matrixSummary!: HTMLDivElement;
  private matrixTimer: ReturnType<typeof setInterval> | null = null;
  private matrixIntervalMs = 5000;
  private matrixRows = new Map<string, MatrixEntry>();
  private matrixSourceMode = "connected";
  private matrixPickerWrap!: HTMLDivElement;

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

    const head = el("div", "fleet-header");
    head.appendChild(el("div", "fleet-title", "协同运维"));
    this.subTabBar = el("div", "fleet-subtabs");
    this.subTabBar.setAttribute("role", "tablist");
    const defs = [
      { id: "ops", label: "批量操作" },
      { id: "matrix", label: "集群总览" },
      { id: "presets", label: "模板" },
    ];
    head.appendChild(this.subTabBar);
    this.root.appendChild(head);

    for (const d of defs) {
      const b = el("button", "fleet-subtab" + (d.id === "ops" ? " active" : ""), d.label) as HTMLButtonElement;
      b.type = "button";
      b.dataset.fleetTab = d.id;
      b.setAttribute("role", "tab");
      b.setAttribute("aria-selected", String(d.id === "ops"));
      b.onclick = () => this.selectSub(d.id);
      this.subTabBar.appendChild(b);
      const p = el("div", "fleet-subpage");
      p.id = `fleet-page-${d.id}`;
      p.hidden = d.id !== "ops";
      this.pages[d.id] = p;
      this.root.appendChild(p);
    }

    this.buildOps();
    this.buildMatrix();
    this.buildPresets();
  }

  selectSub(id: string): void {
    this.activeSub = id;
    for (const b of this.subTabBar.querySelectorAll<HTMLButtonElement>("button")) {
      const active = b.dataset.fleetTab === id;
      b.classList.toggle("active", active);
      b.setAttribute("aria-selected", String(active));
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

  private btn(text: string, cls = "secondary-btn", onClick?: () => void, id?: string): HTMLButtonElement {
    const b = el("button", cls, text) as HTMLButtonElement;
    b.type = "button";
    if (id) b.id = id;
    if (onClick) b.onclick = onClick;
    return b;
  }

  private card(titleText: string, desc?: string, rightNode?: HTMLElement): { card: HTMLDivElement; body: HTMLDivElement } {
    const card = el("div", "fleet-card") as HTMLDivElement;
    const head = el("div", "fleet-card-head");
    const titleWrap = el("div", "fleet-card-title-wrap");
    titleWrap.appendChild(el("div", "fleet-card-title", titleText));
    if (desc) titleWrap.appendChild(el("div", "fleet-card-desc", desc));
    head.appendChild(titleWrap);
    if (rightNode) head.appendChild(rightNode);
    const body = el("div", "fleet-card-body") as HTMLDivElement;
    card.append(head, body);
    return { card, body };
  }

  private rebuildHostList(): HostItem[] {
    const out: HostItem[] = [];
    const onlineIds = new Set(this.callbacks.getOpenSessionTargets().map((t) => t.connectionId));
    void onlineIds;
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
    this.hosts = out;
    return out;
  }

  private buildHostPicker(onChange?: () => void, container?: HTMLElement, externalFilter = false): HTMLDivElement {
    const wrap = el("div", "fleet-picker-wrap");
    const toolbar = el("div", "fleet-picker-toolbar");
    const countSpan = el("span", "fleet-count", "已选 0 台");
    const tools = el("div", "fleet-picker-tools");
    const allBtn = this.btn("全选", "text-btn", () => {
      const visible = this.visibleHostsForPicker();
      for (const h of visible) this.checked.add(h.key);
      refresh();
      onChange?.();
    });
    const clearBtn = this.btn("清空", "text-btn", () => {
      if (externalFilter && this.filterEl?.value.trim()) {
        for (const h of this.visibleHostsForPicker()) this.checked.delete(h.key);
      } else {
        this.checked.clear();
      }
      refresh();
      onChange?.();
    });
    tools.append(allBtn, clearBtn);
    toolbar.append(countSpan, tools);

    const box = el("div", "fleet-host-picker") as HTMLDivElement;
    wrap.append(toolbar, box);

    const refresh = () => {
      const hosts = this.rebuildHostList();
      box.replaceChildren();
      const q = externalFilter ? (this.filterEl?.value || "").trim().toLowerCase() : "";
      const visible = hosts.filter((h) => {
        const hay = `${h.label} ${h.group} ${h.countryCode} ${h.tags.join(" ")}`.toLowerCase();
        return !q || hay.includes(q);
      });
      for (const h of visible) {
        const lab = el("label", "fleet-host-row");
        if (this.checked.has(h.key)) lab.classList.add("checked");
        const cb = document.createElement("input");
        cb.type = "checkbox";
        cb.checked = this.checked.has(h.key);
        cb.dataset.hostKey = h.key;
        cb.onchange = () => {
          if (cb.checked) this.checked.add(h.key); else this.checked.delete(h.key);
          refresh();
          onChange?.();
        };
        const flag = h.countryCode ? flagEmoji(h.countryCode) : "";
        const nameEl = el("span", "fleet-host-name", `${flag ? flag + " " : ""}${h.label}`);
        nameEl.title = h.tags.length ? `标签：${h.tags.join(", ")}` : h.label;
        const right = el("span", "fleet-host-meta");
        if (h.connectionId) {
          right.appendChild(el("span", "fleet-online-dot", ""));
          right.title = "已有在线连接";
        } else if (h.group) {
          right.appendChild(el("span", "fleet-host-group", h.group));
        }
        lab.append(cb, nameEl, right);
        box.appendChild(lab);
      }
      if (!box.children.length) {
        box.appendChild(el("div", "fleet-empty", "没有匹配的主机。可先在左侧新建连接或打开终端会话。"));
      }
      countSpan.textContent = `已选 ${this.checked.size} 台`;
      if (externalFilter && this.opsPickerCount) this.opsPickerCount.textContent = countSpan.textContent;
      if (!externalFilter && this.matrixPickerCount) this.matrixPickerCount.textContent = countSpan.textContent;
    };
    refresh();
    (wrap as HTMLDivElement & { _render?: () => void })._render = refresh;
    if (container) container.appendChild(wrap);
    return wrap;
  }

  private visibleHostsForPicker(): HostItem[] {
    const q = (this.filterEl?.value || "").trim().toLowerCase();
    return this.rebuildHostList().filter((h) => {
      const hay = `${h.label} ${h.group} ${h.countryCode} ${h.tags.join(" ")}`.toLowerCase();
      return !q || hay.includes(q);
    });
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

  // ---- 协同运维 ----
  private buildOps(): void {
    const page = this.pages.ops;

    // 1. 命令广播
    const bc = this.card("命令广播", "把键盘输入实时同步到多个分屏或勾选会话");
    this.bcastCard = bc.card;
    const statusRow = el("div", "fleet-status-banner");
    this.bcastDot = el("span", "fleet-status-dot");
    this.bcastStatus = el("span", "fleet-bcast-text", "广播已关闭");
    this.bcastStatus.id = "broadcast-status";
    const spacer = el("span", "fleet-spacer");
    statusRow.append(this.bcastDot, this.bcastStatus, spacer);

    const bcControls = el("div", "fleet-inline-controls");
    const modeSel = document.createElement("select");
    modeSel.id = "broadcast-mode";
    modeSel.className = "fleet-select";
    for (const [v, t] of [["none", "关闭广播"], ["tab", "当前标签全部分屏"], ["custom", "仅下方勾选的主机"]]) {
      const o = document.createElement("option");
      o.value = v; o.textContent = t; modeSel.appendChild(o);
    }
    const toggleBtn = this.btn("开启广播", "secondary-btn", () => {
      this.bcastMode = modeSel.value;
      this.bcastOn = !this.bcastOn;
      if (!this.bcastOn) { this.bcastMode = "none"; modeSel.value = "none"; }
      this.callbacks.setBroadcastState(this.bcastMode as "none" | "tab" | "custom", this.bcastMode === "custom" ? [...this.checked] : []);
      this.applyBroadcastUi(toggleBtn);
    }, "broadcast-toggle-btn");
    modeSel.onchange = () => {
      if (this.bcastOn) {
        this.bcastMode = modeSel.value;
        this.callbacks.setBroadcastState(this.bcastMode as "none" | "tab" | "custom", this.bcastMode === "custom" ? [...this.checked] : []);
        this.bcastStatus.textContent = this.bcastMode === "tab" ? "正在广播到当前标签全部分屏" : "正在广播到勾选目标";
      }
    };
    bcControls.append(modeSel, toggleBtn);
    this.bcastHint = el("div", "fleet-inline-hint", "开启后在终端里敲键即可同步输入；Esc 或点此按钮停止。");
    this.bcastHint.hidden = true;
    bc.body.append(statusRow, bcControls, this.bcastHint);
    page.appendChild(bc.card);

    // 2. 目标主机
    this.filterEl = document.createElement("input");
    this.filterEl.className = "fleet-input fleet-filter-input";
    this.filterEl.placeholder = "按名称 / 分组 / 国家码 / 标签筛选…";
    this.filterEl.oninput = () => this.refreshHostPickers();
    const hostCard = this.card("目标主机", "勾选后用于批量执行、文件分发和指定广播");
    hostCard.card.classList.add("fleet-host-card");
    hostCard.body.append(this.filterEl);
    const pickerHolder = el("div", "fleet-picker-holder");
    const opsWrap = this.buildHostPicker(() => {
      if (this.bcastOn && this.bcastMode === "custom") {
        this.callbacks.setBroadcastState("custom", [...this.checked]);
      }
    }, undefined, true);
    this.hostPickerOps = opsWrap.querySelector(".fleet-host-picker") as HTMLDivElement;
    (this.hostPickerOps as HTMLDivElement & { _render?: () => void })._render = (opsWrap as HTMLDivElement & { _render?: () => void })._render;
    this.opsPickerCount = opsWrap.querySelector(".fleet-count") as HTMLSpanElement;
    pickerHolder.appendChild(opsWrap);
    hostCard.body.appendChild(pickerHolder);
    page.appendChild(hostCard.card);

    // 3. 批量执行
    const execRight = el("span", "fleet-count", "");
    this.execSummary = execRight;
    const ex = this.card("批量执行", "在勾选主机上并发执行命令并汇总输出", execRight);
    this.execCmd = document.createElement("textarea");
    this.execCmd.id = "batch-exec-command";
    this.execCmd.className = "fleet-textarea mono";
    this.execCmd.rows = 2;
    this.execCmd.placeholder = "输入命令，例如：uptime && df -h /";
    const execBtns = el("div", "fleet-btn-row");
    execBtns.append(
      this.btn("并发执行", "primary-btn", () => void this.runBatchExec(), "batch-exec-run-btn"),
      this.btn("导出执行报告", "secondary-btn", () => void this.exportExecReport(), "batch-exec-export-btn"),
    );
    this.execTable = el("div", "fleet-table-wrap") as HTMLDivElement;
    this.execTable.id = "batch-exec-results";
    ex.body.append(this.execCmd, execBtns, this.execTable);
    page.appendChild(ex.card);

    // 4. 批量分发
    const pushRight = el("span", "fleet-count", "");
    this.pushSummary = pushRight;
    const pu = this.card("批量分发", "并行 SFTP 上传并核对远端 SHA256", pushRight);
    const localRow = el("div", "fleet-field-row");
    const localLabel = el("label", "fleet-label", "本地文件");
    const pushInputWrap = el("div", "fleet-input-group");
    this.pushLocal = document.createElement("input");
    this.pushLocal.id = "batch-push-local";
    this.pushLocal.className = "fleet-input";
    this.pushLocal.placeholder = "脚本 / 配置 / 证书路径";
    pushInputWrap.append(this.pushLocal, this.btn("浏览…", "secondary-btn", () => {
      void this.getApi()?.pickFile("选择要分发的文件").then((f) => { if (f) this.pushLocal.value = f; });
    }));
    localRow.append(localLabel, pushInputWrap);

    const remoteRow = el("div", "fleet-field-row");
    const remoteLabel = el("label", "fleet-label", "远端目录");
    this.pushRemote = document.createElement("input");
    this.pushRemote.id = "batch-push-remote-dir";
    this.pushRemote.className = "fleet-input";
    this.pushRemote.value = "/tmp";
    this.pushRemote.placeholder = "远端目标目录，如 /tmp";
    remoteRow.append(remoteLabel, this.pushRemote);

    const pushBtnRow = el("div", "fleet-btn-row");
    pushBtnRow.append(this.btn("并行分发并校验 SHA256", "primary-btn", () => void this.runBatchPush(), "batch-push-run-btn"));

    this.pushResultsEl = el("div", "fleet-table-wrap") as HTMLDivElement;
    this.pushResultsEl.id = "batch-push-results";
    pu.body.append(localRow, remoteRow, pushBtnRow, this.pushResultsEl);
    page.appendChild(pu.card);
  }

  private hostPickerOps!: HTMLDivElement;

  private applyBroadcastUi(toggleBtn: HTMLButtonElement): void {
    toggleBtn.textContent = this.bcastOn ? "停止广播" : "开启广播";
    toggleBtn.classList.toggle("primary-btn", !this.bcastOn);
    toggleBtn.classList.toggle("secondary-btn", this.bcastOn);
    toggleBtn.classList.toggle("fleet-bcast-stop", this.bcastOn);
    this.bcastCard.classList.toggle("broadcasting", this.bcastOn);
    this.bcastDot.classList.toggle("on", this.bcastOn);
    this.bcastStatus.textContent = this.bcastOn
      ? (this.bcastMode === "tab" ? "正在广播：当前标签全部分屏" : "正在广播：勾选目标")
      : "广播已关闭";
    this.bcastHint.hidden = !this.bcastOn;
    document.getElementById("app")?.classList.toggle("broadcasting", this.bcastOn);
  }

  private refreshHostPickers(): void {
    for (const wrap of this.root.querySelectorAll<HTMLDivElement>(".fleet-picker-wrap")) {
      (wrap as HTMLDivElement & { _render?: () => void })._render?.();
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
    this.execSummary.textContent = `执行中 · ${targets.length} 台`;
    this.execTable.replaceChildren(el("div", "fleet-progress-note", `正在对 ${targets.length} 台主机并发执行…`));
    this.execResults = await api.batchExec(targets, command).catch((e) => [{ name: "批量执行", code: -1, durationMs: 0, stdout: "", stderr: "", error: String(e) }]);
    this.renderExecTable();
  }

  private renderExecTable(): void {
    this.execTable.replaceChildren();
    const okCount = this.execResults.filter((r) => r.code === 0).length;
    this.execSummary.textContent = `共 ${this.execResults.length} 台 · ${okCount} 成功`;
    const table = el("table", "fleet-table exec-table");
    table.innerHTML = `<thead><tr><th>主机</th><th>退出码</th><th>耗时</th><th></th></tr></thead>`;
    const tbody = el("tbody");
    for (const r of this.execResults) {
      const tr = el("tr", "exec-main-row");
      tr.dataset.exitCode = String(r.code);
      const nameTd = el("td", "exec-host-cell");
      const flag = r.countryCode ? flagEmoji(r.countryCode) : "";
      nameTd.textContent = `${flag ? flag + " " : ""}${r.name}`;
      nameTd.title = r.countryCode ? `${r.name} [${r.countryCode}]` : r.name;
      const codeCell = el("td");
      const badge = el("span", `exit-badge ${r.code === 0 ? "ok" : "bad"}`, String(r.code ?? "-"));
      codeCell.appendChild(badge);
      const durTd = el("td", "mono fleet-dim", r.durationMs >= 1000 ? `${(r.durationMs / 1000).toFixed(1)}s` : `${r.durationMs}ms`);

      const tdToggle = el("td", "exec-toggle-cell");
      const detailTr = el("tr", "exec-detail-row");
      const tdDetail = el("td") as HTMLTableCellElement;
      tdDetail.colSpan = 4;
      tdDetail.hidden = true;
      const pre = el("pre", "fleet-pre", [r.stdout, r.stderr, r.error].filter(Boolean).join("\n") || "（无输出）");
      tdDetail.appendChild(pre);
      detailTr.appendChild(tdDetail);
      const b = this.btn("详情", "text-btn", () => {
        tdDetail.hidden = !tdDetail.hidden;
        tr.classList.toggle("expanded", !tdDetail.hidden);
        b.textContent = tdDetail.hidden ? "详情" : "收起";
      });
      tdToggle.appendChild(b);
      tr.append(nameTd, codeCell, durTd, tdToggle);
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
    this.pushSummary.textContent = `分发中 · ${targets.length} 台`;
    this.pushResultsEl.replaceChildren(el("div", "fleet-progress-note", `正在向 ${targets.length} 台主机分发并校验 SHA256…`));
    const rows: BatchPushRow[] = await api.batchPush(targets, localPath, remoteDir).catch((e) => [{ name: "批量分发", ok: false, bytes: 0, error: String(e) }]);
    this.pushResultsEl.replaceChildren();
    const okCount = rows.filter((r) => r.ok).length;
    this.pushSummary.textContent = `${okCount}/${rows.length} 成功`;
    const table = el("table", "fleet-table push-table");
    table.innerHTML = `<thead><tr><th>主机</th><th>结果</th><th>SHA256</th><th>大小</th></tr></thead>`;
    const tb = el("tbody");
    for (const r of rows) {
      const tr = el("tr");
      tr.dataset.pushOk = String(r.ok);
      tr.title = r.error || "";
      tr.append(
        el("td", "exec-host-cell", r.name),
        el("td", r.ok ? "fleet-ok" : "fleet-bad", r.ok ? "成功" : "失败"),
        el("td", r.sha256Ok ? "fleet-ok" : "fleet-bad", r.sha256Ok ? "一致" : "不一致"),
        el("td", "fleet-dim mono", formatSize(r.bytes)),
      );
      tb.appendChild(tr);
    }
    table.appendChild(tb);
    this.pushResultsEl.appendChild(table);
  }

  // ---- Fleet Matrix ----
  private buildMatrix(): void {
    const page = this.pages.matrix;

    const headBar = el("div", "fleet-toolbar-bar");
    const srcSel = document.createElement("select");
    srcSel.id = "matrix-source";
    srcSel.className = "fleet-select";
    for (const [v, t] of [["connected", "所有已连接会话"], ["selected", "仅勾选主机"]]) {
      const o = document.createElement("option"); o.value = v; o.textContent = t; srcSel.appendChild(o);
    }
    srcSel.onchange = () => {
      this.matrixSourceMode = srcSel.value;
      this.matrixPickerWrap.hidden = this.matrixSourceMode !== "selected";
      void this.pollMatrix();
    };
    const intervalWrap = el("div", "fleet-interval-wrap");
    const intervalLabel = el("span", "fleet-dim", "每");
    const intervalSel = document.createElement("select");
    intervalSel.id = "matrix-interval";
    intervalSel.className = "fleet-select compact";
    for (const s of [2, 5, 10, 30]) {
      const o = document.createElement("option"); o.value = String(s); o.textContent = `${s}s`; if (s === 5) o.selected = true; intervalSel.appendChild(o);
    }
    intervalSel.onchange = () => { this.matrixIntervalMs = Number(intervalSel.value) * 1000; this.restartMatrixTimer(); };
    intervalWrap.append(intervalLabel, intervalSel);
    headBar.append(srcSel, intervalWrap, this.btn("刷新", "secondary-btn", () => void this.pollMatrix(), "matrix-refresh-btn"));
    page.appendChild(headBar);

    this.matrixSummary = el("div", "matrix-summary-bar");
    this.matrixSummary.id = "matrix-summary";
    page.appendChild(this.matrixSummary);

    const box = el("div", "fleet-matrix-list") as HTMLDivElement;
    box.id = "fleet-matrix";
    const table = el("table", "fleet-table matrix-table");
    table.innerHTML = `<thead><tr><th>名称</th><th>国家</th><th>CPU</th><th>内存</th><th>根磁盘</th><th>网络 RX/TX</th><th>RTT</th></tr></thead>`;
    this.matrixBody = el("tbody");
    this.matrixBody.id = "fleet-matrix-body";
    table.appendChild(this.matrixBody);
    box.appendChild(table);
    page.appendChild(box);
    page.appendChild(el("div", "fleet-footnote", "磁盘 > 90% 或持续高 CPU、断连节点会自动标红置顶；点击卡片跳转到对应终端标签。"));

    this.matrixPickerWrap = el("div", "fleet-matrix-picker");
    this.buildHostPicker(() => { if (this.matrixSourceMode === "selected") void this.pollMatrix(); }, this.matrixPickerWrap);
    this.matrixPickerCount = this.matrixPickerWrap.querySelector(".fleet-count") as HTMLSpanElement;
    page.appendChild(this.matrixPickerWrap);
    this.matrixPickerWrap.hidden = true;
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

  private renderMetricCell(label: string, pct: number): HTMLElement {
    const cell = el("div", "metric-cell");
    const top = el("div", "metric-top");
    const val = el("span", "metric-val" + (pct > 90 ? " danger" : pct > 75 ? " warn" : ""), `${label} ${pct.toFixed(pct >= 100 ? 0 : 1)}%`);
    const bar = el("div", "metric-bar");
    const fill = el("div", "metric-fill" + (pct > 90 ? " danger" : pct > 75 ? " warn" : ""));
    fill.style.width = `${Math.min(100, Math.max(2, pct))}%`;
    bar.appendChild(fill);
    top.appendChild(val);
    cell.append(top, bar);
    return cell;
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
        const tr = el("tr", "matrix-card-row");
        tr.dataset.connId = cid;
        const td = el("td", "matrix-card-td");
        td.colSpan = 7;
        tr.appendChild(td);
        entry = { row: tr, cpuHigh: 0, error: false };
        this.matrixRows.set(cid, entry);
      }
      const tr = entry.row;
      tr.dataset.connId = cid;
      tr.onclick = () => this.callbacks.onJumpToConnection(cid, c.profile);
      const td = tr.querySelector("td") as HTMLTableCellElement;
      try {
        const t0 = performance.now();
        const s = await api.statsNow(cid);
        const rtt = Math.round(performance.now() - t0);
        const cpu = s.cpuPercent ?? 0;
        const mem = s.mem.percent ?? 0;
        const disk = s.disk.percent ?? 0;
        entry.cpuHigh = cpu > 90 ? entry.cpuHigh + 1 : 0;
        const alert = disk > 90 || entry.cpuHigh >= 2 || entry.error;
        entry.alert = alert;
        tr.className = alert ? "matrix-card-row matrix-alert" : "matrix-card-row";
        const flag = c.countryCode ? flagEmoji(c.countryCode) : "";
        const wrap = el("div", "matrix-card");
        const row1 = el("div", "matrix-card-top");
        const nameWrap = el("div", "matrix-card-name");
        nameWrap.appendChild(el("span", undefined, `${flag ? flag + " " : ""}${c.label}`));
        const statusPill = el("span", alert ? "matrix-pill alert" : "matrix-pill ok", alert ? "告警" : "正常");
        row1.append(nameWrap, statusPill);

        const metrics = el("div", "matrix-metrics");
        metrics.append(this.renderMetricCell("CPU", cpu), this.renderMetricCell("内存", mem), this.renderMetricCell("磁盘", disk));

        const row3 = el("div", "matrix-card-foot");
        row3.append(
          el("span", undefined, `RX/TX ${Math.round((s.net.rxBytesPerSec ?? 0) / 1024)}K / ${Math.round((s.net.txBytesPerSec ?? 0) / 1024)}K`),
          el("span", undefined, `RTT ${rtt}ms`),
        );
        wrap.append(row1, metrics, row3);
        td.replaceChildren(wrap);
      } catch {
        entry.alert = true;
        tr.className = "matrix-card-row matrix-alert";
        const wrap = el("div", "matrix-card");
        const row1 = el("div", "matrix-card-top");
        row1.append(el("div", "matrix-card-name", c.label), el("span", "matrix-pill alert", "断连"));
        wrap.append(row1, el("div", "matrix-error-text", "节点断连或采样失败（已自动置顶）"));
        td.replaceChildren(wrap);
      }
    }));
    for (const cid of [...this.matrixRows.keys()]) {
      if (!activeCids.has(cid)) this.matrixRows.delete(cid);
    }
    const entries = [...this.matrixRows.values()];
    entries.sort((a, b) => Number(Boolean(b.alert)) - Number(Boolean(a.alert)));
    this.matrixBody.replaceChildren();
    for (const e of entries) this.matrixBody.appendChild(e.row);
    const alerts = entries.filter((e) => e.alert).length;
    this.matrixSummary.replaceChildren(
      el("span", undefined, `节点 ${entries.length} 个`),
      el("span", alerts ? "fleet-bad" : "matrix-ok-text", alerts ? `告警 ${alerts} 个` : "全部正常"),
    );
  }

  // ---- 工作区模板 ----
  private buildPresets(): void {
    const page = this.pages.presets;
    const topCard = this.card("工作区模板", "保存当前标签与分屏布局，一键恢复多台机器场景（不保存口令与回滚）");
    const bar = el("div", "fleet-btn-row");
    bar.append(
      this.btn("保存当前为模板", "primary-btn", () => void this.saveCurrentPreset(), "preset-save-current-btn"),
      this.btn("切换模板 (Ctrl+K)", "secondary-btn", () => this.openPresetSwitcher()),
    );
    topCard.body.appendChild(bar);
    page.appendChild(topCard.card);

    const listCard = this.card("已保存的模板");
    this.presetsListEl = el("div", "presets-list") as HTMLDivElement;
    this.presetsListEl.id = "workspace-presets-list";
    listCard.body.appendChild(this.presetsListEl);
    page.appendChild(listCard.card);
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
      const info = el("div", "preset-info");
      info.appendChild(el("div", "preset-name", p.name));
      const names = p.workspace.tabs.slice(0, 3).map((t) => t.profile?.name || t.profile?.host).filter(Boolean).join("、");
      info.appendChild(el("div", "preset-sub", `${p.workspace.tabs.length} 个标签${names ? ` · ${names}` : ""}`));

      const btns = el("div", "preset-actions");
      btns.append(
        this.btn("应用", "primary-btn small-btn-compact", () => { void this.callbacks.applyWorkspacePreset(p.workspace); }),
        this.btn("删除", "secondary-btn small-btn-compact danger-text", async () => {
          if (!(await confirmDialog("删除模板", `确定删除模板「${p.name}」吗？`, "删除"))) return;
          await api.deleteWorkspacePreset(p.id);
          await this.refreshPresets();
        }),
      );
      row.append(info, btns);
      this.presetsListEl.appendChild(row);
    }
    if (!list.length) {
      const empty = el("div", "preset-empty");
      empty.appendChild(el("div", "preset-empty-title", "还没有保存过模板"));
      empty.appendChild(el("div", "fleet-inline-hint", "先打开一组常用的 SSH 标签和分屏，再点击上方「保存当前为模板」，之后按 Ctrl+K 可快速切换整套环境。"));
      this.presetsListEl.appendChild(empty);
    }
  }

  openPresetSwitcher(): void {
    if (document.getElementById("preset-switcher-overlay")) return;
    const overlay = el("div", "dialog-overlay") as HTMLDivElement;
    overlay.id = "preset-switcher-overlay";
    const modal = el("div", "modal preset-switcher-modal") as HTMLDivElement;
    modal.style.width = "520px";
    modal.appendChild(el("h2", undefined, "切换工作区模板"));
    const sub = el("div", "fleet-card-desc", "选择一套已保存的标签与分屏布局并重新连接，按 Esc 关闭");
    const search = document.createElement("input");
    search.className = "fleet-input";
    search.placeholder = "搜索模板名称…";
    search.style.margin = "8px 0 10px";
    const listEl = el("div", "preset-switcher-list");
    modal.append(sub, search, listEl);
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
        const item = el("button", "preset-switcher-item");
        item.type = "button";
        const textWrap = el("div", "preset-switcher-text");
        textWrap.append(
          el("div", "preset-name", p.name),
          el("div", "preset-sub", `${p.workspace.tabs.length} 个标签 · ${p.workspace.tabs.map((t) => t.profile?.name || t.profile?.host).filter(Boolean).slice(0, 3).join(" / ")}`),
        );
        item.append(textWrap, el("span", "preset-switcher-go", "应用 →"));
        item.onclick = async () => {
          overlay.remove();
          await this.callbacks.applyWorkspacePreset(p.workspace);
        };
        listEl.appendChild(item);
      }
      if (!listEl.children.length) listEl.appendChild(el("div", "conn-empty", "无匹配模板"));
    };
    void this.getApi()?.listWorkspacePresets().then((list) => { items = list; render(); });
    search.oninput = () => render();
    overlay.addEventListener("keydown", (e) => { if (e.key === "Escape") overlay.remove(); });
    setTimeout(() => search.focus(), 20);
  }
}
