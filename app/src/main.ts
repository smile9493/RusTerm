import { app, BrowserWindow, dialog, ipcMain, Menu, nativeTheme, safeStorage, shell } from "electron";
import { createHash, randomBytes, randomUUID, scryptSync, timingSafeEqual } from "node:crypto";
import { spawn, type ChildProcess } from "node:child_process";
import { appendFileSync, closeSync, existsSync, mkdirSync, openSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { createInterface } from "node:readline";
import path from "node:path";
import { EngineBridge } from "./engine-bridge";
import {
  deleteKey,
  generateKeyPair,
  getPrivateKeyPem,
  getPublicKeyLine,
  importKeyFromPath,
  importKeyFromText,
  initKeyStore,
  listKeySummaries,
  readSshConfigIdentityFiles,
  refreshKeyMetadataWithPassphrase,
  renameKey,
} from "./key-store";
import {
  addCredentialFromEnc,
  credentialSummaries,
  decCredential,
  deleteCredentialById,
  generateStrongPassword,
  initCredentialStore,
  readCredentials,
  upsertCredential,
} from "./credential-store";
import { decryptBackupPayload, encryptBackupPayload } from "./vault-backup";
import { SftpEditManager } from "./sftp-edit";
import { WorkspacePresetStore } from "./workspace-presets";
import { BUILTIN_LINUX_OPS_ID, builtinPacks, expandPackSnippets, isBuiltinPackId, validateImportedPack } from "./snippet-packs";
import {
  emptyWorkspace,
  DEFAULT_GUARD_PATTERNS,
  DEFAULT_HIGHLIGHT_RULES,
  sanitizeTmuxMode,
  sanitizeTmuxSessionName,
  sanitizeWorkspace,
  type AppSettings,
  type ConnectionProfile,
  type Snippet,
  type SnippetPack,
  type SnippetPackInfo,
  type UpdateCheckResult,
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
  scrollback: 5000,
  copyOnSelect: false,
  rightClickPaste: false,
  sessionLogEnabled: false,
  osc52Enabled: true,
  osc7FollowEnabled: false,
  highlightEnabled: true,
  highlightRules: DEFAULT_HIGHLIGHT_RULES,
  commandGuardPatterns: DEFAULT_GUARD_PATTERNS,
  lockPinHash: "",
  lockPinEnabled: false,
};

function sanitizeSettings(raw: Partial<AppSettings>): AppSettings {
  return {
    themeMode: raw.themeMode === "light" || raw.themeMode === "dark" ? raw.themeMode : "system",
    themeName: raw.themeName === "onedark" || raw.themeName === "solarized" ? raw.themeName : "argus",
    fontFamily: typeof raw.fontFamily === "string" && raw.fontFamily.trim() ? raw.fontFamily : DEFAULT_SETTINGS.fontFamily,
    fontSize: typeof raw.fontSize === "number" ? Math.min(24, Math.max(10, raw.fontSize)) : DEFAULT_SETTINGS.fontSize,
    statsEnabled: raw.statsEnabled !== false,
    statsIntervalSec: typeof raw.statsIntervalSec === "number" ? Math.min(60, Math.max(2, raw.statsIntervalSec)) : 5,
    scrollback: typeof raw.scrollback === "number" ? Math.min(50000, Math.max(500, Math.trunc(raw.scrollback))) : DEFAULT_SETTINGS.scrollback,
    copyOnSelect: Boolean(raw.copyOnSelect),
    rightClickPaste: Boolean(raw.rightClickPaste),
    sessionLogEnabled: Boolean(raw.sessionLogEnabled),
    osc52Enabled: raw.osc52Enabled !== false,
    osc7FollowEnabled: Boolean(raw.osc7FollowEnabled),
    highlightEnabled: raw.highlightEnabled !== false,
    highlightRules: Array.isArray(raw.highlightRules) && raw.highlightRules.length
      ? raw.highlightRules.filter((r) => r && typeof r.pattern === "string" && typeof r.color === "string")
      : DEFAULT_HIGHLIGHT_RULES,
    commandGuardPatterns: Array.isArray(raw.commandGuardPatterns) && raw.commandGuardPatterns.length
      ? raw.commandGuardPatterns.filter((p): p is string => typeof p === "string")
      : DEFAULT_GUARD_PATTERNS,
    lockPinHash: typeof raw.lockPinHash === "string" ? raw.lockPinHash : "",
    lockPinEnabled: Boolean(raw.lockPinEnabled && typeof raw.lockPinHash === "string" && raw.lockPinHash.includes("$")),
  };
}

let mainWindow: BrowserWindow | null = null;
let settingsWindow: BrowserWindow | null = null;

function broadcastToAll(channel: string, ...args: unknown[]): void {
  for (const win of BrowserWindow.getAllWindows()) {
    if (!win.isDestroyed()) win.webContents.send(channel, ...args);
  }
}

function broadcastVaultChanged(): void {
  broadcastToAll("vault:changed");
}

function ensureVaultUnlocked(): void {
  if (engineBridge.locked) throw new Error("应用已锁屏，请先解锁再执行操作");
}

function openSettingsWindow(section?: string): BrowserWindow {
  if (settingsWindow && !settingsWindow.isDestroyed()) {
    if (section) settingsWindow.webContents.send("settings:open-section", section);
    if (settingsWindow.isMinimized()) settingsWindow.restore();
    settingsWindow.show();
    settingsWindow.focus();
    return settingsWindow;
  }
  settingsWindow = new BrowserWindow({
    width: 760,
    height: 560,
    minWidth: 680,
    minHeight: 480,
    parent: mainWindow ?? undefined,
    modal: false,
    title: "设置 - RusTerm",
    backgroundColor: nativeTheme.shouldUseDarkColors ? "#202020" : "#f3f3f3",
    autoHideMenuBar: true,
    webPreferences: {
      preload: path.join(__dirname, "preload.js"),
      contextIsolation: true,
      nodeIntegration: false,
    },
  });
  void settingsWindow.loadFile(path.join(__dirname, "..", "src", "settings.html"), {
    ...(section ? { query: { section } } : {}),
  });
  settingsWindow.on("closed", () => {
    settingsWindow = null;
  });
  return settingsWindow;
}
let engine: ChildProcess | null = null;
let enginePort: number | null = null;
let engineToken: string | null = null;
let quitting = false;
let latestWorkspace: WorkspaceState = emptyWorkspace();

const engineBridge = new EngineBridge(() => mainWindow, {
  list: () => readVault(),
  find: (key: string) => findVaultItem(readVault(), key),
  decrypt: (b64?: string) => (b64 ? decryptSecret(b64) : null),
  getPrivateKey: (keyId: string) => getPrivateKeyPem(keyId),
  getSharedCredential: (id: string) => decCredential(id),
});

function engineCandidates(): string[] {
  const root = path.join(__dirname, "..", "..");
  const exe = process.platform === "win32" ? "rus-term-engine.exe" : "rus-term-engine";
  const packaged = app.isPackaged ? [path.join(process.resourcesPath, exe)] : [];
  return [
    ...packaged,
    process.env.RUS_TERM_ENGINE ?? "",
    path.join(root, "engine", "target", "x86_64-pc-windows-msvc", "release", "rus-term-engine.exe"),
    path.join(root, "engine", "target", "release", "rus-term-engine"),
    path.join(root, "engine", "target", "release", "rus-term-engine.exe"),
    path.join(root, "dist", exe),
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
let keyPathMigrated = false;
let credMigrated = false;

/** 启动时把 connections.json 中仍存在的 privateKeyPath 自动导入密钥库并改绑 privateKeyId */
function migrateLegacyKeyPaths(list: StoredProfile[]): boolean {
  let changed = false;
  for (const item of list) {
    if (item.privateKeyId || !item.privateKeyPath) continue;
    if (!existsSync(item.privateKeyPath)) continue;
    const res = importKeyFromPath(item.privateKeyPath);
    if (res.ok && res.key) {
      item.privateKeyId = res.key.id;
      delete item.privateKeyPath;
      if (item.authKind === "auto") item.authKind = "key";
      changed = true;
    }
  }
  return changed;
}

/** 把旧按连接保存的 secretEnc/passphraseEnc 迁移为共享凭据（id 稳定、直接复用密文） */
function migrateInlineSecrets(list: StoredProfile[]): boolean {
  let dirty = false;
  const creds = readCredentials();
  for (const item of list) {
    if (item.secretEnc && !item.secretId) {
      const existing = creds.find((c) => c.secretEnc === item.secretEnc && c.kind === "password");
      const cred = existing || addCredentialFromEnc(`${item.name} 的密码`, "password", item.secretEnc);
      if (!existing) creds.push(cred);
      item.secretId = cred.id;
      delete item.secretEnc;
      dirty = true;
    }
    if (item.passphraseEnc && !item.passphraseId) {
      const existing = creds.find((c) => c.secretEnc === item.passphraseEnc && c.kind === "passphrase");
      const cred = existing || addCredentialFromEnc(`${item.name} 的私钥口令`, "passphrase", item.passphraseEnc);
      if (!existing) creds.push(cred);
      item.passphraseId = cred.id;
      delete item.passphraseEnc;
      dirty = true;
    }
  }
  return dirty;
}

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
    if (!keyPathMigrated) {
      keyPathMigrated = true;
      if (migrateLegacyKeyPaths(list)) dirty = true;
    }
    if (!credMigrated) {
      credMigrated = true;
      if (migrateInlineSecrets(list)) dirty = true;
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

function usedByMapForKeys(): Map<string, string[]> {
  const map = new Map<string, string[]>();
  for (const item of readVault()) {
    if (!item.privateKeyId) continue;
    const arr = map.get(item.privateKeyId) ?? [];
    arr.push(item.name);
    map.set(item.privateKeyId, arr);
  }
  return map;
}

/** 凭据面板首次打开时：导入现有连接私钥路径与 ~/.ssh/config IdentityFile 并改绑 */
function syncKnownKeys(): number {
  const list = readVault();
  let imported = 0;
  let dirty = false;

  const importAndBind = (filePath: string, hostAlias?: string, preferredName?: string) => {
    if (!filePath || !existsSync(filePath)) return;
    const res = importKeyFromPath(filePath, preferredName);
    if (!res.ok || !res.key) return;
    imported += res.duplicate ? 0 : 1;
    for (const item of list) {
      if (item.authKind !== "auto" && item.authKind !== "key") continue;
      const matchesProfile =
        (hostAlias && item.host === hostAlias) ||
        (item.privateKeyPath && path.resolve(item.privateKeyPath) === path.resolve(filePath));
      if (matchesProfile && item.privateKeyId !== res.key!.id) {
        item.privateKeyId = res.key!.id;
        delete item.privateKeyPath;
        if (item.authKind === "auto") item.authKind = "key";
        dirty = true;
      }
    }
  };

  for (const item of list) {
    if (item.privateKeyId || !item.privateKeyPath) continue;
    importAndBind(item.privateKeyPath, item.host, item.privateKeyPath.split(/[\\/]/).pop());
  }

  for (const entry of readSshConfigIdentityFiles()) {
    const matchedProfiles = list.filter((item) => item.host === entry.host);
    if (!matchedProfiles.length) continue;
    importAndBind(entry.identityFile, entry.host, path.basename(entry.identityFile));
  }

  if (dirty) writeVault(list);
  return imported;
}

function credUsageMap(): Map<string, string[]> {
  const map = new Map<string, string[]>();
  for (const item of readVault()) {
    for (const id of [item.secretId, item.passphraseId]) {
      if (!id) continue;
      const arr = map.get(id) || [];
      arr.push(item.name);
      map.set(id, arr);
    }
  }
  return map;
}

function profileHasSecret(p: StoredProfile): boolean {
  return Boolean(p.secretId || p.secretEnc);
}

function profileHasPassphrase(p: StoredProfile): boolean {
  return Boolean(p.passphraseId || p.passphraseEnc);
}

/** 临时私钥口令先建一条共享凭据（按内容去重），再绑到连接上 */
function upsertSecretCredential(name: string, kind: "password" | "passphrase", secret: string): string {
  const existing = readCredentials().find((c) => c.kind === kind && decCredential(c.id) === secret);
  if (existing) return existing.id;
  return upsertCredential({ name, kind, secret }).id;
}

function registerVaultIpc(): void {
  const onVaultWrite = <TArgs extends unknown[], TResult>(
    fn: (event: Electron.IpcMainInvokeEvent, ...args: TArgs) => TResult,
  ) => (_event: Electron.IpcMainInvokeEvent, ...args: TArgs): TResult => {
    ensureVaultUnlocked();
    const result = fn(_event, ...args);
    broadcastVaultChanged();
    return result;
  };

  ipcMain.handle("settings:open", (_event, section?: string) => {
    openSettingsWindow(typeof section === "string" ? section : undefined);
    return { ok: true };
  });

  ipcMain.handle("vault:list", () =>
    readVault().map((p) => {
      const { secretEnc, passphraseEnc, ...rest } = p;
      void secretEnc; void passphraseEnc;
      return {
        ...rest,
        hasSecret: profileHasSecret(p),
        hasPassphrase: profileHasPassphrase(p),
        keyMissing: Boolean(!p.privateKeyId && p.privateKeyPath && !existsSync(p.privateKeyPath)),
      };
    }),
  );

  ipcMain.handle(
    "vault:save",
    onVaultWrite((_event, args: { profile: ConnectionProfile; secret: string | null }) => {
      const { profile, secret } = args;
      if (!profile.name?.trim() || !profile.host?.trim()) {
        return { ok: false, error: "名称和主机不能为空" };
      }
      const id = profile.id?.trim() || randomUUID();
      const current = readVault();
      const old = current.find((item) => item.id === id);
      const list = current.filter((item) => item.id !== id);
      const tmuxMode = sanitizeTmuxMode(profile.tmuxMode);
      const tmuxSession = sanitizeTmuxSessionName(profile.tmuxSession);
      const stored: StoredProfile = {
        ...profile,
        id,
        ...(tmuxMode !== "off" ? { tmuxMode } : { tmuxMode: "off" as const }),
        tmuxSession,
        tmuxMouse: profile.tmuxMouse !== false,
      };
      delete stored.secretEnc;
      delete stored.passphraseEnc;

      if (profile.secretId) {
        stored.secretId = profile.secretId;
      } else if (secret) {
        stored.secretId = upsertSecretCredential(`${stored.name} 的密码`, "password", secret);
      } else if (old?.secretId) {
        stored.secretId = old.secretId;
      } else if (old?.secretEnc) {
        stored.secretEnc = old.secretEnc;
      }

      if (!profile.passphraseId) {
        if (old?.passphraseId) stored.passphraseId = old.passphraseId;
        else if (old?.passphraseEnc) stored.passphraseEnc = old.passphraseEnc;
      }

      if (stored.privateKeyId) delete stored.privateKeyPath;
      list.push(stored);
      writeVault(list);
      return { ok: true, id, storedSecret: profileHasSecret(stored) };
    }),
  );

  ipcMain.handle("vault:delete", onVaultWrite((_event, key: string) => {
    writeVault(readVault().filter((item) => item.id !== key));
    return { ok: true };
  }));

  ipcMain.handle("vault:save-passphrase", onVaultWrite((_event, key: string, passphrase: string | null) => {
    const list = readVault();
    const item = findVaultItem(list, key);
    if (!item) return { ok: false };
    delete item.passphraseEnc;
    delete item.passphraseId;
    if (passphrase) {
      item.passphraseId = upsertSecretCredential(`${item.name} 的私钥口令`, "passphrase", passphrase);
      refreshKeyMetadataWithPassphrase(passphrase);
    }
    writeVault(list);
    return { ok: true };
  }));

  ipcMain.handle("vault:update-secret", onVaultWrite((_event, key: string, secret: string) => {
    const list = readVault();
    const item = findVaultItem(list, key);
    if (!item) return { ok: false, error: "未找到该连接" };
    delete item.secretEnc;
    delete item.secretId;
    if (secret) item.secretId = upsertSecretCredential(`${item.name} 的密码`, "password", secret);
    writeVault(list);
    return { ok: true };
  }));

  ipcMain.handle("vault:clear-secret", onVaultWrite((_event, key: string) => {
    const list = readVault();
    const item = findVaultItem(list, key);
    if (!item) return { ok: false };
    // 只解除该连接的密码引用，保留共享凭据库里的条目
    delete item.secretId;
    delete item.secretEnc;
    writeVault(list);
    return { ok: true };
  }));

  ipcMain.handle("vault:clear-passphrase", onVaultWrite((_event, key: string) => {
    const list = readVault();
    const item = findVaultItem(list, key);
    if (!item) return { ok: false };
    delete item.passphraseId;
    delete item.passphraseEnc;
    writeVault(list);
    return { ok: true };
  }));

  // ---------- 密钥库（PEM 只在主进程，绝不返回给渲染进程） ----------

  ipcMain.handle("keys:list", () => listKeySummaries(usedByMapForKeys()));

  ipcMain.handle("keys:sync-known", () => {
    syncKnownKeys();
    return listKeySummaries(usedByMapForKeys());
  });

  ipcMain.handle(
    "keys:import",
    onVaultWrite(async (event, args: { filePath?: string; name?: string; passphrase?: string | null }) => {
      let filePath = args?.filePath;
      if (!filePath) {
        const win = BrowserWindow.fromWebContents(event.sender) ?? mainWindow;
        if (!win) return { ok: false, error: "窗口未就绪" };
        const res = await dialog.showOpenDialog(win, {
          title: "导入私钥到密钥库",
          defaultPath: app.getPath("home"),
          properties: ["openFile"],
        });
        if (res.canceled || !res.filePaths[0]) return { ok: false, error: "已取消" };
        filePath = res.filePaths[0];
      }
      const result = importKeyFromPath(filePath, args?.name, args?.passphrase);
      return { ...result, keys: listKeySummaries(usedByMapForKeys()) };
    }),
  );

  ipcMain.handle(
    "keys:generate",
    onVaultWrite((_event, opts: { type: "ed25519" | "rsa"; bits?: number; name: string; passphrase?: string | null }) => {
      const res = generateKeyPair(opts);
      if (res.ok && opts.passphrase) refreshKeyMetadataWithPassphrase(opts.passphrase);
      return { ok: res.ok, key: res.key, error: res.error };
    }),
  );

  ipcMain.handle("keys:public", (_event, id: string) => getPublicKeyLine(id));

  ipcMain.handle("keys:rename", onVaultWrite((_event, args: { id: string; name: string }) => {
    const res = renameKey(args.id, args.name);
    return { ...res, keys: listKeySummaries(usedByMapForKeys()) };
  }));

  ipcMain.handle("keys:delete", onVaultWrite((_event, id: string) => {
    const usedBy = usedByMapForKeys().get(id) ?? [];
    if (usedBy.length > 0) {
      return { ok: false, error: `仍有 ${usedBy.length} 个连接在使用该密钥：${usedBy.join("、")}`, usedBy };
    }
    const res = deleteKey(id);
    return { ...res, keys: listKeySummaries(usedByMapForKeys()) };
  }));

  // ---------- 共享凭据库（不回传明文） ----------

  ipcMain.handle("shared:list", () => credentialSummaries(credUsageMap()));

  ipcMain.handle("shared:save", onVaultWrite((_event, input: { id?: string; name: string; kind: "password" | "passphrase"; secret?: string }) => {
    try {
      const item = upsertCredential(input);
      if (input.secret && input.kind === "passphrase") refreshKeyMetadataWithPassphrase(input.secret);
      return { ok: true, id: item.id, credentials: credentialSummaries(credUsageMap()) };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  }));

  ipcMain.handle("shared:delete", onVaultWrite((_event, id: string) => {
    const usedBy = credUsageMap().get(id) ?? [];
    if (usedBy.length > 0) {
      return { ok: false, error: `仍有连接引用该凭据：${usedBy.join("、")}`, usedBy };
    }
    deleteCredentialById(id);
    return { ok: true, credentials: credentialSummaries(credUsageMap()) };
  }));

  ipcMain.handle(
    "shared:bind",
    onVaultWrite((_event, args: { profileId: string; kind: "password" | "passphrase"; credId: string | null }) => {
      const list = readVault();
      const item = findVaultItem(list, args.profileId);
      if (!item) return { ok: false };
      if (args.kind === "password") {
        delete item.secretId;
        delete item.secretEnc;
        if (args.credId) item.secretId = args.credId;
      } else {
        delete item.passphraseId;
        delete item.passphraseEnc;
        if (args.credId) item.passphraseId = args.credId;
      }
      writeVault(list);
      return { ok: true };
    }),
  );

  ipcMain.handle("shared:gen-password", (_event, length?: number) => generateStrongPassword(length));

  // ---------- 口令加密备份 / 导入（换机迁移） ----------

  ipcMain.handle("vault:export-backup", async (event, password: string) => {
    ensureVaultUnlocked();
    try {
      const list = readVault();
      const creds = readCredentials();
      const payload = {
        keys: list.length || listKeySummaries().length
          ? listKeySummaries().map((k) => ({
              id: k.id,
              name: k.name,
              sourceFileName: k.sourceFileName,
              pem: getPrivateKeyPem(k.id) || "",
            })).filter((k) => Boolean(k.pem))
          : [],
        credentials: creds.map((c) => ({
          id: c.id,
          name: c.name,
          kind: c.kind,
          secret: decCredential(c.id) || "",
        })).filter((c) => c.secret.length > 0),
        profiles: list.map((p) => ({
          id: p.id!,
          name: p.name,
          host: p.host,
          ...(p.port !== undefined ? { port: p.port } : {}),
          ...(p.username ? { username: p.username } : {}),
          authKind: p.authKind,
          ...(p.group ? { group: p.group } : {}),
          ...(p.privateKeyId ? { privateKeyId: p.privateKeyId } : {}),
          ...(p.secretId ? { secretId: p.secretId } : {}),
          ...(p.passphraseId ? { passphraseId: p.passphraseId } : {}),
        })),
      };
      const text = encryptBackupPayload(payload, password);
      let filePath: string | null = null;
      if (process.env.RUS_TERM_E2E_SAVE_DIR) {
        filePath = path.join(process.env.RUS_TERM_E2E_SAVE_DIR, `rusterm-vault-backup-${Date.now()}.json`);
      } else {
        const win = BrowserWindow.fromWebContents(event.sender) ?? mainWindow;
        if (!win) return { ok: false, error: "窗口未就绪" };
        const res = await dialog.showSaveDialog(win, {
          title: "导出加密备份包",
          defaultPath: path.join(app.getPath("documents"), `rusterm-backup-${new Date().toISOString().slice(0, 10)}.json`),
          filters: [{ name: "RusTerm 备份包", extensions: ["json"] }],
        });
        filePath = res.canceled ? null : res.filePath || null;
      }
      if (!filePath) return { ok: false, error: "已取消导出" };
      writeFileSync(filePath, text, { encoding: "utf8", mode: 0o600 });
      return { ok: true, filePath };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  });

  ipcMain.handle("vault:import-backup", async (event, password: string) => {
    ensureVaultUnlocked();
    try {
      let filePath: string | null = null;
      if (process.env.RUS_TERM_E2E_BACKUP_FILE) {
        filePath = process.env.RUS_TERM_E2E_BACKUP_FILE;
      } else {
        const win = BrowserWindow.fromWebContents(event.sender) ?? mainWindow;
        if (!win) return { ok: false, error: "窗口未就绪" };
        const res = await dialog.showOpenDialog(win, {
          title: "选择备份包导入",
          filters: [{ name: "RusTerm 备份包", extensions: ["json"] }],
          properties: ["openFile"],
        });
        filePath = res.canceled ? null : res.filePaths[0] || null;
      }
      if (!filePath) return { ok: false, error: "已取消导入" };
      const payload = decryptBackupPayload(readFileSync(filePath, "utf8"), password);

      // 1) 先验证整包密钥格式合法，再写任何数据（避免半截导入）
      for (const k of payload.keys) {
        if (!k.pem || !k.pem.includes("PRIVATE KEY")) throw new Error("备份包内私钥数据无效");
      }

      // 2) 密钥按正文去重映射旧 id -> 新 id
      const keyIdMap = new Map<string, string>();
      let keysAdded = 0;
      for (const k of payload.keys) {
        const res = importKeyFromText(k.pem, k.sourceFileName || "key", k.name);
        if (res.ok && res.key) {
          keyIdMap.set(k.id, res.key.id);
          if (!res.duplicate) keysAdded++;
        }
      }

      // 3) 共享凭据按明文内容匹配复用，否则新建（导入时重新 DPAPI 加密）
      const credIdMap = new Map<string, string>();
      let credsAdded = 0;
      for (const c of payload.credentials) {
        const existing = readCredentials().find((x) => x.kind === c.kind && decCredential(x.id) === c.secret);
        if (existing) {
          credIdMap.set(c.id, existing.id);
        } else {
          const created = upsertCredential({ name: c.name, kind: c.kind, secret: c.secret });
          credIdMap.set(c.id, created.id);
          credsAdded++;
        }
      }

      // 4) 连接按 id 合并：本地已存在只补缺失引用，不覆盖主机信息；不存在则新建并加密
      const list = readVault();
      let profilesAdded = 0;
      let dirty = false;
      for (const bp of payload.profiles) {
        const existing = list.find((x) => x.id === bp.id);
        const mappedKey = bp.privateKeyId ? keyIdMap.get(bp.privateKeyId) : undefined;
        const mappedSecret = bp.secretId ? credIdMap.get(bp.secretId) : undefined;
        const mappedPp = bp.passphraseId ? credIdMap.get(bp.passphraseId) : undefined;
        if (existing) {
          if (!existing.privateKeyId && mappedKey) { existing.privateKeyId = mappedKey; delete existing.privateKeyPath; dirty = true; }
          if (!existing.secretId && mappedSecret) { existing.secretId = mappedSecret; dirty = true; }
          if (!existing.passphraseId && mappedPp) { existing.passphraseId = mappedPp; dirty = true; }
        } else {
          list.push({
            id: bp.id,
            name: bp.name,
            host: bp.host,
            ...(bp.port !== undefined ? { port: bp.port } : {}),
            ...(bp.username ? { username: bp.username } : {}),
            authKind: (bp.authKind || "auto") as StoredProfile["authKind"],
            ...(bp.group ? { group: bp.group } : {}),
            ...(mappedKey ? { privateKeyId: mappedKey } : {}),
            ...(mappedSecret ? { secretId: mappedSecret } : {}),
            ...(mappedPp ? { passphraseId: mappedPp } : {}),
            tmuxMode: "off",
            tmuxSession: "rusterm",
            tmuxMouse: true,
          });
          profilesAdded++;
          dirty = true;
        }
      }
      if (dirty) writeVault(list);
      broadcastVaultChanged();
      return { ok: true, summary: { keysAdded, credsAdded, profilesAdded } };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  });

  const settingsFile = () => path.join(app.getPath("userData"), "settings.json");
  ipcMain.handle("settings:get", (): AppSettings => {
    try {
      return sanitizeSettings(JSON.parse(readFileSync(settingsFile(), "utf8")) as Partial<AppSettings>);
    } catch {
      return { ...DEFAULT_SETTINGS };
    }
  });
  ipcMain.handle("settings:save", (_event, next: AppSettings): AppSettings => {
    const clean = sanitizeSettings(next);
    mkdirSync(path.dirname(settingsFile()), { recursive: true });
    writeFileSync(settingsFile(), JSON.stringify(clean, null, 2), "utf8");
    nativeTheme.themeSource = clean.themeMode;
    const bg = nativeTheme.shouldUseDarkColors ? "#202020" : "#f3f3f3";
    for (const win of BrowserWindow.getAllWindows()) {
      if (!win.isDestroyed()) win.setBackgroundColor(bg);
    }
    broadcastToAll("settings:changed", clean);
    return clean;
  });

  const snippetsFile = () => path.join(app.getPath("userData"), "snippets.json");
  const readUserSnippets = (): Snippet[] => {
    try {
      const parsed = JSON.parse(readFileSync(snippetsFile(), "utf8")) as unknown;
      if (Array.isArray(parsed)) {
        return parsed.filter(
          (s): s is Snippet => Boolean(s && typeof s.id === "string" && typeof s.command === "string" && !s.packId),
        );
      }
    } catch {
      // 首次使用：落盘一次旧 4 条作为用户片段，老用户升级后原条目仍可编辑删除
    }
    const initial = defaultSnippets();
    writeSnippets(initial);
    return initial;
  };
  const writeSnippets = (list: Snippet[]): void => {
    mkdirSync(path.dirname(snippetsFile()), { recursive: true });
    writeFileSync(snippetsFile(), JSON.stringify(list.filter((s) => !s.packId), null, 2), "utf8");
  };
  const readSnippets = (): Snippet[] => {
    const state = readPacksState();
    const enabledSet = new Set(state.enabled);
    const fromPacks = [...builtinPacks(), ...state.imported]
      .filter((p) => enabledSet.has(p.id))
      .flatMap((p) => expandPackSnippets(p));
    return [...fromPacks, ...readUserSnippets()];
  };
  const broadcastSnippetsChanged = (): void => broadcastToAll("snippets:changed");

  ipcMain.handle("snippets:list", (): Snippet[] => readSnippets());
  ipcMain.handle("snippets:save", (_event, snippet: Snippet): Snippet[] => {
    ensureVaultUnlocked();
    if (!snippet || snippet.packId || String(snippet.id || "").startsWith("pack:")) {
      throw new Error("包内片段为只读，请使用「复制为我的片段」");
    }
    const clean: Snippet = {
      id: snippet.id || `snip-${Date.now()}`,
      name: String(snippet.name || "").trim(),
      command: String(snippet.command ?? ""),
      ...(snippet.group?.trim() ? { group: snippet.group.trim() } : {}),
      noEnter: Boolean(snippet.noEnter),
      ...(snippet.shortcut?.trim() ? { shortcut: snippet.shortcut.trim() } : {}),
      ...(snippet.risk ? { risk: snippet.risk } : {}),
      ...(snippet.confirm ? { confirm: true } : {}),
    };
    if (!clean.name || !clean.command.trim()) throw new Error("片段名称与命令不能为空");
    const list = readUserSnippets().filter((s) => s.id !== clean.id);
    list.push(clean);
    writeSnippets(list);
    broadcastSnippetsChanged();
    return readSnippets();
  });
  ipcMain.handle("snippets:delete", (_event, id: string): Snippet[] => {
    ensureVaultUnlocked();
    if (String(id).startsWith("pack:")) throw new Error("包内片段为只读，可在指令包管理中禁用对应指令包");
    const list = readUserSnippets().filter((s) => s.id !== id);
    writeSnippets(list);
    broadcastSnippetsChanged();
    return readSnippets();
  });

  ipcMain.handle("snippet-packs:list", () => packInfoList());
  ipcMain.handle("snippet-packs:set-enabled", (_event, packId: string, enabled: boolean) => {
    ensureVaultUnlocked();
    const state = readPacksState();
    if (![...builtinPacks(), ...state.imported].some((p) => p.id === packId)) {
      throw new Error(`指令包不存在：${packId}`);
    }
    const set = new Set(state.enabled);
    if (enabled) set.add(packId);
    else set.delete(packId);
    state.enabled = [...set];
    writePacksState(state);
    broadcastSnippetsChanged();
    return packInfoList(state);
  });
  ipcMain.handle("snippet-packs:import", async (event, args?: { filePath?: string }) => {
    ensureVaultUnlocked();
    let filePath = args?.filePath || process.env.RUS_TERM_E2E_IMPORT_PACK;
    if (!filePath) {
      const win = BrowserWindow.fromWebContents(event.sender) ?? mainWindow;
      if (!win) return { ok: false, error: "窗口未就绪" };
      const res = await dialog.showOpenDialog(win, {
        title: "导入 JSON 指令包",
        filters: [{ name: "RusTerm 指令包", extensions: ["json"] }],
        properties: ["openFile"],
      });
      if (res.canceled || !res.filePaths[0]) return { ok: false, error: "已取消" };
      filePath = res.filePaths[0];
    }
    try {
      const stat = statSync(filePath);
      if (stat.size > 512 * 1024) throw new Error("指令包文件不能超过 512 KB");
      const parsed = JSON.parse(readFileSync(filePath, "utf8")) as unknown;
      const pack = validateImportedPack(parsed);
      const state = readPacksState();
      const idx = state.imported.findIndex((p) => p.id === pack.id);
      if (idx >= 0) state.imported[idx] = pack;
      else state.imported.push(pack);
      // 导入后默认禁用；覆盖已有包时保留原启用状态
      writePacksState(state);
      broadcastSnippetsChanged();
      return { ok: true, packId: pack.id, packs: packInfoList(state) };
    } catch (err) {
      return { ok: false, error: (err as Error).message || String(err) };
    }
  });
  ipcMain.handle("snippet-packs:remove", (_event, packId: string) => {
    ensureVaultUnlocked();
    if (isBuiltinPackId(packId)) throw new Error("内置指令包不可卸载，只能禁用");
    const state = readPacksState();
    state.imported = state.imported.filter((p) => p.id !== packId);
    state.enabled = state.enabled.filter((id) => id !== packId);
    writePacksState(state);
    broadcastSnippetsChanged();
    return packInfoList(state);
  });

  ipcMain.handle("dialog:pick-files", async (event): Promise<string[]> => {
    if (process.env.RUS_TERM_E2E_PICK_FILES) return process.env.RUS_TERM_E2E_PICK_FILES.split(path.delimiter);
    const win = BrowserWindow.fromWebContents(event.sender) ?? mainWindow;
    if (!win) return [];
    const res = await dialog.showOpenDialog(win, {
      title: "选择要上传的文件",
      properties: ["openFile", "multiSelections"],
    });
    return res.canceled ? [] : res.filePaths;
  });

  ipcMain.handle("dialog:pick-save", async (event, defaultName?: string): Promise<string | null> => {
    if (process.env.RUS_TERM_E2E_SAVE_DIR) return path.join(process.env.RUS_TERM_E2E_SAVE_DIR, defaultName || "download.bin");
    const win = BrowserWindow.fromWebContents(event.sender) ?? mainWindow;
    if (!win) return null;
    const res = await dialog.showSaveDialog(win, {
      title: "保存到本地",
      defaultPath: defaultName || undefined,
    });
    return res.canceled || !res.filePath ? null : res.filePath;
  });

  ipcMain.handle("dialog:pick-directory", async (event, defaultName?: string): Promise<string | null> => {
    if (process.env.RUS_TERM_E2E_SAVE_DIR) return process.env.RUS_TERM_E2E_SAVE_DIR;
    const win = BrowserWindow.fromWebContents(event.sender) ?? mainWindow;
    if (!win) return null;
    const res = await dialog.showOpenDialog(win, {
      title: "选择本地保存目录",
      defaultPath: defaultName || undefined,
      properties: ["openDirectory", "createDirectory"],
    });
    return res.canceled || !res.filePaths[0] ? null : res.filePaths[0];
  });

  ipcMain.handle("dialog:pick-key", async (event): Promise<string | null> => {
    const win = BrowserWindow.fromWebContents(event.sender) ?? mainWindow;
    if (!win) return null;
    const res = await dialog.showOpenDialog(win, {
      title: "选择私钥文件",
      defaultPath: app.getPath("home"),
      properties: ["openFile"],
    });
    return res.canceled || !res.filePaths[0] ? null : res.filePaths[0];
  });

  ipcMain.handle("shell:open-path", async (_event, p: string) => {
    if (p && typeof p === "string") await shell.openPath(p);
  });

  // 本地文件/目录遍历：供 SFTP 目录递归上传与远端目录下载落盘
  ipcMain.handle("local:path-info", (_e, paths: string[]) =>
    (Array.isArray(paths) ? paths : []).filter((p) => typeof p === "string" && p).map((p) => {
      try {
        const st = statSync(p);
        return { path: p, isDir: st.isDirectory() };
      } catch {
        return { path: p, isDir: false };
      }
    }),
  );
  ipcMain.handle("local:list-dir", (_e, dir: string) => {
    try {
      return readdirSync(dir).map((name) => {
        const full = path.join(dir, name);
        try {
          const st = statSync(full);
          return { name, path: full, isDir: st.isDirectory(), size: st.size };
        } catch {
          return { name, path: full, isDir: false, size: 0 };
        }
      });
    } catch {
      return [];
    }
  });
  ipcMain.handle("local:mkdirp", (_e, dir: string) => {
    if (typeof dir === "string" && dir) mkdirSync(dir, { recursive: true });
  });
  ipcMain.handle("local:stat", (_e, p: string) => {
    try {
      const st = statSync(p);
      return { exists: true, isDir: st.isDirectory(), size: st.size };
    } catch {
      return { exists: false, isDir: false, size: 0 };
    }
  });

  // GitHub Releases 检查更新（不静默下载/安装，无 Release 或断网不抛异常）
  ipcMain.handle("update:check", async (): Promise<UpdateCheckResult> => {
    const current = app.getVersion();
    try {
      const res = await fetch("https://api.github.com/repos/smile9493/RusTerm/releases/latest", {
        headers: { Accept: "application/vnd.github+json", "User-Agent": `RusTerm/${current}` },
        signal: AbortSignal.timeout(8000),
      });
      if (res.status === 404) return { ok: true, current, hasUpdate: false, error: "远端暂未发布 Release" };
      if (!res.ok) return { ok: false, current, hasUpdate: false, error: `GitHub API 返回 HTTP ${res.status}` };
      const body = (await res.json()) as { tag_name?: string; html_url?: string; body?: string };
      const tag = String(body.tag_name ?? "").trim();
      const latest = tag.replace(/^v/i, "");
      const hasUpdate = compareSemver(latest, current) > 0;
      return {
        ok: true,
        current,
        latest: tag,
        url: body.html_url || "https://github.com/smile9493/RusTerm/releases/latest",
        notes: body.body || "",
        hasUpdate,
      };
    } catch (err) {
      return { ok: false, current, hasUpdate: false, error: err instanceof Error ? err.message : String(err) };
    }
  });
  ipcMain.handle("shell:open-external", async (_e, url: string) => {
    if (typeof url === "string" && url.startsWith("https://")) await shell.openExternal(url);
  });
}

function compareSemver(a: string, b: string): number {
  const pa = a.split(/[-+]/)[0]!.split(".").map((n) => parseInt(n, 10) || 0);
  const pb = b.split(/[-+]/)[0]!.split(".").map((n) => parseInt(n, 10) || 0);
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    const diff = (pa[i] ?? 0) - (pb[i] ?? 0);
    if (diff !== 0) return diff > 0 ? 1 : -1;
  }
  return 0;
}

// ---------- 会话日志（主进程旁路写入原始字节，不含口令） ----------

const sessionLogs = new Map<string, { fd: number; file: string }>();

function safeFilePart(s: string): string {
  return s.replace(/[<>:"/\\|?*\x00-\x1f]/g, "_").replace(/\s+/g, "_").slice(0, 48) || "session";
}

function stopSessionLog(id: string): void {
  const rec = sessionLogs.get(id);
  if (!rec) return;
  sessionLogs.delete(id);
  try {
    closeSync(rec.fd);
  } catch {
    // 已关闭则忽略
  }
}

function openSessionLog(id: string, profileName: string): string | null {
  stopSessionLog(id);
  try {
    const dir = path.join(app.getPath("userData"), "session-logs");
    mkdirSync(dir, { recursive: true });
    const stamp = new Date().toISOString().replace(/[:.]/g, "-");
    const file = path.join(dir, `${safeFilePart(profileName)}-${stamp}.log`);
    const fd = openSync(file, "a");
    sessionLogs.set(id, { fd, file });
    return file;
  } catch {
    return null;
  }
}

function registerSessionLog(): void {
  engineBridge.sessionLogAutoStart = (id, profileName) => {
    try {
      const s = sanitizeSettings(JSON.parse(readFileSync(path.join(app.getPath("userData"), "settings.json"), "utf8")) as Partial<AppSettings>);
      if (s.sessionLogEnabled) openSessionLog(id, profileName);
    } catch {
      // 默认不启用
    }
  };
  engineBridge.sessionLogSink = (id, data) => {
    if (!data) {
      stopSessionLog(id);
      return;
    }
    const rec = sessionLogs.get(id);
    if (!rec) return;
    try {
      appendFileSync(rec.fd, data);
    } catch {
      stopSessionLog(id);
    }
  };
  ipcMain.handle("session-log:start", (_e, args: { id: string; profileName: string }) => {
    if (!sessionLogs.has(args.id)) openSessionLog(args.id, args.profileName);
    return sessionLogs.get(args.id)?.file ?? null;
  });
  ipcMain.handle("session-log:stop", (_e, id: string) => {
    stopSessionLog(id);
  });
  app.on("before-quit", () => {
    for (const id of [...sessionLogs.keys()]) stopSessionLog(id);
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

type SnippetPacksState = { enabled: string[]; imported: SnippetPack[] };

const snippetPacksFile = (): string => path.join(app.getPath("userData"), "snippet-packs.json");

function readPacksState(): SnippetPacksState {
  try {
    const raw = JSON.parse(readFileSync(snippetPacksFile(), "utf8")) as Partial<SnippetPacksState>;
    const imported: SnippetPack[] = [];
    if (Array.isArray(raw.imported)) {
      for (const item of raw.imported) {
        try {
          imported.push(validateImportedPack(item));
        } catch {
          // 跳过损坏的导入包
        }
      }
    }
    const enabledRaw = Array.isArray(raw.enabled) ? raw.enabled.filter((x): x is string => typeof x === "string") : null;
    const validIds = new Set([...builtinPacks().map((p) => p.id), ...imported.map((p) => p.id)]);
    const enabled = enabledRaw ? enabledRaw.filter((id) => validIds.has(id)) : [BUILTIN_LINUX_OPS_ID];
    return { enabled, imported };
  } catch {
    return { enabled: [BUILTIN_LINUX_OPS_ID], imported: [] };
  }
}

function writePacksState(state: SnippetPacksState): void {
  mkdirSync(path.dirname(snippetPacksFile()), { recursive: true });
  writeFileSync(snippetPacksFile(), JSON.stringify(state, null, 2), "utf8");
}

function packInfoList(state: SnippetPacksState = readPacksState()): SnippetPackInfo[] {
  return [...builtinPacks(), ...state.imported].map((p) => ({
    id: p.id,
    name: p.name,
    version: p.version,
    builtin: Boolean(p.builtin),
    ...(p.description ? { description: p.description } : {}),
    enabled: state.enabled.includes(p.id),
    count: p.snippets.length,
  }));
}

// ---------- 工作区（标签 / 布局，不含口令） ----------

function workspaceFile(): string {
  return path.join(app.getPath("userData"), "workspace.json");
}

function registerPhase8Ipc(): void {
  const presetStore = new WorkspacePresetStore(app.getPath("userData"));
  const settingsFile = () => path.join(app.getPath("userData"), "settings.json");
  const readSettingsFile = (): AppSettings => {
    try { return sanitizeSettings(JSON.parse(readFileSync(settingsFile(), "utf8")) as Partial<AppSettings>); }
    catch { return { ...DEFAULT_SETTINGS }; }
  };
  const writeSettingsFile = (s: AppSettings): void => {
    writeFileSync(settingsFile(), JSON.stringify(sanitizeSettings(s), null, 2), "utf8");
  };

  // 锁屏 PIN（scrypt）与锁屏状态
  ipcMain.handle("lock:set-pin", (_e, pin: string | null) => {
    ensureVaultUnlocked();
    const s = readSettingsFile();
    if (pin === null || pin === "") {
      s.lockPinEnabled = false;
      s.lockPinHash = "";
      writeSettingsFile(s);
      return { ok: true };
    }
    if (!/^[\w!@#$%^&*-]{4,16}$/.test(pin)) return { ok: false, error: "PIN 需为 4–16 位字母、数字或常用符号" };
    const salt = randomBytes(16).toString("hex");
    const h = scryptSync(pin, salt, 32).toString("hex");
    s.lockPinHash = `${salt}$${h}`;
    s.lockPinEnabled = true;
    writeSettingsFile(s);
    return { ok: true };
  });
  ipcMain.handle("lock:enter", () => {
    engineBridge.setLockState(true);
    broadcastToAll("lock:changed", true);
    return { ok: true };
  });
  ipcMain.handle("lock:verify", (_e, pin: string) => {
    const s = readSettingsFile();
    let ok = true;
    if (s.lockPinEnabled && s.lockPinHash?.includes("$")) {
      const [salt, hashHex] = s.lockPinHash.split("$");
      const actual = scryptSync(pin, salt, 32);
      const expected = Buffer.from(hashHex, "hex");
      ok = actual.length === expected.length && timingSafeEqual(actual, expected);
    }
    if (ok) {
      engineBridge.setLockState(false);
      broadcastToAll("lock:changed", false);
    }
    return ok;
  });
  ipcMain.handle("lock:get-state", () => {
    const s = readSettingsFile();
    return { locked: engineBridge.locked, hasPin: Boolean(s.lockPinEnabled && s.lockPinHash) };
  });

  // 指令历史：按连接隔离（connKey），兼容旧的跨机条目；上限 2000 条
  type HistoryEntry = {
    command: string;
    ts: number;
    connKey?: string;
    profileId?: string;
    host?: string;
    name?: string;
    group?: string;
    source?: "user" | "startup";
  };
  const historyFile = path.join(app.getPath("userData"), "command-history.json");
  const readHistory = (): HistoryEntry[] => {
    try {
      const raw = JSON.parse(readFileSync(historyFile, "utf8")) as unknown;
      return Array.isArray(raw)
        ? (raw as HistoryEntry[]).filter((x) => x && typeof x.command === "string" && typeof x.ts === "number")
        : [];
    } catch { return []; }
  };
  const maskSensitiveCmd = (c: string): string => c
    .replace(/((?:--password|password|passwd)\s*=\s*)\S+/gi, "$1***")
    .replace(/((?:--password|sshpass\s+-p)\s+)\S+/gi, "$1***")
    .replace(/(mysql[^\n;]*?\s-p)(\S+)/gi, "$1***");
  const entryMatchesConn = (x: HistoryEntry, connKey?: string, profileId?: string): boolean => {
    if (connKey) {
      if (x.connKey) return x.connKey === connKey;
      return Boolean(profileId && x.profileId === profileId);
    }
    if (profileId) return x.profileId === profileId;
    return false;
  };
  const publicHistoryItem = (x: HistoryEntry) => ({
    command: x.command,
    ts: x.ts,
    ...(x.connKey ? { connKey: x.connKey } : {}),
    ...(x.profileId ? { profileId: x.profileId } : {}),
    ...(x.host ? { host: x.host } : {}),
    ...(x.name ? { name: x.name } : {}),
    ...(x.group ? { group: x.group } : {}),
    ...(x.source ? { source: x.source } : {}),
  });
  ipcMain.handle("history:add", (_e, args: { profileId?: string; group?: string; command: string; connKey?: string; host?: string; name?: string; source?: "user" | "startup" }) => {
    if (engineBridge.locked) return { ok: true, skipped: true };
    const raw = (args?.command ?? "").replace(/\r?\n$/, "").trim();
    if (raw.length < 2 || /PRIVATE KEY/i.test(raw)) return { ok: true, skipped: true };
    const cmd = maskSensitiveCmd(raw);
    const connKey = args.connKey?.trim() || (args.profileId ? `id:${args.profileId}` : "");
    const list = readHistory().filter((x) => {
      if (connKey) return !entryMatchesConn(x, connKey, args.profileId) || x.command !== cmd;
      return !(x.command === cmd && (x.group ?? "") === (args.group ?? "") && !x.connKey);
    });
    const entry: HistoryEntry = {
      command: cmd,
      ts: Date.now(),
      ...(connKey ? { connKey } : {}),
      ...(args.profileId ? { profileId: args.profileId } : {}),
      ...(args.host ? { host: args.host } : {}),
      ...(args.name ? { name: args.name } : {}),
      ...(args.group ? { group: args.group } : {}),
      ...(args.source === "startup" ? { source: "startup" } : {}),
    };
    writeFileSync(historyFile, JSON.stringify([entry, ...list].slice(0, 2000)), "utf8");
    broadcastToAll("history:changed");
    return { ok: true };
  });
  ipcMain.handle("history:list", (_e, args: { profileId?: string; connKey?: string; query?: string; limit?: number }) => {
    if (engineBridge.locked) return [];
    const q = (args?.query || "").toLowerCase().trim();
    const list = readHistory().filter((x) => {
      if (!entryMatchesConn(x, args?.connKey, args?.profileId)) return false;
      return !q || x.command.toLowerCase().includes(q);
    });
    return list.slice(0, Math.min(500, Math.max(1, args?.limit ?? 200))).map(publicHistoryItem);
  });
  ipcMain.handle("history:search", (_e, args: { query: string; limit?: number }) => {
    if (engineBridge.locked) return [];
    const q = (args?.query || "").toLowerCase().trim();
    const list = readHistory();
    const matched = q
      ? list.filter((x) => x.command.toLowerCase().includes(q) || (x.name ?? "").toLowerCase().includes(q) || (x.host ?? "").toLowerCase().includes(q))
      : list;
    return matched.slice(0, Math.min(500, Math.max(1, args?.limit ?? 100))).map(publicHistoryItem);
  });

  ipcMain.handle("presets:list", () => presetStore.list());
  ipcMain.handle("presets:save", (_e, input: { id?: string; name: string; workspace: WorkspaceState }) => ({
    ok: true,
    presets: presetStore.save(input),
  }));
  ipcMain.handle("presets:delete", (_e, id: string) => ({ ok: true, presets: presetStore.delete(id) }));

  ipcMain.handle("file:pick-one", async (event, title?: string) => {
    const win = BrowserWindow.fromWebContents(event.sender) ?? mainWindow;
    if (!win) return null;
    const r = await dialog.showOpenDialog(win, { title: title || "选择文件", properties: ["openFile"] });
    return r.canceled ? null : (r.filePaths[0] ?? null);
  });

  // SFTP 远程文件直编自动回传
  const sftpEdit = new SftpEditManager(
    () => path.join(app.getPath("userData"), "sftp-edit-cache"),
    (method, params) => engineBridge.request(method, params),
    (payload) => mainWindow?.webContents.send("sftp-edit:status", payload),
  );
  sftpEdit.registerIpc();
  engineBridge.addEventListener((evt) => sftpEdit.feedEvent(evt));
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
    width: 1360,
    height: 860,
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
  mainWindow.on("close", () => {
    if (settingsWindow && !settingsWindow.isDestroyed()) settingsWindow.close();
  });
  nativeTheme.on("updated", () => {
    broadcastToAll("native-theme:changed", nativeTheme.shouldUseDarkColors);
    const bg = nativeTheme.shouldUseDarkColors ? "#202020" : "#f3f3f3";
    for (const win of BrowserWindow.getAllWindows()) {
      if (!win.isDestroyed()) win.setBackgroundColor(bg);
    }
  });
  if (process.env.RUS_TERM_DEVTOOLS === "1") mainWindow.webContents.openDevTools();
}

app.whenReady().then(() => {
  Menu.setApplicationMenu(null);
  initKeyStore(app.getPath("userData"));
  initCredentialStore(app.getPath("userData"));
  initCredentialStore(app.getPath("userData"));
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
  registerSessionLog();
  registerPhase8Ipc();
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
