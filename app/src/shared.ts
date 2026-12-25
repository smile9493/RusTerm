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

/** 当前标签模型是「一标签一窗格」；分屏树落地后可扩展为 split 节点 */
export type LayoutPane = {
  type: "pane";
  paneKey: string;
};

export type LayoutSplit = {
  type: "split";
  direction: "horizontal" | "vertical";
  ratio?: number;
  first: LayoutNode;
  second: LayoutNode;
};

export type LayoutNode = LayoutPane | LayoutSplit;

export type WorkspaceTab = {
  profile: ConnectionProfile;
  layout: LayoutNode;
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

export function paneLayout(paneKey: string): LayoutPane {
  return { type: "pane", paneKey };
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

export function layoutPaneKeys(node: LayoutNode): string[] {
  if (node.type === "pane") return [node.paneKey];
  return [...layoutPaneKeys(node.first), ...layoutPaneKeys(node.second)];
}

function sanitizeLayout(raw: unknown, fallbackKey: string): LayoutNode {
  if (!raw || typeof raw !== "object") return paneLayout(fallbackKey);
  const item = raw as Record<string, unknown>;
  if (item.type === "pane") {
    const paneKey = typeof item.paneKey === "string" && item.paneKey.trim() ? item.paneKey.trim() : fallbackKey;
    return paneLayout(paneKey);
  }
  if (item.type === "split") {
    const direction = item.direction === "vertical" ? "vertical" : "horizontal";
    const first = sanitizeLayout(item.first, `${fallbackKey}.1`);
    const second = sanitizeLayout(item.second, `${fallbackKey}.2`);
    const split: LayoutSplit = { type: "split", direction, first, second };
    if (typeof item.ratio === "number" && Number.isFinite(item.ratio)) split.ratio = item.ratio;
    return split;
  }
  return paneLayout(fallbackKey);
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
  getWorkspace: () => Promise<WorkspaceState>;
  saveWorkspace: (state: WorkspaceState) => Promise<{ ok: boolean }>;
};
