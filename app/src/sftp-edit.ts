import { ipcMain, shell } from "electron";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, watch, type FSWatcher } from "node:fs";
import path from "node:path";

export type SftpEditRequest = (method: string, params: Record<string, unknown>) => Promise<unknown>;

type TrackedFile = {
  localPath: string;
  remotePath: string;
  fileName: string;
  sftpId: string;
  lastHash: string;
  timer: NodeJS.Timeout | null;
  watcher: FSWatcher;
};

function fileHash(p: string): string {
  return createHash("sha256").update(readFileSync(p)).digest("hex");
}

/** 远程文件直编：下载到 userData/sftp-edit-cache，监听本地保存并静默回传 */
export class SftpEditManager {
  private tracked = new Map<string, TrackedFile>();
  private saveInFlight = new Set<string>();

  constructor(
    private getCacheRoot: () => string,
    private callEngine: SftpEditRequest,
    private onStatus: (payload: { localPath: string; remotePath: string; ok: boolean; message: string }) => void,
  ) {}

  registerIpc(): void {
    ipcMain.handle("sftp-edit:open", async (_e, args: { sftpId: string; remotePath: string; fileName: string }) => {
      try {
        const safeName = path.basename(args.fileName || "remote.txt").replace(/[^\w.一-龥-]/g, "_");
        const hashDir = createHash("sha256").update(`${args.sftpId}:${args.remotePath}`).digest("hex").slice(0, 16);
        const dir = path.join(this.getCacheRoot(), hashDir);
        mkdirSync(dir, { recursive: true });
        const localPath = path.join(dir, safeName);
        // 若已有同路径旧 watch，先关闭
        const prev = this.tracked.get(localPath);
        if (prev) { prev.watcher.close(); if (prev.timer) clearTimeout(prev.timer); this.tracked.delete(localPath); }

        const dlId = `edit-dl-${Date.now()}`;
        const doneP = new Promise<void>((resolve, reject) => {
          const t = setTimeout(() => { this.doneListeners.delete(fn); reject(new Error("下载缓存超时")); }, 30_000);
          const fn = (evt: { event: string; data: Record<string, unknown> }) => {
            if (evt.event !== "sftp.done" || String(evt.data?.id) !== dlId) return;
            clearTimeout(t);
            this.doneListeners.delete(fn);
            if (evt.data?.ok) resolve(); else reject(new Error(String(evt.data?.error || "下载失败")));
          };
          this.doneListeners.add(fn);
        });
        await this.callEngine("sftp.download", { id: dlId, sftpId: args.sftpId, remotePath: args.remotePath, localPath, overwrite: true });
        await doneP;

        const hash = fileHash(localPath);
        const item: TrackedFile = {
          localPath,
          remotePath: args.remotePath,
          fileName: safeName,
          sftpId: args.sftpId,
          lastHash: hash,
          timer: null,
          watcher: watch(dir, (_ev, changed) => {
            const name = changed ? String(changed) : safeName;
            if (name !== safeName) return;
            if (item.timer) clearTimeout(item.timer);
            item.timer = setTimeout(() => void this.uploadBack(item), 300);
          }),
        };
        this.tracked.set(localPath, item);

        // E2E 环境不弹外部编辑器窗口，仅返回缓存文件路径供测试写入
        if (process.env.RUS_TERM_E2E_SAVE_DIR) {
          return { ok: true, localPath };
        }
        const err = await shell.openPath(localPath);
        if (err) {
          return { ok: true, localPath, error: `已下载缓存，但未找到默认编辑器（${err}），可手动打开该路径编辑` };
        }
        return { ok: true, localPath };
      } catch (err) {
        return { ok: false, error: err instanceof Error ? err.message : String(err) };
      }
    });

    ipcMain.handle("sftp-edit:close", (_e, localPath: string) => {
      const item = this.tracked.get(localPath);
      if (item) {
        item.watcher.close();
        if (item.timer) clearTimeout(item.timer);
        this.tracked.delete(localPath);
      }
      return { ok: true };
    });
  }

  private async uploadBack(item: TrackedFile): Promise<void> {
    if (!existsSync(item.localPath)) return;
    if (this.saveInFlight.has(item.localPath)) return;
    let h = "";
    try { h = fileHash(item.localPath); } catch { return; }
    if (h === item.lastHash) return;
    this.saveInFlight.add(item.localPath);
    try {
      for (let attempt = 0; attempt < 3; attempt++) {
        const upId = `edit-ul-${Date.now()}-${attempt}`;
        try {
          const ok = await new Promise<boolean>((resolve) => {
            const fn = (evt: { event: string; data: Record<string, unknown> }) => {
              if (evt.event !== "sftp.done" || String(evt.data?.id) !== upId) return;
              clearTimeout(t);
              this.doneListeners.delete(fn);
              resolve(Boolean(evt.data?.ok));
            };
            const t = setTimeout(() => { this.doneListeners.delete(fn); resolve(false); }, 20_000);
            this.doneListeners.add(fn);
            void this.callEngine("sftp.upload", {
              id: upId,
              sftpId: item.sftpId,
              localPath: item.localPath,
              remotePath: item.remotePath,
              overwrite: true,
            }).catch(() => { clearTimeout(t); resolve(false); });
          });
          if (ok) {
            item.lastHash = h;
            this.onStatus({ localPath: item.localPath, remotePath: item.remotePath, ok: true, message: `已自动保存至远端（${new Date().toLocaleTimeString("zh-CN", { hour12: false })}）` });
            return;
          }
        } catch {}
        await new Promise((r) => setTimeout(r, 1000));
      }
      this.onStatus({ localPath: item.localPath, remotePath: item.remotePath, ok: false, message: `回传远端失败：${item.remotePath}` });
    } finally {
      this.saveInFlight.delete(item.localPath);
    }
  }

  readonly doneListeners = new Set<(evt: { event: string; data: Record<string, unknown> }) => void>();

  /** 由 EngineBridge 收到 sftp.done 时调用，使直编回传能感知完成事件 */
  feedEvent(evt: { event: string; data: Record<string, unknown> }): void {
    if (evt.event !== "sftp.done") return;
    for (const fn of [...this.doneListeners]) fn(evt);
  }
}
