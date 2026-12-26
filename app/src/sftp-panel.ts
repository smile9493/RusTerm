import type { BridgeApi, ConnectionProfile, SftpEntry } from "./shared";
import { choiceDialog, confirmDialog, inputDialog } from "./ui-dialog";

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

function joinRemote(dir: string, name: string): string {
  if (dir === "/") return `/${name}`;
  return `${dir.replace(/\/+$/, "")}/${name}`;
}

function parentRemote(p: string): string {
  const clean = p.replace(/\/+$/, "");
  const idx = clean.lastIndexOf("/");
  return idx <= 0 ? "/" : clean.slice(0, idx);
}

type TransferRow = {
  id: string;
  connId: string | null;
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
  resolveDone?: () => void;
  rejectDone?: (err: Error) => void;
};

type SftpViewState = {
  sftpId: string;
  cwd: string;
  label: string;
  profileName: string;
  rows: SftpEntry[];
  selectedPath: string | null;
  transfers: Map<string, TransferRow>;
};

export class SftpPanel {
  private root: HTMLDivElement;
  private toolbar: HTMLDivElement;
  private targetLabelEl: HTMLSpanElement;
  private pathInput: HTMLInputElement;
  private statusEl: HTMLDivElement;
  private listEl: HTMLDivElement;
  private transfersEl: HTMLDivElement;
  private clearTransfersBtn: HTMLButtonElement;
  private transfersTitle: HTMLSpanElement;
  /** 按 connectionId 隔离的 SFTP 完整视图状态（切标签不断开、不丢 cwd/选中/传输历史） */
  private byConnection = new Map<string, SftpViewState>();
  private activeConnectionId: string | null = null;
  private sftpId: string | null = null;
  private cwd = ".";
  private rows: SftpEntry[] = [];
  private selectedPath: string | null = null;
  private transfers = new Map<string, TransferRow>();
  private activeProfile: { connectionId: string; profile: ConnectionProfile } | null = null;

  constructor(
    private container: HTMLElement,
    private getApi: () => BridgeApi | null,
    private onStatus: (msg: string) => void,
  ) {
    this.root = el("div", "sftp-panel");
    container.appendChild(this.root);

    const head = el("div", "panel-head");
    head.appendChild(el("h3", undefined, "SFTP 文件"));
    const closeSftp = el("button", "text-btn", "断开");
    closeSftp.type = "button";
    closeSftp.title = "断开当前标签的 SFTP 会话";
    closeSftp.onclick = () => void this.disconnectCurrent();
    const useActive = el("button", "text-btn", "跟随会话");
    useActive.type = "button";
    useActive.onclick = () => {
      if (this.activeProfile) void this.ensureForConnection(this.activeProfile.connectionId, this.activeProfile.profile);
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
    btnUp.onclick = () => void this.loadPath(parentRemote(this.cwd));
    const btnRefresh = el("button", "small-btn", "刷新");
    btnRefresh.type = "button";
    btnRefresh.onclick = () => void this.loadPath(this.cwd);
    const btnMkdir = el("button", "small-btn", "新建目录");
    btnMkdir.type = "button";
    btnMkdir.onclick = () => void this.mkdirPrompt();
    const btnUpload = el("button", "small-btn accent-outline", "上传…");
    btnUpload.type = "button";
    btnUpload.title = "上传文件或文件夹；也可直接把文件/文件夹拖入下方列表";
    btnUpload.onclick = () => void this.uploadDialog();

    this.toolbar.append(this.pathInput, btnUp, btnRefresh, btnMkdir, btnUpload);
    this.statusEl = el("div", "panel-hint", "双击目录进入；拖入本地文件/文件夹直接上传。");
    this.listEl = el("div", "sftp-list");

    const transfersHead = el("div", "sftp-transfers-head");
    this.transfersTitle = el("span", "sftp-transfers-title", "传输记录");
    this.clearTransfersBtn = el("button", "text-btn", "清空已结束");
    this.clearTransfersBtn.type = "button";
    this.clearTransfersBtn.onclick = () => this.clearFinishedTransfers();
    transfersHead.append(this.transfersTitle, this.clearTransfersBtn);

    this.transfersEl = el("div", "sftp-transfers");
    const transferWrap = el("div", "sftp-transfers-wrap");
    transferWrap.append(transfersHead, this.transfersEl);
    this.root.append(head, targetBar, this.toolbar, this.statusEl, this.listEl, transferWrap);

    this.setupDragDrop();
  }

  private bindTransfersForActive(cid: string | null): Map<string, TransferRow> {
    if (!cid) return new Map();
    let st = this.byConnection.get(cid);
    if (!st) {
      st = {
        sftpId: this.sftpId ?? "",
        cwd: this.cwd,
        label: "",
        profileName: this.activeProfile?.profile.name ?? "",
        rows: this.rows,
        selectedPath: this.selectedPath,
        transfers: new Map(),
      };
      this.byConnection.set(cid, st);
    }
    return st.transfers;
  }

  private setupDragDrop(): void {
    this.listEl.addEventListener("dragover", (ev) => {
      if (!ev.dataTransfer?.types.includes("Files")) return;
      ev.preventDefault();
      ev.dataTransfer.dropEffect = "copy";
      this.listEl.classList.add("drag-over");
    });
    this.listEl.addEventListener("dragleave", (ev) => {
      if (ev.relatedTarget && this.listEl.contains(ev.relatedTarget as Node)) return;
      this.listEl.classList.remove("drag-over");
    });
    this.listEl.addEventListener("drop", (ev) => {
      ev.preventDefault();
      this.listEl.classList.remove("drag-over");
      if (!this.requireSftp()) return;
      const files = Array.from(ev.dataTransfer?.files ?? []);
      const api = this.getApi();
      if (!files.length || !api) return;
      const paths = files
        .map((f) => {
          try {
            return api.getPathForFile(f);
          } catch {
            return (f as unknown as { path?: string }).path || "";
          }
        })
        .filter(Boolean);
      void this.uploadLocalPaths(paths);
    });
  }

  /** 当前聚焦标签变化：只切换展示的 SFTP，不断开上一台机器的子系统 */
  notifyActiveConnection(connectionId: string | null, profile: ConnectionProfile | undefined): void {
    this.activeProfile = connectionId && profile ? { connectionId, profile } : null;
    this.activeConnectionId = connectionId;
    if (!connectionId || !profile) {
      this.sftpId = null;
      this.transfers = new Map();
      this.renderTransfersDom();
      this.listEl.replaceChildren();
      this.targetLabelEl.textContent = "尚未连接文件会话";
      return;
    }
    const cached = this.byConnection.get(connectionId);
    if (cached) {
      this.sftpId = cached.sftpId || this.sftpId;
      this.cwd = cached.cwd;
      this.rows = cached.rows;
      this.selectedPath = cached.selectedPath;
      this.transfers = cached.transfers;
      this.pathInput.value = cached.cwd;
      this.targetLabelEl.textContent = cached.label || `${profile.name}`;
      this.renderList();
      this.renderTransfersDom();
      this.statusEl.textContent = `${this.rows.length} 项 · 双击目录进入，拖入文件/文件夹上传`;
      return;
    }
    this.transfers = new Map();
    this.renderTransfersDom();
    void this.ensureForConnection(connectionId, profile);
  }

  async ensureForSession(sessionId: string, profile: ConnectionProfile): Promise<void> {
    await this.ensureForConnection(sessionId, profile);
  }

  async ensureForConnection(connectionId: string, profile: ConnectionProfile): Promise<void> {
    const cached = this.byConnection.get(connectionId);
    if (cached && cached.sftpId) {
      this.activeConnectionId = connectionId;
      this.sftpId = cached.sftpId;
      this.transfers = cached.transfers;
      this.renderTransfersDom();
      await this.loadPath(cached.cwd);
      return;
    }
    const api = this.getApi();
    if (!api) return;
    const id = `sftp-${connectionId.slice(0, 8)}-${Date.now()}`;
    this.statusEl.textContent = "正在连接 SFTP 子系统…";
    try {
      const res = await api.sftpConnect(id, connectionId);
      const label = `${profile.name} (${profile.username ? profile.username + "@" : ""}${profile.host})`;
      const prev = this.byConnection.get(connectionId);
      this.byConnection.set(connectionId, {
        sftpId: id,
        cwd: res.cwd || ".",
        label,
        profileName: profile.name,
        rows: prev?.rows ?? [],
        selectedPath: prev?.selectedPath ?? null,
        transfers: prev?.transfers ?? new Map(),
      });
      if (this.activeConnectionId === connectionId || this.activeConnectionId === null) {
        this.activeConnectionId = connectionId;
        this.sftpId = id;
        this.targetLabelEl.textContent = label;
        await this.loadPath(res.cwd || ".");
      }
    } catch (err) {
      if (this.activeConnectionId === connectionId) this.statusEl.textContent = `SFTP 连接失败：${String(err)}`;
    }
  }

  hasForConnection(connectionId: string): boolean {
    return this.byConnection.has(connectionId);
  }

  async disconnectForConnection(connectionId: string): Promise<void> {
    const item = this.byConnection.get(connectionId);
    if (!item) return;
    this.byConnection.delete(connectionId);
    if (item.sftpId) await this.getApi()?.sftpDisconnect(item.sftpId);
    if (this.activeConnectionId === connectionId) {
      this.activeConnectionId = null;
      this.sftpId = null;
      this.rows = [];
      this.transfers = new Map();
      this.listEl.replaceChildren();
      this.renderTransfersDom();
      this.targetLabelEl.textContent = "尚未连接文件会话";
    }
  }

  async disconnectAll(): Promise<void> {
    const api = this.getApi();
    const all = [...this.byConnection.values()];
    this.byConnection.clear();
    this.sftpId = null;
    this.activeConnectionId = null;
    this.rows = [];
    this.transfers = new Map();
    this.listEl.replaceChildren();
    this.renderTransfersDom();
    this.targetLabelEl.textContent = "尚未连接文件会话";
    if (api) {
      await Promise.all(all.filter((i) => i.sftpId).map((item) => api.sftpDisconnect(item.sftpId)));
    }
  }

  resetAfterEngineLoss(): void {
    for (const item of this.byConnection.values()) item.sftpId = "";
    this.sftpId = null;
    this.listEl.replaceChildren();
    this.targetLabelEl.textContent = "引擎已重启，等待重新连接";
  }

  async disconnectCurrent(): Promise<void> {
    const cid = this.activeConnectionId;
    if (cid) {
      await this.disconnectForConnection(cid);
      return;
    }
    this.sftpId = null;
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
    const c = this.getApi();
    if (!sid || !c) return;
    const cid = this.activeConnectionId;
    try {
      const res = (await c.sftpCall("sftp.list", { id: sid, path: path.trim() || "." })) as { cwd: string; entries: SftpEntry[] };
      if (cid !== this.activeConnectionId) return;
      this.cwd = res.cwd;
      this.rows = res.entries;
      this.pathInput.value = res.cwd;
      if (cid) {
        const item = this.byConnection.get(cid);
        if (item) {
          item.cwd = res.cwd;
          item.rows = res.entries;
        }
      }
      this.statusEl.textContent = `${res.entries.length} 项 · 双击目录进入，拖入文件/文件夹上传`;
      this.renderList();
    } catch (err) {
      this.statusEl.textContent = `读取目录失败：${String(err)}`;
    }
  }

  private renderList(): void {
    this.listEl.replaceChildren();
    for (const item of this.rows) {
      const row = el("div", `sftp-row${this.selectedPath === item.path ? " selected" : ""}`);
      row.dataset.path = item.path;
      row.title = item.path;
      const icon = el("span", `sftp-icon ${item.kind}`, item.kind === "dir" ? "📁" : item.kind === "symlink" ? "↗" : "·");
      const name = el("span", "sftp-name", item.name);
      const size = el("span", "sftp-size mono", item.kind === "dir" ? "—" : fmtSize(item.size));
      const mtime = el("span", "sftp-mtime mono", fmtTime(item.mtime));

      const actions = el("span", "sftp-row-actions");
      const dl = el("button", "row-btn", "下载");
      dl.type = "button";
      dl.onclick = (e) => {
        e.stopPropagation();
        void this.downloadEntry(item);
      };
      actions.appendChild(dl);
      const editBtn = el("button", "row-btn", "直编");
      editBtn.type = "button";
      editBtn.title = "下载到本地缓存用默认编辑器打开，保存后自动回传远端";
      editBtn.onclick = (e) => {
        e.stopPropagation();
        void this.editRemoteEntry(item);
      };
      actions.appendChild(editBtn);
      const sendBtn = el("button", "row-btn", "直传");
      sendBtn.type = "button";
      sendBtn.title = "发送到另一台已连接主机（服务器到服务器流式直传，不落本机磁盘）";
      sendBtn.onclick = (e) => {
        e.stopPropagation();
        void this.transferToOtherHost(item);
      };
      actions.appendChild(sendBtn);
      const ren = el("button", "row-btn", "改名");      ren.type = "button";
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
      row.onclick = () => {
        this.selectedPath = item.path;
        if (this.activeConnectionId) {
          const st = this.byConnection.get(this.activeConnectionId);
          if (st) st.selectedPath = item.path;
        }
        this.renderList();
      };
      row.ondblclick = () => {
        if (item.kind === "dir" || item.kind === "symlink") void this.loadPath(item.path);
        else void this.editRemoteEntry(item);
      };
      this.listEl.appendChild(row);
    }
    if (!this.rows.length) {
      this.listEl.appendChild(el("div", "conn-empty", "空目录（可直接把本地文件或文件夹拖到这里上传）"));
    }
  }

  private async mkdirPrompt(): Promise<void> {
    const sid = this.requireSftp();
    const c = this.getApi();
    if (!sid || !c) return;
    const name = await inputDialog("新建远端目录", "new-dir");
    if (!name || !name.trim()) return;
    try {
      await c.sftpCall("sftp.mkdir", { id: sid, path: joinRemote(this.cwd, name.trim()) });
      await this.loadPath(this.cwd);
    } catch (err) {
      this.statusEl.textContent = `新建目录失败：${String(err)}`;
    }
  }

  private async renameEntry(item: SftpEntry): Promise<void> {
    const sid = this.requireSftp();
    const c = this.getApi();
    if (!sid || !c) return;
    const next = await inputDialog("重命名远端项目", item.name);
    if (!next || next.trim() === item.name) return;
    try {
      await c.sftpCall("sftp.rename", { id: sid, oldPath: item.path, newPath: joinRemote(this.cwd, next.trim()) });
      await this.loadPath(this.cwd);
    } catch (err) {
      this.statusEl.textContent = `重命名失败：${String(err)}`;
    }
  }

  private async removeEntry(item: SftpEntry): Promise<void> {
    const sid = this.requireSftp();
    const c = this.getApi();
    if (!sid || !c) return;
    if (!(await confirmDialog("删除远端项目", `确定删除远端${item.kind === "dir" ? "目录（须为空目录）" : "文件"}「${item.name}」吗？`, "删除"))) return;
    try {
      await c.sftpCall("sftp.remove", { id: sid, path: item.path, isDir: item.kind === "dir" });
      await this.loadPath(this.cwd);
    } catch (err) {
      this.statusEl.textContent = `删除失败：${String(err)}`;
    }
  }

  private async uploadDialog(): Promise<void> {
    if (!this.requireSftp()) return;
    const files = await this.getApi()?.pickLocalFiles() ?? [];
    await this.uploadLocalPaths(files);
  }

  /** 上传本地文件或目录（本地递归展开 + 远端同名冲突询问：覆盖/跳过/取消） */
  async uploadLocalPaths(paths: string[]): Promise<void> {
    const sid = this.requireSftp();
    const api = this.getApi();
    if (!sid || !api || !paths.length) return;
    const infos = await api.localPathInfo(paths);
    // 冲突策略状态：0 覆盖，1 跳过，2 取消；若用户对当前冲突选择后只对当前项生效？这里提供「全部覆盖/全部跳过」语义更顺手：
    // 0 = 覆盖当前及后续同名（批处理友好）；用户单独测试「同名才询问」依然每次新批次首次询问。
    let policy: string = "ask";
    let uploaded = 0;
    let skipped = 0;

    const remoteExists = async (remotePath: string): Promise<boolean> => {
      try {
        const res = (await api.sftpCall("sftp.list", { id: sid, path: parentRemote(remotePath) })) as { entries: SftpEntry[] };
        const name = remotePath.split("/").pop();
        return res.entries.some((e) => e.name === name);
      } catch {
        return false;
      }
    };

    const uploadOneFile = async (localPath: string, remotePath: string, overwrite: boolean): Promise<void> => {
      await this.startTransfer("upload", localPath, remotePath, overwrite, true);
      uploaded++;
    };

    const walkLocal = async (localPath: string, remoteBase: string): Promise<void> => {
      const st = await api.localStat(localPath);
      if (!st.exists) return;
      const name = localPath.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || "item";
      const targetRemote = remoteBase ? joinRemote(remoteBase, name) : name;
      if (st.isDir) {
        if (await remoteExists(targetRemote)) {
          if (policy === "ask") {
            const choice = await choiceDialog(
              "远端已存在同名目录",
              `远端目录 ${targetRemote} 已存在。\n合并并覆盖同名文件？（覆盖 / 跳过 / 取消）`,
              ["覆盖同名文件", "跳过该目录", "取消上传"],
              2,
            );
            if (choice === 2) {
              policy = "abort";
              return;
            }
            if (choice === 1) {
              skipped++;
              return;
            }
          } else if (policy === "skip") {
            skipped++;
            return;
          } else if (policy === "abort") {
            return;
          }
        }
        try {
          await api.sftpCall("sftp.mkdir", { id: sid, path: targetRemote });
        } catch {
          // 目录已存在则忽略
        }
        const entries = await api.localListDir(localPath);
        for (const entry of entries) {
          if (policy === "abort") break;
          await walkLocal(entry.path, targetRemote);
        }
        return;
      }
      if (await remoteExists(targetRemote)) {
        if (policy === "ask") {
          const choice = await choiceDialog(
            "远端已存在同名文件",
            `远端已有文件：${targetRemote}`,
            ["覆盖", "跳过", "取消上传"],
            2,
          );
          if (choice === 2) {
            policy = "abort";
            return;
          }
          if (choice === 1) {
            skipped++;
            return;
          }
        } else if (policy === "skip" || policy === "abort") {
          skipped++;
          return;
        }
      }
      await uploadOneFile(localPath, targetRemote, true);
    };

    for (const info of infos) {
      if (policy === "abort") break;
      await walkLocal(info.path, this.cwd);
    }
    this.statusEl.textContent = `上传处理完成：已提交 ${uploaded} 个文件${skipped ? `，跳过 ${skipped} 项` : ""}`;
    void uploaded;
    if (infos.length) await this.loadPath(this.cwd);
    this.statusEl.textContent = `上传完成：提交 ${uploaded} 个文件${skipped ? `，跳过 ${skipped} 项` : ""}`;
  }

  /** 下载文件或目录（sftp.list 递归 + 本地目录创建）；若选择保存目录则默认落在该目录下 */
  private async downloadEntry(item: SftpEntry): Promise<void> {
    const sid = this.requireSftp();
    const api = this.getApi();
    if (!sid || !api) return;
    if (item.kind === "dir") {
      const destDir = await api.pickLocalDirectory(item.name);
      if (!destDir) return;
      const sep = destDir.includes("\\") ? "\\" : "/";
      await this.downloadDirRecursive(item.path, `${destDir.replace(/[\\/]+$/, "")}${sep}${item.name}`);
      return;
    }
    const local = await api.pickSavePath(item.name);
    if (!local) return;
    await this.startTransfer("download", local, item.path, true);
  }

  private async downloadDirRecursive(remoteDir: string, localDir: string): Promise<void> {
    const api = this.getApi();
    const sid = this.sftpId;
    if (!api || !sid) return;
    await api.localMkdirp(localDir);
    const sep = localDir.includes("\\") ? "\\" : "/";
    try {
      const res = (await api.sftpCall("sftp.list", { id: sid, path: remoteDir })) as { entries: SftpEntry[] };
      for (const entry of res.entries) {
        const childLocal = `${localDir}${sep}${entry.name}`;
        if (entry.kind === "dir") await this.downloadDirRecursive(entry.path, childLocal);
        else if (entry.kind === "file" || entry.kind === "symlink") {
          await this.startTransfer("download", childLocal, entry.path, true, true);
        }
      }
    } catch (err) {
      this.statusEl.textContent = `下载目录失败：${String(err)}`;
    }
  }

  private async startTransfer(
    direction: "upload" | "download",
    localPath: string,
    remotePath: string,
    overwrite: boolean,
    waitDone = false,
  ): Promise<void> {
    const sid = this.requireSftp();
    const c = this.getApi();
    if (!sid || !c) return;
    const cid = this.activeConnectionId;
    const id = `tr-${Date.now()}-${Math.floor(Math.random() * 1e6)}-${Math.floor(Math.random() * 1e6)}`;
    const label = direction === "upload" ? `上传 ${localPath.split(/[\\/]/).pop()}` : `下载 ${remotePath.split("/").pop()}`;
    const map = cid ? this.bindTransfersForActive(cid) : this.transfers;
    this.transfers = map;
    const row = this.addTransferRow(map, id, direction, label);
    let donePromise: Promise<void> | null = null;
    if (waitDone) {
      donePromise = new Promise<void>((resolve, reject) => {
        row.resolveDone = resolve;
        row.rejectDone = reject;
      });
    }
    try {
      const method = direction === "upload" ? "sftp.upload" : "sftp.download";
      const res = (await c.sftpCall(method, {
        id,
        sftpId: sid,
        localPath,
        remotePath,
        overwrite,
      })) as { id: string; total: number };
      row.total = res.total;
      this.updateTransferRow(row);
      if (donePromise) await donePromise;
    } catch (err) {
      row.done = true;
      row.ok = false;
      row.error = String(err);
      this.updateTransferRow(row);
      this.onStatus(`${direction === "upload" ? "上传" : "下载"}失败: ${String(err)}`);
      if (!donePromise) return;
      throw err;
    }
  }

  private allTransfers(): Map<string, TransferRow> {
    const merged = new Map(this.transfers);
    for (const st of this.byConnection.values()) {
      for (const [k, v] of st.transfers) merged.set(k, v);
    }
    return merged;
  }

  private clearFinishedTransfers(): void {
    for (const [id, rec] of this.allTransfers()) {
      if (!rec.done) continue;
      rec.rowEl.remove();
      this.transfers.delete(id);
      for (const st of this.byConnection.values()) st.transfers.delete(id);
    }
    this.renderTransfersDom();
  }

  private addTransferRow(map: Map<string, TransferRow>, id: string, direction: "upload" | "download", label: string): TransferRow {
    const rowEl = el("div", "transfer-item");
    rowEl.dataset.transferId = id;
    const top = el("div", "transfer-top");
    top.appendChild(el("span", "transfer-label mono", label));
    const statusEl = el("span", "transfer-status", "传输中");
    top.appendChild(statusEl);
    const track = el("div", "progress-track");
    const barEl = el("div", "progress-bar");
    track.appendChild(barEl);
    const cancelBtn = el("button", "row-btn", "取消");
    cancelBtn.type = "button";
    const rec: TransferRow = {
      id,
      connId: this.activeConnectionId,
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
      void this.getApi()?.sftpCall("sftp.cancel", { id: rec.id }).catch(() => {});
      cancelBtn.disabled = true;
    };
    const bottom = el("div", "transfer-bottom");
    bottom.append(statusEl, cancelBtn);
    rowEl.append(top, track, bottom);
    this.transfersEl.prepend(rowEl);
    map.set(id, rec);
    return rec;
  }

  private renderTransfersDom(): void {
    this.transfersEl.replaceChildren();
    const items = [...this.transfers.values()];
    for (const rec of items) {
      this.transfersEl.appendChild(rec.rowEl);
    }
    const active = items.filter((r) => !r.done).length;
    this.transfersTitle.textContent = active ? `传输记录（${active} 个进行中 / 共 ${items.length} 条）` : `传输记录（共 ${items.length} 条）`;
  }

  private updateTransferRow(rec: TransferRow): void {
    const pct = rec.total > 0 ? Math.min(100, (rec.transferred * 100) / rec.total) : rec.done && rec.ok ? 100 : 0;
    rec.barEl.style.width = `${pct.toFixed(1)}%`;
    if (rec.done) {
      rec.barEl.classList.add(rec.ok ? "ok" : "err");
      rec.statusEl.textContent = rec.ok ? `完成 · ${fmtSize(rec.transferred)}` : `失败/取消：${rec.error ?? "已取消"}`;
      rec.cancelBtn.hidden = true;
    } else {
      rec.statusEl.textContent = rec.total > 0 ? `${pct.toFixed(0)}% · ${fmtSize(rec.transferred)}/${fmtSize(rec.total)}` : fmtSize(rec.transferred);
    }
    this.renderTransfersDom();
  }

  /** Follow CWD：OSC 7 同步目录（仅同步当前活跃 connectionId 的 SFTP 视图） */
  syncCwdForConnection(connectionId: string, path: string): void {
    if (this.activeConnectionId !== connectionId || !this.sftpId) return;
    void this.loadPath(path).catch(() => undefined);
  }

  getActiveSftpInfo(): { sftpId: string | null; connectionId: string | null; cwd: string } {
    return { sftpId: this.sftpId, connectionId: this.activeConnectionId, cwd: this.cwd };
  }

  async editRemoteEntry(item: SftpEntry): Promise<void> {
    const sid = this.requireSftp();
    const api = this.getApi();
    if (!sid || !api) return;
    this.statusEl.textContent = `正在下载缓存并打开：${item.name}…`;
    const res = await api.sftpEditOpen({ sftpId: sid, remotePath: item.path, fileName: item.name });
    if (res.ok) {
      this.statusEl.textContent = `编辑已开启（保存后自动回传）：${item.name}${res.error ? ` · ${res.error}` : ""}`;
      this.statusEl.dataset.editLocalPath = res.localPath || "";
    } else {
      this.statusEl.textContent = `直编打开失败：${res.error || "未知错误"}`;
    }
  }

  showEditStatus(message: string): void {
    this.statusEl.textContent = message;
  }

  private async transferToOtherHost(item: SftpEntry): Promise<void> {
    const sid = this.requireSftp();
    const api = this.getApi();
    if (!sid || !api) return;
    const targets = (await api.listConnectedTargets()).filter((t) => t.connectionId !== this.activeConnectionId);
    if (!targets.length) {
      this.statusEl.textContent = "当前没有其他已连接的主机可用于跨机直传";
      return;
    }
    // 先列出所有活跃目标供选择（多个时弹选择框）
    let chosen = targets[0]!;
    if (targets.length > 1) {
      const picked = await inputDialog(`选择目标主机（输入序号 1-${targets.length}）\n${targets.map((t, i) => `${i + 1}. ${t.label}`).join("\n")}`, "1");
      const idx = Number(picked) - 1;
      if (!(idx >= 0 && idx < targets.length)) return;
      chosen = targets[idx]!;
    }
    const dstDir = await inputDialog("目标远端目录（服务器到服务器直传）", "/tmp");
    if (!dstDir) return;
    const dstRemotePath = `${dstDir.replace(/\/+$/, "")}/${item.name}`;
    if (!(await confirmDialog("跨机直传确认", `将远端「${item.path}」直接流式传输到另一台主机的：\n${dstRemotePath}\n\n（若目标已存在同名文件将被覆盖）`, "开始直传"))) return;
    const id = `xfer-${Date.now()}`;
    this.pushTransferRow(id, `直传 ${item.name}`);
    try {
      await api.sftpTransfer({ id, sftpId: sid, remotePath: item.path, dstConnectionId: chosen.connectionId, dstRemotePath, overwrite: true });
      this.statusEl.textContent = `跨机直传已开始：${item.name} → ${chosen.label}`;
    } catch (err) {
      this.statusEl.textContent = `跨机直传失败：${String(err)}`;
      this.removeTransferById(id);
    }
  }

  private pushTransferRow(id: string, label: string): void {
    const rowEl = el("div", "sftp-transfer-row");
    const title = el("span", "sftp-transfer-name", label);
    const statusEl = el("span", "sftp-transfer-status", "排队中");
    const barEl = el("div", "sftp-transfer-bar-fill");
    const cancelBtn = el("button", "row-btn", "取消") as HTMLButtonElement;
    cancelBtn.type = "button";
    rowEl.append(title, barEl, statusEl, cancelBtn);
    this.transfersEl.prepend(rowEl);
    this.transfers.set(id, {
      id, connId: this.activeConnectionId, label, direction: "upload",
      transferred: 0, total: 1, done: false, rowEl, barEl, statusEl, cancelBtn,
    });
    cancelBtn.onclick = () => { void this.getApi()?.sftpCall("sftp.cancel", { id }); };
  }

  private removeTransferById(id: string): void {
    this.transfers.get(id)?.rowEl.remove();
    this.transfers.delete(id);
  }

  handleEvent(evt: { event: string; data: Record<string, unknown> }): void {
    if (evt.event === "sftp.progress") {
      const d = evt.data as { id: string; transferred: number; total: number };
      const rec = this.allTransfers().get(String(d.id));
      if (!rec) return;
      rec.transferred = d.transferred;
      rec.total = d.total;
      this.updateTransferRow(rec);
    } else if (evt.event === "sftp.done") {
      const d = evt.data as { id: string; ok: boolean; bytes?: number; error?: string };
      const rec = this.allTransfers().get(String(d.id));
      if (!rec) return;
      rec.done = true;
      rec.ok = d.ok;
      rec.error = d.error;
      if (d.ok && typeof d.bytes === "number") {
        rec.transferred = d.bytes;
        rec.total = Math.max(rec.total, d.bytes);
      }
      this.updateTransferRow(rec);
      if (d.ok) {
        rec.resolveDone?.();
      } else {
        rec.rejectDone?.(new Error(d.error || "传输已取消"));
      }
      rec.resolveDone = undefined;
      rec.rejectDone = undefined;
      if (d.ok && rec.direction === "upload" && rec.connId === this.activeConnectionId) void this.loadPath(this.cwd);
    }
  }
}
