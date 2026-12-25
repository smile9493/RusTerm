export type AuthKind = "password" | "key" | "agent" | "keyboard-interactive" | "auto";

export type ConnectionProfile = {
  name: string;
  host: string;
  port?: number;
  username?: string;
  authKind: AuthKind;
  privateKeyPath?: string;
  proxyJump?: string;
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
};

export type Snippet = {
  id: string;
  name: string;
  command: string;
  group?: string;
  /** 插入后不自动回车 */
  noEnter?: boolean;
};

export type SftpEntry = {
  name: string;
  path: string;
  kind: "dir" | "file" | "symlink" | "other";
  size: number;
  mtime?: number | null;
  permissions?: number | null;
};

export type TunnelKind = "local" | "remote" | "dynamic" | "uds-local" | "uds-remote";

export type TunnelInfo = {
  id: string;
  kind: TunnelKind;
  sessionId?: string | null;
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

export type BridgeApi = {
  getEnginePort: () => Promise<number | null>;
  getEngineToken: () => Promise<string | null>;
  onEnginePort: (cb: (port: number) => void) => void;
  listConnections: () => Promise<ConnectionProfile[]>;
  saveConnection: (
    profile: ConnectionProfile,
    secret: string | null,
  ) => Promise<{ ok: boolean; error?: string; storedSecret?: boolean }>;
  revealSecret: (name: string) => Promise<string | null>;
  deleteConnection: (name: string) => Promise<{ ok: boolean }>;
  /** 加密保存/读取私钥口令（可选独立保存，复用 safeStorage） */
  savePassphrase: (name: string, passphrase: string | null) => Promise<{ ok: boolean }>;
  revealPassphrase: (name: string) => Promise<string | null>;
  getSettings: () => Promise<AppSettings>;
  saveSettings: (settings: AppSettings) => Promise<AppSettings>;
  listSnippets: () => Promise<Snippet[]>;
  saveSnippet: (snippet: Snippet) => Promise<Snippet[]>;
  deleteSnippet: (id: string) => Promise<Snippet[]>;
  pickLocalFiles: () => Promise<string[]>;
  pickSavePath: (defaultName?: string) => Promise<string | null>;
  pickKeyFile: () => Promise<string | null>;
  openLocalPath: (p: string) => Promise<void>;
  onNativeThemeChanged: (cb: (dark: boolean) => void) => void;
};
