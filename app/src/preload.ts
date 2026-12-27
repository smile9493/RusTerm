import { contextBridge, ipcRenderer, webUtils } from "electron";
import type {
  AppSettings,
  BridgeApi,
  ConnectionProfile,
  EngineEventPayload,
  EngineStateInfo,
  HostKeyPrompt,
  KbdPrompt,
  OpenConnectionInput,
  PassphrasePrompt,
  Snippet,
  SnippetPackInfo,
  WorkspaceState,
} from "./shared";

// sid -> 渲染进程侧 MessagePort（接收输出、发送键盘输入）
const ports = new Map<string, MessagePort>();
const portHandlers = new Map<string, (data: Uint8Array) => void>();
const pendingOutput = new Map<string, Uint8Array[]>();

ipcRenderer.on("pty:port", (event, { id }: { id: string }) => {
  const port = event.ports[0];
  if (!port) return;
  const old = ports.get(id);
  if (old) old.close();
  ports.set(id, port);
  port.onmessage = (e: MessageEvent) => {
    const bytes = e.data instanceof Uint8Array ? e.data : e.data instanceof ArrayBuffer ? new Uint8Array(e.data) : null;
    if (!bytes) return;
    const h = portHandlers.get(id);
    if (h) h(bytes);
    else {
      const list = pendingOutput.get(id) ?? [];
      list.push(bytes);
      pendingOutput.set(id, list);
    }
  };
  port.start();
});

const api: BridgeApi = {
  getEngineState: () => ipcRenderer.invoke("engine:get-state"),
  getEnginePort: async () => {
    const s: EngineStateInfo = await ipcRenderer.invoke("engine:get-state");
    return s.port;
  },
  onEngineState: (cb) => {
    ipcRenderer.on("engine:state", (_event, state: EngineStateInfo) => cb(state));
  },
  onEngineEvent: (cb) => {
    ipcRenderer.on("engine:event", (_event, evt: EngineEventPayload) => cb(evt));
  },
  onHostKeyVerify: (cb) => {
    ipcRenderer.on("engine:hostkey-verify", (_event, req: HostKeyPrompt) => cb(req));
  },
  respondHostKey: (id, accept) => ipcRenderer.invoke("hostkey:respond", { id, accept }),
  onAuthKbd: (cb) => {
    ipcRenderer.on("engine:auth-kbd", (_event, req: KbdPrompt) => cb(req));
  },
  respondKbd: (id, answers) => ipcRenderer.invoke("auth:respond-kbd", { id, answers }),
  onAuthPassphrase: (cb) => {
    ipcRenderer.on("engine:auth-passphrase", (_event, req: PassphrasePrompt) => cb(req));
  },
  respondPassphrase: (id, passphrase) => ipcRenderer.invoke("auth:respond-passphrase", { id, passphrase }),

  openConnection: (input: OpenConnectionInput) => ipcRenderer.invoke("connection:open", input),
  reopenHealedConnection: (healKey: string, profileId?: string) =>
    ipcRenderer.invoke("connection:reopen-heal", { healKey, profileId }),
  closeConnection: (connectionId: string) => ipcRenderer.invoke("connection:close", connectionId),
  openPty: (args) => ipcRenderer.invoke("pty:open", args),
  ptyResize: (id, cols, rows) => ipcRenderer.invoke("pty:resize", { id, cols, rows }),
  ptyClose: (id) => ipcRenderer.invoke("pty:close", id),
  onPtyOutput: (id, cb) => {
    portHandlers.set(id, cb);
    const backlog = pendingOutput.get(id);
    if (backlog) {
      pendingOutput.delete(id);
      for (const chunk of backlog) cb(chunk);
    }
    return () => {
      if (portHandlers.get(id) === cb) portHandlers.delete(id);
    };
  },
  ptyWrite: (id, data) => {
    const p = ports.get(id);
    if (p) p.postMessage(data);
    else void ipcRenderer.invoke("pty:write", { id, data });
  },

  sftpConnect: (id, connectionId) => ipcRenderer.invoke("sftp:connect", { id, connectionId }),
  sftpDisconnect: (id) => ipcRenderer.invoke("sftp:disconnect", id),
  sftpCall: (method, params) => ipcRenderer.invoke("sftp:call", { method, params }),
  tunnelStart: (params) => ipcRenderer.invoke("tunnel:start", params),
  tunnelStop: (id) => ipcRenderer.invoke("tunnel:stop", id),
  tunnelList: () => ipcRenderer.invoke("tunnel:list"),
  statsCall: (method, id, intervalSecs) => ipcRenderer.invoke("stats:call", { method, id, intervalSecs }),
  sessionExec: (id, command) => ipcRenderer.invoke("session:exec", { id, command }),

  listConnections: () => ipcRenderer.invoke("vault:list"),
  saveConnection: (profile: ConnectionProfile, secret: string | null) =>
    ipcRenderer.invoke("vault:save", { profile, secret }),
  deleteConnection: (key: string) => ipcRenderer.invoke("vault:delete", key),
  savePassphrase: (key: string, passphrase: string | null) =>
    ipcRenderer.invoke("vault:save-passphrase", key, passphrase),
  updateVaultSecret: (key: string, secret: string) =>
    ipcRenderer.invoke("vault:update-secret", key, secret),
  clearVaultSecret: (key: string) => ipcRenderer.invoke("vault:clear-secret", key),
  clearVaultPassphrase: (key: string) => ipcRenderer.invoke("vault:clear-passphrase", key),
  listKeys: () => ipcRenderer.invoke("keys:list"),
  syncKnownKeys: () => ipcRenderer.invoke("keys:sync-known"),
  importKeyFile: (filePath?: string, name?: string, passphrase?: string | null) =>
    ipcRenderer.invoke("keys:import", { filePath, name, passphrase }),
  renameKey: (id: string, name: string) => ipcRenderer.invoke("keys:rename", { id, name }),
  deleteKey: (id: string) => ipcRenderer.invoke("keys:delete", id),
  generateKey: (opts) => ipcRenderer.invoke("keys:generate", opts),
  getPublicKey: (id: string) => ipcRenderer.invoke("keys:public", id),
  deployPublicKey: (keyId: string, profileId: string) => ipcRenderer.invoke("keys:deploy", { keyId, profileId }),
  listSharedCredentials: () => ipcRenderer.invoke("shared:list"),
  saveSharedCredential: (input) => ipcRenderer.invoke("shared:save", input),
  deleteSharedCredential: (id: string) => ipcRenderer.invoke("shared:delete", id),
  bindCredential: (profileId: string, kind: "password" | "passphrase", credId: string | null) =>
    ipcRenderer.invoke("shared:bind", { profileId, kind, credId }),
  generatePassword: (length?: number) => ipcRenderer.invoke("shared:gen-password", length),
  exportVaultBackup: (password: string) => ipcRenderer.invoke("vault:export-backup", password),
  importVaultBackup: (args: { filePath?: string; password: string } | string) => ipcRenderer.invoke("vault:import-backup", args),
  getSettings: () => ipcRenderer.invoke("settings:get"),
  saveSettings: (settings: AppSettings) => ipcRenderer.invoke("settings:save", settings),
  openSettingsWindow: (section?: string) => ipcRenderer.invoke("settings:open", section),
  onSettingsChanged: (cb) => {
    ipcRenderer.on("settings:changed", (_event, settings: AppSettings) => cb(settings));
  },
  onVaultChanged: (cb) => {
    ipcRenderer.on("vault:changed", () => cb());
  },
  onLockChanged: (cb) => {
    ipcRenderer.on("lock:changed", (_event, locked: boolean) => cb(locked));
  },
  onSettingsOpenSection: (cb) => {
    ipcRenderer.on("settings:open-section", (_event, section: string) => cb(section));
  },
  listSnippets: () => ipcRenderer.invoke("snippets:list"),
  saveSnippet: (snippet: Snippet) => ipcRenderer.invoke("snippets:save", snippet),
  deleteSnippet: (id: string) => ipcRenderer.invoke("snippets:delete", id),
  listSnippetPacks: () => ipcRenderer.invoke("snippet-packs:list"),
  setSnippetPackEnabled: (packId: string, enabled: boolean) =>
    ipcRenderer.invoke("snippet-packs:set-enabled", packId, enabled) as Promise<SnippetPackInfo[]>,
  importSnippetPack: (filePath?: string) =>
    ipcRenderer.invoke("snippet-packs:import", { filePath }) as Promise<{ ok: boolean; packId?: string; error?: string; packs?: SnippetPackInfo[] }>,
  removeSnippetPack: (packId: string) => ipcRenderer.invoke("snippet-packs:remove", packId) as Promise<SnippetPackInfo[]>,
  onSnippetsChanged: (cb) => {
    ipcRenderer.on("snippets:changed", () => cb());
  },
  pickLocalFiles: () => ipcRenderer.invoke("dialog:pick-files"),
  pickSavePath: (defaultName?: string) => ipcRenderer.invoke("dialog:pick-save", defaultName),
  pickLocalDirectory: (defaultName?: string) => ipcRenderer.invoke("dialog:pick-directory", defaultName),
  pickKeyFile: () => ipcRenderer.invoke("dialog:pick-key"),
  openLocalPath: (p: string) => ipcRenderer.invoke("shell:open-path", p),
  onNativeThemeChanged: (cb) => {
    ipcRenderer.on("native-theme:changed", (_event, dark: boolean) => cb(dark));
  },
  getWorkspace: () => ipcRenderer.invoke("workspace:get"),
  saveWorkspace: (state: WorkspaceState) => ipcRenderer.invoke("workspace:save", state),
  checkUpdates: () => ipcRenderer.invoke("update:check"),
  openExternalUrl: (url: string) => ipcRenderer.invoke("shell:open-external", url),
  sessionLogStart: (id: string, profileName: string) => ipcRenderer.invoke("session-log:start", { id, profileName }),
  sessionLogAppend: () => undefined,
  sessionLogStop: (id: string) => ipcRenderer.invoke("session-log:stop", id),
  getPathForFile: (file: File) => webUtils.getPathForFile(file),
  localPathInfo: (paths: string[]) => ipcRenderer.invoke("local:path-info", paths),
  localListDir: (dir: string) => ipcRenderer.invoke("local:list-dir", dir),
  localMkdirp: (dir: string) => ipcRenderer.invoke("local:mkdirp", dir),
  localStat: (p: string) => ipcRenderer.invoke("local:stat", p),
  broadcastInput: (sessionIds, text) => ipcRenderer.invoke("broadcast:input", { sessionIds, text }),
  batchExec: (targets, command, timeoutSecs) => ipcRenderer.invoke("batch:exec", { targets, command, timeoutSecs }),
  batchPush: (targets, localPath, remoteDir) => ipcRenderer.invoke("batch:push", { targets, localPath, remoteDir }),
  exportTextReport: (defaultName, content) => ipcRenderer.invoke("report:export", { defaultName, content }),
  statsNow: (connectionId) => ipcRenderer.invoke("stats:now", connectionId),
  sftpTransfer: (params) => ipcRenderer.invoke("sftp:transfer", params),
  listConnectedTargets: () => ipcRenderer.invoke("conn:active-targets"),
  pickFile: (title) => ipcRenderer.invoke("file:pick-one", title),
  sftpEditOpen: (params) => ipcRenderer.invoke("sftp-edit:open", params),
  sftpEditClose: (localPath) => ipcRenderer.invoke("sftp-edit:close", localPath),
  listWorkspacePresets: () => ipcRenderer.invoke("presets:list"),
  saveWorkspacePreset: (preset) => ipcRenderer.invoke("presets:save", preset),
  deleteWorkspacePreset: (id) => ipcRenderer.invoke("presets:delete", id),
  addHistoryCommand: (input) => ipcRenderer.invoke("history:add", input),
  listHistoryCommands: (args) => ipcRenderer.invoke("history:list", args),
  searchHistoryCommands: (query, limit) => ipcRenderer.invoke("history:search", { query, limit }),
  onHistoryChanged: (cb) => {
    ipcRenderer.on("history:changed", () => cb());
  },
  setLockPin: (pin) => ipcRenderer.invoke("lock:set-pin", pin),
  lockEnter: () => ipcRenderer.invoke("lock:enter"),
  lockVerify: (pin) => ipcRenderer.invoke("lock:verify", pin),
  getLockState: () => ipcRenderer.invoke("lock:get-state"),
};

contextBridge.exposeInMainWorld("rusTerm", api);
