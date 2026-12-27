import { SessionView } from "./session-view";
import { collectLeaves, containsSession, removeLeaf, renderLayout, splitLeaf, type LayoutNode } from "./split-layout";
import { SftpPanel } from "./sftp-panel";
import { SnippetsPanel, expandSnippetVars } from "./snippets-panel";
import { HistoryPanel } from "./history-panel";
import { StatsPanel } from "./stats-panel";
import { TunnelPanel } from "./tunnel-panel";
import { FleetPanel } from "./fleet-panel";
import { flagEmoji } from "./term-tools";
import { DEFAULT_GUARD_PATTERNS, DEFAULT_HIGHLIGHT_RULES } from "./shared";
import { applyUiTheme } from "./theme";
import { choiceDialog, confirmDialog, inputDialog } from "./ui-dialog";
import {
  allocateTmuxSessionName,
  buildNewTmuxSessionCommand,
  enableRemoteTmuxMouse,
  pickTmuxSessionDialog,
  probeRemoteTmux,
  waitForTmuxAttached,
} from "./tmux";
import {
  clampRatio,
  emptyWorkspace,
  layoutPaneKeys,
  sanitizeProfile,
  sanitizeWorkspace,
  type AppSettings,
  type AuthKind,
  type BridgeApi,
  type ConnectionProfile,
  type Snippet,
  type StoredProfileSummary,
  type WorkspaceLayout,
  type WorkspaceState,
  type WorkspaceTab,
} from "./shared";
import "./styles.css";

declare global {
  interface Window {
    rusTerm?: BridgeApi;
  }
}

type TabState = {
  id: string;
  profile: ConnectionProfile;
  /** 标签级共享 Connection（分屏各窗格复用，不重新登录） */
  connectionId: string | null;
  rttMs?: number;
  layout: LayoutNode;
  activePaneId: string;
};

const tabsEl = document.getElementById("tabs") as HTMLDivElement;
const tabsHostEl = document.getElementById("tabs-host") as HTMLDivElement;
const emptyEl = document.getElementById("empty") as HTMLDivElement;
const connListEl = document.getElementById("conn-list") as HTMLDivElement;
const filterEl = document.getElementById("sidebar-filter") as HTMLInputElement;
const statusEngineEl = document.getElementById("status-engine") as HTMLSpanElement;
const statusSessionEl = document.getElementById("status-session") as HTMLSpanElement;
const statusSizeEl = document.getElementById("status-size") as HTMLSpanElement;
const connectDialog = document.getElementById("connect-dialog") as HTMLDialogElement;
const hostkeyDialog = document.getElementById("hostkey-dialog") as HTMLDialogElement;
const kbdDialog = document.getElementById("kbd-dialog") as HTMLDialogElement;
const passDialog = document.getElementById("pass-dialog") as HTMLDialogElement;
const termMenu = document.getElementById("term-menu") as HTMLDivElement;
const authKindEl = document.getElementById("f-auth-kind") as HTMLDivElement;
const rightSidebarEl = document.getElementById("right-sidebar") as HTMLElement;

const f = {
  name: el<HTMLInputElement>("f-name"),
  host: el<HTMLInputElement>("f-host"),
  port: el<HTMLInputElement>("f-port"),
  username: el<HTMLInputElement>("f-username"),
  secret: el<HTMLInputElement>("f-secret"),
  keySelect: el<HTMLSelectElement>("f-key-select"),
  passphrase: el<HTMLInputElement>("f-passphrase"),
  secretCred: el<HTMLSelectElement>("f-secret-cred"),
  ppCred: el<HTMLSelectElement>("f-pp-cred"),
  proxyJump: el<HTMLInputElement>("f-proxy-jump"),
  group: el<HTMLInputElement>("f-group"),
  country: el<HTMLSelectElement>("f-country"),
  tags: el<HTMLInputElement>("f-tags"),
  envLevel: el<HTMLSelectElement>("f-env-level"),
  startupCommand: el<HTMLInputElement>("f-startup-cmd"),
  tmuxMode: el<HTMLSelectElement>("f-tmux-mode"),
  tmuxSession: el<HTMLInputElement>("f-tmux-session"),
  tmuxMouse: el<HTMLInputElement>("f-tmux-mouse"),
  save: el<HTMLInputElement>("f-save"),
  hint: el<HTMLDivElement>("f-hint"),
};

function el<T extends HTMLElement>(id: string): T {
  return document.getElementById(id) as T;
}

let api: BridgeApi | null = null;
const sessions = new Map<string, SessionView>();
/** healKey（标签级）→ 非保存连接的表单口令（仅本次会话内存持有） */
const transientFormSecrets = new Map<string, { secret: string; passphrase: string }>();
const tabs = new Map<string, TabState>();
let activeTabId: string | null = null;
let seq = 0;
let tabSeq = 0;
let authKind: AuthKind = "password";
let savedProfiles: StoredProfileSummary[] = [];
let editingProfileId: string | null = null;
let currentPromptTargetProfileId: string | null = null;
let lastPromptPassphrase: { profileId: string; passphrase: string } | null = null;
let silentAuth = false;
let persistEnabled = false;
let persistTimer: number | null = null;
let workspaceRestored = false;
let workspaceRestoring = false;
let pendingWorkspace: WorkspaceState | null = null;
let healingPromise: Promise<void> | null = null;
let settings: AppSettings = {
  themeMode: "system",
  themeName: "argus",
  fontFamily: '"Cascadia Mono", "Cascadia Code", Consolas, monospace',
  fontSize: 13,
  statsEnabled: true,
  statsIntervalSec: 5,
  scrollback: 5000,
  copyOnSelect: false,
  rightClickPaste: false,
  sessionLogEnabled: false,
  osc52Enabled: true,
  osc7FollowEnabled: false,
  highlightEnabled: true,
  highlightRules: DEFAULT_HIGHLIGHT_RULES,
  commandGuardPatterns: DEFAULT_GUARD_PATTERNS,
};

type ClosedTabSnapshot = {
  profile: ConnectionProfile;
  layout: WorkspaceLayout;
  activePaneId: string;
  secrets?: { secret: string; passphrase: string };
};
const closedTabStack: ClosedTabSnapshot[] = [];
const collapsedGroups = new Set<string>((() => {
  try {
    return JSON.parse(localStorage.getItem("rusterm.collapsedGroups") || "[]") as string[];
  } catch {
    return [];
  }
})());
let draggedTabId: string | null = null;
let snippetShortcuts: Snippet[] = [];
let snippetExecInFlight = false;

/** 统一片段执行入口：锁屏拒绝 → 风险/生产确认 → noEnter 或回车发送 */
async function runSnippetCommand(snippet: Snippet, insertOnly = false): Promise<boolean> {
  if (lockedUi || !api) return false;
  const view = activeSessionView();
  if (!view || view.state !== "open" || view.el.offsetParent === null) {
    setSessionStatus("请先切换到已连接的终端窗格再执行片段");
    return false;
  }
  if (snippetExecInFlight) return false;
  const expanded = expandSnippetVars(snippet.command, {
    host: view.profile.host,
    user: view.profile.username ?? "",
    port: String(view.profile.port ?? 22),
    name: view.profile.name,
  });
  const noEnter = insertOnly || Boolean(snippet.noEnter) || snippet.risk === "deploy";
  const risk = snippet.risk ?? "read";
  const needsConfirm = !insertOnly && (risk === "mutate" || risk === "deploy" || Boolean(snippet.confirm) || (view.profile.envLevel === "prod" && risk !== "read"));
  if (needsConfirm) {
    snippetExecInFlight = true;
    try {
      const reason =
        risk === "deploy" || risk === "mutate"
          ? `该片段标记为「${risk === "deploy" ? "部署/远程脚本" : "系统变更"}」风险`
          : view.profile.envLevel === "prod" && risk !== "read"
            ? "当前会话属于生产环境（prod），非只读片段需确认"
            : "该片段标记了执行前确认";
      const ok = await confirmDialog(
        "执行命令片段确认",
        `目标主机：${view.profile.name || view.profile.host}（${view.profile.username}@${view.profile.host}:${view.profile.port ?? 22}）\n环境级别：${view.profile.envLevel || "default"}\n${reason}\n\n完整命令：\n${expanded}\n\n确定发送到当前终端吗？`,
        noEnter ? "仅发送到终端（不回车）" : "执行",
      );
      if (!ok) return false;
    } finally {
      snippetExecInFlight = false;
    }
    if (lockedUi) return false;
  }
  view.sendCommand(noEnter ? expanded : `${expanded}\r`);
  view.focus();
  return true;
}

async function refreshSnippetShortcuts(): Promise<void> {
  if (!api) return;
  const list = await api.listSnippets().catch(() => []);
  snippetShortcuts = list.filter((s) => Boolean(s.shortcut));
}
let sftpPanel: SftpPanel;
let tunnelPanel: TunnelPanel;
let statsPanel: StatsPanel;
let snippetsPanel: SnippetsPanel;
let historyPanel: HistoryPanel | null = null;
let formKeysLoaded = false;

function setEngineStatus(text: string): void {
  statusEngineEl.textContent = text;
}

function setSessionStatus(text: string): void {
  statusSessionEl.textContent = text;
}

function activeTab(): TabState | undefined {
  return activeTabId ? tabs.get(activeTabId) : undefined;
}

function activeSessionId(): string | null {
  return activeTab()?.activePaneId ?? null;
}

function activeSessionView(): SessionView | undefined {
  const id = activeSessionId();
  return id ? sessions.get(id) : undefined;
}

function activeConnectionId(): string | null {
  return activeTab()?.connectionId ?? null;
}

function refreshSizeStatus(): void {
  const view = activeSessionView();
  if (!view) {
    statusSizeEl.textContent = "";
    return;
  }
  const tab = activeTab();
  const panes = tab ? collectLeaves(tab.layout).length : 1;
  const rttText = tab?.rttMs !== undefined ? ` · ${tab.rttMs} ms` : "";
  statusSizeEl.textContent = `${view.size.cols} × ${view.size.rows}${panes > 1 ? ` · ${panes} 窗格` : ""}${rttText}`;
}

function targetLabel(profile: ConnectionProfile): string {
  const user = profile.username ? `${profile.username}@` : "";
  const port = profile.port ? `:${profile.port}` : "";
  return `${user}${profile.host}${port}`;
}

function findTabByConnection(connectionId: string): TabState | undefined {
  for (const tab of tabs.values()) {
    if (tab.connectionId === connectionId) return tab;
  }
  return undefined;
}

function findTabBySession(sessionId: string): TabState | undefined {
  for (const tab of tabs.values()) {
    if (containsSession(tab.layout, sessionId)) return tab;
  }
  return undefined;
}

function bindBridgeEvents(bridge: BridgeApi): void {
  bridge.onEngineState((state) => {
    if (state.running && state.port) {
      setEngineStatus(`引擎就绪  127.0.0.1:${state.port}`);
      void healAllConnections(bridge);
    } else {
      setEngineStatus("与引擎连接断开，等待引擎重启…");
      for (const tab of tabs.values()) {
        for (const sid of collectLeaves(tab.layout)) sessions.get(sid)?.markEngineLost();
      }
      renderTabs();
    }
  });
  bridge.onEngineEvent((evt) => handleEvent(evt));
  bridge.onHostKeyVerify((req) => void promptHostKey(req));
  bridge.onAuthKbd((req) => void promptKbd(req as unknown as Record<string, unknown>));
  bridge.onAuthPassphrase((req) => void promptPass(req as unknown as Record<string, unknown>));
}

async function openConnectionForTab(
  bridge: BridgeApi,
  tab: TabState,
  input: { profileId?: string; profile?: ConnectionProfile; secret?: string; passphrase?: string },
): Promise<string> {
  const res = await bridge.openConnection({
    ...input,
    healKey: tab.id,
  });
  tab.connectionId = res.connectionId;
  return res.connectionId;
}

async function openPtyOnView(
  bridge: BridgeApi,
  view: SessionView,
  connectionId: string,
): Promise<boolean> {
  view.fitNow();
  const { cols, rows } = view.size;
  try {
    const res = await bridge.openPty({
      connectionId,
      id: view.id,
      cols: cols > 0 ? cols : 120,
      rows: rows > 0 ? rows : 30,
      profileName: view.profile.name || view.profile.host,
    });
    view.tmuxSessionName = null;
    view.tmuxMouseEnabled = false;
    view.attach(res.channel, view.id === activeSessionId());
    const bootCmd = view.profile.startupCommand?.trim();
    const tmuxMode = view.profile.tmuxMode ?? "off";
    if (view.id === activeSessionId()) setSessionStatus(view.profile.name || targetLabel(view.profile));
    renderTabs();
    syncPaneTitles();
    syncPanelsToActive();

    if (tmuxMode !== "auto" && tmuxMode !== "create") {
      // 与 0.4.0 完全一致：仅延时 80ms 发送 startupCommand
      if (bootCmd) {
        setTimeout(() => {
          if (view.state === "open") view.sendStartupCommand(bootCmd);
        }, 80);
      }
      return true;
    }

    // 异步探测与接回（不阻塞 openPtyOnView 返回），返回取消句柄供 closeSession 等清理
    void setupTmuxForView(bridge, view, connectionId, tmuxMode, bootCmd);
    return true;
  } catch (err) {
    view.fail(String(err));
    return false;
  }
}

function isViewStillOpen(view: SessionView, signal: AbortSignal): boolean {
  return !signal.aborted && view.state === "open" && sessions.has(view.id);
}

async function setupTmuxForView(
  bridge: BridgeApi,
  view: SessionView,
  connectionId: string,
  tmuxMode: "auto" | "create",
  bootCmd?: string,
): Promise<void> {
  view.cancelTmuxSetup();
  const abort = new AbortController();
  view.tmuxAbort = abort;

  // 首次分配时挑未被同标签其它存活窗格占用的名字并固化；重连/自愈直接复用原会话名
  const tab = findTabBySession(view.id);
  const leaves = tab ? collectLeaves(tab.layout) : [];
  const isPrimaryPane = leaves.length === 0 || leaves[0] === view.id;
  if (!view.tmuxTargetName) {
    const used = leaves
      .filter((id) => id !== view.id)
      .map((id) => sessions.get(id)?.tmuxTargetName)
      .filter((n): n is string => Boolean(n));
    view.tmuxTargetName = allocateTmuxSessionName(view.profile, used);
  }
  let targetName = view.tmuxTargetName;
  const wantMouse = view.profile.tmuxMouse !== false;

  // 等 shell 初始提示符就绪后再发交互命令，避免 .bashrc 慢启动吞掉 attach 命令
  await new Promise((r) => setTimeout(r, 250));
  if (!isViewStillOpen(view, abort.signal)) return;

  let installed = false;
  let remoteSessions: import("./tmux").TmuxSessionEntry[] = [];
  try {
    const probed = await probeRemoteTmux(bridge, connectionId);
    installed = probed.installed;
    remoteSessions = probed.sessions;
  } catch {
    installed = false;
  }
  if (!isViewStillOpen(view, abort.signal)) return;

  let attachCmd: string | null = null;
  if (!installed) {
    view.notice("[tmux] 远端未安装 tmux，已回退普通 shell");
    if (view.id === activeSessionId()) {
      setSessionStatus(`${view.profile.name || targetLabel(view.profile)} · 未安装 tmux 已回退`);
    }
  } else {
    const exists = remoteSessions.some((s) => s.name === targetName);
    if (tmuxMode === "create") {
      attachCmd = `tmux new-session -A -s ${targetName}`;
    } else if (exists) {
      attachCmd = `tmux attach-session -t ${targetName}`;
    } else if (remoteSessions.length === 0) {
      attachCmd = buildNewTmuxSessionCommand(targetName, wantMouse);
    } else if (isPrimaryPane) {
      const picked = await pickTmuxSessionDialog(targetName, remoteSessions, abort.signal);
      if (!isViewStillOpen(view, abort.signal)) return;
      if (picked === null) {
        view.notice("[tmux] 已取消会话接回，停留在普通 shell");
      } else if (picked === "") {
        attachCmd = buildNewTmuxSessionCommand(targetName, wantMouse);
      } else {
        targetName = picked;
        attachCmd = `tmux attach-session -t ${targetName}`;
      }
    } else {
      attachCmd = buildNewTmuxSessionCommand(targetName, wantMouse);
    }
  }

  if (!attachCmd) {
    if (bootCmd && isViewStillOpen(view, abort.signal)) view.sendStartupCommand(bootCmd);
    return;
  }

  const finalName = targetName;
  view.sendInput(`${attachCmd}\r`);
  view.tmuxSessionName = finalName;

  const confirmed = await waitForTmuxAttached(bridge, connectionId, finalName, 8_000, abort.signal);
  if (!isViewStillOpen(view, abort.signal)) return;

  if (wantMouse) {
    let ok = confirmed && (await enableRemoteTmuxMouse(bridge, connectionId, finalName));
    if (!ok && !abort.signal.aborted) {
      // 慢启动时确认超时：短延迟后补试一次，失败明确提示而不谎报成功
      if (await new Promise<boolean>((r) => {
        const t = setTimeout(() => r(!abort.signal.aborted), 800);
        abort.signal.addEventListener("abort", () => { clearTimeout(t); r(false); }, { once: true });
      })) {
        ok = await enableRemoteTmuxMouse(bridge, connectionId, finalName);
      }
    }
    if (!isViewStillOpen(view, abort.signal)) return;
    view.tmuxMouseEnabled = ok;
    if (!ok) view.notice(`[tmux] 会话 ${finalName} 开启鼠标模式失败`);
  }

  if (bootCmd && isViewStillOpen(view, abort.signal)) {
    if (!confirmed) {
      view.notice(`[tmux] 未能确认会话 ${finalName} 已接回，启动命令仍在当前终端执行`);
    }
    view.sendStartupCommand(bootCmd);
  }
}

/** 引擎重启后按标签重登 Connection，再把每个窗格挂为新 PTY（主进程持有凭据，渲染进程不传口令） */
async function healAllConnections(bridge: BridgeApi): Promise<void> {
  if (healingPromise) return healingPromise;
  healingPromise = (async () => {
    try {
      await maybeRestoreWorkspace();
      const openTabs = [...tabs.values()].filter((t) => collectLeaves(t.layout).length > 0);
      if (!openTabs.length) {
        await tunnelPanel?.refreshList();
        return;
      }
      setEngineStatus("引擎已重启，正在并发重新连接…");
      // 按标签 Promise.all 并发登录；同一标签内各窗格 PTY 仍顺序打开
      const outcomes = await Promise.all(
        openTabs.map(async (tab): Promise<string | null> => {
          tab.connectionId = null;
          const leaves = collectLeaves(tab.layout).map((sid) => sessions.get(sid)).filter((v): v is SessionView => Boolean(v));
          for (const v of leaves) v.prepareEngineRestart("引擎已重启，正在重新连接…");
          try {
            const hasFormPass = transientFormSecrets.has(tab.id);
            const isSaved = isSavedProfile(tab.profile) && tab.profile.id;
            let cid: string;
            if (isSaved || !hasFormPass) {
              const res = await bridge.reopenHealedConnection(tab.id, tab.profile.id);
              cid = res.connectionId;
              tab.connectionId = cid;
            } else {
              const sec = transientFormSecrets.get(tab.id)!;
              cid = await openConnectionForTab(bridge, tab, { profile: tab.profile, secret: sec.secret, passphrase: sec.passphrase });
            }
            for (const v of leaves) {
              if (!sessions.has(v.id)) continue;
              await openPtyOnView(bridge, v, cid);
            }
            await tunnelPanel?.replayProfileTunnels(cid, tab.profile);
            return null;
          } catch (err) {
            for (const v of leaves) {
              if (sessions.has(v.id)) v.awaitCredentials();
            }
            return `${tab.profile.name}: ${String(err)}`;
          }
        }),
      );
      const failed = outcomes.filter((x): x is string => Boolean(x));
      await tunnelPanel?.refreshList();
      setSessionStatus(failed.length ? `部分标签重连失败：${failed.join("；")}` : "全部标签已重连");
      renderTabs();
      syncPaneTitles();
      syncPanelsToActive();
    } finally {
      healingPromise = null;
    }
  })();
  return healingPromise;
}

function handleEvent(evt: { event: string; data: Record<string, unknown> }): void {
  if (evt.event === "session.latency") {
    const id = String(evt.data.id);
    const tab = findTabBySession(id);
    if (tab && typeof evt.data.rttMs === "number") {
      tab.rttMs = evt.data.rttMs;
      if (tab.id === activeTabId) refreshSizeStatus();
    }
    return;
  }
  if (evt.event === "connection.latency") {
    const tab = findTabByConnection(String(evt.data.id));
    if (tab && typeof evt.data.rttMs === "number") {
      tab.rttMs = evt.data.rttMs;
      if (tab.id === activeTabId) refreshSizeStatus();
    }
    return;
  }
  if (evt.event === "session.disconnected") {
    const view = sessions.get(String(evt.data.id));
    setSessionStatus(`${view?.profile.name ?? "会话"} 连接已断开，可点击「重新连接」恢复`);
  }
  if (evt.event === "session.exit") {
    const id = String(evt.data.id);
    const view = sessions.get(id);
    if (view) {
      const code = typeof evt.data.code === "number" ? evt.data.code : null;
      view.markClosed(code);
      setSessionStatus(`${view.profile.name || view.profile.host} 已退出${code === null ? "" : `（退出码 ${code}）`}`);
      renderTabs();
      syncPaneTitles();
      syncPanelsToActive();
    }
  }
  if (evt.event === "session.error") {
    const view = sessions.get(String(evt.data.id));
    const message = String(evt.data.message ?? "会话错误");
    view?.notice(message);
    setSessionStatus(message);
  }
  sftpPanel?.handleEvent(evt);
  tunnelPanel?.handleEvent(evt);
  statsPanel?.handleEvent(evt);
}

function promptHostKey(req: { id: string; host: string; port: number; fingerprint: string; algorithm: string; changed: boolean }): Promise<void> {
  return new Promise((resolve) => {
    const title = el("hk-title");
    const lead = el("hk-lead");
    title.textContent = req.changed ? "主机密钥已变更" : "确认主机密钥";
    lead.textContent = req.changed
      ? "请确认这是你预期的主机，再决定是否继续。"
      : "这台主机第一次连接。请核对指纹后再接受。";
    el("hk-host").textContent = `${req.host}:${req.port}`;
    el("hk-alg").textContent = req.algorithm;
    el("hk-detail").textContent = req.fingerprint;
    el<HTMLDivElement>("hk-changed").hidden = !req.changed;
    hostkeyDialog.classList.toggle("changed", req.changed);

    const accept = el<HTMLButtonElement>("hk-accept");
    const reject = el<HTMLButtonElement>("hk-reject");
    accept.classList.toggle("primary", !req.changed);
    const answer = async (ok: boolean) => {
      accept.onclick = null;
      reject.onclick = null;
      hostkeyDialog.close();
      await api?.respondHostKey(req.id, ok);
      resolve();
    };
    accept.onclick = () => void answer(true);
    reject.onclick = () => void answer(false);
    hostkeyDialog.showModal();
    (req.changed ? reject : accept).focus();
  });
}

function promptKbd(data: Record<string, unknown>): Promise<void> {
  return new Promise((resolve) => {
    const id = String(data.id ?? "");
    el("kbd-title").textContent = String(data.name || "身份验证（2FA）");
    el("kbd-instructions").textContent = String(data.instructions || data.instruction || "");
    const wrap = el("kbd-prompts");
    wrap.replaceChildren();
    const prompts = Array.isArray(data.prompts) ? (data.prompts as Array<{ prompt?: string; echo?: boolean }>) : [];
    const inputs: HTMLInputElement[] = [];
    prompts.forEach((item, index) => {
      const field = document.createElement("div");
      field.className = "field";
      const label = document.createElement("label");
      label.textContent = item.prompt || `输入 ${index + 1}`;
      const input = document.createElement("input");
      input.type = item.echo === false ? "password" : "text";
      input.autocomplete = "off";
      field.append(label, input);
      wrap.appendChild(field);
      inputs.push(input);
    });

    const done = async (responses: string[] | null) => {
      kbdDialog.close();
      await api?.respondKbd(id, responses ?? []);
      resolve();
    };
    el("kbd-submit").onclick = () => void done(inputs.map((i) => i.value));
    el("kbd-cancel").onclick = () => void done(null);
    kbdDialog.oncancel = (e) => {
      e.preventDefault();
      void done(null);
    };
    kbdDialog.showModal();
    inputs[0]?.focus();
  });
}

function promptPass(data: Record<string, unknown>): Promise<void> {
  const id = String(data.id ?? "");
  if (silentAuth) {
    return api ? api.respondPassphrase(id, null) : Promise.resolve();
  }
  return new Promise((resolve) => {
    el("pass-prompt").textContent = String(data.prompt || "请输入私钥口令");
    const input = el<HTMLInputElement>("pass-input");
    const remember = el<HTMLInputElement>("pass-remember");
    input.value = "";
    remember.checked = true;
    el("pass-remember-row").style.display = currentPromptTargetProfileId ? "" : "none";
    let rememberWanted = true;
    const done = async (value: string | null) => {
      passDialog.close();
      rememberWanted = remember.checked;
      await api?.respondPassphrase(id, value);
      if (value && rememberWanted && currentPromptTargetProfileId && api) {
        // 先暂存内存口令（供后续重连使用），连接真正建立后再落盘持久化
        lastPromptPassphrase = { profileId: currentPromptTargetProfileId, passphrase: value };
      }
      currentPromptTargetProfileId = null;
      resolve();
    };
    el("pass-ok").onclick = () => void done(input.value || null);
    el("pass-cancel").onclick = () => void done(null);
    passDialog.oncancel = (e) => {
      e.preventDefault();
      void done(null);
    };
    passDialog.showModal();
    input.focus();
  });
}

// ---------- 已保存连接列表与表单 ----------

async function refreshSaved(): Promise<void> {
  if (!api) return;
  savedProfiles = await api.listConnections();
  renderConnections();
}

function renderConnections(): void {
  const query = filterEl.value.trim().toLowerCase();
  const list = savedProfiles.filter((profile) => {
    if (!query) return true;
    return `${profile.name} ${profile.host} ${profile.username} ${profile.group ?? ""} ${profile.countryCode ?? ""} ${(profile.tags ?? []).join(" ")}`.toLowerCase().includes(query);
  });

  connListEl.replaceChildren();
  if (!savedProfiles.length) {
    const empty = document.createElement("div");
    empty.className = "conn-empty";
    empty.textContent = "还没有保存的连接。新建时勾选保存，就会出现在这里。";
    connListEl.appendChild(empty);
    return;
  }
  if (!list.length) {
    const empty = document.createElement("div");
    empty.className = "conn-empty";
    empty.textContent = "没有匹配的连接。";
    connListEl.appendChild(empty);
    return;
  }

  const groups = new Map<string, StoredProfileSummary[]>();
  for (const profile of list) {
    const g = profile.group?.trim() || "";
    const arr = groups.get(g) ?? [];
    arr.push(profile);
    groups.set(g, arr);
  }
  const groupNames = [...groups.keys()].sort((a, b) => {
    if (!a) return 1;
    if (!b) return -1;
    return a.localeCompare(b, "zh-CN");
  });

  const appendProfileItem = (profile: StoredProfileSummary): HTMLDivElement => {
    const item = document.createElement("div");
    item.className = "conn-item";
    item.title = "单击切换到该连接的标签页；右键可在新标签页打开";

    const body = document.createElement("div");
    body.className = "conn-body";

    const name = document.createElement("div");
    name.className = "conn-name";
    name.textContent = `${profile.countryCode ? flagEmoji(profile.countryCode) + " " : ""}${profile.name}${profile.envLevel === "prod" ? " 🔴PROD" : ""}`;

    const meta = document.createElement("div");
    meta.className = "conn-meta";
    meta.textContent = targetLabel(profile) + (profile.tags?.length ? ` · #${profile.tags.join(" #")}` : "");
    body.append(name, meta);

    const actions = document.createElement("div");
    actions.className = "conn-actions";

    const sftpBtn = document.createElement("button");
    sftpBtn.type = "button";
    sftpBtn.className = "conn-action";
    sftpBtn.title = "连接并打开 SFTP";
    sftpBtn.textContent = "⇅";
    sftpBtn.onclick = (event) => {
      event.stopPropagation();
      void connectSaved(profile, true);
    };

    const edit = document.createElement("button");
    edit.type = "button";
    edit.className = "conn-action";
    edit.title = "编辑";
    edit.textContent = "✎";
    edit.onclick = (event) => {
      event.stopPropagation();
      void openDialog(profile);
    };

    const del = document.createElement("button");
    del.type = "button";
    del.className = "conn-action";
    del.title = "删除";
    del.textContent = "×";
    del.onclick = (event) => {
      event.stopPropagation();
      if (!api) return;
      void api.deleteConnection(profile.id ?? profile.name).then(refreshSaved);
    };

    actions.append(sftpBtn, edit, del);
    item.append(body, actions);
    item.onclick = (ev) => void connectSaved(profile, false, ev.ctrlKey || ev.metaKey);
    item.oncontextmenu = (ev) => {
      ev.preventDefault();
      showConnMenu(ev.clientX, ev.clientY, profile);
    };
    return item;
  };

  for (const g of groupNames) {
    const items = groups.get(g)!;
    if (!g) {
      items.forEach((p) => connListEl.appendChild(appendProfileItem(p)));
      continue;
    }
    const expanded = Boolean(query) || !collapsedGroups.has(g);
    const header = document.createElement("button");
    header.type = "button";
    header.className = "conn-group-head";
    header.dataset.group = g;
    header.setAttribute("aria-expanded", String(expanded));
    header.textContent = `${expanded ? "▾" : "▸"} ${g} (${items.length})`;
    header.onclick = () => {
      if (collapsedGroups.has(g)) collapsedGroups.delete(g);
      else collapsedGroups.add(g);
      try {
        localStorage.setItem("rusterm.collapsedGroups", JSON.stringify([...collapsedGroups]));
      } catch {
        // ignore
      }
      renderConnections();
    };
    connListEl.appendChild(header);
    if (expanded) items.forEach((p) => connListEl.appendChild(appendProfileItem(p)));
  }
}

function setAuthKind(kind: AuthKind): void {
  authKind = kind;
  for (const btn of authKindEl.querySelectorAll("button")) {
    btn.classList.toggle("active", btn.dataset.value === kind);
  }
  el("auth-password").hidden = kind !== "password";
  el("auth-key").hidden = kind !== "key";
}

async function refreshKeySelect(selectedId?: string): Promise<void> {
  const keys = api ? await api.listKeys().catch(() => []) : [];
  formKeysLoaded = true;
  f.keySelect.replaceChildren();
  const placeholder = document.createElement("option");
  placeholder.value = "";
  placeholder.textContent = keys.length ? "— 请选择密钥库中的私钥 —" : "— 密钥库为空，请点击「导入…」 —";
  f.keySelect.appendChild(placeholder);
  for (const k of keys) {
    const opt = document.createElement("option");
    opt.value = k.id;
    opt.textContent = `${k.name}（${k.algorithm}${k.encrypted ? "·加密" : ""}）`;
    f.keySelect.appendChild(opt);
  }
  if (selectedId && keys.some((k) => k.id === selectedId)) {
    f.keySelect.value = selectedId;
  } else {
    f.keySelect.value = "";
  }
}

function resetForm(): void {
  editingProfileId = null;
  f.name.value = "";
  f.host.value = "";
  f.port.value = "";
  f.username.value = "";
  f.secret.value = "";
  f.keySelect.value = "";
  f.secretCred.value = "";
  f.ppCred.value = "";
  f.passphrase.value = "";
  f.proxyJump.value = "";
  f.group.value = "";
  f.country.value = "";
  f.tags.value = "";
  f.envLevel.value = "";
  f.startupCommand.value = "";
  f.tmuxMode.value = "off";
  f.tmuxSession.value = "";
  f.tmuxMouse.checked = true;
  f.save.checked = false;
  f.hint.textContent = "";
  setAuthKind("password");
}

function fillForm(profile: ConnectionProfile): void {
  f.name.value = profile.name;
  f.host.value = profile.host;
  f.port.value = profile.port ? String(profile.port) : "";
  f.username.value = profile.username ?? "";
  f.keySelect.value = profile.privateKeyId ?? "";
  f.secretCred.value = profile.secretId ?? "";
  f.ppCred.value = profile.passphraseId ?? "";
  f.secret.value = "";
  f.passphrase.value = "";
  f.proxyJump.value = profile.proxyJump ?? "";
  f.group.value = profile.group ?? "";
  f.country.value = profile.countryCode ?? "";
  f.tags.value = (profile.tags ?? []).join(",");
  f.envLevel.value = profile.envLevel ?? "";
  f.startupCommand.value = profile.startupCommand ?? "";
  f.tmuxMode.value = profile.tmuxMode ?? "off";
  f.tmuxSession.value = profile.tmuxSession ?? "";
  f.tmuxMouse.checked = profile.tmuxMouse !== false;
  f.save.checked = true;
  setAuthKind(profile.authKind);
}

async function refreshCredSelects(): Promise<void> {
  if (!api) return;
  try {
    const list = await api.listSharedCredentials();
    const fill = (sel: HTMLSelectElement, kind: "password" | "passphrase", emptyText: string, keep: string) => {
      sel.replaceChildren();
      const o0 = document.createElement("option");
      o0.value = "";
      o0.textContent = emptyText;
      sel.appendChild(o0);
      for (const c of list.filter((x) => x.kind === kind)) {
        const o = document.createElement("option");
        o.value = c.id;
        o.textContent = c.name;
        sel.appendChild(o);
      }
      if (keep && list.some((c) => c.id === keep)) sel.value = keep;
    };
    fill(f.secretCred, "password", "— 绑定共享密码凭据（可选）—", f.secretCred.value);
    fill(f.ppCred, "passphrase", "— 绑定共享私钥口令凭据（可选）—", f.ppCred.value);
  } catch {}
}

async function openDialog(profile?: ConnectionProfile): Promise<void> {
  resetForm();
  await refreshKeySelect(profile?.privateKeyId);
  await refreshCredSelects();
  if (profile) {
    editingProfileId = profile.id ?? null;
    fillForm(profile);
    f.secretCred.value = profile.secretId ?? "";
    f.ppCred.value = profile.passphraseId ?? "";
    const missing = Boolean((profile as { keyMissing?: boolean }).keyMissing);
    if (missing || (profile.privateKeyPath && !profile.privateKeyId)) {
      f.hint.textContent = missing
        ? "原私钥文件已不存在，请从密钥库选择或点击「导入…」重新导入。"
        : `未绑定密钥库（旧路径：${profile.privateKeyPath}），建议从密钥库选择或导入。`;
    } else {
      f.hint.textContent = "已载入保存的连接；口令留空则使用已加密保存的凭据。";
    }
  }
  el("connect-dialog-title").textContent = profile ? `编辑连接：${profile.name}` : "新建 SSH 连接";
  connectDialog.showModal();
  if (!profile) f.host.focus();
  else if (profile.authKind === "password") f.secret.focus();
  else if (profile.authKind === "key") f.keySelect.focus();
  else f.host.focus();
}

function findExistingTabForProfile(profile: ConnectionProfile): TabState | undefined {
  const port = profile.port ?? 22;
  const matches = [...tabs.values()].filter((t) => {
    if (profile.id) return t.profile.id === profile.id;
    return t.profile.host === profile.host && (t.profile.port ?? 22) === port && (t.profile.username ?? "") === (profile.username ?? "");
  });
  if (matches.length === 0) return undefined;
  // 优先挑有存活窗格的标签；都已断开则取第一个在原标签重连
  return (
    matches.find((t) => collectLeaves(t.layout).some((sid) => {
      const s = sessions.get(sid)?.state;
      return s === "open" || s === "connecting";
    })) ?? matches[0]
  );
}

async function connectSaved(profile: ConnectionProfile, openSftp: boolean, forceNewTab = false): Promise<void> {
  if (!forceNewTab) {
    const existing = findExistingTabForProfile(profile);
    if (existing) {
      activateTab(existing.id);
      const liveSid = collectLeaves(existing.layout).find((sid) => {
        const s = sessions.get(sid)?.state;
        return s === "open" || s === "connecting";
      });
      if (liveSid) {
        activatePane(liveSid);
        if (openSftp && existing.connectionId) {
          selectToolPanel("sftp");
          await sftpPanel.ensureForConnection(existing.connectionId, existing.profile);
        }
      } else {
        const sid = existing.activePaneId || collectLeaves(existing.layout)[0];
        const view = sid ? sessions.get(sid) : undefined;
        if (view) await reconnect(view);
        if (openSftp && existing.connectionId) {
          selectToolPanel("sftp");
          await sftpPanel.ensureForConnection(existing.connectionId, existing.profile);
        }
      }
      return;
    }
  }
  await openTabWithProfile(profile, { newTab: true, openSftp, profileId: profile.id });
}

function showConnMenu(x: number, y: number, profile: StoredProfileSummary): void {
  const old = document.getElementById("conn-menu");
  if (old) old.remove();
  const menu = document.createElement("div");
  menu.id = "conn-menu";
  menu.className = "ctx-menu";
  const addItem = (label: string, fn: () => void) => {
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = label;
    b.onclick = () => { menu.remove(); fn(); };
    menu.appendChild(b);
  };
  addItem("打开（复用已有标签页）", () => void connectSaved(profile, false));
  addItem("在新标签页打开", () => void connectSaved(profile, false, true));
  addItem("在新标签页打开并显示 SFTP", () => void connectSaved(profile, true, true));
  addItem("编辑连接…", () => void openDialog(profile));
  document.body.appendChild(menu);
  const pad = 8;
  menu.style.left = `${Math.max(pad, Math.min(x, window.innerWidth - menu.offsetWidth - pad))}px`;
  menu.style.top = `${Math.max(pad, Math.min(y, window.innerHeight - menu.offsetHeight - pad))}px`;
  const close = (ev: MouseEvent) => {
    if (!menu.contains(ev.target as Node)) {
      menu.remove();
      document.removeEventListener("mousedown", close, true);
    }
  };
  setTimeout(() => document.addEventListener("mousedown", close, true), 0);
}

async function submitConnect(): Promise<void> {
  const profile: ConnectionProfile = {
    name: f.name.value.trim() || `${f.username.value ? f.username.value + "@" : ""}${f.host.value.trim()}`,
    host: f.host.value.trim(),
    port: f.port.value.trim() ? Number(f.port.value) : undefined,
    username: f.username.value.trim() || undefined,
    authKind,
    privateKeyId: f.keySelect.value || undefined,
    ...(f.secretCred.value ? { secretId: f.secretCred.value } : {}),
    ...(f.ppCred.value ? { passphraseId: f.ppCred.value } : {}),
    privateKeyPath: undefined,
    proxyJump: f.proxyJump.value.trim() || undefined,
    group: f.group.value.trim() || undefined,
    countryCode: f.country.value || undefined,
    tags: [...new Set(f.tags.value.split(",").map((t) => t.trim()).filter(Boolean))].slice(0, 8),
    envLevel: (f.envLevel.value as "prod" | "staging" | "dev") || undefined,
    startupCommand: f.startupCommand.value.trim() || undefined,
    tmuxMode: f.tmuxMode.value as "off" | "auto" | "create",
    tmuxSession: f.tmuxSession.value.trim() || undefined,
    tmuxMouse: f.tmuxMouse.checked,
  };
  if (editingProfileId) {
    profile.id = editingProfileId;
    const prev = savedProfiles.find((p) => p.id === editingProfileId);
    if (prev?.tunnels) profile.tunnels = prev.tunnels;
  }
  if (!profile.host) {
    f.hint.textContent = "主机必填（可填 IP 或 ssh config 别名）";
    return;
  }
  const rawTmuxSession = f.tmuxSession.value.trim();
  if (rawTmuxSession && !/^[A-Za-z0-9_.-]{1,64}$/.test(rawTmuxSession)) {
    f.hint.textContent = "tmux 会话名只能包含字母、数字、_、-、.（1–64 字符）";
    return;
  }
  profile.tmuxSession = rawTmuxSession || undefined;
  if (profile.authKind === "key" && !profile.privateKeyId) {
    f.hint.textContent = "请从密钥库选择私钥，或点击「导入…」导入私钥";
    return;
  }

  const secret = profile.authKind === "password" && !profile.secretId ? f.secret.value : "";
  const pass = profile.authKind === "key" && !profile.passphraseId ? f.passphrase.value : "";

  let profileId: string | undefined = profile.id;
  if (f.save.checked && api) {
    const res = await api.saveConnection(profile, secret || null);
    if (!res.ok) {
      f.hint.textContent = res.error ?? "保存失败";
      return;
    }
    if (res.id) {
      profile.id = res.id;
      profileId = res.id;
    }
    // 编辑时留空表示保持原私钥口令不变，不覆盖已加密口令
    if (pass) await api.savePassphrase(profile.id!, pass);
    await refreshSaved();
  }

  connectDialog.close();
  // 有共享凭据引用时走主进程按引用解析；有内联输入则显式传入
  if (profileId && !secret && !pass) {
    await openTabWithProfile(profile, { newTab: true, profileId });
  } else {
    await openTabWithProfile(profile, { newTab: true, profileId, secret: secret || undefined, passphrase: pass || undefined });
  }
}

function bindViewCallbacks(view: SessionView): void {
  view.onRetry = () => void reconnect(view);
  view.onCloseRequest = () => void closeSession(view.id);
  view.onActivate = () => {
    const tab = findTabBySession(view.id);
    if (tab) {
      tab.activePaneId = view.id;
      if (activeTabId !== tab.id) activateTab(tab.id);
      else renderTabsAndPanes();
    }
  };
  view.onBroadcastInput = (src, data) => handleBroadcastFromView(src, data);
  view.onCwdChange = (p) => {
    const tab = findTabBySession(view.id);
    if (tab?.connectionId) sftpPanel?.syncCwdForConnection(tab.connectionId, p);
  };
  view.onOscTitle = () => {
    const tab = findTabBySession(view.id);
    if (tab && tab.id === activeTabId) renderTabs();
    renderPaneTitle(view.id);
  };
}

function renderPaneTitle(sessionId: string): void {
  for (const tab of tabs.values()) {
    const root = tabsHostEl.querySelector<HTMLElement>(`.tab-panes[data-tab-id="${tab.id}"]`);
    const leaf = root?.querySelector<HTMLElement>(`.pane-leaf[data-pane-session="${sessionId}"]`);
    const titleEl = leaf?.querySelector<HTMLElement>(".pane-title");
    if (titleEl) titleEl.textContent = sessions.get(sessionId)?.title ?? sessionId;
  }
}

async function openTabWithProfile(
  profile: ConnectionProfile,
  opts: { newTab?: boolean; openSftp?: boolean; profileId?: string; secret?: string; passphrase?: string } = {},
): Promise<void> {
  const bridge = api;
  if (!bridge) return;

  const id = `s${++seq}`;
  const view = new SessionView(id, profile, bridge, document.createElement("div"), settings);
  view.el.remove();
  bindViewCallbacks(view);
  sessions.set(id, view);

  let tab: TabState;
  if (activeTabId && !opts.newTab) {
    tab = tabs.get(activeTabId)!;
  } else {
    const tabId = `t${++tabSeq}`;
    tab = { id: tabId, profile, connectionId: null, layout: { type: "leaf", sessionId: id }, activePaneId: id };
    tabs.set(tabId, tab);
    activeTabId = tabId;
  }

  const secret = opts.secret ?? "";
  const passphrase = opts.passphrase ?? "";
  if (secret || passphrase) transientFormSecrets.set(tab.id, { secret, passphrase });

  renderTabsAndPanes();
  syncPanelsToActive();
  setSessionStatus(`正在连接 ${targetLabel(profile)} ...`);
  await new Promise((r) => requestAnimationFrame(r));
  view.fitNow();

  const targetPromptProfileId = opts.profileId ?? (isSavedProfile(profile) ? profile.id : null);
  if (targetPromptProfileId) currentPromptTargetProfileId = targetPromptProfileId;
  try {
    const cid = await openConnectionForTab(bridge, tab, {
      ...(opts.profileId ? { profileId: opts.profileId } : { profile }),
      secret,
      passphrase,
    });
    currentPromptTargetProfileId = null;
    if (lastPromptPassphrase && lastPromptPassphrase.profileId === targetPromptProfileId) {
      await bridge.savePassphrase(lastPromptPassphrase.profileId, lastPromptPassphrase.passphrase);
      lastPromptPassphrase = null;
    }
    await openPtyOnView(bridge, view, cid);
    await tunnelPanel.replayProfileTunnels(cid, profile);
    if (opts.openSftp) {
      selectToolPanel("sftp");
      await sftpPanel.ensureForConnection(cid, profile);
    }
  } catch (err) {
    view.fail(String(err));
    setSessionStatus(`${profile.name} 连接失败: ${String(err)}`);
  }
  renderTabs();
  schedulePersist();
}

function activateTab(tabId: string): void {
  const tab = tabs.get(tabId);
  if (!tab) return;
  activeTabId = tabId;
  if (!containsSession(tab.layout, tab.activePaneId)) {
    tab.activePaneId = collectLeaves(tab.layout)[0] ?? tab.activePaneId;
  }
  renderTabsAndPanes();
  sessions.get(tab.activePaneId)?.focus();
  syncPanelsToActive();
  schedulePersist();
}

function activatePane(sessionId: string): void {
  const tab = findTabBySession(sessionId);
  if (!tab) return;
  tab.activePaneId = sessionId;
  if (activeTabId !== tab.id) {
    activateTab(tab.id);
    return;
  }
  // 原地切换焦点态，不重建终端容器，否则浏览器先聚焦的 textarea 会被卸载导致键盘输入丢失
  const root = tabsHostEl.querySelector<HTMLElement>(`.tab-panes[data-tab-id="${tab.id}"]`);
  root?.querySelectorAll<HTMLElement>(".pane-leaf").forEach((leaf) => {
    leaf.classList.toggle("focused", leaf.dataset.paneSession === sessionId);
  });
  renderTabs();
  sessions.get(sessionId)?.focus();
  syncPanelsToActive();
  schedulePersist();
}

function syncPanelsToActive(): void {
  const view = activeSessionView();
  const tab = activeTab();
  const isOpen = view?.state === "open";
  statsPanel.setActiveConnection(tab?.connectionId ?? null, view?.profile.name || tab?.profile.name, isOpen);
  tunnelPanel.refreshSessionOptions();
  sftpPanel.notifyActiveConnection(tab?.connectionId ?? null, tab?.profile);
  historyPanel?.setActiveConnection(view?.profile ?? tab?.profile);
  el("btn-split-row").toggleAttribute("disabled", !view);
  el("btn-split-col").toggleAttribute("disabled", !view);
  el("btn-search").toggleAttribute("disabled", !view);
  refreshSizeStatus();
}

function renderTabsAndPanes(): void {
  renderTabs();
  tabsHostEl.querySelectorAll(".tab-panes").forEach((node) => {
    if ((node as HTMLElement).dataset.tabId !== activeTabId) node.remove();
  });

  const tab = activeTab();
  emptyEl.hidden = Boolean(tab);
  tabsHostEl.hidden = !tab;
  if (!tab) {
    sessions.forEach((v) => v.hide());
    return;
  }

  const tabIds = collectLeaves(tab.layout);
  sessions.forEach((view, key) => {
    if (!tabIds.includes(key)) view.hide();
  });

  let root = tabsHostEl.querySelector<HTMLDivElement>(`.tab-panes[data-tab-id="${tab.id}"]`);
  if (!root) {
    root = document.createElement("div");
    root.className = "tab-panes";
    root.dataset.tabId = tab.id;
    tabsHostEl.appendChild(root);
  } else {
    root.replaceChildren();
  }

  const layoutEl = renderLayout(tab.layout, {
    focusedId: tab.activePaneId,
    labelFor: (sid) => {
      const v = sessions.get(sid);
      return {
        title: v?.title || sid,
        subtitle: v ? targetLabel(v.profile) : sid,
        state: v?.state ?? "connecting",
      };
    },
    mountView: (sid, body) => {
      const v = sessions.get(sid);
      if (!v) return;
      body.appendChild(v.el);
      v.show();
    },
    onActivate: (sid) => {
      if (tab.activePaneId !== sid) activatePane(sid);
    },
    onClosePane: (sid) => void closeSession(sid),
    onSplit: (sid, dir) => void splitSession(sid, dir),
    onRatioChange: (_node, _ratio) => {
      schedulePersist();
    },
    onResizeFit: () => {
      tabIds.forEach((sid) => sessions.get(sid)?.fitNow());
      refreshSizeStatus();
    },
  });
  root.appendChild(layoutEl);
  requestAnimationFrame(() => {
    tabIds.forEach((sid) => sessions.get(sid)?.fitNow());
  });
}

/** 原地同步窗格标题的状态类，避免重挂载 xterm 容器 */
function syncPaneTitles(): void {
  for (const tab of tabs.values()) {
    const root = tabsHostEl.querySelector<HTMLElement>(`.tab-panes[data-tab-id="${tab.id}"]`);
    if (!root) continue;
    root.querySelectorAll<HTMLElement>(".pane-leaf").forEach((leaf) => {
      const v = sessions.get(leaf.dataset.paneSession ?? "");
      if (!v) return;
      const title = leaf.querySelector<HTMLElement>(".pane-title");
      if (title) title.className = `pane-title state-${v.state}`;
    });
  }
}

function renderTabs(): void {
  tabsEl.replaceChildren();
  for (const [id, tab] of tabs) {
    const leaves = collectLeaves(tab.layout);
    const states = leaves.map((sid) => sessions.get(sid)?.state ?? "connecting");
    const state = states.includes("connecting")
      ? "connecting"
      : states.every((s) => s === "closed")
        ? "closed"
        : "open";

    const tabEl = document.createElement("div");
    tabEl.className = `tab ${state}${id === activeTabId ? " active" : ""}`;
    tabEl.dataset.tabId = id;
    tabEl.setAttribute("role", "tab");
    tabEl.draggable = true;
    tabEl.ondragstart = (ev) => {
      draggedTabId = id;
      ev.dataTransfer?.setData("text/plain", id);
      if (ev.dataTransfer) ev.dataTransfer.effectAllowed = "move";
    };
    tabEl.ondragend = () => {
      draggedTabId = null;
      tabsEl.querySelectorAll(".tab.drag-over, .tab.dragging").forEach((n) => n.classList.remove("drag-over", "dragging"));
    };
    tabEl.ondragover = (ev) => {
      if (!draggedTabId || draggedTabId === id) return;
      ev.preventDefault();
      if (ev.dataTransfer) ev.dataTransfer.dropEffect = "move";
      tabEl.classList.add("drag-over");
    };
    tabEl.ondragleave = () => tabEl.classList.remove("drag-over");
    tabEl.ondrop = (ev) => {
      ev.preventDefault();
      tabEl.classList.remove("drag-over");
      const fromId = draggedTabId || ev.dataTransfer?.getData("text/plain") || "";
      if (fromId && fromId !== id) reorderTabs(fromId, id);
    };

    const dot = document.createElement("span");
    dot.className = "tab-dot";

    const label = document.createElement("span");
    label.className = "tab-label";
    const activeTitle = sessions.get(tab.activePaneId)?.title || tab.profile.name;
    const suffix = state === "connecting" ? " …" : state === "closed" ? " · 已结束" : leaves.length > 1 ? ` ×${leaves.length}` : "";
    label.textContent = `${activeTitle}${suffix}`;

    const close = document.createElement("button");
    close.className = "tab-close";
    close.type = "button";
    close.textContent = "×";
    close.title = "关闭标签页";
    close.onclick = (event) => {
      event.stopPropagation();
      void closeTab(id);
    };

    tabEl.onclick = () => activateTab(id);
    tabEl.append(dot, label, close);
    tabsEl.appendChild(tabEl);
  }
}

function reorderTabs(fromId: string, toId: string): void {
  const list = [...tabs.entries()];
  const fromIdx = list.findIndex(([k]) => k === fromId);
  const toIdx = list.findIndex(([k]) => k === toId);
  if (fromIdx < 0 || toIdx < 0 || fromIdx === toIdx) return;
  const [moved] = list.splice(fromIdx, 1);
  list.splice(toIdx, 0, moved!);
  tabs.clear();
  for (const [k, v] of list) tabs.set(k, v);
  renderTabs();
  schedulePersist();
}

/** 按几何矩形寻找方向上的相邻窗格：主投影必须重叠，次投影最近者胜出 */
function findNeighborPane(currentId: string, dir: "left" | "right" | "up" | "down"): string | null {
  const root = tabsHostEl.querySelector<HTMLElement>(`.tab-panes[data-tab-id="${activeTabId}"]`);
  const curEl = root?.querySelector<HTMLElement>(`.pane-leaf[data-pane-session="${currentId}"]`);
  if (!root || !curEl) return null;
  const cur = curEl.getBoundingClientRect();
  const cx = cur.left + cur.width / 2;
  const cy = cur.top + cur.height / 2;
  let best: string | null = null;
  let bestScore = Infinity;
  for (const leaf of root.querySelectorAll<HTMLElement>(".pane-leaf")) {
    const sid = leaf.dataset.paneSession || "";
    if (sid === currentId) continue;
    const r = leaf.getBoundingClientRect();
    const ox = Math.max(0, Math.min(cur.right, r.right) - Math.max(cur.left, r.left));
    const oy = Math.max(0, Math.min(cur.bottom, r.bottom) - Math.max(cur.top, r.top));
    const rx = r.left + r.width / 2;
    const ry = r.top + r.height / 2;
    let primary = 0;
    let overlap = 0;
    let cross = 0;
    if (dir === "left") {
      primary = cur.left - r.right;
      overlap = oy;
      cross = Math.abs(ry - cy);
    } else if (dir === "right") {
      primary = r.left - cur.right;
      overlap = oy;
      cross = Math.abs(ry - cy);
    } else if (dir === "up") {
      primary = cur.top - r.bottom;
      overlap = ox;
      cross = Math.abs(rx - cx);
    } else {
      primary = r.top - cur.bottom;
      overlap = ox;
      cross = Math.abs(rx - cx);
    }
    if (primary < -2 || overlap <= 1) continue;
    const score = Math.max(0, primary) * 10 + cross;
    if (score < bestScore) {
      bestScore = score;
      best = sid;
    }
  }
  return best;
}

function navigatePane(dir: "left" | "right" | "up" | "down"): void {
  const cur = activeSessionId();
  if (!cur) return;
  const next = findNeighborPane(cur, dir);
  if (next) activatePane(next);
}

/** 分屏「复制连接」：在同一个标签的 Connection 上直接再开一个 PTY，不重新登录 */
async function splitSession(sessionId: string, dir: "row" | "col"): Promise<void> {
  const tab = findTabBySession(sessionId);
  const source = sessions.get(sessionId);
  if (!tab || !source || !api) return;
  if (!tab.connectionId) {
    // 原标签尚未建立连接（例如重连失败）：走完整重连流程
    await reconnect(source, dir);
    return;
  }

  const id = `s${++seq}`;
  const view = new SessionView(id, source.profile, api, document.createElement("div"), settings);
  view.el.remove();
  bindViewCallbacks(view);
  sessions.set(id, view);

  tab.layout = splitLeaf(tab.layout, sessionId, dir, id);
  tab.activePaneId = id;
  renderTabsAndPanes();
  syncPanelsToActive();
  await new Promise((r) => requestAnimationFrame(r));
  await openPtyOnView(api, view, tab.connectionId);
  schedulePersist();
}

async function reconnect(view: SessionView, splitDir?: "row" | "col"): Promise<void> {
  if (!api) return;
  const tab = findTabBySession(view.id);
  if (!tab) return;

  // 若标签 Connection 尚在且只是单个 PTY 退出：仅补开该窗格的 PTY
  if (tab.connectionId && !splitDir) {
    view.prepareEngineRestart("正在重新连接…");
    view.state = "connecting";
    const ok = await openPtyOnView(api, view, tab.connectionId);
    if (ok) {
      renderTabsAndPanes();
      syncPanelsToActive();
      return;
    }
  }

  const secret = transientFormSecrets.get(tab.id)?.secret ?? "";
  const pass = transientFormSecrets.get(tab.id)?.passphrase ?? "";
  const profileId = isSavedProfile(tab.profile) ? tab.profile.id : undefined;
  if (tab.profile.authKind === "password" && !profileId && !secret) {
    view.awaitCredentials();
    await openDialog(tab.profile);
    f.hint.textContent = "请输入口令后连接。";
    return;
  }
  if (profileId) currentPromptTargetProfileId = profileId;
  try {
    const cid = await openConnectionForTab(api, tab, {
      ...(profileId ? { profileId } : { profile: tab.profile, secret, passphrase: pass }),
    });
    currentPromptTargetProfileId = null;
    if (lastPromptPassphrase && lastPromptPassphrase.profileId === profileId) {
      await api.savePassphrase(lastPromptPassphrase.profileId, lastPromptPassphrase.passphrase);
      lastPromptPassphrase = null;
    }
    view.prepareEngineRestart("正在重新连接…");
    await openPtyOnView(api, view, cid);
    if (splitDir) {
      // 用户请求在新分屏重连：直接再开一个分屏
      await splitSession(view.id, splitDir);
    }
  } catch (err) {
    view.fail(String(err));
  }
  renderTabsAndPanes();
  syncPanelsToActive();
}

/** 关闭单个窗格：只关该 PTY，不动同 Connection 的其它 PTY / SFTP / 隧道 */
async function closeSession(id: string, notifyEngine = true): Promise<void> {
  const view = sessions.get(id);
  if (!view) return;
  const owner = findTabBySession(id);
  if (owner && !removeLeaf(owner.layout, id)) {
    // 标签最后一个窗格：统一走 closeTab 的确认与 Connection 清理（含 SFTP / 隧道）
    await closeTab(owner.id);
    return;
  }
  if (notifyEngine && view.state !== "closed") void api?.ptyClose(id).catch(() => undefined);
  view.dispose();
  sessions.delete(id);

  if (owner) {
    const nextLayout = removeLeaf(owner.layout, id);
    if (nextLayout) {
      owner.layout = nextLayout;
      if (owner.activePaneId === id) owner.activePaneId = collectLeaves(nextLayout)[0] ?? "";
    }
  }
  if (activeTabId && !tabs.has(activeTabId)) {
    activeTabId = [...tabs.keys()].at(-1) ?? null;
  }
  renderTabsAndPanes();
  syncPanelsToActive();
  if (!activeTabId) setSessionStatus("");
  schedulePersist();
}

async function closeTab(tabId: string): Promise<void> {
  const tab = tabs.get(tabId);
  if (!tab || !api) return;
  // 若该 Connection 上仍有 SFTP 或自动隧道，关闭标签前提示确认
  const hasSftp = sftpPanel.hasForConnection(tab.connectionId ?? "");
  const hasTunnels = tunnelPanel.hasAutoTunnels(tab.profile) || tunnelPanel.hasTunnelsOnConnection(tab.connectionId ?? "");
  if ((hasSftp || hasTunnels) && !silentAuth) {
    const ok = await confirmDialog(
      "关闭标签连接",
      "该连接上仍关联 SFTP 会话或已配置的隧道，关闭标签会断开整条 SSH Connection，是否继续？",
      "关闭连接",
    );
    if (!ok) return;
  }
  // 直接清理本标签所有 PTY，避免再进入 closeSession 的“最后一格关标签”逻辑
  for (const sid of collectLeaves(tab.layout)) {
    const view = sessions.get(sid);
    if (!view) continue;
    if (view.state !== "closed") void api?.ptyClose(sid).catch(() => undefined);
    view.dispose();
    sessions.delete(sid);
  }
  if (tab.connectionId) {
    await sftpPanel.disconnectForConnection(tab.connectionId);
    await api.closeConnection(tab.connectionId).catch(() => undefined);
  }
  tabs.delete(tabId);
  const savedSecret = transientFormSecrets.get(tabId);
  if (savedSecret) {
    // 口令不随关闭栈持久化，但内存栈恢复同一标签时可直接重登
    closedTabStack.push({ profile: tab.profile, layout: tab.layout as WorkspaceLayout, activePaneId: tab.activePaneId, secrets: savedSecret });
  } else {
    closedTabStack.push({ profile: tab.profile, layout: tab.layout as WorkspaceLayout, activePaneId: tab.activePaneId });
  }
  while (closedTabStack.length > 10) closedTabStack.shift();
  transientFormSecrets.delete(tabId);
  if (activeTabId === tabId) {
    const keys = [...tabs.keys()];
    const idx = Math.max(0, [...tabs.keys()].length - 1);
    activeTabId = keys[idx] ?? null;
  }
  renderTabsAndPanes();
  syncPanelsToActive();
  schedulePersist();
}

/** Ctrl+Shift+T：恢复最近关闭的标签（内存栈最多 10 条），按原布局重登 */
async function restoreClosedTab(): Promise<void> {
  const entry = closedTabStack.pop();
  const bridge = api;
  if (!entry || !bridge) return;
  const profile = entry.profile;
  const idMap = new Map<string, string>();
  const createdViews: SessionView[] = [];
  for (const paneKey of layoutPaneKeys(entry.layout)) {
    const vid = `s${++seq}`;
    idMap.set(paneKey, vid);
    const view = new SessionView(vid, profile, bridge, document.createElement("div"), settings);
    view.el.remove();
    bindViewCallbacks(view);
    sessions.set(vid, view);
    createdViews.push(view);
  }
  const layout = remapLayout(entry.layout as LayoutNode, idMap);
  const leaves = collectLeaves(layout);
  const tabId = `t${++tabSeq}`;
  const activePaneId = idMap.get(entry.activePaneId) ?? leaves[0] ?? createdViews[0]!.id;
  const tab: TabState = { id: tabId, profile, connectionId: null, layout, activePaneId };
  tabs.set(tabId, tab);
  activeTabId = tabId;
  const sec = entry.secrets ?? transientFormSecrets.get(tabId);
  if (sec) transientFormSecrets.set(tabId, sec);
  renderTabsAndPanes();
  syncPanelsToActive();
  await new Promise((r) => requestAnimationFrame(r));
  createdViews.forEach((v) => v.fitNow());
  try {
    const profileId = isSavedProfile(profile) ? profile.id : undefined;
    const useVault = profileId && !sec;
    const cid = await openConnectionForTab(
      bridge,
      tab,
      useVault ? { profileId } : { profile, secret: sec?.secret, passphrase: sec?.passphrase },
    );
    for (const v of createdViews) {
      if (!sessions.has(v.id)) continue;
      await openPtyOnView(bridge, v, cid);
    }
    await tunnelPanel.replayProfileTunnels(cid, profile);
  } catch (err) {
    createdViews.forEach((v) => v.fail(String(err)));
    setSessionStatus(`${profile.name} 恢复失败: ${String(err)}`);
  }
  renderTabsAndPanes();
  schedulePersist();
}

// ---------- 主题与设置 ----------

function applySettingsToAll(): void {
  applyUiTheme(settings);
  sessions.forEach((v) => v.applySettings(settings));
  statsPanel.applySettings(settings);
  const modeLabel = settings.themeMode === "system" ? "跟随系统" : settings.themeMode === "dark" ? "深色" : "浅色";
  el("theme-badge").textContent = `${modeLabel} · ${settings.themeName}`;
}

function openSettingsWindow(section?: string): void {
  void api?.openSettingsWindow(section);
}

async function runUpdateCheck(): Promise<void> {
  if (!api) return;
  const res = await api.checkUpdates().catch(
    (err): import("./shared").UpdateCheckResult => ({
      ok: false,
      current: "",
      hasUpdate: false,
      error: String(err),
    }),
  );
  if (res.hasUpdate && res.url) {
    // 启动静默检查：有新版时弹非阻断确认框，无新版/失败完全不打扰
    void choiceDialog("发现新版本", `发现 RusTerm ${res.latest}（当前 ${res.current}）。\n是否前往 GitHub Release 查看？`, ["查看 Release", "稍后", "取消"], 1).then((choice) => {
      if (choice === 0 && res.url) void api?.openExternalUrl(res.url);
    });
  }
}

// ---------- 右侧工具栏与事件绑定 ----------

function selectToolPanel(name: string): void {
  if (rightSidebarEl.hidden) rightSidebarEl.hidden = false;
  for (const btn of document.querySelectorAll<HTMLButtonElement>(".tool-nav-btn")) {
    btn.classList.toggle("active", btn.dataset.panel === name);
  }
  for (const body of document.querySelectorAll<HTMLElement>(".tool-body")) {
    body.hidden = body.id !== `panel-${name}`;
  }
  if (name === "snippets") void refreshSnippetShortcuts();
  if (name === "history") void historyPanel?.refresh();
  if (name === "fleet") fleetPanel?.onShown();
  if (name === "sftp") {
    const tab = activeTab();
    const view = activeSessionView();
    if (tab?.connectionId && view?.state === "open") void sftpPanel.ensureForConnection(tab.connectionId, tab.profile);
  }
}

function hideTermMenu(): void {
  termMenu.hidden = true;
}

function showTermMenu(x: number, y: number): void {
  termMenu.hidden = false;
  const pad = 8;
  const left = Math.min(x, window.innerWidth - termMenu.offsetWidth - pad);
  const top = Math.min(y, window.innerHeight - termMenu.offsetHeight - pad);
  termMenu.style.left = `${Math.max(pad, left)}px`;
  termMenu.style.top = `${Math.max(pad, top)}px`;
}

authKindEl.onclick = (event) => {
  const btn = (event.target as HTMLElement).closest("button");
  if (!btn?.dataset.value) return;
  setAuthKind(btn.dataset.value as AuthKind);
};

filterEl.oninput = () => renderConnections();
el("f-gen-secret").onclick = () => {
  void (async () => {
    if (!api) return;
    f.secret.value = await api.generatePassword(20);
    f.secretCred.value = "";
    f.save.checked = true;
    f.hint.textContent = "已生成强随机密码并填入输入框，保存后将以共享凭据方式加密存储。";
  })();
};

el("connect-form").onsubmit = (event) => {
  event.preventDefault();
  void submitConnect();
};
el("f-cancel").onclick = () => {
  connectDialog.close();
  activeSessionView()?.focus();
};
el("empty-new").onclick = () => void openDialog();
el("empty-sftp").onclick = () => selectToolPanel("sftp");
el("tab-add").onclick = () => void openDialog();
el("sidebar-new").onclick = () => void openDialog();
el("btn-settings").onclick = () => openSettingsWindow();
el("foot-settings").onclick = () => openSettingsWindow();
el("f-pick-key").onclick = () => {
  if (!api) return;
  void (async () => {
    const passphrase = await inputDialog("导入私钥：若有私钥口令请先输入，无口令直接点「选择文件」", "", "选择文件", true);
    if (passphrase === null) return;
    const res = await api.importKeyFile(undefined, undefined, passphrase);
    if (!res.ok || !res.key) {
      if (res.error && res.error !== "已取消") f.hint.textContent = res.error;
      return;
    }
    await refreshKeySelect(res.key.id);
    if (passInputNeededHint()) f.passphrase.focus();
  })();
};

function passInputNeededHint(): boolean {
  // 导入后提示可填写口令（加密私钥可留空稍后弹窗输入并保存）
  const opt = f.keySelect.selectedOptions[0];
  const label = opt?.textContent || "";
  if (label.includes("·加密")) {
    f.hint.textContent = "已导入加密私钥：可在此填入口令，或留空在登录时输入并保存。";
    return true;
  }
  f.hint.textContent = "已选择密钥库中的私钥。";
  return false;
}

el("btn-split-row").onclick = () => {
  const id = activeSessionId();
  if (id) void splitSession(id, "row");
};
el("btn-split-col").onclick = () => {
  const id = activeSessionId();
  if (id) void splitSession(id, "col");
};
el("btn-search").onclick = () => activeSessionView()?.showSearch();
el("btn-right-sidebar").onclick = () => {
  rightSidebarEl.hidden = !rightSidebarEl.hidden;
  sessions.forEach((v) => v.fitNow());
};

for (const btn of document.querySelectorAll<HTMLButtonElement>(".tool-nav-btn")) {
  btn.onclick = () => selectToolPanel(btn.dataset.panel || "sftp");
}

document.getElementById("terminal-host")?.addEventListener("contextmenu", (event) => {
  const view = activeSessionView();
  if (!view || view.state !== "open") return;
  event.preventDefault();
  // tmux 鼠标透传期间右键交给终端（本地菜单/粘贴改由 Shift+右键或菜单入口触发）
  if (view.mouseTrackingActive && !event.shiftKey) return;
  if (view.rightClickPasteEnabled) {
    view.pasteClipboard();
    return;
  }
  showTermMenu(event.clientX, event.clientY);
});

termMenu.onclick = (event) => {
  const action = (event.target as HTMLElement).dataset.action;
  const view = activeSessionView();
  if (!view) return;
  if (action === "copy") view.copySelection();
  if (action === "paste") view.pasteClipboard();
  if (action === "search") view.showSearch();
  if (action === "split-row") void splitSession(view.id, "row");
  if (action === "split-col") void splitSession(view.id, "col");
  hideTermMenu();
};

window.addEventListener("click", (event) => {
  if (!termMenu.hidden && !termMenu.contains(event.target as Node)) hideTermMenu();
});

function matchShortcut(ev: KeyboardEvent, combo: string): boolean {
  const parts = combo.toLowerCase().split("+").map((s) => s.trim()).filter(Boolean);
  const main = parts.filter((p) => !["ctrl", "control", "shift", "alt", "meta", "cmd"].includes(p)).pop();
  const needCtrl = parts.includes("ctrl") || parts.includes("control");
  const needShift = parts.includes("shift");
  const needAlt = parts.includes("alt");
  return (
    ev.ctrlKey === needCtrl &&
    ev.shiftKey === needShift &&
    ev.altKey === needAlt &&
    ev.key.toLowerCase() === main
  );
}


// ---------- Phase 8：广播、协同面板、工作区模板、锁屏与历史 ----------
let fleetPanel: FleetPanel | null = null;
let broadcastMode: "none" | "tab" | "custom" = "none";
let broadcastSessionIds = new Set<string>();
let lockedUi = false;

function broadcastTargetsForSource(src: SessionView): string[] {
  if (broadcastMode === "tab") {
    const tab = findTabBySession(src.id);
    if (!tab) return [src.id];
    return collectLeaves(tab.layout).filter((id) => sessions.has(id));
  }
  if (broadcastMode === "custom") {
    const ids = new Set<string>(broadcastSessionIds);
    ids.add(src.id);
    return [...ids];
  }
  return [src.id];
}

function handleBroadcastFromView(src: SessionView, data: string): void {
  const targets = broadcastTargetsForSource(src);
  for (const sid of targets) {
    if (sid === src.id) continue;
    sessions.get(sid)?.dispatchRaw(data);
  }
  src.sendInput(data);
}

function applyBroadcastHighlights(): void {
  for (const view of sessions.values()) {
    const tab = findTabBySession(view.id);
    const active = (broadcastMode === "tab" && tab && tab.id === activeTabId) ||
      (broadcastMode === "custom" && broadcastSessionIds.has(view.id));
    view.setBroadcastHighlight(Boolean(active));
  }
}

function setBroadcastState(mode: "none" | "tab" | "custom", keys: string[]): void {
  broadcastMode = mode;
  broadcastSessionIds = new Set<string>();
  if (mode === "custom") {
    for (const k of keys) {
      for (const t of tabs.values()) {
        const match = (k.startsWith("p:") && t.profile.id === k.slice(2)) || (k.startsWith("c:") && t.connectionId === k.slice(2));
        if (match) for (const sid of collectLeaves(t.layout)) broadcastSessionIds.add(sid);
      }
      if (sessions.has(k)) broadcastSessionIds.add(k);
    }
  }
  applyBroadcastHighlights();
}

function openSessionTargets() {
  const out: Array<{ sessionId: string; connectionId: string; label: string; profileId?: string; profile?: ConnectionProfile }> = [];
  for (const t of tabs.values()) {
    if (!t.connectionId) continue;
    for (const sid of collectLeaves(t.layout)) {
      out.push({ sessionId: sid, connectionId: t.connectionId, label: t.profile.name, ...(t.profile.id ? { profileId: t.profile.id } : {}), profile: t.profile });
    }
  }
  return out;
}

async function applyPresetWorkspace(ws: WorkspaceState): Promise<void> {
  if (!api) return;
  for (const id of [...tabs.keys()]) await closeTab(id).catch(() => undefined);
  await rebuildFromWorkspace(sanitizeWorkspace(ws));
  schedulePersist();
}

function openHistoryOverlay(): void {
  if (!api || document.getElementById("history-overlay")) return;
  const overlay = document.createElement("div");
  overlay.className = "dialog-overlay";
  overlay.id = "history-overlay";
  const modal = document.createElement("div");
  modal.className = "modal";
  modal.style.width = "620px";
  modal.innerHTML = "<h2>跨机指令历史（按命令或主机名检索，插入当前终端不回车）</h2>";
  const input = document.createElement("input");
  input.placeholder = "输入命令、主机或连接名过滤…";
  input.style.cssText = "width:100%;box-sizing:border-box;margin-bottom:8px;";
  const list = document.createElement("div");
  list.style.cssText = "max-height:360px;overflow:auto;display:flex;flex-direction:column;gap:4px;";
  modal.append(input, list);
  overlay.appendChild(modal);
  document.body.appendChild(overlay);
  const render = async () => {
    const rows = await api!.searchHistoryCommands(input.value, 60);
    list.replaceChildren();
    for (const r of rows) {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "secondary-btn";
      b.style.cssText = "text-align:left;white-space:normal;display:flex;flex-direction:column;align-items:flex-start;gap:2px;";
      const cmdSpan = document.createElement("span");
      cmdSpan.style.cssText = "font-family:var(--mono);font-size:12px;word-break:break-all;";
      cmdSpan.textContent = r.command;
      const metaSpan = document.createElement("span");
      metaSpan.style.cssText = "font-size:11px;color:var(--ink-2);";
      const when = new Date(r.ts).toLocaleString();
      const who = [r.name || r.group, r.host].filter(Boolean).join(" · ") || "早期记录";
      metaSpan.textContent = `${who} · ${when}`;
      b.append(cmdSpan, metaSpan);
      b.onclick = () => {
        const view = activeSessionView();
        if (view && view.state === "open") { view.appendHistoryText(r.command); view.focus(); }
        overlay.remove();
      };
      list.appendChild(b);
    }
    if (!list.children.length) list.textContent = "暂无匹配历史记录";
  };
  void render();
  input.oninput = () => void render();
  input.onkeydown = (e) => { if (e.key === "Escape") overlay.remove(); };
  setTimeout(() => input.focus(), 20);
}

async function applyRemoteLock(locked: boolean): Promise<void> {
  if (!api) return;
  for (const view of sessions.values()) view.historyLocked = locked;
  if (!locked) {
    lockedUi = false;
    el("lock-overlay").hidden = true;
    return;
  }
  lockedUi = true;
  el("lock-overlay").hidden = false;
  const st = await api.getLockState();
  const pinInput = el<HTMLInputElement>("lock-pin-input");
  pinInput.style.display = st.hasPin ? "" : "none";
  pinInput.value = "";
  el("lock-err").textContent = "";
  setTimeout(() => (st.hasPin ? pinInput : el("lock-unlock-btn")).focus(), 20);
}

async function enterLockScreen(): Promise<void> {
  if (lockedUi || !api) return;
  await api.lockEnter();
  await applyRemoteLock(true);
}

async function tryUnlockScreen(): Promise<void> {
  if (!api) return;
  const pinInput = el<HTMLInputElement>("lock-pin-input");
  const pin = pinInput.style.display === "none" ? "" : pinInput.value;
  const ok = await api.lockVerify(pin);
  if (!ok) { el("lock-err").textContent = "PIN 不正确，请重试"; return; }
  await applyRemoteLock(false);
}

window.addEventListener("keydown", (event) => {
  if (lockedUi) { event.preventDefault(); event.stopPropagation(); return; }
  const key = event.key.toLowerCase();
  if (event.ctrlKey && event.shiftKey && key === "l") {
    event.preventDefault(); event.stopPropagation();
    void enterLockScreen();
    return;
  }
  if (event.ctrlKey && !event.shiftKey && !event.altKey && key === "k") {
    if (!document.querySelector("dialog[open]")) { event.preventDefault(); fleetPanel?.openPresetSwitcher(); }
    return;
  }
  if (event.ctrlKey && event.altKey && key === "h") {
    event.preventDefault();
    openHistoryOverlay();
    return;
  }
  if (event.altKey && !event.ctrlKey && !event.shiftKey && ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(event.key)) {
    const dialogOpen = [connectDialog, hostkeyDialog, kbdDialog, passDialog].some((d) => d.open);
    if (dialogOpen) return;
    event.preventDefault();
    event.stopPropagation();
    const map = { ArrowLeft: "left", ArrowRight: "right", ArrowUp: "up", ArrowDown: "down" } as const;
    navigatePane(map[event.key as keyof typeof map]);
    return;
  }
  if (event.ctrlKey && !event.shiftKey && key === "t") {
    event.preventDefault();
    void openDialog();
    return;
  }
  if (event.ctrlKey && event.shiftKey && key === "t") {
    event.preventDefault();
    event.stopPropagation();
    void restoreClosedTab();
    return;
  }
  if (event.ctrlKey && event.shiftKey && key === "d") {
    const dialogOpen = [connectDialog, hostkeyDialog, kbdDialog, passDialog].some((d) => d.open);
    if (dialogOpen) return;
    event.preventDefault();
    event.stopPropagation();
    const id = activeSessionId();
    if (id) void splitSession(id, "row");
    return;
  }
  if (event.ctrlKey && event.shiftKey && key === "e") {
    const dialogOpen = [connectDialog, hostkeyDialog, kbdDialog, passDialog].some((d) => d.open);
    if (dialogOpen) return;
    event.preventDefault();
    event.stopPropagation();
    const id = activeSessionId();
    if (id) void splitSession(id, "col");
    return;
  }
  if (event.ctrlKey && !event.shiftKey && key === "w") {
    const dialogOpen = [connectDialog, hostkeyDialog, kbdDialog, passDialog].some((d) => d.open);
    if (dialogOpen) return;
    event.preventDefault();
    if (activeTabId) void closeTab(activeTabId);
    return;
  }
  if (event.ctrlKey && event.key === "Tab") {
    event.preventDefault();
    const ids = [...tabs.keys()];
    if (ids.length < 2 || !activeTabId) return;
    const idx = ids.indexOf(activeTabId);
    const next = event.shiftKey ? ids[(idx - 1 + ids.length) % ids.length] : ids[(idx + 1) % ids.length];
    activateTab(next);
    return;
  }
  if (event.ctrlKey && event.shiftKey && key === "c") {
    const view = activeSessionView();
    if (view?.hasSelection()) {
      event.preventDefault();
      view.copySelection();
    }
    return;
  }
  if (event.ctrlKey && event.shiftKey && key === "v") {
    const view = activeSessionView();
    if (view?.state === "open") {
      event.preventDefault();
      view.pasteClipboard();
    }
    return;
  }
  if (event.target instanceof HTMLElement && event.target.closest("input, textarea:not(.xterm-helper-textarea), select")) return;
  for (const snip of snippetShortcuts) {
    if (snip.shortcut && matchShortcut(event, snip.shortcut)) {
      const view = activeSessionView();
      if (view?.state === "open" && view.el.offsetParent !== null && !lockedUi) {
        event.preventDefault();
        event.stopPropagation();
        void runSnippetCommand(snip, false);
      }
      return;
    }
  }
}, true);

window.addEventListener("resize", () => {
  sessions.forEach((v) => {
    if (!v.el.hidden) v.fitNow();
  });
  refreshSizeStatus();
});

// ---------- 工作区持久化与恢复 ----------

function isSavedProfile(profile: ConnectionProfile): boolean {
  return savedProfiles.some((item) => (profile.id ? item.id === profile.id : item.name === profile.name));
}

function remapLayout(node: LayoutNode, idMap: Map<string, string>): LayoutNode {
  if (node.type === "leaf") {
    return { type: "leaf", sessionId: idMap.get(node.sessionId) ?? node.sessionId };
  }
  return {
    type: "split",
    dir: node.dir,
    ratio: clampRatio(node.ratio),
    children: [remapLayout(node.children[0], idMap), remapLayout(node.children[1], idMap)],
  };
}

function snapshotWorkspace(): WorkspaceState {
  const snapshot: WorkspaceTab[] = [];
  for (const tab of tabs.values()) {
    const profile = sanitizeProfile(tab.profile);
    if (!profile) continue;
    snapshot.push({
      profile,
      layout: tab.layout as WorkspaceLayout,
      activePaneKey: tab.activePaneId,
    });
  }
  const ids = [...tabs.keys()];
  const activeTabIndex = Math.max(0, ids.indexOf(activeTabId ?? ""));
  return {
    version: emptyWorkspace().version,
    activeTabIndex: ids.length ? activeTabIndex : 0,
    tabs: snapshot,
  };
}

function schedulePersist(): void {
  if (!persistEnabled || !api) return;
  if (persistTimer !== null) window.clearTimeout(persistTimer);
  persistTimer = window.setTimeout(() => {
    persistTimer = null;
    void persistWorkspace();
  }, 400);
}

async function persistWorkspace(): Promise<void> {
  if (!persistEnabled || !api) return;
  await api.saveWorkspace(snapshotWorkspace());
}

async function flushWorkspace(): Promise<void> {
  if (persistTimer !== null) {
    window.clearTimeout(persistTimer);
    persistTimer = null;
  }
  await persistWorkspace();
}

function createRestoredView(profile: ConnectionProfile, bridge: BridgeApi): SessionView {
  const id = `s${++seq}`;
  const view = new SessionView(id, profile, bridge, document.createElement("div"), settings);
  view.el.remove();
  bindViewCallbacks(view);
  sessions.set(id, view);
  return view;
}

async function rebuildFromWorkspace(workspace: WorkspaceState): Promise<void> {
  if (!workspace.tabs.length || !api) return;
  emptyEl.hidden = true;
  for (const tab of workspace.tabs) {
    const profile = sanitizeProfile(tab.profile);
    if (!profile) continue;
    const paneKeys = layoutPaneKeys(tab.layout);
    if (!paneKeys.length) continue;
    const idMap = new Map<string, string>();
    const created: SessionView[] = [];
    for (const paneKey of paneKeys) {
      const view = createRestoredView(profile, api);
      idMap.set(paneKey, view.id);
      created.push(view);
    }
    const tabId = `t${++tabSeq}`;
    const layout = remapLayout(tab.layout as LayoutNode, idMap);
    const leaves = collectLeaves(layout);
    const activePaneId = idMap.get(tab.activePaneKey) ?? leaves[0] ?? created[0]!.id;
    tabs.set(tabId, { id: tabId, profile, connectionId: null, layout, activePaneId });
    if (!activeTabId) activeTabId = tabId;
    renderTabsAndPanes();
    await new Promise((r) => requestAnimationFrame(r));
    for (const view of created) view.fitNow();
  }

  const tabIds = [...tabs.keys()];
  const index = Math.min(Math.max(workspace.activeTabIndex, 0), Math.max(tabIds.length - 1, 0));
  if (tabIds[index]) activateTab(tabIds[index]!);
  else {
    emptyEl.hidden = sessions.size === 0;
    renderTabsAndPanes();
  }
}

async function maybeRestoreWorkspace(): Promise<void> {
  if (workspaceRestored || workspaceRestoring || !api) return;
  workspaceRestoring = true;
  try {
    await refreshSaved();
    const workspace = pendingWorkspace ?? sanitizeWorkspace(await api.getWorkspace());
    pendingWorkspace = workspace;
    if (!workspace.tabs.length) {
      workspaceRestored = true;
      persistEnabled = true;
      pendingWorkspace = null;
      return;
    }
    // 恢复布局树后由 healAllConnections 统一按标签重登 Connection 并开各窗格 PTY
    await rebuildFromWorkspace(workspace);
    workspaceRestored = true;
    persistEnabled = true;
    pendingWorkspace = null;
    schedulePersist();
  } finally {
    workspaceRestoring = false;
  }
}

(window as unknown as { rusTermFlushWorkspace?: () => Promise<void> }).rusTermFlushWorkspace = flushWorkspace;

window.addEventListener("pagehide", () => {
  void flushWorkspace();
});

document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "hidden") void flushWorkspace();
});

void (async () => {
  setEngineStatus("等待引擎启动 ...");
  api = window.rusTerm ?? null;
  if (api) {
    bindBridgeEvents(api);
    api.onSettingsChanged((next) => {
      settings = next;
      applySettingsToAll();
    });
    api.onVaultChanged(() => {
      void refreshSaved();
      if (connectDialog.open) void Promise.all([refreshKeySelect(f.keySelect.value), refreshCredSelects()]);
    });
    api.onLockChanged((locked) => {
      if (locked) void applyRemoteLock(true);
      else void applyRemoteLock(false);
    });
    api.onNativeThemeChanged(() => {
      applyUiTheme(settings);
    });
    try {
      settings = await api.getSettings();
    } catch {
      // 默认设置
    }
  }
  applyUiTheme(settings);

  sftpPanel = new SftpPanel(el("panel-sftp"), () => api, setSessionStatus);
  tunnelPanel = new TunnelPanel(
    el("panel-tunnels"),
    () => api,
    () =>
      [...tabs.values()]
        .filter((t) => t.connectionId !== null)
        .map((t) => ({
          connectionId: t.connectionId!,
          label: `${t.profile.name} (${targetLabel(t.profile)})`,
          profile: t.profile,
        })),
    () => activeConnectionId(),
    () => savedProfiles,
    refreshSaved,
    setSessionStatus,
  );
  statsPanel = new StatsPanel(el("panel-stats"), () => api, settings);
  fleetPanel = new FleetPanel(el("panel-fleet"), () => api, {
    getProfiles: () => savedProfiles,
    getOpenSessionTargets: () => openSessionTargets(),
    getTabsLayoutWorkspace: () => snapshotWorkspace(),
    setBroadcastState: (mode, ids) => setBroadcastState(mode, ids),
    onJumpToConnection: (cid, profile) => {
      for (const t of tabs.values()) {
        if (cid && t.connectionId === cid) { activateTab(t.id); return; }
      }
      if (profile) void connectSaved(profile, false);
    },
    applyWorkspacePreset: (ws) => applyPresetWorkspace(ws),
    onStatus: setSessionStatus,
  });
  el("lock-unlock-btn").addEventListener("click", () => void tryUnlockScreen());
  snippetsPanel = new SnippetsPanel(
    el("panel-snippets"),
    () => api,
    (snippet, insertOnly) => runSnippetCommand(snippet, insertOnly),
    () => {
      const p = activeSessionView()?.profile ?? activeTab()?.profile;
      return {
        host: p?.host ?? "",
        user: p?.username ?? "",
        port: String(p?.port ?? 22),
        name: p?.name ?? "",
      };
    },
    () => activeSessionView()?.profile ?? activeTab()?.profile,
    () => void refreshSnippetShortcuts(),
  );
  api?.onSnippetsChanged(() => {
    void snippetsPanel.refresh();
    void refreshSnippetShortcuts();
  });
  historyPanel = new HistoryPanel(
    el("panel-history"),
    () => api,
    (command) => {
      const view = activeSessionView();
      if (!view || view.state !== "open") return false;
      view.appendHistoryText(command);
      view.focus();
      return true;
    },
  );
  historyPanel.setActiveConnection(activeSessionView()?.profile ?? activeTab()?.profile);
  api?.onHistoryChanged(() => historyPanel?.notifyChanged());
  void refreshSnippetShortcuts();
  void runUpdateCheck();

  api?.onNativeThemeChanged(() => {
    sessions.forEach((v) => v.applySettings(settings));
  });

  try {
    const state = await api?.getEngineState();
    if (state?.running && state.port) {
      setEngineStatus(`引擎就绪  127.0.0.1:${state.port}`);
      await healAllConnections(api!);
    } else if (state?.port) {
      setEngineStatus(`引擎就绪  127.0.0.1:${state.port}`);
    }
  } catch (err) {
    setEngineStatus(String(err));
  }
  // 暴露只读自检句柄供 E2E 验证
  (window as unknown as { rusTermDebug?: unknown }).rusTermDebug = {
    tabs: () => [...tabs.values()].map((t) => ({ id: t.id, connectionId: t.connectionId, leaves: collectLeaves(t.layout), activePaneId: t.activePaneId })),
    layouts: () => [...tabs.values()].map((t) => ({ id: t.id, layout: t.layout, profile: t.profile.name })),
    closedCount: () => closedTabStack.length,
    paneTitles: () => [...sessions.values()].map((v) => ({ id: v.id, title: v.title, state: v.state, webgl: v.hasWebgl })),
    screenTexts: () => [...sessions.values()].filter((v) => v.el.offsetParent !== null).map((v) => v.screenText()),
    tmuxStates: () =>
      [...sessions.values()].map((v) => ({
        id: v.id,
        tabId: findTabBySession(v.id)?.id ?? null,
        state: v.state,
        exitCode: v.exitCode,
        session: v.tmuxSessionName,
        mouseEnabled: v.tmuxMouseEnabled,
        mouseTracking: v.mouseTrackingActive,
        rightClickPaste: v.rightClickPasteEnabled,
        mode: v.profile.tmuxMode ?? "off",
      })),
    uploadPaths: (paths: string[]) => sftpPanel.uploadLocalPaths(paths),
    activePane: () => activeSessionId(),
    typeCommand: (text: string) => { activeSessionView()?.handleUserData(`${text}\r`); },
    openProfileInTab: (profile: ConnectionProfile, profileId?: string, secret?: string) => {
      void openTabWithProfile(profile, { newTab: true, ...(profileId ? { profileId } : {}), ...(secret ? { secret } : {}) });
    },
    splitCurrent: (dir: "row" | "col") => { const id = activeSessionId(); if (id) return splitSession(id, dir); return Promise.resolve(); },
    paneTextByIndex: (idx: number) => [...sessions.values()].filter((v) => v.el.offsetParent !== null)[idx]?.screenText(200) ?? "",
    bcastPaneCount: () => [...document.querySelectorAll(".term-wrap.broadcast-active")].length,
    lockOverlayVisible: () => !document.getElementById("lock-overlay")?.hidden,
    lockOverlayFilter: () => getComputedStyle(document.getElementById("lock-overlay")!).backdropFilter,
    sftpStatusText: () => document.querySelector(".sftp-panel .panel-hint")?.textContent || "",
    sftpInfo: () => sftpPanel.getActiveSftpInfo(),
  };
})();
