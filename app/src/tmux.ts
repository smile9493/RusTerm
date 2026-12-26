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

/** 兼容引擎 session.exec 返回字段（引擎实际返回 stdout / stderr / code） */
export function parseExecOutcome(raw: unknown): ExecOutcome {
  if (!raw || typeof raw !== "object") return { stdout: "", stderr: "", code: -1 };
  const obj = raw as Record<string, unknown>;
  const stdout = typeof obj.stdout === "string" ? obj.stdout : "";
  const stderr = typeof obj.stderr === "string" ? obj.stderr : "";
  const codeRaw = obj.code ?? obj.exitCode ?? obj.exit_code;
  // 引擎被信号杀死时 code 为 null：视为失败而非 0，绝不默认成功
  const code = typeof codeRaw === "number" && Number.isFinite(codeRaw) ? codeRaw : -1;
  return { stdout, stderr, code };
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

/**
 * 在 base 及其 -2/-3 序号中挑第一个未被其它存活窗格占用的会话名（64 字符上限内）。
 * 窗格首次分配后由调用方固化在 SessionView 上，重连/自愈不再按当前叶子下标漂移。
 */
export function allocateTmuxSessionName(profile: ConnectionProfile, usedNames: Iterable<string>): string {
  const base = sanitizeTmuxSessionName(profile.tmuxSession);
  const used = new Set(usedNames);
  if (!used.has(base)) return base;
  for (let n = 2; n < 100; n++) {
    const suffix = `-${n}`;
    const candidate = `${base.slice(0, 64 - suffix.length)}${suffix}`;
    if (!used.has(candidate)) return candidate;
  }
  return base;
}

/** 新建会话命令：需要鼠标时在同一个 tmux 调用里直接 set-option，消除 server 冷启动竞态 */
export function buildNewTmuxSessionCommand(sessionName: string, withMouse: boolean): string {
  const safe = sanitizeTmuxSessionName(sessionName);
  return withMouse ? `tmux new-session -s ${safe} \\; set-option mouse on` : `tmux new-session -s ${safe}`;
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

function sleepAbortable(ms: number, signal?: AbortSignal): Promise<boolean> {
  return new Promise((resolve) => {
    if (signal?.aborted) {
      resolve(false);
      return;
    }
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve(true);
    }, ms);
    const onAbort = (): void => {
      clearTimeout(timer);
      resolve(false);
    };
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

/** 轮询 list-sessions 直到目标会话 attached >= 1（确认 tmux 已真正接管 PTY，而非盲等固定毫秒数） */
export async function waitForTmuxAttached(
  bridge: BridgeApi,
  connectionId: string,
  sessionName: string,
  timeoutMs = 8_000,
  signal?: AbortSignal,
): Promise<boolean> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline && !signal?.aborted) {
    const list = await runRemoteExec(
      bridge,
      connectionId,
      "tmux list-sessions -F '#{session_name} #{session_windows} #{session_attached}'",
    );
    if (signal?.aborted) return false;
    if (list.code === 0) {
      const attached = parseTmuxSessions(list.stdout).some(
        (s) => s.name === sessionName && s.attached >= 1,
      );
      if (attached) return true;
    }
    if (!(await sleepAbortable(200, signal))) return false;
  }
  return false;
}

/**
 * 目标名不存在但远端已有其他 tmux 会话时，让用户选择附着哪个会话、新建目标名或取消。
 * 返回会话名（字符串）表示附着该会话；返回 "" 表示新建 targetName；返回 null 表示取消停在普通 shell。
 */
export function pickTmuxSessionDialog(
  targetName: string,
  sessions: TmuxSessionEntry[],
  signal?: AbortSignal,
): Promise<string | null> {
  return new Promise((resolve) => {
    if (signal?.aborted) {
      resolve(null);
      return;
    }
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
      signal?.removeEventListener("abort", onAbort);
      window.removeEventListener("keydown", onKey, true);
      overlay.remove();
      resolve(value);
    };
    const onAbort = (): void => finish(null);
    signal?.addEventListener("abort", onAbort, { once: true });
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
