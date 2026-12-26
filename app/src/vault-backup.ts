import { scryptSync, randomBytes, createCipheriv, createDecipheriv, timingSafeEqual } from "node:crypto";

export const BACKUP_FORMAT = "rusterm-vault-backup";
export const BACKUP_VERSION = 1;

export type BackupPayload = {
  keys: Array<{ id: string; name: string; sourceFileName: string; pem: string }>;
  credentials: Array<{ id: string; name: string; kind: "password" | "passphrase"; secret: string }>;
  profiles: Array<{
    id: string;
    name: string;
    host: string;
    port?: number;
    username?: string;
    authKind: string;
    group?: string;
    privateKeyId?: string;
    secretId?: string;
    passphraseId?: string;
  }>;
};

export type BackupEnvelope = {
  format: typeof BACKUP_FORMAT;
  version: number;
  kdf: "scrypt";
  salt: string;
  N: number;
  r: number;
  p: number;
  iv: string;
  tag: string;
  data: string;
};

export function encryptBackupPayload(payload: BackupPayload, password: string): string {
  if (!password || password.length < 4) {
    throw new Error("备份口令至少需要 4 个字符");
  }
  const salt = randomBytes(16);
  const N = 16384, r = 8, p = 1;
  const key = scryptSync(Buffer.from(password, "utf8"), salt, 32, { N, r, p, maxmem: 64 * 1024 * 1024 });
  const iv = randomBytes(12);
  const cipher = createCipheriv("aes-256-gcm", key, iv);
  const plain = Buffer.from(JSON.stringify(payload), "utf8");
  const data = Buffer.concat([cipher.update(plain), cipher.final()]);
  const tag = cipher.getAuthTag();
  const env: BackupEnvelope = {
    format: BACKUP_FORMAT,
    version: BACKUP_VERSION,
    kdf: "scrypt",
    salt: salt.toString("base64"),
    N,
    r,
    p,
    iv: iv.toString("base64"),
    tag: tag.toString("base64"),
    data: data.toString("base64"),
  };
  return JSON.stringify(env, null, 2);
}

export function decryptBackupPayload(rawText: string, password: string): BackupPayload {
  let env: BackupEnvelope;
  try {
    env = JSON.parse(rawText) as BackupEnvelope;
  } catch {
    throw new Error("备份文件不是有效的 JSON");
  }
  if (env.format !== BACKUP_FORMAT || env.version !== BACKUP_VERSION || env.kdf !== "scrypt") {
    throw new Error("不支持的备份文件格式或版本");
  }
  const salt = Buffer.from(env.salt, "base64");
  const iv = Buffer.from(env.iv, "base64");
  const tag = Buffer.from(env.tag, "base64");
  const data = Buffer.from(env.data, "base64");
  if (salt.length !== 16 || iv.length !== 12 || tag.length !== 16) {
    throw new Error("备份文件头损坏");
  }
  const key = scryptSync(Buffer.from(password, "utf8"), salt, 32, {
    N: env.N || 16384,
    r: env.r || 8,
    p: env.p || 1,
    maxmem: 64 * 1024 * 1024,
  });
  try {
    const decipher = createDecipheriv("aes-256-gcm", key, iv);
    decipher.setAuthTag(tag);
    const plain = Buffer.concat([decipher.update(data), decipher.final()]);
    const parsed = JSON.parse(plain.toString("utf8")) as BackupPayload;
    if (!Array.isArray(parsed.keys) || !Array.isArray(parsed.credentials) || !Array.isArray(parsed.profiles)) {
      throw new Error("bad payload shape");
    }
    return parsed;
  } catch {
    throw new Error("备份口令不正确，或备份文件已损坏（未写入任何数据）");
  }
}
