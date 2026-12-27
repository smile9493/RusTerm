import type { Snippet, SnippetPack, SnippetRisk } from "./shared";

export const BUILTIN_LINUX_OPS_ID = "linux-ops";

export const BUILTIN_SNIPPET_PACKS: SnippetPack[] = [
  {
    id: BUILTIN_LINUX_OPS_ID,
    name: "Linux 运维指令集",
    version: "1.0.0",
    builtin: true,
    description: "常用 Linux 巡检与排障命令；日志和需改参数的命令默认只插入。",
    snippets: [
      // 系统
      { id: "sys-load", name: "系统负载与内存", command: "uptime && free -h", group: "系统", risk: "read" },
      { id: "sys-os", name: "系统版本信息", command: "cat /etc/os-release && uname -r", group: "系统", risk: "read" },
      { id: "sys-time", name: "系统时间与同步", command: "date && timedatectl 2>/dev/null | head -n 6", group: "系统", risk: "read" },
      { id: "sys-uptime-users", name: "在线用户与登录时长", command: "who -b; w", group: "系统", risk: "read" },
      // 磁盘
      { id: "disk-df", name: "磁盘分区占用", command: "df -hT", group: "磁盘", risk: "read" },
      { id: "disk-lsblk", name: "块设备与挂载点", command: "lsblk -f", group: "磁盘", risk: "read" },
      { id: "disk-du", name: "当前目录子目录占用", command: "du -xh --max-depth=1 2>/dev/null | sort -h | tail -n 20", group: "磁盘", risk: "read" },
      { id: "disk-inode", name: "inode 使用情况", command: "df -hi", group: "磁盘", risk: "read" },
      // 进程
      { id: "proc-mem", name: "最耗内存进程 Top10", command: "ps aux --sort=-%mem | head -n 11", group: "进程", risk: "read" },
      { id: "proc-cpu", name: "最耗 CPU 进程 Top10", command: "ps aux --sort=-%cpu | head -n 11", group: "进程", risk: "read" },
      { id: "proc-systemd-failed", name: "失败的 systemd 单元", command: "systemctl --failed --no-pager", group: "进程", risk: "read" },
      // 网络
      { id: "net-ports", name: "监听端口列表", command: "ss -tulnp", group: "网络", risk: "read" },
      { id: "net-ip", name: "网卡地址概览", command: "ip -br a", group: "网络", risk: "read" },
      { id: "net-route", name: "路由表与策略", command: "ip route; ip rule", group: "网络", risk: "read" },
      // 日志（默认只插入，便于先改过滤条件）
      { id: "log-journal", name: "最近系统日志 80 行（先插入）", command: "journalctl -n 80 --no-pager", group: "日志", risk: "read", noEnter: true },
      { id: "log-journal-err", name: "本次启动错误日志（先插入）", command: "journalctl -b -p err --no-pager -n 50", group: "日志", risk: "read", noEnter: true },
      { id: "log-dmesg", name: "内核环形缓冲尾部（先插入）", command: "dmesg -T | tail -n 50", group: "日志", risk: "read", noEnter: true },
      // 服务（默认只插入，先改服务名）
      { id: "svc-status", name: "服务状态（先改服务名）", command: "systemctl status nginx --no-pager", group: "服务", risk: "read", noEnter: true },
      { id: "svc-logs", name: "服务最近日志（先改服务名）", command: "journalctl -u nginx -n 50 --no-pager", group: "服务", risk: "read", noEnter: true },
    ],
  },
];

export function builtinPacks(): SnippetPack[] {
  return BUILTIN_SNIPPET_PACKS;
}

export function isBuiltinPackId(id: string): boolean {
  return BUILTIN_SNIPPET_PACKS.some((p) => p.id === id);
}

const PACK_ID_RE = /^[a-zA-Z0-9._-]{1,64}$/;

function sanitizeRisk(v: unknown): SnippetRisk | undefined {
  return v === "read" || v === "mutate" || v === "deploy" ? v : undefined;
}

/** 对远程下载即管道执行脚本这类命令强制提升风险等级，避免包未标注时静默执行 */
function inferRisk(command: string, declared?: SnippetRisk): SnippetRisk {
  if (declared === "deploy" || declared === "mutate") return declared;
  if (/\b(?:curl|wget)\b[^\n]*?(?:\s*\|\s*|\s*>\s*[^\s;]+\s*(?:;|&&|\|\|)\s*)(?:sudo\s+)?(?:ba)?sh\b/i.test(command)) {
    return "deploy";
  }
  if (/\brm\s+-[a-z]*r[a-z]*f\b|\bmkfs\b|\bdd\s+.*of=\/dev\//i.test(command)) return "mutate";
  return declared === "read" ? "read" : declared ?? "read";
}

export function validateImportedPack(raw: unknown): SnippetPack {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw new Error("指令包必须是 JSON 对象");
  const obj = raw as Record<string, unknown>;
  const id = typeof obj.id === "string" ? obj.id.trim() : "";
  if (!PACK_ID_RE.test(id)) throw new Error("指令包 id 只能包含字母、数字、点、下划线或短横线（最长 64 字符）");
  if (isBuiltinPackId(id)) throw new Error(`id「${id}」与内置指令包冲突`);
  const name = typeof obj.name === "string" ? obj.name.trim() : "";
  if (!name) throw new Error("指令包缺少名称 name");
  if (!Array.isArray(obj.snippets) || obj.snippets.length === 0) throw new Error("指令包 snippets 必须是非空数组");
  if (obj.snippets.length > 200) throw new Error("单个指令包最多包含 200 条片段");

  const seenIds = new Set<string>();
  const snippets: Snippet[] = obj.snippets.map((item, index) => {
    if (!item || typeof item !== "object") throw new Error(`第 ${index + 1} 条片段格式错误`);
    const s = item as Record<string, unknown>;
    const sid = typeof s.id === "string" && s.id.trim() ? s.id.trim() : `item-${index + 1}`;
    if (!/^[a-zA-Z0-9._-]{1,80}$/.test(sid)) throw new Error(`第 ${index + 1} 条片段 id 不合法`);
    if (seenIds.has(sid)) throw new Error(`片段 id 重复：${sid}`);
    seenIds.add(sid);
    const sName = typeof s.name === "string" ? s.name.trim() : "";
    const command = typeof s.command === "string" ? s.command : "";
    if (!sName || !command.trim()) throw new Error(`第 ${index + 1} 条片段缺少 name 或 command`);
    const group = typeof s.group === "string" && s.group.trim() ? s.group.trim() : name;
    const shortcut = typeof s.shortcut === "string" && s.shortcut.trim() ? s.shortcut.trim() : undefined;
    const risk = inferRisk(command, sanitizeRisk(s.risk));
    return {
      id: sid,
      name: sName,
      command,
      group,
      risk,
      ...(s.noEnter === true || risk === "deploy" ? { noEnter: true } : {}),
      ...(shortcut ? { shortcut } : {}),
      ...(s.confirm === true || risk !== "read" ? { confirm: true } : {}),
    };
  });

  const version = typeof obj.version === "string" && obj.version.trim() ? obj.version.trim() : "1.0.0";
  return {
    id,
    name: name.slice(0, 80),
    version: version.slice(0, 32),
    builtin: false,
    ...(typeof obj.description === "string" && obj.description.trim() ? { description: obj.description.trim().slice(0, 300) } : {}),
    snippets,
  };
}

/** 把包定义展开成运行时 Snippet（带全局唯一 id 与 packId），不会写入用户 snippets.json */
export function expandPackSnippets(pack: SnippetPack): Snippet[] {
  return pack.snippets.map((s) => {
    const risk = inferRisk(s.command, s.risk ?? "read");
    return {
      ...s,
      id: `pack:${pack.id}:${s.id}`,
      packId: pack.id,
      risk,
      ...(risk === "deploy" ? { noEnter: true, confirm: true } : {}),
    };
  });
}
