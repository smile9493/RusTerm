#!/usr/bin/env node
/**
 * 公开仓库提交前卫生检查（零依赖，Node >= 20）。
 * 用法：
 *   node scripts/check-repo-hygiene.mjs              # 检查所有 git 跟踪文件 + 未忽略的未跟踪文件
 *   node scripts/check-repo-hygiene.mjs --staged     # 只检查已 git add 到暂存区的内容（commit 前推荐）
 * 发现敏感信息（私钥/token/内网 IP/个人路径）或编译产物直接退出码 1，阻止误提交。
 */
import { execFileSync } from "node:child_process";
import { readFileSync, statSync } from "node:fs";
import path from "node:path";
import process from "node:process";

const root = execFileSync("git", ["rev-parse", "--show-toplevel"], { encoding: "utf8" }).trim();
const staged = process.argv.includes("--staged");

function git(args) {
  return execFileSync("git", args, { cwd: root, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });
}

const files = staged
  ? git(["diff", "--cached", "--name-only", "--diff-filter=ACMR"])
      .split(/\r?\n/)
      .filter(Boolean)
  : git(["ls-files", "--cached", "--others", "--exclude-standard"])
      .split(/\r?\n/)
      .filter(Boolean);

// ---------- 文件名与扩展名黑名单 ----------
const FORBIDDEN_NAME = [
  { re: /(^|\/)\.env(\..+)?$/, msg: ".env 环境配置文件（只允许 .env.example）", skip: (f) => f.endsWith(".env.example") },
  { re: /(^|\/)(id_rsa|id_ed25519|id_ecdsa|id_dsa)(\.|$)/, msg: "疑似 SSH 私钥文件" },
  { re: /\.(pem|key|ppk|p12|pfx|pdb|exe|dll|lib|exp|msi|AppImage|deb|zip|7z|tar|gz)$/i, msg: "私钥/证书或编译打包二进制产物" },
  { re: /(^|\/)(Local State|connections\.json|credentials\.json|native-vault\.json|known_hosts|authorized_keys)$/, msg: "本地真实运行数据/凭据文件" },
  { re: /(^|\/)rusterm-backup-.*\.json$/, msg: "凭据备份导出文件" },
  { re: /(^|\/)AGENTS\.local\.md$/, msg: "本机私有配置 AGENTS.local.md" },
];
// 小型应用图标允许在资源目录出现 .ico
const ALLOW_BINARY_RES = /\.(ico|png)$/i;

// ---------- 内容黑名单 ----------
// 真实 PEM 私钥块：排除源码里作为正则字符串出现的 "-----BEGIN ..."（其特征是带反斜杠或正则括号）
const PRIVATE_KEY_BLOCK = /-----BEGIN (?:OPENSSH |RSA |EC |DSA |ENCRYPTED )?PRIVATE KEY-----\r?\n[A-Za-z0-9+/=]{16,}/;
const SECRET_TOKEN = [
  { re: /\bghp_[A-Za-z0-9]{20,}\b/, msg: "GitHub Personal Access Token" },
  { re: /\bgithub_pat_[A-Za-z0-9_]{20,}\b/, msg: "GitHub fine-grained PAT" },
  { re: /\bgho_[A-Za-z0-9]{20,}\b/, msg: "GitHub OAuth token" },
  { re: /\bAKIA[0-9A-Z]{16}\b/, msg: "AWS Access Key ID" },
  { re: new RegExp("-----BEGIN PGP " + "PRIVATE KEY BLOCK-----"), msg: "PGP 私钥" },
];
// 个人机器路径与内网私有信息：公开仓库只写相对路径、环境变量或 RFC 5737 示例 IP
const LOCAL_PRIVATE_INFO = [
  { re: /C:[\\/]Users[\\/]smile\b/i, msg: "个人 Windows 用户名路径（改用相对路径或环境变量）" },
  { re: /C:[\\/]githubprogram[\\/]/i, msg: "本机开发目录绝对路径（改用仓库相对路径或占位符）" },
  { re: /\b192\.168\.\d{1,3}\.\d{1,3}\b/, msg: "内网私有 IPv4 地址（示例请改用 192.0.2.x / 198.51.100.x / 203.0.113.x）" },
  { re: /rterm_1panel/, msg: "真实私钥文件名（改用 RTERM_SSH_KEY 或默认 ~/.ssh/id_ed25519）" },
];
// 超长行：对源码/脚本设 200 字符硬警戒线（DEVELOPMENT.md 推荐 ≤120，存量大文件超长线设警告）
const CODE_EXT = /\.(rs|ts|cjs|mjs|js|css|toml)$/i;

let errors = 0;
let warnings = 0;

function fail(file, line, msg) {
  errors += 1;
  console.error(`  [ERROR] ${file}${line ? `:${line}` : ""} — ${msg}`);
}
function warn(file, line, msg) {
  warnings += 1;
  console.warn(`  [WARN]  ${file}${line ? `:${line}` : ""} — ${msg}`);
}

console.log(`check-repo-hygiene: 检查 ${files.length} 个文件（模式：${staged ? "暂存区 staged" : "工作区 tracked+untracked"}）`);

for (const file of files) {
  const norm = file.replace(/\\/g, "/");

  for (const rule of FORBIDDEN_NAME) {
    if (rule.re.test(norm) && !(rule.skip && rule.skip(norm))) {
      fail(norm, 0, rule.msg);
    }
  }

  // 只读文本内容；二进制直接检查大小
  let buf;
  try {
    if (staged) {
      buf = execFileSync("git", ["show", `:${file}`], { cwd: root, maxBuffer: 32 * 1024 * 1024 });
    } else {
      buf = readFileSync(path.join(root, file));
    }
  } catch (err) {
    fail(norm, 0, `读取文件失败: ${err.message}`);
    continue;
  }

  if (buf.length > 2 * 1024 * 1024) {
    fail(norm, 0, `文件过大 (${(buf.length / 1024 / 1024).toFixed(1)} MB)，公开仓库单文件建议 < 1 MB、禁止 > 2 MB`);
  }

  if (ALLOW_BINARY_RES.test(norm) || norm.includes("/vendor/")) {
    // 图标资源与第三方 vendor 源码不做长度/私有字符串规则拦截（vendor 仍需查密钥）
  }
  if (buf.includes(0)) {
    continue; // 二进制文件不扫字符串
  }

  const text = buf.toString("utf8");

  if (PRIVATE_KEY_BLOCK.test(text)) {
    fail(norm, 0, "包含真实 PEM 私钥内容");
  }
  for (const rule of SECRET_TOKEN) {
    if (rule.re.test(text)) fail(norm, 0, `疑似包含 ${rule.msg}`);
  }

  // vendor/ 第三方代码不做本机路径/内网 IP 扫描（避免误报第三方注释）
  if (norm.startsWith("vendor/") || norm === "scripts/check-repo-hygiene.mjs" || norm === "docs/DEVELOPMENT.md") continue;

  const lines = text.split(/\r?\n/);
  lines.forEach((line, idx) => {
    const ln = idx + 1;
    for (const rule of LOCAL_PRIVATE_INFO) {
      if (rule.re.test(line)) {
        // 检查规则说明自身的正则/文档描述行（脚本里写匹配规则的源码行不算泄露真实值）
        const isRuleDef = norm === "scripts/check-repo-hygiene.mjs" && line.includes("re:");
        if (!isRuleDef) fail(norm, ln, rule.msg);
      }
    }
    if (line.length > 240 && CODE_EXT.test(norm)) {
      warn(norm, ln, `行宽 ${line.length} 字符（> 240），建议拆行保持可读`);
    }
  });
}

if (warnings) console.warn(`check-repo-hygiene: ${warnings} 条警告`);
if (errors) {
  console.error(`check-repo-hygiene: 发现 ${errors} 处违规，已阻止。详见 docs/DEVELOPMENT.md 第 6 节。`);
  process.exit(1);
}
console.log("check-repo-hygiene: PASS");
