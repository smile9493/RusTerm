import type { EngineClient, EngineEvent } from "./engine-client";
import type { TunnelInfo, TunnelKind } from "./shared";

type SessionChoice = { id: string; label: string };

function el<K extends keyof HTMLElementTagNameMap>(tag: K, className?: string, text?: string): HTMLElementTagNameMap[K] {
  const n = document.createElement(tag);
  if (className) n.className = className;
  if (text !== undefined) n.textContent = text;
  return n;
}

export class TunnelPanel {
  private tunnels = new Map<string, TunnelInfo>();
  private kindSelect: HTMLSelectElement;
  private sessionSelect: HTMLSelectElement;
  private listenHostInput: HTMLInputElement;
  private listenPortInput: HTMLInputElement;
  private targetHostInput: HTMLInputElement;
  private targetPortInput: HTMLInputElement;
  private remoteSockInput: HTMLInputElement;
  private localSockInput: HTMLInputElement;
  private formHint: HTMLDivElement;
  private listEl: HTMLDivElement;
  private groupTarget: HTMLDivElement;
  private groupRemoteSock: HTMLDivElement;
  private groupLocalSock: HTMLDivElement;
  private getSessions: () => SessionChoice[];
  private getActiveSession: () => string | null;

  constructor(
    container: HTMLElement,
    private getClient: () => EngineClient | null,
    getSessions: () => SessionChoice[],
    getActiveSession: () => string | null,
    private onStatus: (msg: string) => void,
  ) {
    this.getSessions = getSessions;
    this.getActiveSession = getActiveSession;
    const root = el("div", "tunnel-panel");
    container.appendChild(root);

    const head = el("div", "panel-head");
    head.appendChild(el("h3", undefined, "隧道与转发"));
    const refreshBtn = el("button", "text-btn", "同步");
    refreshBtn.type = "button";
    refreshBtn.onclick = () => void this.refreshList();
    head.appendChild(refreshBtn);

    const form = el("div", "tunnel-form");
    const rowSession = el("div", "field");
    rowSession.appendChild(el("label", undefined, "绑定到已打开的会话（共用其 SSH 连接）"));
    this.sessionSelect = document.createElement("select");
    rowSession.appendChild(this.sessionSelect);

    const rowKind = el("div", "field");
    rowKind.appendChild(el("label", undefined, "转发类型"));
    this.kindSelect = document.createElement("select");
    for (const [val, label] of [
      ["local", "本地转发 (-L · direct-tcpip)"],
      ["remote", "远端转发 (-R · tcpip_forward)"],
      ["dynamic", "动态 SOCKS5 (-D · direct-tcpip)"],
      ["uds-local", "本地 Unix Socket → 远端 TCP / Socket"],
      ["uds-remote", "远端 Unix Socket → 本地 TCP / Socket"],
    ] as const) {
      const opt = document.createElement("option");
      opt.value = val;
      opt.textContent = label;
      this.kindSelect.appendChild(opt);
    }
    this.kindSelect.onchange = () => this.updateVisibility();
    rowKind.appendChild(this.kindSelect);

    const listenRow = el("div", "row-2");
    const fLHost = el("div", "field");
    fLHost.appendChild(el("label", undefined, "监听地址（远端/本地）"));
    this.listenHostInput = document.createElement("input");
    this.listenHostInput.value = "127.0.0.1";
    fLHost.appendChild(this.listenHostInput);
    const fLPort = el("div", "field");
    fLPort.appendChild(el("label", undefined, "监听端口 (0=随机)"));
    this.listenPortInput = document.createElement("input");
    this.listenPortInput.type = "number";
    this.listenPortInput.value = "1080";
    this.listenPortInput.min = "0";
    fLPort.appendChild(this.listenPortInput);
    listenRow.append(fLHost, fLPort);

    this.groupTarget = el("div", "row-2");
    const fTHost = el("div", "field");
    fTHost.appendChild(el("label", undefined, "目标主机（相对远端视角）"));
    this.targetHostInput = document.createElement("input");
    this.targetHostInput.value = "127.0.0.1";
    fTHost.appendChild(this.targetHostInput);
    const fTPort = el("div", "field");
    fTPort.appendChild(el("label", undefined, "目标端口"));
    this.targetPortInput = document.createElement("input");
    this.targetPortInput.type = "number";
    this.targetPortInput.placeholder = "如 22 / 8080";
    fTPort.appendChild(this.targetPortInput);
    this.groupTarget.append(fTHost, fTPort);

    this.groupRemoteSock = el("div", "field");
    this.groupRemoteSock.appendChild(el("label", undefined, "远端 Unix Socket 路径"));
    this.remoteSockInput = document.createElement("input");
    this.remoteSockInput.placeholder = "/var/run/docker.sock 或 /tmp/sock";
    this.groupRemoteSock.appendChild(this.remoteSockInput);

    this.groupLocalSock = el("div", "field");
    this.groupLocalSock.appendChild(el("label", undefined, "本地 Unix Socket 路径（可选）"));
    this.localSockInput = document.createElement("input");
    this.localSockInput.placeholder = "留空则连接目标主机:目标端口";
    this.groupLocalSock.appendChild(this.localSockInput);

    this.formHint = el("div", "panel-hint", "本地面板监听始终在本机（引擎进程所在机器）。");
    const actions = el("div", "panel-actions-row");
    const startBtn = el("button", "primary-btn", "启动隧道");
    startBtn.type = "button";
    startBtn.onclick = () => void this.startTunnel();
    actions.appendChild(startBtn);

    form.append(rowSession, rowKind, listenRow, this.groupTarget, this.groupRemoteSock, this.groupLocalSock, this.formHint, actions);
    this.listEl = el("div", "tunnel-list");
    root.append(head, form, el("div", "section-subhead", "活动隧道"), this.listEl);
    this.updateVisibility();
    void this.refreshList();
  }

  refreshSessionOptions(): void {
    const prev = this.sessionSelect.value || this.getActiveSession() || "";
    const list = this.getSessions();
    this.sessionSelect.replaceChildren();
    for (const s of list) {
      const opt = document.createElement("option");
      opt.value = s.id;
      opt.textContent = s.label;
      this.sessionSelect.appendChild(opt);
    }
    if (list.some((s) => s.id === prev)) this.sessionSelect.value = prev;
    else if (this.getActiveSession()) this.sessionSelect.value = this.getActiveSession()!;
  }

  private updateVisibility(): void {
    const k = this.kindSelect.value as TunnelKind;
    this.groupTarget.hidden = k === "dynamic" || (k === "uds-local" && this.remoteSockInput.value.trim() !== "");
    const showListen = k === "local" || k === "remote" || k === "dynamic";
    (this.listenHostInput.closest(".row-2") as HTMLElement).hidden = !showListen;
    this.groupRemoteSock.hidden = k !== "uds-local" && k !== "uds-remote";
    this.groupLocalSock.hidden = k !== "uds-local" && k !== "uds-remote";
    if (k === "dynamic") {
      if (this.listenPortInput.value === "0" || this.listenPortInput.value === "1080") this.listenPortInput.value = "1080";
      this.formHint.textContent = "启动后在系统代理或 curl --socks5-hostname 127.0.0.1:<端口> 中使用，流量经 SSH direct-tcpip 转发。";
    } else if (k === "remote") {
      this.formHint.textContent = "远端端口监听在服务器上，访问远端端口会回连到本机指定的「目标主机:目标端口」。";
    } else {
      this.formHint.textContent = "本地面板监听始终在本机（引擎进程所在机器）。";
    }
  }

  async refreshList(): Promise<void> {
    this.refreshSessionOptions();
    const c = this.getClient();
    if (!c?.connected) return;
    try {
      const res = await c.request<{ tunnels: TunnelInfo[] }>("tunnel.list", {});
      this.tunnels.clear();
      for (const t of res.tunnels) this.tunnels.set(t.id, t);
      this.renderList();
    } catch {
      // 引擎未就绪
    }
  }

  private async startTunnel(): Promise<void> {
    this.updateVisibility();
    const sessionId = this.sessionSelect.value;
    if (!sessionId) {
      this.formHint.textContent = "请先打开并连接一个 SSH 会话，隧道将复用该连接。";
      return;
    }
    const c = this.getClient();
    if (!c?.connected) return;
    const kind = this.kindSelect.value as TunnelKind;
    const listenPort = Number(this.listenPortInput.value || "0");
    const targetPort = Number(this.targetPortInput.value || "0");
    if (kind === "local" && targetPort <= 0) {
      this.formHint.textContent = "本地转发需要填写目标端口。";
      return;
    }
    const id = `tun-${Date.now()}`;
    try {
      const info = await c.request<TunnelInfo>("tunnel.start", {
        id,
        kind,
        sessionId,
        listenHost: this.listenHostInput.value.trim() || "127.0.0.1",
        listenPort,
        targetHost: this.targetHostInput.value.trim() || "127.0.0.1",
        targetPort,
        ...(this.remoteSockInput.value.trim() ? { remoteSocket: this.remoteSockInput.value.trim() } : {}),
        ...(this.localSockInput.value.trim() ? { localSocket: this.localSockInput.value.trim() } : {}),
      });
      this.tunnels.set(info.id, info);
      this.renderList();
      this.onStatus(`隧道已启动：${describeTunnel(info)}`);
    } catch (err) {
      this.formHint.textContent = `启动失败：${String(err)}`;
    }
  }

  private renderList(): void {
    this.listEl.replaceChildren();
    if (!this.tunnels.size) {
      this.listEl.appendChild(el("div", "conn-empty", "当前没有活动的隧道。"));
      return;
    }
    for (const t of this.tunnels.values()) {
      const row = el("div", "tunnel-item");
      const top = el("div", "tunnel-item-top");
      const kindBadge = el("span", `tunnel-badge kind-${t.kind}`, t.kind);
      const title = el("span", "tunnel-desc mono", describeTunnel(t));
      top.append(kindBadge, title);
      const bottom = el("div", "tunnel-item-bottom");
      bottom.appendChild(el("span", "tunnel-state", t.state === "active" ? `运行中 · 绑定 ${sessionShort(t)}` : t.state));
      const stopBtn = el("button", "row-btn danger", "停止");
      stopBtn.type = "button";
      stopBtn.onclick = () => void this.stopTunnel(t.id);
      bottom.appendChild(stopBtn);
      row.append(top, bottom);
      this.listEl.appendChild(row);
    }
  }

  private async stopTunnel(id: string): Promise<void> {
    const c = this.getClient();
    if (!c) return;
    try {
      await c.request("tunnel.stop", { id });
      this.tunnels.delete(id);
      this.renderList();
    } catch (err) {
      this.onStatus(`停止隧道失败: ${String(err)}`);
    }
  }

  handleEvent(evt: EngineEvent): void {
    if (evt.event === "tunnel.opened") {
      const info = evt.data as unknown as TunnelInfo;
      this.tunnels.set(info.id, info);
      this.renderList();
    } else if (evt.event === "tunnel.state") {
      const d = evt.data as { id: string; state: string; error?: string | null };
      const t = this.tunnels.get(d.id);
      if (!t) return;
      if (d.state === "closed") this.tunnels.delete(d.id);
      else {
        t.state = d.state;
        t.error = d.error ?? undefined;
      }
      this.renderList();
    } else if (evt.event === "session.exit") {
      const sid = String(evt.data.id);
      let changed = false;
      for (const [tid, t] of this.tunnels) {
        if (t.sessionId === sid) {
          this.tunnels.delete(tid);
          changed = true;
        }
      }
      if (changed) this.renderList();
    }
  }
}

function describeTunnel(t: TunnelInfo): string {
  switch (t.kind) {
    case "local":
      return `${t.listenHost}:${t.listenPort} → ${t.targetHost}:${t.targetPort}`;
    case "dynamic":
      return `SOCKS5 ${t.listenHost}:${t.listenPort} (远端出口)`;
    case "remote":
      return `远端 ${t.listenHost}:${t.listenPort} → 本地 ${t.targetHost}:${t.targetPort}`;
    case "uds-local":
      return `${t.localSocket} → ${t.remoteSocket || `${t.targetHost}:${t.targetPort}`}`;
    case "uds-remote":
      return `远端 ${t.remoteSocket} → ${t.localSocket || `${t.targetHost}:${t.targetPort}`}`;
  }
}

function sessionShort(t: TunnelInfo): string {
  return t.sessionId || "独立连接";
}
