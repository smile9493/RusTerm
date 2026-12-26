import type { BridgeApi, ConnectionProfile, TunnelInfo, TunnelKind, TunnelSpec } from "./shared";

type ConnChoice = { connectionId: string; label: string; profile: ConnectionProfile };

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
  private getConnections: () => ConnChoice[];
  private getActiveConnection: () => string | null;
  private getSavedProfiles: () => ConnectionProfile[];
  private refreshVault: () => Promise<void>;

  constructor(
    container: HTMLElement,
    private getApi: () => BridgeApi | null,
    getConnections: () => ConnChoice[],
    getActiveConnection: () => string | null,
    getSavedProfiles: () => ConnectionProfile[],
    refreshVault: () => Promise<void>,
    private onStatus: (msg: string) => void,
  ) {
    this.getConnections = getConnections;
    this.getActiveConnection = getActiveConnection;
    this.getSavedProfiles = getSavedProfiles;
    this.refreshVault = refreshVault;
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
    rowSession.appendChild(el("label", undefined, "隧道运行连接（选 Connection 复用，或选已存 Profile 独立运行）"));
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
    startBtn.onclick = () => void this.startTunnel(false);
    const saveStartBtn = el("button", "small-btn", "保存到 Profile 并启动");
    saveStartBtn.type = "button";
    saveStartBtn.title = "把当前隧道模板保存进该连接的 Profile.tunnels，后续重连自动拉起";
    saveStartBtn.onclick = () => void this.startTunnel(true);
    actions.append(startBtn, saveStartBtn);

    form.append(rowSession, rowKind, listenRow, this.groupTarget, this.groupRemoteSock, this.groupLocalSock, this.formHint, actions);
    this.listEl = el("div", "tunnel-list");
    root.append(head, form, el("div", "section-subhead", "活动隧道"), this.listEl);
    this.updateVisibility();
    void this.refreshList();
  }

  refreshSessionOptions(): void {
    const prev = this.sessionSelect.value || this.getActiveConnection() || "";
    this.sessionSelect.replaceChildren();
    for (const c of this.getConnections()) {
      const opt = document.createElement("option");
      opt.value = `conn:${c.connectionId}`;
      opt.textContent = `连接：${c.label}`;
      this.sessionSelect.appendChild(opt);
    }
    for (const p of this.getSavedProfiles()) {
      const opt = document.createElement("option");
      opt.value = `profile:${p.id ?? ""}`;
      opt.textContent = `独立 Profile：${p.name}`;
      this.sessionSelect.appendChild(opt);
    }
    if (prev && [...this.sessionSelect.options].some((o) => o.value === prev)) this.sessionSelect.value = prev;
    else if (this.getActiveConnection()) this.sessionSelect.value = `conn:${this.getActiveConnection()!}`;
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
      this.formHint.textContent = "本地面板监听始终在本机（引擎进程所在机器）。关闭终端窗格不会断开隧道。";
    }
  }

  async refreshList(): Promise<void> {
    this.refreshSessionOptions();
    const api = this.getApi();
    if (!api) return;
    try {
      const list = await api.tunnelList();
      this.tunnels.clear();
      for (const t of list) this.tunnels.set(t.id, t);
      this.renderList();
    } catch {
      // 引擎未就绪
    }
  }

  private readSpec(): TunnelSpec | null {
    const kind = this.kindSelect.value as TunnelKind;
    const listenPort = Number(this.listenPortInput.value || "0");
    const targetPort = Number(this.targetPortInput.value || "0");
    if (kind === "local" && targetPort <= 0) {
      this.formHint.textContent = "本地转发需要填写目标端口。";
      return null;
    }
    return {
      kind,
      listenHost: this.listenHostInput.value.trim() || "127.0.0.1",
      listenPort,
      targetHost: this.targetHostInput.value.trim() || "127.0.0.1",
      targetPort,
      ...(this.remoteSockInput.value.trim() ? { remoteSocket: this.remoteSockInput.value.trim() } : {}),
      ...(this.localSocketValue() ? { localSocket: this.localSocketValue() } : {}),
    };
  }

  private localSocketValue(): string {
    return this.localSockInput.value.trim();
  }

  private async startTunnel(saveToProfile: boolean): Promise<void> {
    this.updateVisibility();
    const selected = this.sessionSelect.value;
    const spec = this.readSpec();
    if (!selected || !spec) {
      if (!selected) this.formHint.textContent = "请选择隧道运行的 Connection 或已保存的 Profile。";
      return;
    }
    const api = this.getApi();
    if (!api) return;
    const id = `tun-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
    try {
      let info: TunnelInfo;
      if (selected.startsWith("conn:")) {
        const connectionId = selected.slice(5);
        info = await api.tunnelStart({
          id,
          ...spec,
          connectionId,
        });
        if (saveToProfile) {
          await this.persistTunnelToProfile(connectionId, spec);
        }
      } else {
        const profileId = selected.slice(8);
        // 独立隧道：主进程为该 Profile 建专用 Connection，不与任何终端 PTY 生命周期绑定
        info = await api.tunnelStart({
          id,
          ...spec,
          profileId,
        });
        if (saveToProfile) await this.persistTunnelToProfileById(profileId, spec);
      }
      this.tunnels.set(info.id, info);
      this.renderList();
      this.onStatus(`隧道已启动：${describeTunnel(info)}`);
    } catch (err) {
      this.formHint.textContent = `启动失败：${String(err)}`;
    }
  }

  private async persistTunnelToProfile(connectionId: string, spec: TunnelSpec): Promise<void> {
    const choice = this.getConnections().find((c) => c.connectionId === connectionId);
    if (!choice) return;
    const profiles = this.getSavedProfiles();
    const existing =
      (choice.profile.id ? profiles.find((p) => p.id === choice.profile.id) : undefined) ??
      profiles.find((p) => p.name === choice.profile.name) ??
      choice.profile;
    await this.persistSpec(existing, spec);
  }

  private async persistTunnelToProfileById(profileId: string, spec: TunnelSpec): Promise<void> {
    const existing = this.getSavedProfiles().find((p) => p.id === profileId);
    if (!existing) {
      this.onStatus("未找到目标 Profile，隧道模板未保存。");
      return;
    }
    await this.persistSpec(existing, spec);
  }

  private async persistSpec(existing: ConnectionProfile, spec: TunnelSpec): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    // 避免同一监听端点重复保存
    const prev = existing.tunnels ?? [];
    const filtered = prev.filter((t) => !(t.kind === spec.kind && t.listenPort === spec.listenPort && t.listenHost === spec.listenHost));
    const tunnels = [...filtered, spec];
    const res = await api.saveConnection({ ...existing, tunnels }, null);
    if (res.ok) {
      await this.refreshVault();
      this.onStatus("隧道已保存到连接 Profile，后续连接该配置会自动拉起。");
    } else {
      this.onStatus(`隧道模板保存失败：${res.error ?? "未知错误"}`);
    }
  }

  /** 标签 Connection 重开时重放 Profile.tunnels 自动隧道 */
  async replayProfileTunnels(connectionId: string, profile: ConnectionProfile): Promise<void> {
    const api = this.getApi();
    if (!api || !profile.tunnels?.length) return;
    const fresh = this.getSavedProfiles().find((p) => p.id === profile.id) ?? profile;
    // 避免同一连接上重复重放相同监听端点的自动隧道
    const runningSpecs = new Set(
      [...this.tunnels.values()]
        .filter((t) => t.connectionId === connectionId && t.state === "active")
        .map((t) => `${t.kind}:${t.listenHost}:${t.listenPort}`),
    );
    for (const spec of fresh.tunnels ?? []) {
      const key = `${spec.kind}:${spec.listenHost}:${spec.listenPort}`;
      if (runningSpecs.has(key)) continue;
      runningSpecs.add(key);
      const id = `tun-auto-${Date.now()}-${Math.floor(Math.random() * 1e4)}`;
      try {
        const info = await api.tunnelStart({ id, ...spec, connectionId });
        this.tunnels.set(info.id, info);
      } catch (err) {
        this.onStatus(`自动隧道启动失败：${String(err)}`);
      }
    }
    this.renderList();
  }

  hasAutoTunnels(profile: ConnectionProfile): boolean {
    return Boolean(profile.tunnels && profile.tunnels.length > 0);
  }

  hasTunnelsOnConnection(connectionId: string): boolean {
    return [...this.tunnels.values()].some((t) => t.connectionId === connectionId);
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
      bottom.appendChild(el("span", "tunnel-state", t.state === "active" ? `运行中 · ${t.connectionId ? "绑定连接" : "独立连接"}` : t.state));
      const saveBtn = el("button", "row-btn", "存入 Profile");
      saveBtn.type = "button";
      saveBtn.onclick = async () => {
        const choice = this.getConnections().find((c) => c.connectionId === t.connectionId);
        if (!choice) {
          this.onStatus("该隧道未绑定活动 Connection，无法定位 Profile。");
          return;
        }
        await this.persistTunnelToProfile(choice.connectionId, {
          kind: t.kind,
          listenHost: t.listenHost,
          listenPort: t.listenPort,
          targetHost: t.targetHost,
          targetPort: t.targetPort,
          ...(t.remoteSocket ? { remoteSocket: t.remoteSocket } : {}),
          ...(t.localSocket ? { localSocket: t.localSocket } : {}),
        });
      };
      const stopBtn = el("button", "row-btn danger", "停止");
      stopBtn.type = "button";
      stopBtn.onclick = () => void this.stopTunnel(t.id);
      bottom.append(stopBtn, saveBtn);
      row.append(top, bottom);
      this.listEl.appendChild(row);
    }
  }

  private async stopTunnel(id: string): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    try {
      await api.tunnelStop(id);
      this.tunnels.delete(id);
      this.renderList();
    } catch (err) {
      this.onStatus(`停止隧道失败: ${String(err)}`);
    }
  }

  handleEvent(evt: { event: string; data: Record<string, unknown> }): void {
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
