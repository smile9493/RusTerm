import { safeStorage } from "electron";
import { randomBytes, randomUUID } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import path from "node:path";

export type CredentialKind = "password" | "passphrase";

export type StoredCredential = {
  id: string;
  name: string;
  kind: CredentialKind;
  secretEnc: string;
};

export type CredentialSummary = {
  id: string;
  name: string;
  kind: CredentialKind;
  usedBy: string[];
};

let userDataDir = "";

export function initCredentialStore(userData: string): void {
  userDataDir = userData;
}

function storeFile(): string {
  return path.join(userDataDir, "credentials.json");
}

export function readCredentials(): StoredCredential[] {
  try {
    const raw = JSON.parse(readFileSync(storeFile(), "utf8")) as unknown;
    if (Array.isArray(raw)) {
      return raw.filter(
        (c): c is StoredCredential =>
          Boolean(c && typeof c.id === "string" && typeof c.name === "string" &&
            (c.kind === "password" || c.kind === "passphrase") && typeof c.secretEnc === "string"),
      );
    }
  } catch {}
  return [];
}

export function writeCredentials(list: StoredCredential[]): void {
  mkdirSync(path.dirname(storeFile()), { recursive: true });
  const tmp = `${storeFile()}.tmp`;
  writeFileSync(tmp, JSON.stringify(list, null, 2), "utf8");
  renameSync(tmp, storeFile());
}

function enc(value: string): string {
  if (!safeStorage.isEncryptionAvailable()) throw new Error("系统加密不可用（safeStorage）");
  return safeStorage.encryptString(value).toString("base64");
}

export function decCredential(id: string): string | null {
  try {
    const item = readCredentials().find((c) => c.id === id);
    if (!item || !safeStorage.isEncryptionAvailable()) return null;
    return safeStorage.decryptString(Buffer.from(item.secretEnc, "base64"));
  } catch {
    return null;
  }
}

/** 从已有密文迁移：复用原 secretEnc，不经过明文 */
export function addCredentialFromEnc(name: string, kind: CredentialKind, secretEnc: string, id?: string): StoredCredential {
  const list = readCredentials();
  if (id) {
    const dup = list.find((c) => c.id === id);
    if (dup) return dup;
  }
  const item: StoredCredential = { id: id || randomUUID(), name: name.slice(0, 80), kind, secretEnc };
  list.push(item);
  writeCredentials(list);
  return item;
}

export function upsertCredential(input: { id?: string; name: string; kind: CredentialKind; secret?: string }): StoredCredential {
  const list = readCredentials();
  const cleanName = input.name.trim().slice(0, 80) || (input.kind === "password" ? "共享密码" : "私钥口令");
  if (input.id) {
    const item = list.find((c) => c.id === input.id);
    if (!item) throw new Error("未找到该共享凭据");
    item.name = cleanName;
    item.kind = input.kind;
    if (input.secret) item.secretEnc = enc(input.secret);
    writeCredentials(list);
    return item;
  }
  if (typeof input.secret !== "string" || input.secret.length === 0) {
    throw new Error("新建凭据需要非空密码或口令");
  }
  const item: StoredCredential = { id: randomUUID(), name: cleanName, kind: input.kind, secretEnc: enc(input.secret) };
  list.push(item);
  writeCredentials(list);
  return item;
}

export function deleteCredentialById(id: string): void {
  writeCredentials(readCredentials().filter((c) => c.id !== id));
}

export function credentialSummaries(usageMap?: Map<string, string[]>): CredentialSummary[] {
  return readCredentials().map((c) => ({
    id: c.id,
    name: c.name,
    kind: c.kind,
    usedBy: usageMap?.get(c.id) ?? [],
  }));
}

/** 密码生成器：只在主进程生成，由 IPC 当次返回给表单输入框（列表接口不返回） */
const GEN_ALPHABET = "abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789!@#$%^&*-_=+";
export function generateStrongPassword(length?: number): string {
  const len = Math.min(64, Math.max(8, Math.floor(Number(length) || 20)));
  const bytes = randomBytes(len * 2);
  let out = "";
  for (let i = 0; out.length < len; i++) {
    out += GEN_ALPHABET[bytes[i] % GEN_ALPHABET.length];
  }
  return out;
}
