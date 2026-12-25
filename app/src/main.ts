import { app, BrowserWindow, ipcMain } from "electron";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync } from "node:fs";
import { createInterface } from "node:readline";
import path from "node:path";

let mainWindow: BrowserWindow | null = null;
let engine: ChildProcess | null = null;
let enginePort: number | null = null;

function resolveEnginePath(): string | null {
  const candidates = [
    process.env.RUS_TERM_ENGINE,
    path.join(__dirname, "..", "..", "engine", "target", "release", "rus-term-engine.exe"),
    path.join(
      __dirname,
      "..",
      "..",
      "engine",
      "target",
      "x86_64-pc-windows-msvc",
      "release",
      "rus-term-engine.exe",
    ),
    path.join(__dirname, "..", "..", "engine", "target", "release", "rus-term-engine"),
  ];
  for (const candidate of candidates) {
    if (candidate && existsSync(candidate)) return candidate;
  }
  return null;
}

function startEngine(): void {
  const enginePath = resolveEnginePath();
  if (!enginePath) {
    console.warn("[engine] binary not found; window will open without engine");
    return;
  }

  engine = spawn(enginePath, [], { stdio: ["ignore", "pipe", "pipe"] });
  engine.stderr?.on("data", (chunk: Buffer) => {
    process.stderr.write(`[engine] ${chunk.toString()}`);
  });
  engine.on("exit", (code, signal) => {
    console.warn(`[engine] exited code=${code} signal=${signal}`);
    engine = null;
    enginePort = null;
  });

  if (engine.stdout) {
    const lines = createInterface({ input: engine.stdout });
    lines.on("line", (line) => {
      try {
        const msg = JSON.parse(line) as { event?: string; port?: number };
        if (msg.event === "listening" && typeof msg.port === "number") {
          enginePort = msg.port;
          console.log(`[engine] listening on 127.0.0.1:${enginePort}`);
          mainWindow?.webContents.send("engine:port", enginePort);
        }
      } catch {
        console.warn(`[engine] unexpected stdout: ${line}`);
      }
    });
  }
}

function createWindow(): void {
  mainWindow = new BrowserWindow({
    width: 1080,
    height: 720,
    title: "RusTerm",
    webPreferences: {
      preload: path.join(__dirname, "preload.js"),
      contextIsolation: true,
      nodeIntegration: false,
    },
  });
  mainWindow.loadFile(path.join(__dirname, "..", "src", "index.html"));
  mainWindow.on("closed", () => {
    mainWindow = null;
  });
}

app.whenReady().then(() => {
  ipcMain.handle("engine:get-port", () => enginePort);
  startEngine();
  createWindow();

  app.on("activate", () => {
    if (BrowserWindow.getAllWindows().length === 0) createWindow();
  });
});

app.on("window-all-closed", () => {
  if (process.platform !== "darwin") app.quit();
});

app.on("before-quit", () => {
  engine?.kill();
});
