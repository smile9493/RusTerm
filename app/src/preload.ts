import { contextBridge, ipcRenderer } from "electron";
import type { AppSettings, BridgeApi, ConnectionProfile, Snippet, WorkspaceState } from "./shared";

const api: BridgeApi = {
  getEnginePort: () => ipcRenderer.invoke("engine:get-port"),
  getEngineToken: () => ipcRenderer.invoke("engine:get-token"),
  onEnginePort: (cb) => {
    ipcRenderer.on("engine:port", (_event, port: number) => cb(port));
  },
  listConnections: () => ipcRenderer.invoke("vault:list"),
  saveConnection: (profile: ConnectionProfile, secret: string | null) =>
    ipcRenderer.invoke("vault:save", { profile, secret }),
  revealSecret: (name: string) => ipcRenderer.invoke("vault:reveal", name),
  deleteConnection: (name: string) => ipcRenderer.invoke("vault:delete", name),
  savePassphrase: (name: string, passphrase: string | null) =>
    ipcRenderer.invoke("vault:save-passphrase", name, passphrase),
  revealPassphrase: (name: string) => ipcRenderer.invoke("vault:reveal-passphrase", name),
  getSettings: () => ipcRenderer.invoke("settings:get"),
  saveSettings: (settings: AppSettings) => ipcRenderer.invoke("settings:save", settings),
  listSnippets: () => ipcRenderer.invoke("snippets:list"),
  saveSnippet: (snippet: Snippet) => ipcRenderer.invoke("snippets:save", snippet),
  deleteSnippet: (id: string) => ipcRenderer.invoke("snippets:delete", id),
  pickLocalFiles: () => ipcRenderer.invoke("dialog:pick-files"),
  pickSavePath: (defaultName?: string) => ipcRenderer.invoke("dialog:pick-save", defaultName),
  pickKeyFile: () => ipcRenderer.invoke("dialog:pick-key"),
  openLocalPath: (p: string) => ipcRenderer.invoke("shell:open-path", p),
  onNativeThemeChanged: (cb) => {
    ipcRenderer.on("native-theme:changed", (_event, dark: boolean) => cb(dark));
  },
  getWorkspace: () => ipcRenderer.invoke("workspace:get"),
  saveWorkspace: (state: WorkspaceState) => ipcRenderer.invoke("workspace:save", state),
};

contextBridge.exposeInMainWorld("rusTerm", api);
