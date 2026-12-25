import { contextBridge, ipcRenderer } from "electron";

contextBridge.exposeInMainWorld("rusTerm", {
  getEnginePort: (): Promise<number | null> => ipcRenderer.invoke("engine:get-port"),
  onEnginePort: (cb: (port: number) => void): void => {
    ipcRenderer.on("engine:port", (_event, port: number) => cb(port));
  },
});
