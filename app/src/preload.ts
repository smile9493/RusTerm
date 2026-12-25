import { contextBridge, ipcRenderer } from "electron";
import type { BridgeApi, ConnectionProfile, WorkspaceState } from "./shared";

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
  getWorkspace: () => ipcRenderer.invoke("workspace:get"),
  saveWorkspace: (state: WorkspaceState) => ipcRenderer.invoke("workspace:save", state),
};

contextBridge.exposeInMainWorld("rusTerm", api);
