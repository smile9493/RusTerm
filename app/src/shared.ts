export type AuthKind = "password" | "key" | "agent" | "keyboard-interactive" | "auto";

export type TunnelKind = "local" | "remote" | "dynamic" | "uds-local" | "uds-remote";

/** 保存在 Profile 中自动启动的隧道模板（不含口令） */
export type TunnelSpec = {
  kind: TunnelKind;
  listenHost?: string;
  listenPort?: number;
  targetHost?: string;
  targetPort?: number;
  remoteSocket?: string;
  localSocket?: string;
};

export type CommandHistoryItem = {
  command: string;
  ts: number;
  connKey?: string;
  profileId?: string;
  host?: string;
  name?: string;
  group?: string;
  source?: "user" | "startup";
};

export type AddHistoryInput = {
  profileId?: string;
  group?: string;
  command: string;
  connKey?: string;
  host?: string;
  name?: string;
  source?: "user" | "startup";
};

export function connKeyForProfile(profile: Pick<ConnectionProfile, "id" | "host" | "port" | "username">): string {
  if (profile.id) return `id:${profile.id}`;
  return `${profile.host}:${profile.port ?? 22}:${profile.username ?? ""}`;
}

export type ConnectionProfile = {
  /** 稳定唯一键（UUID），重名不覆盖、改名不丢口令 */
  id?: string;
  name: string;
  host: string;
  port?: number;
  username?: string;
  authKind: AuthKind;
  /** 私钥库条目 UUID（密钥正文加密存于 userData/keys/<id>.bin） */
  privateKeyId?: string;
  privateKeyPath?: string;
  /** 共享凭据 ID（userData/credentials.json），优先于按连接保存的 secretEnc */
  secretId?: string;
  /** 共享私钥口令凭据 ID */
  passphraseId?: string;
  proxyJump?: string;
  /** 连接建立时自动启动的隧道 */
  tunnels?: TunnelSpec[];
  /** 侧栏分组名称（可选） */
  group?: string;
  /** PTY attach 成功后自动发送的命令（如 tmux new -As rusterm），前端行为 */
  startupCommand?: string;
  /** tmux 会话接入模式（Phase 7）：off=不处理（默认），auto=优先接回已有会话，create=直接新建/附着指定会话 */
  tmuxMode?: "off" | "auto" | "create";
  /** tmux 会话名（缺省 rusterm），仅允许字母数字与 _-. */
  tmuxSession?: string;
  /** 接回后开启 tmux mouse on 并透传鼠标事件（tmux 模式下默认 true） */
  tmuxMouse?: boolean;
  /** 国家/地区代码（ISO-3166 两位大写，如 CN/US/HK），手动维护 */
  countryCode?: string;
  /** 自定义标签（最多 8 个） */
  tags?: string[];
  /** 环境级别：prod 会话启用高危命令拦截 */
  envLevel?: "prod" | "staging" | "dev";
};

export const DEFAULT_TMUX_SESSION = "rusterm";

export function sanitizeTmuxSessionName(raw: unknown): string {
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    if (/^[A-Za-z0-9_.-]{1,64}$/.test(trimmed)) return trimmed;
  }
  return DEFAULT_TMUX_SESSION;
}

export function sanitizeTmuxMode(raw: unknown): "off" | "auto" | "create" {
  return raw === "auto" || raw === "create" || raw === "off" ? raw : "off";
}

/** vault:list 返回项：只暴露是否存在凭据，绝不回传明文 */
export type StoredProfileSummary = ConnectionProfile & {
  hasSecret?: boolean;
  hasPassphrase?: boolean;
  keyMissing?: boolean;
};

export type SharedCredentialSummary = {
  id: string;
  name: string;
  kind: "password" | "passphrase";
  usedBy: string[];
};

export type KeyEntrySummary = {
  id: string;
  name: string;
  algorithm: string;
  fingerprint: string;
  encrypted: boolean;
  sourceFileName: string;
  importedAt: string;
  usedBy: string[];
};

export type ThemeMode = "system" | "light" | "dark";

export type ThemeName = "argus" | "onedark" | "solarized";

export type AppSettings = {
  themeMode: ThemeMode;
  themeName: ThemeName;
  fontFamily: string;
  fontSize: number;
  statsEnabled: boolean;
  statsIntervalSec: number;
  /** 回滚行数 500–50000，默认 5000 */
  scrollback: number;
  /** 选中即复制到剪贴板 */
  copyOnSelect: boolean;
  /** 右键直接粘贴（关闭时弹出右键菜单） */
  rightClickPaste: boolean;
  /** PTY 原始输出落盘到 userData/session-logs/（默认关） */
  sessionLogEnabled: boolean;
  /** OSC 52 远端写本机剪贴板（默认开，禁止远端读取） */
  osc52Enabled: boolean;
  /** 终端 cd 时经 OSC 7 同步 SFTP 目录（默认关） */
  osc7FollowEnabled: boolean;
  /** 关键字正则高亮 */
  highlightEnabled: boolean;
  highlightRules: HighlightRule[];
  /** 生产高危命令拦截正则列表 */
  commandGuardPatterns: string[];
  /** 锁屏 PIN 的 scrypt 哈希（salt$hash），无则空 */
  lockPinHash?: string;
  /** 锁屏 PIN 是否已启用 */
  lockPinEnabled?: boolean;
};

export type HighlightRule = { id: string; pattern: string; color: string; bg?: string; enabled: boolean };

export const DEFAULT_HIGHLIGHT_RULES: HighlightRule[] = [
  { id: "err", pattern: "\\b(ERROR|FATAL|CRITICAL|panic)\\b", color: "#f85149", enabled: true },
  { id: "warn", pattern: "\\b(WARN|WARNING)\\b", color: "#d29922", enabled: true },
  { id: "ok", pattern: "\\b(OK|SUCCESS|DONE)\\b", color: "#3fb950", enabled: true },
  { id: "ip", pattern: "\\b(?:\\d{1,3}\\.){3}\\d{1,3}\\b", color: "#58a6ff", enabled: true },
  { id: "http5", pattern: "\\b5\\d{2}\\b", color: "#f85149", enabled: true },
  { id: "http2", pattern: "\\b200\\b", color: "#3fb950", enabled: true },
];

export const DEFAULT_GUARD_PATTERNS: string[] = [
  "\\brm\\s+-[^\\s]*r[^\\s]*f|\\brm\\s+-[^\\s]*f[^\\s]*r",
  "\\bmkfs(?:\\.[a-z0-9]+)?\\b",
  "\\bdd\\s+[^\\n]*of=/dev/"
  , ":\\(\\)\\s*\\{.*\\};:",
  "\\b(reboot|poweroff|shutdown)\\b",
  "\\biptables\\s+-F\\b",
];

export type SnippetRisk = "read" | "mutate" | "deploy";

export type Snippet = {
  id: string;
  name: string;
  command: string;
  group?: string;
  /** 插入后不自动回车 */
  noEnter?: boolean;
  /** 快捷键字符串，如 Ctrl+Alt+1 */
  shortcut?: string;
  /** 来源指令包 id；无则用户自建片段 */
  packId?: string;
  risk?: SnippetRisk;
  /** 执行前弹确认框 */
  confirm?: boolean;
};

export type SnippetPack = {
  id: string;
  name: string;
  version: string;
  builtin: boolean;
  description?: string;
  snippets: Snippet[];
};

export type SnippetPackInfo = {
  id: string;
  name: string;
  version: string;
  builtin: boolean;
  description?: string;
  enabled: boolean;
  count: number;
};

export type UpdateCheckResult = {
  ok: boolean;
  current: string;
  latest?: string;
  url?: string;
  notes?: string;
  hasUpdate: boolean;
  error?: string;
};

export type SftpEntry = {
  name: string;
  path: string;
  kind: "dir" | "file" | "symlink" | "other";
  size: number;
  mtime?: number | null;
  permissions?: number | null;
};

export type TunnelInfo = {
  id: string;
  kind: TunnelKind;
  sessionId?: string | null;
  connectionId?: string | null;
  listenHost: string;
  listenPort: number;
  targetHost: string;
  targetPort: number;
  remoteSocket?: string | null;
  localSocket?: string | null;
  state: string;
  error?: string | null;
};

export type ServerStats = {
  id: string;
  hostname: string;
  uname: string;
  uptimeSecs: number;
  load: number[];
  procs: number;
  cpuPercent?: number | null;
  mem: { totalKb: number; usedKb: number; availableKb: number; percent?: number | null };
  disk: { totalKb: number; usedKb: number; availableKb: number; percent?: number | null };
  net: { rxBytesPerSec?: number | null; txBytesPerSec?: number | null };
};

export function clampRatio(value: unknown): number {
  if (typeof value !== "number" || !Number.isFinite(value)) return 0.5;
  return Math.min(0.85, Math.max(0.15, value));
}

/** 与渲染进程分屏树一致：leaf 用 sessionId，split 用 dir/children/ratio */
export type WorkspaceLayout =
  | { type: "leaf"; sessionId: string }
  | { type: "split"; dir: "row" | "col"; ratio?: number; children: [WorkspaceLayout, WorkspaceLayout] };

export type WorkspaceTab = {
  profile: ConnectionProfile;
  layout: WorkspaceLayout;
  activePaneKey: string;
};

export type WorkspaceState = {
  version: number;
  activeTabIndex: number;
  tabs: WorkspaceTab[];
};

export const WORKSPACE_VERSION = 1;

const AUTH_KINDS = new Set<AuthKind>(["password", "key", "agent", "keyboard-interactive", "auto"]);

export function emptyWorkspace(): WorkspaceState {
  return { version: WORKSPACE_VERSION, activeTabIndex: 0, tabs: [] };
}

export function leafLayout(sessionId: string): WorkspaceLayout {
  return { type: "leaf", sessionId };
}

export function sanitizeProfile(raw: unknown): ConnectionProfile | null {
  if (!raw || typeof raw !== "object") return null;
  const item = raw as Record<string, unknown>;
  const name = typeof item.name === "string" ? item.name.trim() : "";
  const host = typeof item.host === "string" ? item.host.trim() : "";
  if (!name || !host) return null;
  const authKind = AUTH_KINDS.has(item.authKind as AuthKind) ? (item.authKind as AuthKind) : "password";
  const profile: ConnectionProfile = { name, host, authKind };
  if (typeof item.id === "string" && item.id.trim()) profile.id = item.id.trim();
  if (typeof item.port === "number" && Number.isInteger(item.port) && item.port > 0 && item.port < 65536) {
    profile.port = item.port;
  }
  if (typeof item.username === "string" && item.username.trim()) profile.username = item.username.trim();
  if (typeof item.privateKeyId === "string" && item.privateKeyId.trim()) {
    profile.privateKeyId = item.privateKeyId.trim();
  }
  if (typeof item.privateKeyPath === "string" && item.privateKeyPath.trim()) {
    profile.privateKeyPath = item.privateKeyPath.trim();
  }
  if (typeof item.secretId === "string" && item.secretId.trim()) profile.secretId = item.secretId.trim();
  if (typeof item.passphraseId === "string" && item.passphraseId.trim()) profile.passphraseId = item.passphraseId.trim();
  if (typeof item.proxyJump === "string" && item.proxyJump.trim()) profile.proxyJump = item.proxyJump.trim();
  if (typeof item.group === "string" && item.group.trim()) profile.group = item.group.trim();
  if (typeof item.countryCode === "string" && /^[A-Za-z]{2}$/.test(item.countryCode.trim())) profile.countryCode = item.countryCode.trim().toUpperCase();
  if (Array.isArray(item.tags)) {
    const tags = [...new Set(item.tags.filter((t): t is string => typeof t === "string").map((t) => t.trim()).filter(Boolean))].slice(0, 8);
    if (tags.length) profile.tags = tags;
  }
  if (item.envLevel === "prod" || item.envLevel === "staging" || item.envLevel === "dev") profile.envLevel = item.envLevel;
  if (typeof item.startupCommand === "string" && item.startupCommand.trim()) {
    profile.startupCommand = item.startupCommand.trim();
  }
  const tmuxMode = sanitizeTmuxMode(item.tmuxMode);
  if (tmuxMode !== "off") {
    profile.tmuxMode = tmuxMode;
    profile.tmuxSession = sanitizeTmuxSessionName(item.tmuxSession);
    profile.tmuxMouse = item.tmuxMouse !== false;
  } else {
    if (item.tmuxMode === "off") profile.tmuxMode = "off";
    if (typeof item.tmuxSession === "string" && item.tmuxSession.trim()) {
      profile.tmuxSession = sanitizeTmuxSessionName(item.tmuxSession);
    }
    if (typeof item.tmuxMouse === "boolean") profile.tmuxMouse = item.tmuxMouse;
  }
  if (Array.isArray(item.tunnels)) {
    const specs: TunnelSpec[] = [];
    for (const raw of item.tunnels) {
      if (!raw || typeof raw !== "object") continue;
      const t = raw as Record<string, unknown>;
      if (t.kind !== "local" && t.kind !== "remote" && t.kind !== "dynamic" && t.kind !== "uds-local" && t.kind !== "uds-remote") continue;
      specs.push({
        kind: t.kind,
        ...(typeof t.listenHost === "string" ? { listenHost: t.listenHost } : {}),
        ...(typeof t.listenPort === "number" ? { listenPort: t.listenPort } : {}),
        ...(typeof t.targetHost === "string" ? { targetHost: t.targetHost } : {}),
        ...(typeof t.targetPort === "number" ? { targetPort: t.targetPort } : {}),
        ...(typeof t.remoteSocket === "string" ? { remoteSocket: t.remoteSocket } : {}),
        ...(typeof t.localSocket === "string" ? { localSocket: t.localSocket } : {}),
      });
    }
    if (specs.length) profile.tunnels = specs;
  }
  return profile;
}

export function layoutPaneKeys(node: WorkspaceLayout): string[] {
  if (node.type === "leaf") return [node.sessionId];
  return [...layoutPaneKeys(node.children[0]), ...layoutPaneKeys(node.children[1])];
}

function sanitizeLayout(raw: unknown, fallbackKey: string): WorkspaceLayout {
  if (!raw || typeof raw !== "object") return leafLayout(fallbackKey);
  const item = raw as Record<string, unknown>;
  if (item.type === "leaf") {
    const sessionId = typeof item.sessionId === "string" && item.sessionId.trim() ? item.sessionId.trim() : fallbackKey;
    return leafLayout(sessionId);
  }
  // 兼容远端 0.2.0 初版的 pane / first / second 布局
  if (item.type === "pane") {
    const paneKey = typeof item.paneKey === "string" && item.paneKey.trim() ? item.paneKey.trim() : fallbackKey;
    return leafLayout(paneKey);
  }
  if (item.type === "split") {
    if (Array.isArray(item.children) && item.children.length >= 2) {
      const dir = item.dir === "col" ? "col" : "row";
      return {
        type: "split",
        dir,
        ratio: clampRatio(item.ratio),
        children: [sanitizeLayout(item.children[0], `${fallbackKey}.1`), sanitizeLayout(item.children[1], `${fallbackKey}.2`)],
      };
    }
    const dir = item.direction === "vertical" ? "col" : "row";
    return {
      type: "split",
      dir,
      ratio: clampRatio(item.ratio),
      children: [sanitizeLayout(item.first, `${fallbackKey}.1`), sanitizeLayout(item.second, `${fallbackKey}.2`)],
    };
  }
  return leafLayout(fallbackKey);
}

export function sanitizeWorkspace(raw: unknown): WorkspaceState {
  if (!raw || typeof raw !== "object") return emptyWorkspace();
  const item = raw as Record<string, unknown>;
  const tabs: WorkspaceTab[] = [];
  if (Array.isArray(item.tabs)) {
    item.tabs.forEach((entry, index) => {
      if (!entry || typeof entry !== "object") return;
      const tab = entry as Record<string, unknown>;
      const profile = sanitizeProfile(tab.profile);
      if (!profile) return;
      const fallbackKey = `pane-${index}`;
      const layout = sanitizeLayout(tab.layout, fallbackKey);
      const keys = layoutPaneKeys(layout);
      const activePaneKey =
        typeof tab.activePaneKey === "string" && keys.includes(tab.activePaneKey)
          ? tab.activePaneKey
          : (keys[0] ?? fallbackKey);
      tabs.push({ profile, layout, activePaneKey });
    });
  }
  const requested = typeof item.activeTabIndex === "number" ? Math.trunc(item.activeTabIndex) : 0;
  const activeTabIndex = tabs.length === 0 ? 0 : Math.min(Math.max(requested, 0), tabs.length - 1);
  return { version: WORKSPACE_VERSION, activeTabIndex, tabs };
}

export type EngineStateInfo = { running: boolean; port: number | null };
export type EngineEventPayload = { event: string; data: Record<string, unknown> };

export type OpenConnectionInput = {
  /** 已保存连接的 UUID：主进程从 vault 解密口令 */
  profileId?: string;
  /** 或表单内联连接参数（临时口令仅传这一次给主进程） */
  profile?: ConnectionProfile;
  secret?: string;
  passphrase?: string;
  /** 标签级键：主进程仅在内存中缓存凭据供引擎重启自愈重登 */
  healKey?: string;
};

export type OpenConnectionResult = { connectionId: string; target: string };

export type HostKeyPrompt = {
  id: string;
  sessionId?: string;
  host: string;
  port: number;
  fingerprint: string;
  algorithm: string;
  known: boolean;
  changed: boolean;
};

export type KbdPrompt = {
  id: string;
  name?: string;
  instruction?: string;
  prompts: { prompt: string; echo: boolean }[];
};

export type PassphrasePrompt = { id: string; keyPath?: string; attempt?: number };


export type BatchExecRow = { profileId?: string; name: string; countryCode?: string; code: number | null; durationMs: number; stdout: string; stderr: string; error?: string };
export type BatchPushRow = { profileId?: string; name: string; countryCode?: string; ok: boolean; bytes: number; sha256Ok?: boolean; error?: string };
export type WorkspacePreset = { id: string; name: string; createdAt: string; workspace: WorkspaceState };

export type BridgeApi = {
  getEngineState: () => Promise<EngineStateInfo>;
  onEngineState: (cb: (state: EngineStateInfo) => void) => void;
  onEngineEvent: (cb: (evt: EngineEventPayload) => void) => void;
  onHostKeyVerify: (cb: (req: HostKeyPrompt) => void) => void;
  respondHostKey: (id: string, accept: boolean) => Promise<void>;
  onAuthKbd: (cb: (req: KbdPrompt) => void) => void;
  respondKbd: (id: string, answers: string[]) => Promise<void>;
  onAuthPassphrase: (cb: (req: PassphrasePrompt) => void) => void;
  respondPassphrase: (id: string, passphrase: string | null) => Promise<void>;

  openConnection: (input: OpenConnectionInput) => Promise<OpenConnectionResult>;
  reopenHealedConnection: (healKey: string, profileId?: string) => Promise<OpenConnectionResult>;
  closeConnection: (connectionId: string) => Promise<void>;
  openPty: (args: { connectionId: string; id: string; cols: number; rows: number; profileName?: string }) => Promise<{ id: string; channel: number }>;
  ptyResize: (id: string, cols: number, rows: number) => Promise<void>;
  ptyClose: (id: string) => Promise<void>;
  onPtyOutput: (id: string, cb: (data: Uint8Array) => void) => () => void;
  /** 预留同步写接口：日志实际由主进程引擎 socket 旁路直接写入 */
  ptyWrite: (id: string, data: string) => void;

  sftpConnect: (id: string, connectionId: string) => Promise<{ id: string; cwd: string }>;
  sftpDisconnect: (id: string) => Promise<void>;
  sftpCall: (method: string, params: Record<string, unknown>) => Promise<unknown>;

  tunnelStart: (params: Record<string, unknown>) => Promise<TunnelInfo>;
  tunnelStop: (id: string) => Promise<void>;
  tunnelList: () => Promise<TunnelInfo[]>;

  statsCall: (method: "stats.start" | "stats.stop" | "stats.now", id: string, intervalSecs?: number) => Promise<unknown>;
  sessionExec: (id: string, command: string) => Promise<unknown>;

  listConnections: () => Promise<StoredProfileSummary[]>;
  saveConnection: (
    profile: ConnectionProfile,
    secret: string | null,
  ) => Promise<{ ok: boolean; id?: string; error?: string; storedSecret?: boolean }>;
  deleteConnection: (key: string) => Promise<{ ok: boolean }>;
  savePassphrase: (key: string, passphrase: string | null) => Promise<{ ok: boolean }>;
  updateVaultSecret: (key: string, secret: string) => Promise<{ ok: boolean; error?: string }>;
  clearVaultSecret: (key: string) => Promise<{ ok: boolean }>;
  clearVaultPassphrase: (key: string) => Promise<{ ok: boolean }>;
  listKeys: () => Promise<KeyEntrySummary[]>;
  syncKnownKeys: () => Promise<KeyEntrySummary[]>;
  importKeyFile: (filePath?: string, name?: string, passphrase?: string | null) => Promise<{ ok: boolean; key?: KeyEntrySummary; error?: string; duplicate?: boolean }>;
  renameKey: (id: string, name: string) => Promise<{ ok: boolean; error?: string }>;
  deleteKey: (id: string) => Promise<{ ok: boolean; error?: string; usedBy?: string[] }>;
  generateKey: (opts: { type: "ed25519" | "rsa"; bits?: number; name: string; passphrase?: string | null }) => Promise<{ ok: boolean; key?: KeyEntrySummary; error?: string }>;
  getPublicKey: (id: string) => Promise<{ ok: boolean; publicKey?: string; error?: string }>;
  deployPublicKey: (keyId: string, profileId: string) => Promise<{ ok: boolean; message?: string; error?: string }>;
  listSharedCredentials: () => Promise<SharedCredentialSummary[]>;
  saveSharedCredential: (input: { id?: string; name: string; kind: "password" | "passphrase"; secret?: string }) => Promise<{ ok: boolean; id?: string; error?: string }>;
  deleteSharedCredential: (id: string) => Promise<{ ok: boolean; error?: string; usedBy?: string[] }>;
  bindCredential: (profileId: string, kind: "password" | "passphrase", credId: string | null) => Promise<{ ok: boolean }>;
  generatePassword: (length?: number) => Promise<string>;
  exportVaultBackup: (password: string) => Promise<{ ok: boolean; filePath?: string; error?: string }>;
  importVaultBackup: (args: { filePath?: string; password: string } | string) => Promise<{ ok: boolean; summary?: { keysAdded: number; credsAdded: number; profilesAdded: number }; error?: string }>;
  getSettings: () => Promise<AppSettings>;
  saveSettings: (settings: AppSettings) => Promise<AppSettings>;
  openSettingsWindow: (section?: string) => Promise<{ ok: boolean }>;
  onSettingsChanged: (cb: (settings: AppSettings) => void) => void;
  onVaultChanged: (cb: () => void) => void;
  onLockChanged: (cb: (locked: boolean) => void) => void;
  onSettingsOpenSection: (cb: (section: string) => void) => void;
  listSnippets: () => Promise<Snippet[]>;
  saveSnippet: (snippet: Snippet) => Promise<Snippet[]>;
  deleteSnippet: (id: string) => Promise<Snippet[]>;
  listSnippetPacks: () => Promise<SnippetPackInfo[]>;
  setSnippetPackEnabled: (packId: string, enabled: boolean) => Promise<SnippetPackInfo[]>;
  importSnippetPack: (filePath?: string) => Promise<{ ok: boolean; packId?: string; error?: string; packs?: SnippetPackInfo[] }>;
  removeSnippetPack: (packId: string) => Promise<SnippetPackInfo[]>;
  onSnippetsChanged: (cb: () => void) => void;
  pickLocalFiles: () => Promise<string[]>;
  pickSavePath: (defaultName?: string) => Promise<string | null>;
  pickLocalDirectory: (defaultName?: string) => Promise<string | null>;
  pickKeyFile: () => Promise<string | null>;
  openLocalPath: (p: string) => Promise<void>;
  onNativeThemeChanged: (cb: (dark: boolean) => void) => void;
  getWorkspace: () => Promise<WorkspaceState>;
  saveWorkspace: (state: WorkspaceState) => Promise<{ ok: boolean }>;
  checkUpdates: () => Promise<UpdateCheckResult>;
  openExternalUrl: (url: string) => Promise<void>;
  /** 会话日志（主进程按窗格追加原始字节，不含口令） */
  sessionLogStart: (id: string, profileName: string) => Promise<string | null>;
  sessionLogAppend: (id: string, bytes: Uint8Array) => void;
  sessionLogStop: (id: string) => Promise<void>;
  getPathForFile: (file: File) => string;
  localPathInfo: (paths: string[]) => Promise<Array<{ path: string; isDir: boolean }>>;
  localListDir: (dir: string) => Promise<Array<{ name: string; path: string; isDir: boolean; size: number }>>;
  localMkdirp: (dir: string) => Promise<void>;
  localStat: (p: string) => Promise<{ exists: boolean; isDir: boolean; size: number }>;
  // Phase 8
  broadcastInput: (sessionIds: string[], text: string) => Promise<{ ok: boolean; count: number }>;
  batchExec: (targets: Array<{ profileId?: string; connectionId?: string; label: string; countryCode?: string }>, command: string, timeoutSecs?: number) => Promise<BatchExecRow[]>;
  batchPush: (targets: Array<{ profileId?: string; connectionId?: string; label: string; countryCode?: string }>, localPath: string, remoteDir: string) => Promise<BatchPushRow[]>;
  exportTextReport: (defaultName: string, content: string) => Promise<{ ok: boolean; filePath?: string }>;
  statsNow: (connectionId: string) => Promise<ServerStats>;
  sftpTransfer: (params: { id: string; sftpId: string; remotePath: string; dstConnectionId: string; dstRemotePath: string; overwrite: boolean }) => Promise<unknown>;
  listConnectedTargets: () => Promise<Array<{ connectionId: string; profileId?: string; label: string }>>;
  pickFile: (title?: string) => Promise<string | null>;
  sftpEditOpen: (params: { sftpId: string; remotePath: string; fileName: string }) => Promise<{ ok: boolean; localPath?: string; error?: string }>;
  sftpEditClose: (localPath: string) => Promise<void>;
  listWorkspacePresets: () => Promise<WorkspacePreset[]>;
  saveWorkspacePreset: (preset: { id?: string; name: string; workspace: WorkspaceState }) => Promise<{ ok: boolean; presets: WorkspacePreset[] }>;
  deleteWorkspacePreset: (id: string) => Promise<{ ok: boolean; presets: WorkspacePreset[] }>;
  addHistoryCommand: (input: AddHistoryInput) => Promise<{ ok: boolean; skipped?: boolean }>;
  listHistoryCommands: (args: { profileId?: string; connKey?: string; query?: string; limit?: number }) => Promise<CommandHistoryItem[]>;
  searchHistoryCommands: (query: string, limit?: number) => Promise<CommandHistoryItem[]>;
  onHistoryChanged: (cb: () => void) => void;
  setLockPin: (pin: string | null) => Promise<{ ok: boolean; error?: string }>;
  lockEnter: () => Promise<void>;
  lockVerify: (pin: string) => Promise<boolean>;
  getLockState: () => Promise<{ locked: boolean; hasPin: boolean }>;
  /** 供旧脚本/兼容检查保留（不返回敏感数据） */
  getEnginePort?: () => Promise<number | null>;
};
