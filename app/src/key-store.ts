import { safeStorage } from "electron";
import { createHash, randomUUID } from "node:crypto";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";

export type KeyEntryMeta = {
  id: string;
  name: string;
  algorithm: string;
  fingerprint: string;
  encrypted: boolean;
  sourceFileName: string;
  importedAt: string;
};

type KeyIndex = { version: 1; keys: KeyEntryMeta[] };

export type KeySummary = KeyEntryMeta & { usedBy: string[] };

const KEY_HEADER_RE = /-----BEGIN (OPENSSH PRIVATE KEY|RSA PRIVATE KEY|EC PRIVATE KEY|DSA PRIVATE KEY|PRIVATE KEY)-----/;

let currentUserDataDir = "";

function keyBaseDir(): string {
  return currentUserDataDir ? path.join(currentUserDataDir, "keys") : path.join(os.homedir(), ".rusterm-keys-dev");
}

export function initKeyStore(userData: string): void {
  currentUserDataDir = userData;
  mkdirSync(keyBaseDir(), { recursive: true, mode: 0o700 });
}

function indexFile(): string {
  return path.join(keyBaseDir(), "index.json");
}

function blobFile(id: string): string {
  return path.join(keyBaseDir(), `${id}.bin`);
}

function readIndex(): KeyIndex {
  try {
    const raw = JSON.parse(readFileSync(indexFile(), "utf8")) as KeyIndex;
    if (raw && Array.isArray(raw.keys)) return raw;
  } catch {}
  return { version: 1, keys: [] };
}

function writeIndex(index: KeyIndex): void {
  mkdirSync(keyBaseDir(), { recursive: true, mode: 0o700 });
  const tmp = `${indexFile()}.tmp`;
  writeFileSync(tmp, JSON.stringify(index, null, 2), { encoding: "utf8", mode: 0o600 });
  renameSync(tmp, indexFile());
}

function encSecret(text: string): Buffer {
  if (!safeStorage.isEncryptionAvailable()) throw new Error("系统加密不可用（safeStorage），无法安全保存私钥");
  return safeStorage.encryptString(text);
}

function decSecret(data: Buffer): string {
  return safeStorage.decryptString(data);
}

function looksLikePrivateKey(text: string): boolean {
  return KEY_HEADER_RE.test(text);
}

function parseSshPubLine(line: string): { algorithm: string; fingerprint: string } | null {
  const parts = line.trim().split(/\s+/);
  const keyIdx = parts.findIndex((p) => p === "ssh-ed25519" || p === "ssh-rsa" || p.startsWith("ecdsa-sha2-") || p === "sk-ssh-ed25519@openssh.com" || p === "sk-ecdsa-sha2-nistp256@openssh.com");
  if (keyIdx < 0 || !parts[keyIdx + 1]) return null;
  try {
    const blob = Buffer.from(parts[keyIdx + 1], "base64");
    const hash = createHash("sha256").update(blob).digest("base64").replace(/=+$/, "");
    return { algorithm: parts[keyIdx], fingerprint: `SHA256:${hash}` };
  } catch {
    return null;
  }
}

/** 从私钥提取公钥（加密私钥需传口令），用于计算算法与指纹 */

function detectOpenSshEncrypted(text: string): boolean {
  try {
    const b64 = text.split(/\r?\n/).filter((l) => !l.startsWith("-----") && l.trim()).join("");
    const raw = Buffer.from(b64, "base64");
    // magic "openssh-key-v1\0" (15 bytes) -> string ciphername (4-byte len)
    if (raw.subarray(0, 15).toString("latin1") !== "openssh-key-v1\0") return false;
    const len = raw.readUInt32BE(15);
    const cipher = raw.subarray(19, 19 + len).toString("utf8");
    return cipher !== "none";
  } catch {
    return false;
  }
}

/** 使用本机 ssh-keygen 仅做读取/推导（不修改文件），无 ssh-keygen 时退回同目录 .pub */
function describeKey(text: string, passphrase?: string | null): { algorithm: string; fingerprint: string; encrypted: boolean } {
  const m = KEY_HEADER_RE.exec(text);
  if (!m) throw new Error("不是有效的 OpenSSH / PEM 私钥文件");
  const encrypted = m[1] !== "OPENSSH PRIVATE KEY" ? /ENCRYPTED/.test(text.slice(0, 300)) : detectOpenSshEncrypted(text);
  if (encrypted && !passphrase) {
    // 加密私钥不强行要求口令导入：暂用文件内容哈希作为占位指纹，保存口令后再精确化
    const placeholderHash = createHash("sha256").update("enc:" + text).digest("base64").replace(/=+$/, "").slice(0, 12);
    return { algorithm: m[1].includes("OPENSSH") ? "encrypted-key" : "encrypted-pem", fingerprint: `encrypted:${placeholderHash}`, encrypted: true };
  }

  // 写入临时 0600 文件供 ssh-keygen -y 读取，读后立即删除
  const tmpDir = path.join(keyBaseDir(), ".tmp");
  mkdirSync(tmpDir, { recursive: true, mode: 0o700 });
  const tmpKey = path.join(tmpDir, `k-${randomUUID()}`);
  writeFileSync(tmpKey, text, { mode: 0o600 });
  try {
    const out = execFileSync("ssh-keygen", ["-y", "-P", passphrase || "", "-f", tmpKey], { encoding: "utf8", timeout: 10_000, stdio: ["ignore", "pipe", "pipe"] });
    const parsed = parseSshPubLine(out);
    if (parsed) return { ...parsed, encrypted };
  } catch {
    // 无 ssh-keygen 或口令不对时回退占位指纹
    const fallbackHash = createHash("sha256").update(text).digest("base64").replace(/=+$/, "").slice(0, 12);
    return { algorithm: m[1].includes("ED25519") ? "ssh-ed25519" : m[1].includes("RSA") ? "ssh-rsa" : "ssh-key", fingerprint: `local:${fallbackHash}`, encrypted };
  } finally {
    try { rmSync(tmpKey, { force: true }); } catch {}
  }
  const fallbackHash = createHash("sha256").update(text).digest("base64").replace(/=+$/, "").slice(0, 12);
  return { algorithm: "ssh-key", fingerprint: `local:${fallbackHash}`, encrypted };
}

export function listKeySummaries(usedByMap?: Map<string, string[]>): KeySummary[] {
  return readIndex().keys.map((k) => ({
    ...k,
    usedBy: usedByMap?.get(k.id) ?? [],
  }));
}

export function importKeyFromText(text: string, sourceFileName: string, name?: string, passphrase?: string | null): { ok: boolean; key?: KeyEntryMeta; error?: string; duplicate?: boolean } {
  try {
    if (!KEY_HEADER_RE.test(text)) return { ok: false, error: "所选文件不是受支持的私钥格式" };
    const desc = describeKey(text, passphrase);
    const index = readIndex();

    // 1) 正文完全相同直接复用；2) 非占位指纹相同也复用
    const trimmed = text.trim();
    for (const existing of index.keys) {
      const existingPem = getPrivateKeyPem(existing.id);
      if (existingPem && existingPem.trim() === trimmed) {
        return { ok: true, key: existing, duplicate: true };
      }
    }
    if (!desc.fingerprint.startsWith("local:") && !desc.fingerprint.startsWith("encrypted:")) {
      const dup = index.keys.find((k) => k.fingerprint === desc.fingerprint && k.fingerprint);
      if (dup) return { ok: true, key: dup, duplicate: true };
    }

    const id = randomUUID();
    const meta: KeyEntryMeta = {
      id,
      name: (name || sourceFileName.replace(/\.(pem|key|pub)$/i, "").trim() || "key").slice(0, 80),
      algorithm: desc.algorithm,
      fingerprint: desc.fingerprint,
      encrypted: desc.encrypted,
      sourceFileName: path.basename(sourceFileName) || sourceFileName,
      importedAt: new Date().toISOString(),
    };
    writeFileSync(blobFile(id), encSecret(text), { mode: 0o600 });
    index.keys.push(meta);
    writeIndex(index);
    return { ok: true, key: meta };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

export function importKeyFromPath(filePath: string, name?: string, passphrase?: string | null): { ok: boolean; key?: KeyEntryMeta; error?: string; duplicate?: boolean } {
  if (!filePath || !existsSync(filePath)) return { ok: false, error: `私钥文件不存在：${filePath}` };
  try {
    const st = statSync(filePath);
    if (!st.isFile() || st.size > 256 * 1024) return { ok: false, error: "私钥文件过大或不是普通文件" };
    const text = readFileSync(filePath, "utf8");
    return importKeyFromText(text, path.basename(filePath), name || path.basename(filePath), passphrase);
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

function findSshKeygen(): string {
  const sysBin = path.join(process.env.SystemRoot || "C:\\Windows", "System32", "OpenSSH", "ssh-keygen.exe");
  if (process.platform === "win32" && existsSync(sysBin)) return sysBin;
  return "ssh-keygen";
}

/** 应用内生成新密钥对并直接加密入库（临时目录立即清理，不写用户 ~/.ssh） */
export function generateKeyPair(opts: {
  type: "ed25519" | "rsa";
  bits?: number;
  name: string;
  passphrase?: string | null;
}): { ok: boolean; key?: KeyEntryMeta; publicKey?: string; error?: string } {
  const tmpDir = path.join(keyBaseDir(), ".tmp");
  mkdirSync(tmpDir, { recursive: true, mode: 0o700 });
  const base = path.join(tmpDir, `gen-${randomUUID()}`);
  const pass = opts.passphrase ?? "";
  try {
    const args =
      opts.type === "rsa"
        ? ["-t", "rsa", "-b", String(Math.min(4096, Math.max(3072, opts.bits || 3072))), "-N", pass, "-q", "-f", base]
        : ["-t", "ed25519", "-N", pass, "-q", "-f", base];
    execFileSync(findSshKeygen(), args, { timeout: 30_000, stdio: ["ignore", "pipe", "pipe"] });
    const pem = readFileSync(base, "utf8");
    const pub = readFileSync(`${base}.pub`, "utf8").trim();
    const cleanName = (opts.name || `generated-${opts.type}`).trim().slice(0, 80);
    const res = importKeyFromText(pem, `${opts.type}.openssh`, cleanName, pass);
    return { ...res, publicKey: pub };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  } finally {
    for (const suffix of ["", ".pub"]) {
      try { rmSync(base + suffix, { force: true }); } catch {}
    }
  }
}

/** 只取公钥行（用 ssh-keygen -y 从库内私钥推导，绝不返回私钥正文） */
export function getPublicKeyLine(id: string, passphrase?: string | null): { ok: boolean; publicKey?: string; error?: string } {
  const pem = getPrivateKeyPem(id);
  if (!pem) return { ok: false, error: "未找到该密钥" };
  const tmpDir = path.join(keyBaseDir(), ".tmp");
  mkdirSync(tmpDir, { recursive: true, mode: 0o700 });
  const tmpKey = path.join(tmpDir, `pub-${randomUUID()}`);
  try {
    writeFileSync(tmpKey, pem, { mode: 0o600 });
    const out = execFileSync(findSshKeygen(), ["-y", "-P", passphrase || "", "-f", tmpKey], {
      encoding: "utf8",
      timeout: 10_000,
      stdio: ["ignore", "pipe", "pipe"],
    });
    const line = out.trim();
    if (!line.startsWith("ssh-") && !line.startsWith("ecdsa-")) return { ok: false, error: "推导公钥失败" };
    return { ok: true, publicKey: line };
  } catch {
    return { ok: false, error: "该私钥带有口令，请先输入私钥口令再获取公钥" };
  } finally {
    try { rmSync(tmpKey, { force: true }); } catch {}
  }
}

/** 校验仅由合法 OpenSSH 公钥组成的单行文本 */
export function isValidOpenSshPublicKeyLine(line: string): boolean {
  const parts = line.trim().split(/\s+/);
  if (parts.length < 2) return false;
  const algo = parts[0];
  if (!(algo === "ssh-ed25519" || algo === "ssh-rsa" || algo.startsWith("ecdsa-sha2-") || algo === "sk-ssh-ed25519@openssh.com")) return false;
  if (!/^[A-Za-z0-9+/]+=*$/.test(parts[1]) || parts[1].length > 16384) return false;
  return !/[\r\n\0]/.test(line);
}

export function getPrivateKeyPem(id: string): string | null {
  try {
    if (!/^[0-9a-f-]{36}$/i.test(id)) return null;
    return decSecret(readFileSync(blobFile(id)));
  } catch {
    return null;
  }
}

/** 拿到正确口令后，补全库内加密私钥的精确 SHA256 指纹与算法 */
export function refreshKeyMetadataWithPassphrase(passphrase: string): void {
  if (!passphrase) return;
  const index = readIndex();
  let dirty = false;
  for (const item of index.keys) {
    if (item.fingerprint.startsWith("SHA256:")) continue;
    const pem = getPrivateKeyPem(item.id);
    if (!pem) continue;
    try {
      const desc = describeKey(pem, passphrase);
      if (desc.fingerprint.startsWith("SHA256:")) {
        item.algorithm = desc.algorithm;
        item.fingerprint = desc.fingerprint;
        dirty = true;
      }
    } catch {}
  }
  if (dirty) writeIndex(index);
}

export function renameKey(id: string, nextName: string): { ok: boolean; error?: string } {
  const clean = nextName.trim().slice(0, 80);
  if (!clean) return { ok: false, error: "密钥名称不能为空" };
  const index = readIndex();
  const item = index.keys.find((k) => k.id === id);
  if (!item) return { ok: false, error: "未找到该密钥" };
  item.name = clean;
  writeIndex(index);
  return { ok: true };
}

export function deleteKey(id: string): { ok: boolean; error?: string } {
  const index = readIndex();
  const exists = index.keys.some((k) => k.id === id);
  if (!exists) return { ok: false, error: "未找到该密钥" };
  index.keys = index.keys.filter((k) => k.id !== id);
  writeIndex(index);
  try { rmSync(blobFile(id), { force: true }); } catch {}
  return { ok: true };
}

/** 解析 ~/.ssh/config 中每个 Host 块里指定的 IdentityFile 路径 */
export function readSshConfigIdentityFiles(): Array<{ host: string; identityFile: string }> {
  const out: Array<{ host: string; identityFile: string }> = [];
  try {
    const cfg = readFileSync(path.join(os.homedir(), ".ssh", "config"), "utf8");
    let currentHosts: string[] = [];
    for (const rawLine of cfg.split(/\r?\n/)) {
      const line = rawLine.trim();
      if (!line || line.startsWith("#")) continue;
      const m = /^(\S+)\s+(.*)$/.exec(line);
      if (!m) continue;
      const key = m[1].toLowerCase();
      const val = m[2].trim().replace(/^"|"$/g, "");
      if (key === "host") {
        currentHosts = val.split(/\s+/).filter((h) => !h.includes("*") && !h.includes("?"));
      } else if (key === "identityfile" && currentHosts.length) {
        const expanded = val.startsWith("~/") || val.startsWith("~\\")
          ? path.join(os.homedir(), val.slice(2))
          : val;
        for (const h of currentHosts) out.push({ host: h, identityFile: path.resolve(expanded) });
      }
    }
  } catch {}
  return out;
}
