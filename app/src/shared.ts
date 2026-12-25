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
};
