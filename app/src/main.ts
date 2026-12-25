import { app, BrowserWindow, ipcMain, Menu, nativeTheme, safeStorage } from "electron";
import { randomBytes } from "node:crypto";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createInterface } from "node:readline";
import path from "node:path";
import {
  emptyWorkspace,
  sanitizeWorkspace,
  type ConnectionProfile,
  type WorkspaceState,
} from "./shared";

type StoredProfile = ConnectionProfile & { secretEnc?: string };

let mainWindow: BrowserWindow | null = null;
let engine: ChildProcess | null = null;
let enginePort: number | null = null;
let engineToken: string | null = null;
let quitting = false;
let latestWorkspace: WorkspaceState = emptyWorkspace();

function engineCandidates(): string[] {
  const root = path.join(__dirname, "..", "..");
  const packaged = app.isPackaged
    ? [path.join(process.resourcesPath, "rus-term-engine.exe")]
    : [];
  return [
    ...packaged,
    process.env.RUS_TERM_ENGINE ?? "",
    path.join(root, "engine", "target", "x86_64-pc-windows-msvc", "release", "rus-term-engine.exe"),
    path.join(root, "engine", "target", "release", "rus-term-engine.exe"),
    path.join(root, "dist", "rus-term-engine.exe"),
    path.join(root, "engine", "target", "release", "rus-term-engine"),
    path.join(root, "dist", "rus-term-engine"),
  ];
}

function resolveEnginePath(): string | null {
  return engineCandidates().find((candidate) => candidate !== "" && existsSync(candidate)) ?? null;
}

function externalEnginePort(): number | null {
  const raw = Number(process.env.RUS_TERM_ENGINE_PORT ?? "");
  return Number.isInteger(raw) && raw > 0 && raw < 65536 ? raw : null;
}

function startEngine(): void {
  // 指定端口时附加到已在运行的引擎（例如 scripts/remote-engine.sh 建的 SSH 隧道）
  const external = externalEnginePort();
  if (external) {
    enginePort = external;
    engineToken = process.env.RUS_TERM_ENGINE_TOKEN ?? null;
    console.log(`[engine] attaching to external engine on 127.0.0.1:${external}`);
    return;
  }

  const enginePath = resolveEnginePath();
  if (!enginePath) {
    console.warn("[engine] binary not found; window will open without engine");
    return;
  }

  engineToken = randomBytes(32).toString("hex");
  console.log(`[engine] spawning ${enginePath}`);
  // stdin 必须是 pipe：引擎靠 stdin EOF 判断父进程是否已退出
  engine = spawn(enginePath, [], {
    cwd: app.getPath("home"),
    stdio: ["pipe", "pipe", "pipe"],
    env: { ...process.env, RUS_TERM_AUTH_TOKEN: engineToken },
  });
  engine.stderr?.on("data", (chunk: Buffer) => process.stderr.write(`[engine] ${chunk}`));
  engine.on("exit", (code, signal) => {
    console.warn(`[engine] exited code=${code} signal=${signal}`);
    engine = null;
    enginePort = null;
    engineToken = null;
    if (!quitting) setTimeout(startEngine, 1000);
  });

  if (engine.stdout) {
    const lines = createInterface({ input: engine.stdout });
    lines.on("line", (line) => {
      try {
        const msg = JSON.parse(line) as { event?: string; port?: number; token?: string };
        if (msg.event === "listening" && typeof msg.port === "number") {
          enginePort = msg.port;
          if (typeof msg.token === "string" && msg.token) engineToken = msg.token;
          console.log(`[engine] listening on 127.0.0.1:${enginePort}`);
          mainWindow?.webContents.send("engine:port", enginePort);
        }
      } catch {
        console.warn(`[engine] unexpected stdout: ${line}`);
      }
    });
  }
}

// ---------- 连接与凭据保管（safeStorage → Windows DPAPI） ----------

function vaultFile(): string {
  return path.join(app.getPath("userData"), "connections.json");
}

function readVault(): StoredProfile[] {
  try {
    const parsed = JSON.parse(readFileSync(vaultFile(), "utf8")) as unknown;
    return Array.isArray(parsed) ? (parsed as StoredProfile[]) : [];
  } catch {
    return [];
  }
}

function writeVault(list: StoredProfile[]): void {
  mkdirSync(path.dirname(vaultFile()), { recursive: true });
  writeFileSync(vaultFile(), JSON.stringify(list, null, 2), "utf8");
}

function encryptSecret(secret: string): string | null {
  if (!safeStorage.isEncryptionAvailable()) return null;
  return safeStorage.encryptString(secret).toString("base64");
}

function decryptSecret(stored: string): string | null {
  try {
    return safeStorage.decryptString(Buffer.from(stored, "base64"));
  } catch {
    return null;
  }
}

function registerVaultIpc(): void {
  ipcMain.handle("vault:list", (): ConnectionProfile[] =>
    readVault().map(({ secretEnc: _secret, ...profile }) => profile),
  );

  ipcMain.handle(
    "vault:save",
    (_event, args: { profile: ConnectionProfile; secret: string | null }) => {
      const { profile, secret } = args;
      if (!profile.name?.trim() || !profile.host?.trim()) {
        return { ok: false, error: "名称和主机不能为空" };
      }
      const list = readVault().filter((item) => item.name !== profile.name);
      const stored: StoredProfile = { ...profile };
      let storedSecret = false;
      if (secret) {
        const enc = encryptSecret(secret);
        if (enc) {
          stored.secretEnc = enc;
          storedSecret = true;
        }
      }
      list.push(stored);
      writeVault(list);
      return { ok: true, storedSecret };
    },
  );

  ipcMain.handle("vault:reveal", (_event, name: string): string | null => {
    const found = readVault().find((item) => item.name === name);
    return found?.secretEnc ? decryptSecret(found.secretEnc) : null;
  });

  ipcMain.handle("vault:delete", (_event, name: string) => {
    writeVault(readVault().filter((item) => item.name !== name));
    return { ok: true };
  });
}

// ---------- 工作区（标签 / 布局，不含口令） ----------

function workspaceFile(): string {
  return path.join(app.getPath("userData"), "workspace.json");
}

function readWorkspace(): WorkspaceState {
  try {
    return sanitizeWorkspace(JSON.parse(readFileSync(workspaceFile(), "utf8")) as unknown);
  } catch {
    return emptyWorkspace();
  }
}

function writeWorkspace(state: WorkspaceState): void {
  mkdirSync(path.dirname(workspaceFile()), { recursive: true });
  writeFileSync(workspaceFile(), JSON.stringify(state, null, 2), "utf8");
}

function registerWorkspaceIpc(): void {
  latestWorkspace = readWorkspace();

  ipcMain.handle("workspace:get", (): WorkspaceState => readWorkspace());

  ipcMain.handle("workspace:save", (_event, raw: unknown) => {
    latestWorkspace = sanitizeWorkspace(raw);
    writeWorkspace(latestWorkspace);
    return { ok: true };
  });
}

// ---------- 窗口 ----------

function createWindow(): void {
  mainWindow = new BrowserWindow({
    width: 1180,
    height: 760,
    minWidth: 860,
    minHeight: 520,
    title: "RusTerm",
    backgroundColor: nativeTheme.shouldUseDarkColors ? "#202020" : "#f3f3f3",
    autoHideMenuBar: true,
    webPreferences: {
      preload: path.join(__dirname, "preload.js"),
      contextIsolation: true,
      nodeIntegration: false,
    },
  });
  const minimal = process.env.RUS_TERM_MINIMAL === "1" || process.argv.includes("--minimal");
  mainWindow.loadFile(path.join(__dirname, "..", "src", minimal ? "minimal.html" : "index.html"));
  mainWindow.on("closed", () => {
    mainWindow = null;
  });
  if (process.env.RUS_TERM_DEVTOOLS === "1") mainWindow.webContents.openDevTools();
}

app.whenReady().then(() => {
  Menu.setApplicationMenu(null);
  ipcMain.handle("engine:get-port", () => enginePort);
  ipcMain.handle("engine:get-token", () => engineToken);
  registerVaultIpc();
  registerWorkspaceIpc();
  startEngine();
  createWindow();

  app.on("activate", () => {
    if (BrowserWindow.getAllWindows().length === 0) createWindow();
  });
});

app.on("window-all-closed", () => {
  if (process.platform !== "darwin") app.quit();
});

let quitFlushStarted = false;

app.on("before-quit", (event) => {
  quitting = true;
  if (quitFlushStarted || !mainWindow || mainWindow.isDestroyed()) {
    writeWorkspace(latestWorkspace);
    engine?.kill();
    return;
  }
  event.preventDefault();
  quitFlushStarted = true;
  void mainWindow.webContents
    .executeJavaScript(
      "typeof window.rusTermFlushWorkspace === 'function' ? window.rusTermFlushWorkspace() : null",
      true,
    )
    .catch(() => undefined)
    .finally(() => {
      writeWorkspace(latestWorkspace);
      engine?.kill();
      app.quit();
    });
});
