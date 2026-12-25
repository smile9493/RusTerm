import type { EngineClient, EngineEvent } from "./engine-client";
import type { BridgeApi, ConnectionProfile, SftpEntry } from "./shared";
import { confirmDialog, inputDialog } from "./ui-dialog";

function el<K extends keyof HTMLElementTagNameMap>(tag: K, className?: string, text?: string): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function fmtSize(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

function fmtTime(mtime?: number | null): string {
  if (!mtime) return "";
  return new Date(mtime * 1000).toLocaleString("zh-CN", { hour12: false, month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit" });
}

type TransferRow = {
  id: string;
  label: string;
  direction: "upload" | "download";
  transferred: number;
  total: number;
  done: boolean;
  ok?: boolean;
  error?: string;
  rowEl: HTMLDivElement;
  barEl: HTMLDivElement;
  statusEl: HTMLSpanElement;
  cancelBtn: HTMLButtonElement;
};

export class SftpPanel {
  private root: HTMLDivElement;
  private toolbar: HTMLDivElement;
  private targetLabelEl: HTMLSpanElement;
  private pathInput: HTMLInputElement;
  private statusEl: HTMLDivElement;
  private listEl: HTMLDivElement;
  private transfersEl: HTMLDivElement;
  private sftpId: string | null = null;
  private sftpSessionId: string | null = null;
  private cwd = ".";
  private rows: SftpEntry[] = [];
  private transfers = new Map<string, TransferRow>();
  private activeProfile: { sessionId: string; profile: ConnectionProfile } | null = null;

  constructor(
    private container: HTMLElement,
    private getClient: () => EngineClient | null,
    private getApi: () => BridgeApi | null,
    private onStatus: (msg: string) => void,
  ) {
    this.root = el("div", "sftp-panel");
    container.appendChild(this.root);

    const head = el("div", "panel-head");
    head.appendChild(el("h3", undefined, "SFTP 文件"));
    const closeSftp = el("button", "text-btn", "断开");
    closeSftp.type = "button";
    closeSftp.title = "断开当前 SFTP 会话";
    closeSftp.onclick = () => void this.disconnectCurrent();
    const useActive = el("button", "text-btn", "跟随会话");
    useActive.type = "button";
    useActive.onclick = () => {
      if (this.activeProfile) void this.ensureForSession(this.activeProfile.sessionId, this.activeProfile.profile);
    };
    const headBtns = el("div", "panel-head-actions");
    headBtns.append(useActive, closeSftp);
    head.appendChild(headBtns);

    this.targetLabelEl = el("span", "sftp-target", "尚未连接文件会话");
    const targetBar = el("div", "sftp-target-bar");
    targetBar.appendChild(this.targetLabelEl);

    this.toolbar = el("div", "sftp-toolbar");
    this.pathInput = document.createElement("input");
    this.pathInput.type = "text";
    this.pathInput.placeholder = "远程路径";
    this.pathInput.className = "sftp-path-input";
    this.pathInput.onkeydown = (e) => {
      if (e.key === "Enter") void this.loadPath(this.pathInput.value);
    };

    const btnUp = el("button", "small-btn", "上级");
    btnUp.type = "button";
    btnUp.onclick = () => {
      const p = this.cwd.replace(/\/+$/, "");
      const idx = p.lastIndexOf("/");
      void this.loadPath(idx <= 0 ? "/" : p.slice(0, idx));
    };
    const btnRefresh = el("button", "small-btn", "刷新");
    btnRefresh.type = "button";
    btnRefresh.onclick = () => void this.loadPath(this.cwd);
    const btnMkdir = el("button", "small-btn", "新建目录");
    btnMkdir.type = "button";
    btnMkdir.onclick = () => void this.mkdirPrompt();
    const btnUpload = el("button", "small-btn accent-outline", "上传文件…");
    btnUpload.type = "button";
    btnUpload.onclick = () => void this.uploadDialog();

    this.toolbar.append(this.pathInput, btnUp, btnRefresh, btnMkdir, btnUpload);
    this.statusEl = el("div", "panel-hint", "双击目录进入，双击文件下载到本机。");
    this.listEl = el("div", "sftp-list");
    this.transfersEl = el("div", "sftp-transfers");
    this.root.append(head, targetBar, this.toolbar, this.statusEl, this.listEl, this.transfersEl);
  }

  /** 当前聚焦会话变化时调用；若跟随目标则自动连接复用会话的 SFTP */
  notifyActiveSession(sessionId: string | null, profile: ConnectionProfile | undefined): void {
    this.activeProfile = sessionId && profile ? { sessionId, profile } : null;
    if (!this.sftpId && sessionId && profile) {
      void this.ensureForSession(sessionId, profile);
    }
  }

  async ensureForSession(sessionId: string, profile: ConnectionProfile): Promise<void> {
    if (this.sftpId && this.sftpSessionId === sessionId) return;
    await this.disconnectCurrent();
    const c = this.getClient();
    if (!c) {
      this.statusEl.textContent = "引擎未连接";
      return;
    }
    const id = `sftp-${sessionId}-${Date.now()}`;
    this.statusEl.textContent = "正在连接 SFTP 子系统…";
    try {
      const res = await c.request<{ cwd: string }>("sftp.connect", { id, sessionId });
      this.sftpId = id;
      this.sftpSessionId = sessionId;
      this.targetLabelEl.textContent = `复用会话：${profile.name} (${profile.username ? profile.username + "@" : ""}${profile.host})`;
      await this.loadPath(res.cwd || ".");
    } catch (err) {
      this.sftpId = null;
      this.sftpSessionId = null;
      this.statusEl.textContent = `SFTP 连接失败：${String(err)}`;
    }
  }

  async disconnectCurrent(): Promise<void> {
    const c = this.getClient();
    if (this.sftpId && c?.connected) {
      try {
        await c.request("sftp.disconnect", { id: this.sftpId });
      } catch {
        // 忽略已断开的 SFTP
      }
    }
    this.sftpId = null;
    this.sftpSessionId = null;
    this.rows = [];
    this.listEl.replaceChildren();
    this.targetLabelEl.textContent = "尚未连接文件会话";
    this.statusEl.textContent = "已断开 SFTP。切换到某个已连接的终端时会自动跟随连接。";
  }

  private requireSftp(): string | null {
    if (!this.sftpId) {
      this.statusEl.textContent = "请先打开一个已连接的终端会话（SFTP 复用其连接），或点击「跟随会话」。";
    }
    return this.sftpId;
  }

  async loadPath(path: string): Promise<void> {
    const sid = this.requireSftp();
    const c = this.getClient();
    if (!sid || !c) return;
    try {
      const res = await c.request<{ cwd: string; entries: SftpEntry[] }>("sftp.list", { id: sid, path: path.trim() || "." });
      this.cwd = res.cwd;
      this.pathInput.value = res.cwd;
      this.rows = res.entries;
      this.statusEl.textContent = `${res.entries.length} 项 · 双击目录进入，双击文件下载`;
      this.renderList();
    } catch (err) {
      this.statusEl.textContent = `读取目录失败：${String(err)}`;
    }
  }

  private renderList(): void {
    this.listEl.replaceChildren();
    for (const item of this.rows) {
      const row = el("div", "sftp-row");
      row.title = item.path;
      const icon = el("span", `sftp-icon ${item.kind}`, item.kind === "dir" ? "📁" : item.kind === "symlink" ? "↗" : "·");
      const name = el("span", "sftp-name", item.name);
      const size = el("span", "sftp-size mono", item.kind === "dir" ? "—" : fmtSize(item.size));
      const mtime = el("span", "sftp-mtime mono", fmtTime(item.mtime));

      const actions = el("span", "sftp-row-actions");
      if (item.kind !== "dir") {
        const dl = el("button", "row-btn", "下载");
        dl.type = "button";
        dl.onclick = (e) => {
          e.stopPropagation();
          void this.downloadEntry(item);
        };
        actions.appendChild(dl);
      }
      const ren = el("button", "row-btn", "改名");
      ren.type = "button";
      ren.onclick = (e) => {
        e.stopPropagation();
        void this.renameEntry(item);
      };
      const del = el("button", "row-btn danger", "删除");
      del.type = "button";
      del.onclick = (e) => {
        e.stopPropagation();
        void this.removeEntry(item);
      };
      actions.append(ren, del);

      row.append(icon, name, size, mtime, actions);
      row.ondblclick = () => {
        if (item.kind === "dir" || item.kind === "symlink") void this.loadPath(item.path);
        else void this.downloadEntry(item);
      };
      this.listEl.appendChild(row);
    }
    if (!this.rows.length) {
      this.listEl.appendChild(el("div", "conn-empty", "空目录"));
    }
  }

  private async mkdirPrompt(): Promise<void> {
    const sid = this.requireSftp();
    const c = this.getClient();
    if (!sid || !c) return;
    const name = await inputDialog("新建远端目录", "new-dir");
    if (!name || !name.trim()) return;
    try {
      const full = this.cwd.endsWith("/") ? `${this.cwd}${name.trim()}` : `${this.cwd}/${name.trim()}`;
      await c.request("sftp.mkdir", { id: sid, path: full });
      await this.loadPath(this.cwd);
    } catch (err) {
      this.statusEl.textContent = `新建目录失败：${String(err)}`;
    }
  }

  private async renameEntry(item: SftpEntry): Promise<void> {
    const sid = this.requireSftp();
    const c = this.getClient();
    if (!sid || !c) return;
    const next = await inputDialog("重命名远端项目", item.name);
    if (!next || next.trim() === item.name) return;
    const dir = this.cwd;
    const target = dir.endsWith("/") ? `${dir}${next.trim()}` : `${dir}/${next.trim()}`;
    try {
      await c.request("sftp.rename", { id: sid, oldPath: item.path, newPath: target });
      await this.loadPath(dir);
    } catch (err) {
      this.statusEl.textContent = `重命名失败：${String(err)}`;
    }
  }

  private async removeEntry(item: SftpEntry): Promise<void> {
    const sid = this.requireSftp();
    const c = this.getClient();
    if (!sid || !c) return;
    if (!(await confirmDialog("删除远端项目", `确定删除远端${item.kind === "dir" ? "目录（须为空目录）" : "文件"}「${item.name}」吗？`, "删除"))) return;
    try {
      await c.request("sftp.remove", { id: sid, path: item.path, isDir: item.kind === "dir" });
      await this.loadPath(this.cwd);
    } catch (err) {
      this.statusEl.textContent = `删除失败：${String(err)}`;
    }
  }

  private async uploadDialog(): Promise<void> {
    const sid = this.requireSftp();
    const c = this.getClient();
    const api = this.getApi();
    if (!sid || !c || !api) return;
    const files = await api.pickLocalFiles();
    for (const local of files) {
      const name = local.split(/[\\/]/).pop() || "upload.bin";
      const remote = this.cwd.endsWith("/") ? `${this.cwd}${name}` : `${this.cwd}/${name}`;
      const go = await confirmDialog("上传文件", `上传到 ${remote}\n若远端已存在同名文件，将直接覆盖。`, "开始上传");
      if (!go) continue;
      await this.startTransfer("upload", local, remote);
    }
  }

  private async downloadEntry(item: SftpEntry): Promise<void> {
    const sid = this.requireSftp();
    const api = this.getApi();
    if (!sid || !api) return;
    const local = await api.pickSavePath(item.name);
    if (!local) return;
    await this.startTransfer("download", local, item.path);
  }

  private async startTransfer(direction: "upload" | "download", localPath: string, remotePath: string): Promise<void> {
    const sid = this.requireSftp();
    const c = this.getClient();
    if (!sid || !c) return;
    const id = `tr-${Date.now()}-${Math.floor(Math.random() * 1e4)}`;
    const row = this.addTransferRow(id, direction, direction === "upload" ? `上传 ${localPath.split(/[\\/]/).pop()}` : `下载 ${remotePath.split("/").pop()}`);
    try {
      const method = direction === "upload" ? "sftp.upload" : "sftp.download";
      const res = await c.request<{ id: string; total: number }>(method, {
        id,
        sftpId: sid,
        localPath,
        remotePath,
        overwrite: true,
      });
      row.total = res.total;
      this.updateTransferRow(row);
    } catch (err) {
      row.done = true;
      row.ok = false;
      row.error = String(err);
      this.updateTransferRow(row);
      this.onStatus(`${direction === "upload" ? "上传" : "下载"}失败: ${String(err)}`);
    }
  }

  private addTransferRow(id: string, direction: "upload" | "download", label: string): TransferRow {
    const rowEl = el("div", "transfer-item");
    const top = el("div", "transfer-top");
    top.appendChild(el("span", "transfer-label mono", label));
    const statusEl = el("span", "transfer-status", "排队中");
    top.appendChild(statusEl);
    const track = el("div", "progress-track");
    const barEl = el("div", "progress-bar");
    track.appendChild(barEl);
    const cancelBtn = el("button", "row-btn", "取消");
    cancelBtn.type = "button";
    const rec: TransferRow = {
      id,
      label,
      direction,
      transferred: 0,
      total: 0,
      done: false,
      rowEl,
      barEl,
      statusEl,
      cancelBtn,
    };
    cancelBtn.onclick = () => {
      void this.getClient()?.request("sftp.cancel", { id: rec.id }).catch(() => {});
      cancelBtn.disabled = true;
    };
    const bottom = el("div", "transfer-bottom");
    bottom.append(statusEl, cancelBtn);
    rowEl.append(top, track, bottom);
    this.transfersEl.prepend(rowEl);
    this.transfers.set(id, rec);
    return rec;
  }

  private updateTransferRow(rec: TransferRow): void {
    const pct = rec.total > 0 ? Math.min(100, (rec.transferred * 100) / rec.total) : rec.done && rec.ok ? 100 : 0;
    rec.barEl.style.width = `${pct.toFixed(1)}%`;
    if (rec.done) {
      rec.barEl.classList.add(rec.ok ? "ok" : "err");
      rec.statusEl.textContent = rec.ok ? `完成 · ${fmtSize(rec.transferred)}` : `失败：${rec.error ?? "已取消"}`;
      rec.cancelBtn.hidden = true;
    } else {
      rec.statusEl.textContent = rec.total > 0 ? `${pct.toFixed(0)}% · ${fmtSize(rec.transferred)}/${fmtSize(rec.total)}` : fmtSize(rec.transferred);
    }
  }

  handleEvent(evt: EngineEvent): void {
    if (evt.event === "sftp.progress") {
      const d = evt.data as { id: string; transferred: number; total: number };
      const rec = this.transfers.get(String(d.id));
      if (!rec) return;
      rec.transferred = d.transferred;
      rec.total = d.total;
      this.updateTransferRow(rec);
    } else if (evt.event === "sftp.done") {
      const d = evt.data as { id: string; ok: boolean; bytes?: number; error?: string };
      const rec = this.transfers.get(String(d.id));
      if (!rec) return;
      rec.done = true;
      rec.ok = d.ok;
      rec.error = d.error;
      if (d.ok && typeof d.bytes === "number") {
        rec.transferred = d.bytes;
        rec.total = Math.max(rec.total, d.bytes);
      }
      this.updateTransferRow(rec);
      if (d.ok && rec.direction === "upload") void this.loadPath(this.cwd);
    }
  }
}
