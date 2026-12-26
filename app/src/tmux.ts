import {
  sanitizeTmuxSessionName,
  type BridgeApi,
  type ConnectionProfile,
} from "./shared";

export type TmuxSessionEntry = {
  name: string;
  windows: number;
  attached: number;
};

export type ExecOutcome = { stdout: string; stderr: string; code: number };

/** 兼容引擎 session.exec 返回字段（stdout / exitCode 或 exit_code） */
export function parseExecOutcome(raw: unknown): ExecOutcome {
  if (!raw || typeof raw !== "object") return { stdout: "", stderr: "", code: -1 };
  const obj = raw as Record<string, unknown>;
  const stdout = typeof obj.stdout === "string" ? obj.stdout : "";
  const stderr = typeof obj.stderr === "string" ? obj.stderr : "";
  const codeRaw = obj.exitCode ?? obj.exit_code;
  const code = typeof codeRaw === "number" ? codeRaw : Number(codeRaw ?? 0);
  return { stdout, stderr, code: Number.isFinite(code) ? code : 0 };
}

export async function runRemoteExec(bridge: BridgeApi, connectionId: string, command: string): Promise<ExecOutcome> {
  try {
    const raw = await bridge.sessionExec(connectionId, command);
    return parseExecOutcome(raw);
  } catch (err) {
    return { stdout: "", stderr: String(err), code: -1 };
  }
}

export function parseTmuxSessions(stdout: string): TmuxSessionEntry[] {
  const out: TmuxSessionEntry[] = [];
  for (const line of stdout.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    // 格式：#{session_name} #{session_windows} #{session_attached}
    const m = /^([A-Za-z0-9_.-]+)\s+(\d+)\s+(\d+)$/.exec(trimmed);
    if (m) {
      out.push({ name: m[1], windows: Number(m[2]), attached: Number(m[3]) });
      continue;
    }
    // 兼容无 -F 的默认输出：name: 2 windows (attached)
    const legacy = /^([A-Za-z0-9_.-]+):\s+(\d+)\s+windows?(.*)$/.exec(trimmed);
    if (legacy) {
      out.push({
        name: legacy[1],
        windows: Number(legacy[2]),
        attached: legacy[3].includes("attached") ? 1 : 0,
      });
    }
  }
  return out;
}

/** 同一标签第 0 个窗格用配置名，后续窗格用 name-2 / name-3 避免互抢 tmux 客户端 */
export function tmuxSessionNameForPane(profile: ConnectionProfile, paneIndex: number): string {
  const base = sanitizeTmuxSessionName(profile.tmuxSession);
  if (paneIndex <= 0) return base;
  return `${base}-${paneIndex + 1}`.slice(0, 64);
}

export async function probeRemoteTmux(
  bridge: BridgeApi,
  connectionId: string,
): Promise<{ installed: boolean; sessions: TmuxSessionEntry[] }> {
  const probe = await runRemoteExec(bridge, connectionId, "command -v tmux");
  if (probe.code !== 0 || !probe.stdout.trim()) {
    return { installed: false, sessions: [] };
  }
  const list = await runRemoteExec(
    bridge,
    connectionId,
    "tmux list-sessions -F '#{session_name} #{session_windows} #{session_attached}'",
  );
  return { installed: true, sessions: list.code === 0 ? parseTmuxSessions(list.stdout) : [] };
}

export async function enableRemoteTmuxMouse(
  bridge: BridgeApi,
  connectionId: string,
  sessionName: string,
): Promise<boolean> {
  const safe = sanitizeTmuxSessionName(sessionName);
  const res = await runRemoteExec(bridge, connectionId, `tmux set-option -t ${safe} mouse on`);
  return res.code === 0;
}

/**
 * 目标名不存在但远端已有其他 tmux 会话时，让用户选择附着哪个会话、新建目标名或取消。
 * 返回会话名（字符串）表示附着该会话；返回 "" 表示新建 targetName；返回 null 表示取消停在普通 shell。
 */
export function pickTmuxSessionDialog(targetName: string, sessions: TmuxSessionEntry[]): Promise<string | null> {
  return new Promise((resolve) => {
    const overlay = document.createElement("div");
    overlay.className = "dialog-overlay";
    overlay.dataset.tmuxPicker = "1";
    const modal = document.createElement("div");
    modal.className = "modal";
    const h = document.createElement("h2");
    h.textContent = "选择 tmux 会话";
    const p = document.createElement("p");
    p.className = "hostkey-body";
    p.textContent = `远端已有 ${sessions.length} 个 tmux 会话，目标会话「${targetName}」尚不存在：`;
    modal.append(h, p);

    const list = document.createElement("div");
    list.className = "tmux-session-list";
    for (const s of sessions) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "secondary-btn tmux-session-item";
      btn.dataset.tmuxPick = s.name;
      btn.textContent = `${s.name}（${s.windows} 窗口 · ${s.attached ? `已连接 ${s.attached}` : "未连接"}）`;
      btn.onclick = () => finish(s.name);
      list.appendChild(btn);
    }
    modal.appendChild(list);

    const actions = document.createElement("div");
    actions.className = "modal-actions";
    const cancelBtn = document.createElement("button");
    cancelBtn.type = "button";
    cancelBtn.className = "secondary-btn";
    cancelBtn.dataset.tmuxCancel = "1";
    cancelBtn.textContent = "取消（留在普通 shell）";
    cancelBtn.onclick = () => finish(null);

    const newBtn = document.createElement("button");
    newBtn.type = "button";
    newBtn.className = "primary-btn";
    newBtn.dataset.tmuxCreate = "1";
    newBtn.textContent = `新建 ${targetName}`;
    newBtn.onclick = () => finish("");

    actions.append(cancelBtn, newBtn);
    modal.appendChild(actions);
    overlay.appendChild(modal);
    document.body.appendChild(overlay);

    let done = false;
    const finish = (value: string | null): void => {
      if (done) return;
      done = true;
      window.removeEventListener("keydown", onKey, true);
      overlay.remove();
      resolve(value);
    };
    overlay.onmousedown = (e) => {
      if (e.target === overlay) finish(null);
    };
    const onKey = (e: KeyboardEvent): void => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        finish(null);
      }
    };
    window.addEventListener("keydown", onKey, true);
    (list.querySelector("button") as HTMLButtonElement | null)?.focus() ?? newBtn.focus();
  });
}
