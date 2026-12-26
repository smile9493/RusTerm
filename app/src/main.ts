import { app, BrowserWindow, dialog, ipcMain, Menu, nativeTheme, safeStorage, shell } from "electron";
import { randomBytes, randomUUID } from "node:crypto";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createInterface } from "node:readline";
import path from "node:path";
import { EngineBridge } from "./engine-bridge";
import {
  emptyWorkspace,
  sanitizeWorkspace,
  type AppSettings,
  type ConnectionProfile,
  type Snippet,
  type WorkspaceState,
} from "./shared";

type StoredProfile = ConnectionProfile & { secretEnc?: string; passphraseEnc?: string };

const DEFAULT_SETTINGS: AppSettings = {
  themeMode: "system",
  themeName: "argus",
  fontFamily: '"Cascadia Mono", "Cascadia Code", Consolas, monospace',
  fontSize: 13,
  statsEnabled: true,
  statsIntervalSec: 5,
};

let mainWindow: BrowserWindow | null = null;
let engine: ChildProcess | null = null;
let enginePort: number | null = null;
let engineToken: string | null = null;
let quitting = false;
let latestWorkspace: WorkspaceState = emptyWorkspace();

const engineBridge = new EngineBridge(() => mainWindow, {
  list: () => readVault(),
  find: (key: string) => findVaultItem(readVault(), key),
  decrypt: (b64?: string) => (b64 ? decryptSecret(b64) : null),
});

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
    engineBridge.setEngineToken(engineToken);
    engineBridge.notifyPortChanged(enginePort, true);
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
    engineBridge.setEngineToken(null);
    engineBridge.notifyPortChanged(null, false);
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
          engineBridge.setEngineToken(engineToken);
          engineBridge.notifyPortChanged(enginePort, true);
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

let vaultMigrated = false;

function readVault(): StoredProfile[] {
  try {
    const parsed = JSON.parse(readFileSync(vaultFile(), "utf8")) as unknown;
    const list = Array.isArray(parsed) ? (parsed as StoredProfile[]) : [];
    let dirty = false;
    for (const item of list) {
      if (typeof item.id !== "string" || !item.id.trim()) {
        item.id = randomUUID();
        dirty = true;
      }
    }
    if (dirty || (!vaultMigrated && list.length > 0)) {
      vaultMigrated = true;
      writeVault(list);
    }
    return list;
  } catch {
    return [];
  }
}

function writeVault(list: StoredProfile[]): void {
  mkdirSync(path.dirname(vaultFile()), { recursive: true });
  writeFileSync(vaultFile(), JSON.stringify(list, null, 2), "utf8");
}

function findVaultItem(list: StoredProfile[], key: string): StoredProfile | undefined {
  return list.find((item) => item.id === key) ?? list.find((item) => item.name === key);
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
  ipcMain.handle("vault:list", () =>
    readVault().map(({ secretEnc, passphraseEnc, ...profile }) => ({
      ...profile,
      hasSecret: Boolean(secretEnc),
      hasPassphrase: Boolean(passphraseEnc),
    })),
  );

  ipcMain.handle(
    "vault:save",
    (_event, args: { profile: ConnectionProfile; secret: string | null }) => {
      const { profile, secret } = args;
      if (!profile.name?.trim() || !profile.host?.trim()) {
        return { ok: false, error: "名称和主机不能为空" };
      }
      const id = profile.id?.trim() || randomUUID();
      const current = readVault();
      const old = current.find((item) => item.id === id);
      const list = current.filter((item) => item.id !== id);
      const stored: StoredProfile = { ...profile, id };
      if (old?.passphraseEnc) stored.passphraseEnc = old.passphraseEnc;
      let storedSecret = false;
      if (secret) {
        const enc = encryptSecret(secret);
        if (enc) {
          stored.secretEnc = enc;
          storedSecret = true;
        }
      } else if (old?.secretEnc) {
        stored.secretEnc = old.secretEnc;
      }
      list.push(stored);
      writeVault(list);
      return { ok: true, id, storedSecret };
    },
  );

  // 不再向渲染进程暴露 vault:reveal / vault:reveal-passphrase，明文口令只在主进程使用

  ipcMain.handle("vault:delete", (_event, key: string) => {
    writeVault(readVault().filter((item) => item.id !== key));
    return { ok: true };
  });

  ipcMain.handle("vault:save-passphrase", (_event, key: string, passphrase: string | null) => {
    const list = readVault();
    const item = findVaultItem(list, key);
    if (!item) return { ok: false };
    delete item.passphraseEnc;
    if (passphrase) {
      const enc = encryptSecret(passphrase);
      if (enc) item.passphraseEnc = enc;
    }
    writeVault(list);
    return { ok: true };
  });


  const settingsFile = () => path.join(app.getPath("userData"), "settings.json");
  ipcMain.handle("settings:get", (): AppSettings => {
    try {
      const raw = JSON.parse(readFileSync(settingsFile(), "utf8")) as Partial<AppSettings>;
      return {
        themeMode: raw.themeMode === "light" || raw.themeMode === "dark" ? raw.themeMode : "system",
        themeName: raw.themeName === "onedark" || raw.themeName === "solarized" ? raw.themeName : "argus",
        fontFamily: typeof raw.fontFamily === "string" && raw.fontFamily.trim() ? raw.fontFamily : DEFAULT_SETTINGS.fontFamily,
        fontSize: typeof raw.fontSize === "number" ? Math.min(24, Math.max(10, raw.fontSize)) : DEFAULT_SETTINGS.fontSize,
        statsEnabled: raw.statsEnabled !== false,
        statsIntervalSec: typeof raw.statsIntervalSec === "number" ? Math.min(60, Math.max(2, raw.statsIntervalSec)) : 5,
      };
    } catch {
      return { ...DEFAULT_SETTINGS };
    }
  });
  ipcMain.handle("settings:save", (_event, next: AppSettings): AppSettings => {
    const clean: AppSettings = {
      themeMode: next.themeMode === "light" || next.themeMode === "dark" ? next.themeMode : "system",
      themeName: next.themeName === "onedark" || next.themeName === "solarized" ? next.themeName : "argus",
      fontFamily: String(next.fontFamily || DEFAULT_SETTINGS.fontFamily),
      fontSize: Math.min(24, Math.max(10, Number(next.fontSize) || 13)),
      statsEnabled: Boolean(next.statsEnabled),
      statsIntervalSec: Math.min(60, Math.max(2, Number(next.statsIntervalSec) || 5)),
    };
    mkdirSync(path.dirname(settingsFile()), { recursive: true });
    writeFileSync(settingsFile(), JSON.stringify(clean, null, 2), "utf8");
    nativeTheme.themeSource = clean.themeMode;
    mainWindow?.setBackgroundColor(nativeTheme.shouldUseDarkColors ? "#202020" : "#f3f3f3");
    return clean;
  });

  const snippetsFile = () => path.join(app.getPath("userData"), "snippets.json");
  const readSnippets = (): Snippet[] => {
    try {
      const parsed = JSON.parse(readFileSync(snippetsFile(), "utf8")) as unknown;
      if (!Array.isArray(parsed)) return defaultSnippets();
      return parsed.filter((s): s is Snippet => Boolean(s && typeof s.id === "string" && typeof s.command === "string"));
    } catch {
      return defaultSnippets();
    }
  };
  const writeSnippets = (list: Snippet[]): void => {
    mkdirSync(path.dirname(snippetsFile()), { recursive: true });
    writeFileSync(snippetsFile(), JSON.stringify(list, null, 2), "utf8");
  };
  ipcMain.handle("snippets:list", (): Snippet[] => readSnippets());
  ipcMain.handle("snippets:save", (_event, snippet: Snippet): Snippet[] => {
    const list = readSnippets().filter((s) => s.id !== snippet.id);
    list.push({ ...snippet, id: snippet.id || `snip-${Date.now()}` });
    writeSnippets(list);
    return list;
  });
  ipcMain.handle("snippets:delete", (_event, id: string): Snippet[] => {
    const list = readSnippets().filter((s) => s.id !== id);
    writeSnippets(list);
    return list;
  });

  ipcMain.handle("dialog:pick-files", async (): Promise<string[]> => {
    if (process.env.RUS_TERM_E2E_PICK_FILES) return process.env.RUS_TERM_E2E_PICK_FILES.split(path.delimiter);
    if (!mainWindow) return [];
    const res = await dialog.showOpenDialog(mainWindow, {
      title: "选择要上传的文件",
      properties: ["openFile", "multiSelections"],
    });
    return res.canceled ? [] : res.filePaths;
  });

  ipcMain.handle("dialog:pick-save", async (_event, defaultName?: string): Promise<string | null> => {
    if (process.env.RUS_TERM_E2E_SAVE_DIR) return path.join(process.env.RUS_TERM_E2E_SAVE_DIR, defaultName || "download.bin");
    if (!mainWindow) return null;
    const res = await dialog.showSaveDialog(mainWindow, {
      title: "保存到本地",
      defaultPath: defaultName || undefined,
    });
    return res.canceled || !res.filePath ? null : res.filePath;
  });

  ipcMain.handle("dialog:pick-key", async (): Promise<string | null> => {
    if (!mainWindow) return null;
    const res = await dialog.showOpenDialog(mainWindow, {
      title: "选择私钥文件",
      defaultPath: app.getPath("home"),
      properties: ["openFile"],
    });
    return res.canceled || !res.filePaths[0] ? null : res.filePaths[0];
  });

  ipcMain.handle("shell:open-path", async (_event, p: string) => {
    if (p && typeof p === "string") await shell.openPath(p);
  });
}

function defaultSnippets(): Snippet[] {
  return [
    { id: "snip-sys", name: "系统负载与内存", command: "uptime && free -h" },
    { id: "snip-disk", name: "磁盘占用概览", command: "df -hT" },
    { id: "snip-top", name: "查看最耗内存进程", command: "ps aux --sort=-%mem | head -n 10" },
    { id: "snip-ports", name: "监听端口列表", command: "ss -tulnp" },
  ];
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
  nativeTheme.on("updated", () => {
    mainWindow?.webContents.send("native-theme:changed", nativeTheme.shouldUseDarkColors);
    mainWindow?.setBackgroundColor(nativeTheme.shouldUseDarkColors ? "#202020" : "#f3f3f3");
  });
  if (process.env.RUS_TERM_DEVTOOLS === "1") mainWindow.webContents.openDevTools();
}

app.whenReady().then(() => {
  Menu.setApplicationMenu(null);
  try {
    const saved = JSON.parse(readFileSync(path.join(app.getPath("userData"), "settings.json"), "utf8")) as { themeMode?: string };
    if (saved.themeMode === "light" || saved.themeMode === "dark" || saved.themeMode === "system") {
      nativeTheme.themeSource = saved.themeMode;
    }
  } catch {
    // 首次启动用系统默认
  }
  engineBridge.registerIpc({
    respondHostKey: (id, accept) => {
      void engineBridge.request("hostkey.respond", { id, accept }).catch(() => undefined);
    },
    respondKbd: (id, answers) => {
      void engineBridge.request("auth.kbdinteractive.respond", { id, responses: answers }).catch(() => undefined);
    },
    respondPassphrase: (id, passphrase) => {
      void engineBridge.request("auth.passphrase.respond", { id, passphrase }).catch(() => undefined);
    },
    readVault: () => readVault(),
  });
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
