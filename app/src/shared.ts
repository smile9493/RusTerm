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

/** 与渲染进程分屏树一致：leaf 用 sessionId，split 用 dir/children */
export type WorkspaceLayout =
  | { type: "leaf"; sessionId: string }
  | { type: "split"; dir: "row" | "col"; children: [WorkspaceLayout, WorkspaceLayout] };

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
  if (typeof item.port === "number" && Number.isInteger(item.port) && item.port > 0 && item.port < 65536) {
    profile.port = item.port;
  }
  if (typeof item.username === "string" && item.username.trim()) profile.username = item.username.trim();
  if (typeof item.privateKeyPath === "string" && item.privateKeyPath.trim()) {
    profile.privateKeyPath = item.privateKeyPath.trim();
  }
  if (typeof item.proxyJump === "string" && item.proxyJump.trim()) profile.proxyJump = item.proxyJump.trim();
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
        children: [sanitizeLayout(item.children[0], `${fallbackKey}.1`), sanitizeLayout(item.children[1], `${fallbackKey}.2`)],
      };
    }
    const dir = item.direction === "vertical" ? "col" : "row";
    return {
      type: "split",
      dir,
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
  getWorkspace: () => Promise<WorkspaceState>;
  saveWorkspace: (state: WorkspaceState) => Promise<{ ok: boolean }>;
};
