import { EngineClient, type EngineEvent, type OpenSessionParams, type OpenSessionResult } from "./engine-client";
import { SessionView } from "./session-view";
import {
  collectLeaves,
  containsSession,
  removeLeaf,
  renderLayout,
  splitLeaf,
  type LayoutNode,
} from "./split-layout";
import { SftpPanel } from "./sftp-panel";
import { SnippetsPanel } from "./snippets-panel";
import { StatsPanel } from "./stats-panel";
import { TunnelPanel } from "./tunnel-panel";
import { applyUiTheme } from "./theme";
import {
  emptyWorkspace,
  layoutPaneKeys,
  sanitizeProfile,
  sanitizeWorkspace,
  type AppSettings,
  type AuthKind,
  type BridgeApi,
  type ConnectionProfile,
  type ThemeMode,
  type ThemeName,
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
const settingsDialog = document.getElementById("settings-dialog") as HTMLDialogElement;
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
  keyPath: el<HTMLInputElement>("f-key-path"),
  passphrase: el<HTMLInputElement>("f-passphrase"),
  proxyJump: el<HTMLInputElement>("f-proxy-jump"),
  save: el<HTMLInputElement>("f-save"),
  hint: el<HTMLDivElement>("f-hint"),
};

function el<T extends HTMLElement>(id: string): T {
  return document.getElementById(id) as T;
}

let api: BridgeApi | null = null;
let client: EngineClient | null = null;
const sessionRtt = new Map<string, number>();
const sessions = new Map<string, SessionView>();
const sessionSecrets = new Map<string, string>();
const resumeAfterHeal = new Set<string>();
const tabs = new Map<string, TabState>();
let activeTabId: string | null = null;
let seq = 0;
let tabSeq = 0;
let authKind: AuthKind = "password";
let savedProfiles: ConnectionProfile[] = [];
let latestEnginePort: number | null = null;
let boundPort: number | null = null;
let engineWork: Promise<void> = Promise.resolve();
let silentAuth = false;
let persistEnabled = false;
let persistTimer: number | null = null;
let workspaceRestored = false;
let workspaceRestoring = false;
let pendingWorkspace: WorkspaceState | null = null;
let settings: AppSettings = {
  themeMode: "system",
  themeName: "argus",
  fontFamily: '"Cascadia Mono", "Cascadia Code", Consolas, monospace',
  fontSize: 13,
  statsEnabled: true,
  statsIntervalSec: 5,
};
let settingsDraftMode: ThemeMode = "system";

let sftpPanel: SftpPanel;
let tunnelPanel: TunnelPanel;
let statsPanel: StatsPanel;
let snippetsPanel: SnippetsPanel;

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

function refreshSizeStatus(): void {
  const view = activeSessionView();
  if (!view) {
    statusSizeEl.textContent = "";
    return;
  }
  const rtt = sessionRtt.get(view.id);
  const layout = activeTab()?.layout;
  const panes = layout ? collectLeaves(layout).length : 1;
  const base = `${view.size.cols} × ${view.size.rows}`;
  statusSizeEl.textContent = `${base}${panes > 1 ? ` · ${panes} 窗格` : ""}${rtt === undefined ? "" : ` · ${rtt} ms`}`;
}

function enqueueEngineWork(work: () => Promise<void>): Promise<void> {
  const run = engineWork.then(work, work);
  engineWork = run.then(
    () => undefined,
    () => undefined,
  );
  return run;
}

async function waitForEnginePort(): Promise<number> {
  if (!api) throw new Error("preload 桥接不可用");
  let port = await api.getEnginePort();
  if (port === null) {
    const deadline = Date.now() + 10_000;
    while (port === null && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 300));
      port = (await api.getEnginePort()) ?? latestEnginePort;
    }
  }
  if (port === null) throw new Error("引擎未运行（构建产物缺失或未启动）");
  latestEnginePort = port;
  return port;
}

function dropClient(): void {
  const old = client;
  client = null;
  boundPort = null;
  old?.close();
}

function onEngineSocketClosed(closed: EngineClient): void {
  if (client !== closed) return;
  client = null;
  boundPort = null;
  if (latestEnginePort === closed.listenPort) latestEnginePort = null;
  setEngineStatus("与引擎连接断开");
  sessions.forEach((view) => {
    if (resumeAfterHeal.has(view.id)) view.markEngineLost();
  });
  renderTabs();
  refreshSizeStatus();
}

async function connectEngine(port: number): Promise<EngineClient> {
  dropClient();
  const next = new EngineClient(port);
  next.onEvent(handleEvent);
  next.onClose(() => onEngineSocketClosed(next));
  await next.connect();
  client = next;
  boundPort = port;
  latestEnginePort = port;
  setEngineStatus(`引擎就绪  127.0.0.1:${port}`);
  sessions.forEach((view) => view.setClient(next));
  return next;
}

async function ensureClient(): Promise<EngineClient> {
  if (client?.connected) return client;
  api = window.rusTerm ?? null;
  if (!api) throw new Error("preload 桥接不可用");

  await enqueueEngineWork(async () => {
    if (client?.connected) return;
    const port = await waitForEnginePort();
    if (client?.connected && boundPort === port) return;
    await connectEngine(port);
  });
  if (!client?.connected) throw new Error("引擎未运行（构建产物缺失或未启动）");
  return client;
}

function rememberSecret(id: string, secret: string): void {
  if (secret) sessionSecrets.set(id, secret);
  else if (!sessionSecrets.has(id)) sessionSecrets.set(id, "");
}

async function resolveSecret(view: SessionView, allowVault: boolean): Promise<string | null> {
  const cached = sessionSecrets.get(view.id);
  if (cached) return cached;
  if (allowVault && api && view.profile.authKind === "password") {
    const fromVault = (await api.revealSecret(view.profile.name)) ?? "";
    if (fromVault) {
      sessionSecrets.set(view.id, fromVault);
      return fromVault;
    }
  }
  if (view.profile.authKind === "password") return null;
  return cached ?? "";
}

async function fillPassphrase(profile: ConnectionProfile): Promise<void> {
  if (profile.authKind !== "key" || !api) return;
  const pass = secretPassCache.get(profile.name) || ((await api.revealPassphrase(profile.name)) ?? "");
  if (pass) secretPassCache.set(profile.name, pass);
}

async function resetToolPanelsAfterHeal(): Promise<void> {
  try {
    await sftpPanel?.disconnectCurrent();
  } catch {
    // 引擎已换进程，旧 SFTP 句柄作废
  }
  statsPanel?.setActiveSession(null, undefined, false);
  void tunnelPanel?.refreshList();
}

async function openOnView(view: SessionView, secret: string, silent: boolean): Promise<boolean> {
  const c = client;
  if (!c?.connected) {
    view.fail("引擎连接未就绪");
    return false;
  }
  view.setClient(c);
  view.fitNow();
  const { cols, rows } = view.size;
  const profile = view.profile;
  await fillPassphrase(profile);
  const params: OpenSessionParams = {
    id: view.id,
    host: profile.host,
    cols: cols > 0 ? cols : 120,
    rows: rows > 0 ? rows : 30,
    auth: buildAuth(profile, secret),
    ...(profile.port ? { port: profile.port } : {}),
    ...(profile.username ? { username: profile.username } : {}),
    ...(profile.proxyJump ? { proxyJump: profile.proxyJump } : {}),
  };

  const previousSilent = silentAuth;
  silentAuth = silent;
  try {
    const result = await c.request<OpenSessionResult>("session.open", { ...params });
    view.attach(result.channel);
    resumeAfterHeal.add(view.id);
    if (view.id === activeSessionId()) setSessionStatus(result.target ?? targetLabel(profile));
    return true;
  } catch (err) {
    view.fail(String(err));
    if (view.id === activeSessionId()) setSessionStatus(`${profile.name} 连接失败: ${String(err)}`);
    return false;
  } finally {
    silentAuth = previousSilent;
    renderTabs();
    refreshSizeStatus();
  }
}

async function healEngine(port: number): Promise<void> {
  if (client?.connected && boundPort === port) return;

  const resumeIds = [...resumeAfterHeal];
  const restarting = resumeIds.length > 0 || boundPort !== null;
  if (restarting) setEngineStatus("引擎已重启，正在重新连接…");
  try {
    await connectEngine(port);
    await maybeRestoreWorkspace();
    if (!restarting) return;
    for (const id of resumeIds) {
      const view = sessions.get(id);
      if (!view) continue;
      view.prepareEngineRestart("引擎已重启，正在重新连接…");
      const secret = await resolveSecret(view, true);
      if (secret === null) {
        view.awaitCredentials();
        if (view.id === activeSessionId()) {
          setSessionStatus(`${view.profile.name || view.profile.host} 缺少凭据，请点击重新连接`);
        }
        continue;
      }
      await openOnView(view, secret, true);
    }
    await resetToolPanelsAfterHeal();
    const focused = activeSessionView();
    if (focused?.state === "open") {
      focused.focus();
      setSessionStatus(targetLabel(focused.profile));
    }
    syncPanelsToActive();
    renderTabsAndPanes();
  } catch (err) {
    setEngineStatus(String(err));
  } finally {
    renderTabs();
    refreshSizeStatus();
  }
}

function onEnginePort(port: number): void {
  latestEnginePort = port;
  void enqueueEngineWork(() => healEngine(port));
}

function handleEvent(evt: EngineEvent): void {
  if (evt.event === "hostkey.verify") {
    void promptHostKey(evt.data as unknown as HostKeyRequest);
    return;
  }
  if (evt.event === "auth.kbdinteractive") {
    void promptKbd(evt.data);
    return;
  }
  if (evt.event === "auth.passphrase") {
    void promptPass(evt.data);
    return;
  }
  if (evt.event === "session.latency") {
    const id = String(evt.data.id);
    if (typeof evt.data.rttMs === "number") sessionRtt.set(id, evt.data.rttMs);
    if (id === activeSessionId()) refreshSizeStatus();
    return;
  }
  if (evt.event === "session.disconnected") {
    const view = sessions.get(String(evt.data.id));
    const name = view?.profile.name || view?.profile.host || "会话";
    setSessionStatus(`${name} 连接已断开，可点击「重新连接」恢复`);
  }
  if (evt.event === "session.exit") {
    const id = String(evt.data.id);
    const view = sessions.get(id);
    resumeAfterHeal.delete(id);
    if (view) {
      const code = typeof evt.data.code === "number" ? evt.data.code : null;
      view.markClosed(code);
      setSessionStatus(
        `${view.profile.name || view.profile.host} 已退出${code === null ? "" : `（退出码 ${code}）`}`,
      );
      renderTabs();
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

type HostKeyRequest = {
  id: string;
  sessionId?: string;
  host: string;
  port: number;
  fingerprint: string;
  algorithm: string;
  known: boolean;
  changed: boolean;
};

function promptHostKey(req: HostKeyRequest): Promise<void> {
  return new Promise((resolve) => {
    const view = sessions.get(req.sessionId ?? req.id);
    const title = el("hk-title");
    const lead = el("hk-lead");
    title.textContent = req.changed ? "主机密钥已变更" : "确认主机密钥";
    lead.textContent = req.changed
      ? "请确认这是你预期的主机，再决定是否继续。"
      : "这台主机第一次连接。请核对指纹后再接受。";
    const who = view?.profile.username ? `${view.profile.username}@` : "";
    el("hk-host").textContent = `${who}${req.host}:${req.port}`;
    el("hk-alg").textContent = req.algorithm;
    el("hk-detail").textContent = req.fingerprint;
    el<HTMLDivElement>("hk-changed").hidden = !req.changed;
    hostkeyDialog.classList.toggle("changed", req.changed);

    const accept = el("hk-accept");
    const reject = el("hk-reject");
    accept.classList.toggle("primary", !req.changed);
    const answer = async (ok: boolean) => {
      accept.onclick = null;
      reject.onclick = null;
      hostkeyDialog.close();
      try {
        await client?.request("hostkey.respond", { id: req.id, accept: ok });
      } catch (err) {
        setSessionStatus(`主机密钥应答失败: ${String(err)}`);
      }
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
    el("kbd-instructions").textContent = String(data.instructions || "");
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
      try {
        await client?.request("auth.kbdinteractive.respond", { id, responses });
      } catch (err) {
        setSessionStatus(`2FA 应答失败: ${String(err)}`);
      }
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
  if (silentAuth) {
    const id = String(data.id ?? "");
    const sessionId = String(data.sessionId ?? "");
    const view = sessions.get(sessionId);
    const respond = async (passphrase: string | null) => {
      try {
        await client?.request("auth.passphrase.respond", { id, passphrase });
      } catch {
        // 静默重连时引擎可能已关闭该提示
      }
    };
    return (async () => {
      if (view) await fillPassphrase(view.profile);
      const pass = view ? (secretPassCache.get(view.profile.name) ?? "") : "";
      await respond(pass || null);
    })();
  }
  return new Promise((resolve) => {
    const id = String(data.id ?? "");
    el("pass-prompt").textContent = String(data.prompt || "请输入私钥口令");
    const input = el<HTMLInputElement>("pass-input");
    input.value = "";
    const sessionId = String(data.sessionId ?? "");
    const done = async (value: string | null) => {
      passDialog.close();
      if (value) {
        const view = sessions.get(sessionId);
        if (view) secretPassCache.set(view.profile.name, value);
        if (sessionId) rememberSecret(sessionId, value);
      }
      try {
        await client?.request("auth.passphrase.respond", { id, passphrase: value });
      } catch (err) {
        setSessionStatus(`私钥口令应答失败: ${String(err)}`);
      }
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

// ---------- 已保存连接与加密凭据 ----------

async function refreshSaved(): Promise<void> {
  if (!api) return;
  savedProfiles = await api.listConnections();
  renderConnections();
}

function renderConnections(): void {
  const query = filterEl.value.trim().toLowerCase();
  const list = savedProfiles.filter((profile) => {
    if (!query) return true;
    return `${profile.name} ${profile.host} ${profile.username}`.toLowerCase().includes(query);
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

  for (const profile of list) {
    const item = document.createElement("div");
    item.className = "conn-item";
    item.title = "单击连接";

    const body = document.createElement("div");
    body.className = "conn-body";

    const name = document.createElement("div");
    name.className = "conn-name";
    name.textContent = profile.name;

    const meta = document.createElement("div");
    meta.className = "conn-meta";
    meta.textContent = targetLabel(profile);
    body.append(name, meta);

    const actions = document.createElement("div");
    actions.className = "conn-actions";

    const sftpBtn = document.createElement("button");
    sftpBtn.type = "button";
    sftpBtn.className = "conn-action";
    sftpBtn.title = "连接并打开 SFTP 文件管理";
    sftpBtn.textContent = "F";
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
      void api.deleteConnection(profile.name).then(refreshSaved);
    };

    actions.append(sftpBtn, edit, del);
    item.append(body, actions);
    item.onclick = () => void connectSaved(profile, false);
    connListEl.appendChild(item);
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

function targetLabel(profile: ConnectionProfile): string {
  const user = profile.username ? `${profile.username}@` : "";
  const port = profile.port ? `:${profile.port}` : "";
  return `${user}${profile.host}${port}`;
}

function resetForm(): void {
  f.name.value = "";
  f.host.value = "";
  f.port.value = "";
  f.username.value = "";
  f.secret.value = "";
  f.keyPath.value = "";
  f.passphrase.value = "";
  f.proxyJump.value = "";
  f.save.checked = false;
  f.hint.textContent = "";
  setAuthKind("password");
}

function fillForm(profile: ConnectionProfile): void {
  f.name.value = profile.name;
  f.host.value = profile.host;
  f.port.value = profile.port ? String(profile.port) : "";
  f.username.value = profile.username ?? "";
  f.keyPath.value = profile.privateKeyPath ?? "";
  f.secret.value = "";
  f.passphrase.value = "";
  f.proxyJump.value = profile.proxyJump ?? "";
  f.save.checked = true;
  setAuthKind(profile.authKind);
}

async function openDialog(profile?: ConnectionProfile): Promise<void> {
  resetForm();
  if (profile) {
    fillForm(profile);
    if (profile.authKind === "key" && api) {
      f.passphrase.value = (await api.revealPassphrase(profile.name)) ?? "";
    }
    f.hint.textContent = "已载入保存的连接；口令留空则使用已加密保存的凭据。";
  }
  el("connect-dialog-title").textContent = profile ? `编辑连接：${profile.name}` : "新建 SSH 连接";
  connectDialog.showModal();
  if (!profile) f.host.focus();
  else if (profile.authKind === "password") f.secret.focus();
  else if (profile.authKind === "key") f.keyPath.focus();
  else f.host.focus();
}

async function connectSaved(profile: ConnectionProfile, openSftp: boolean): Promise<void> {
  const secret = api ? ((await api.revealSecret(profile.name)) ?? "") : "";
  if (profile.authKind === "password" && !secret) {
    await openDialog(profile);
    f.hint.textContent = "这条连接没有保存密码，请输入后再连。";
    return;
  }
  if (profile.authKind === "key") {
    if (!profile.privateKeyPath) {
      await openDialog(profile);
      f.hint.textContent = "请填写私钥路径。";
      return;
    }
    const pass = (await api?.revealPassphrase(profile.name)) ?? "";
    if (pass) secretPassCache.set(profile.name, pass);
  }
  await startSession(profile, secret, { newTab: true, openSftp });
}

const secretPassCache = new Map<string, string>();

async function submitConnect(): Promise<void> {
  const profile: ConnectionProfile = {
    name: f.name.value.trim() || `${f.username.value ? f.username.value + "@" : ""}${f.host.value.trim()}`,
    host: f.host.value.trim(),
    port: f.port.value.trim() ? Number(f.port.value) : undefined,
    username: f.username.value.trim() || undefined,
    authKind,
    privateKeyPath: f.keyPath.value.trim() || undefined,
    proxyJump: f.proxyJump.value.trim() || undefined,
  };
  if (!profile.host) {
    f.hint.textContent = "主机必填（可填 IP 或 ssh config 别名）";
    return;
  }
  if (profile.authKind === "key" && !profile.privateKeyPath) {
    f.hint.textContent = "请填写私钥路径";
    return;
  }

  let secret = profile.authKind === "password" ? f.secret.value : "";
  if (!secret && profile.authKind === "password" && api) {
    secret = (await api.revealSecret(profile.name)) ?? "";
  }
  let pass = profile.authKind === "key" ? f.passphrase.value : "";
  if (!pass && profile.authKind === "key" && api) {
    pass = (await api.revealPassphrase(profile.name)) ?? "";
  }
  secretPassCache.set(profile.name, pass);

  if (f.save.checked && api) {
    const res = await api.saveConnection(profile, secret || null);
    if (!res.ok) {
      f.hint.textContent = res.error ?? "保存失败";
      return;
    }
    await api.savePassphrase(profile.name, pass || null);
    if (secret && res.storedSecret === false) {
      f.hint.textContent = "连接已保存，但系统凭据存储不可用，口令未保存。";
    }
    await refreshSaved();
  }

  connectDialog.close();
  await startSession(profile, secret, { newTab: true });
}

function buildAuth(profile: ConnectionProfile, secret: string): OpenSessionParams["auth"] {
  switch (profile.authKind) {
    case "password":
      return { type: "password", password: secret };
    case "key": {
      const pass = secret || secretPassCache.get(profile.name) || "";
      return {
        type: "key",
        ...(profile.privateKeyPath ? { privateKeyPath: profile.privateKeyPath } : {}),
        ...(pass ? { passphrase: pass } : {}),
      };
    }
    case "agent":
      return { type: "agent" };
    case "keyboard-interactive":
      return { type: "keyboard-interactive" };
    default:
      return { type: "auto" };
  }
}

async function startSession(
  profile: ConnectionProfile,
  secret: string,
  opts: { newTab?: boolean; splitTarget?: string; splitDir?: "row" | "col"; openSftp?: boolean } = {},
): Promise<void> {
  let c: EngineClient;
  try {
    c = await ensureClient();
  } catch (err) {
    setEngineStatus(String(err));
    return;
  }

  const id = `s${++seq}`;
  const view = new SessionView(id, profile, c, document.createElement("div"), settings);
  // 先不放入 DOM，挂载时由 renderActiveTabLayout 移动进格子
  view.el.remove();
  view.onRetry = () => void reconnect(view);
  view.onCloseRequest = () => void closeSession(id);
  view.onActivate = () => {
    const tab = [...tabs.values()].find((t) => containsSession(t.layout, id));
    if (tab) {
      tab.activePaneId = id;
      if (activeTabId !== tab.id) activateTab(tab.id);
      else renderTabsAndPanes();
    }
  };
  sessions.set(id, view);
  rememberSecret(id, secret);
  resumeAfterHeal.add(id);

  if (opts.splitTarget && activeTabId) {
    const tab = tabs.get(activeTabId);
    if (tab) {
      tab.layout = splitLeaf(tab.layout, opts.splitTarget, opts.splitDir ?? "row", id);
      tab.activePaneId = id;
    }
  } else {
    const tabId = `t${++tabSeq}`;
    tabs.set(tabId, {
      id: tabId,
      profile,
      layout: { type: "leaf", sessionId: id },
      activePaneId: id,
    });
    activeTabId = tabId;
  }

  renderTabsAndPanes();
  syncPanelsToActive();
  setSessionStatus(`正在连接 ${targetLabel(profile)} ...`);

  // 等下一帧，确保格子已挂载且尺寸有效
  await new Promise((r) => requestAnimationFrame(r));
  view.fitNow();
  const { cols, rows } = view.size;
  const params: OpenSessionParams = {
    id,
    host: profile.host,
    cols: cols > 0 ? cols : 120,
    rows: rows > 0 ? rows : 30,
    auth: buildAuth(profile, secret),
    ...(profile.port ? { port: profile.port } : {}),
    ...(profile.username ? { username: profile.username } : {}),
    ...(profile.proxyJump ? { proxyJump: profile.proxyJump } : {}),
  };

  try {
    const result = await c.request<OpenSessionResult>("session.open", { ...params });
    view.attach(result.channel);
    setSessionStatus(result.target ?? targetLabel(profile));
    if (opts.openSftp) {
      selectToolPanel("sftp");
      void sftpPanel.ensureForSession(id, profile);
    }
    // 若用户在连接过程中切换了标签页，保持当前激活标签的布局
    renderTabsAndPanes();
    syncPanelsToActive();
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
  const pane = tab.activePaneId;
  sessions.get(pane)?.focus();
  syncPanelsToActive();
  schedulePersist();
}

function activatePane(sessionId: string): void {
  const tab = activeTab();
  if (!tab || !containsSession(tab.layout, sessionId)) {
    const owner = [...tabs.values()].find((t) => containsSession(t.layout, sessionId));
    if (owner) {
      owner.activePaneId = sessionId;
      activateTab(owner.id);
    }
    return;
  }
  tab.activePaneId = sessionId;
  renderTabsAndPanes();
  sessions.get(sessionId)?.focus();
  syncPanelsToActive();
  schedulePersist();
}

function syncPanelsToActive(): void {
  const view = activeSessionView();
  const tab = activeTab();
  const isOpen = view?.state === "open";
  statsPanel.setActiveSession(view?.id ?? null, view?.profile.name || tab?.profile.name, isOpen);
  tunnelPanel.refreshSessionOptions();
  sftpPanel.notifyActiveSession(view?.id ?? null, view?.profile);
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
    // 没有标签页时隐藏所有会话视图
    sessions.forEach((v) => v.hide());
    return;
  }

  // 挂载非当前标签的会话仍保持隐藏，当前标签按分屏树渲染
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
    // 仅把当前已挂载的 pane-leaf 移除，会话 DOM 会由 renderLayout 重新 append
    root.replaceChildren();
  }

  const layoutEl = renderLayout(tab.layout, {
    focusedId: tab.activePaneId,
    labelFor: (sid) => {
      const v = sessions.get(sid);
      return {
        title: v?.profile.name || sid,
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
  });
  root.appendChild(layoutEl);
  requestAnimationFrame(() => {
    tabIds.forEach((sid) => sessions.get(sid)?.fitNow());
  });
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

    const dot = document.createElement("span");
    dot.className = "tab-dot";

    const label = document.createElement("span");
    label.className = "tab-label";
    const suffix = state === "connecting" ? " …" : state === "closed" ? " · 已结束" : leaves.length > 1 ? ` ×${leaves.length}` : "";
    label.textContent = `${tab.profile.name}${suffix}`;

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

async function splitSession(sessionId: string, dir: "row" | "col"): Promise<void> {
  const view = sessions.get(sessionId);
  if (!view) return;
  const profile = view.profile;
  const pass = secretPassCache.get(profile.name) || (api ? ((await api.revealPassphrase(profile.name)) ?? "") : "");
  if (pass) secretPassCache.set(profile.name, pass);
  const secret = api ? ((await api.revealSecret(profile.name)) ?? "") : "";
  await startSession(profile, secret, { splitTarget: sessionId, splitDir: dir });
}

async function reconnect(view: SessionView): Promise<void> {
  try {
    await ensureClient();
  } catch (err) {
    setEngineStatus(String(err));
    return;
  }
  const secret = await resolveSecret(view, true);
  if (secret === null) {
    view.awaitCredentials();
    await openDialog(view.profile);
    f.hint.textContent = "请输入口令后连接。";
    return;
  }
  rememberSecret(view.id, secret);
  resumeAfterHeal.add(view.id);
  view.prepareEngineRestart("正在重新连接…");
  setSessionStatus(`正在连接 ${targetLabel(view.profile)} ...`);
  await openOnView(view, secret, false);
  renderTabsAndPanes();
  syncPanelsToActive();
}

async function closeSession(id: string, notifyEngine = true): Promise<void> {
  const view = sessions.get(id);
  if (!view) return;
  if (notifyEngine && view.state === "open") client?.notify("session.close", { id });
  view.dispose();
  sessions.delete(id);
  sessionSecrets.delete(id);
  resumeAfterHeal.delete(id);
  sessionRtt.delete(id);

  for (const tab of [...tabs.values()]) {
    if (!containsSession(tab.layout, id)) continue;
    const nextLayout = removeLeaf(tab.layout, id);
    if (!nextLayout) {
      tabs.delete(tab.id);
    } else {
      tab.layout = nextLayout;
      if (tab.activePaneId === id) tab.activePaneId = collectLeaves(nextLayout)[0] ?? "";
    }
  }
  if (activeTabId && !tabs.has(activeTabId)) {
    activeTabId = [...tabs.keys()].at(-1) ?? null;
  }
  renderTabsAndPanes();
  syncPanelsToActive();
  if (!activeTabId) {
    setSessionStatus("");
  }
  schedulePersist();
}

async function closeTab(tabId: string): Promise<void> {
  const tab = tabs.get(tabId);
  if (!tab) return;
  for (const sid of collectLeaves(tab.layout)) {
    await closeSession(sid);
  }
}

// ---------- 主题与设置 ----------

function applySettingsToAll(): void {
  applyUiTheme(settings);
  sessions.forEach((v) => v.applySettings(settings));
  statsPanel.applySettings(settings);
  const modeLabel = settings.themeMode === "system" ? "跟随系统" : settings.themeMode === "dark" ? "深色" : "浅色";
  el("theme-badge").textContent = `${modeLabel} · ${settings.themeName}`;
}

function openSettingsDialog(): void {
  settingsDraftMode = settings.themeMode;
  for (const btn of el("set-theme-mode").querySelectorAll("button")) {
    btn.classList.toggle("active", btn.dataset.value === settingsDraftMode);
  }
  el<HTMLSelectElement>("set-theme-name").value = settings.themeName;
  el<HTMLInputElement>("set-font-family").value = settings.fontFamily;
  el<HTMLInputElement>("set-font-size").value = String(settings.fontSize);
  el<HTMLInputElement>("set-stats-enabled").checked = settings.statsEnabled;
  el<HTMLInputElement>("set-stats-interval").value = String(settings.statsIntervalSec);
  settingsDialog.showModal();
}

async function saveSettingsDialog(): Promise<void> {
  if (!api) {
    settingsDialog.close();
    return;
  }
  const next: AppSettings = {
    themeMode: settingsDraftMode,
    themeName: el<HTMLSelectElement>("set-theme-name").value as ThemeName,
    fontFamily: el<HTMLInputElement>("set-font-family").value.trim() || settings.fontFamily,
    fontSize: Number(el<HTMLInputElement>("set-font-size").value) || 13,
    statsEnabled: el<HTMLInputElement>("set-stats-enabled").checked,
    statsIntervalSec: Number(el<HTMLInputElement>("set-stats-interval").value) || 5,
  };
  settings = await api.saveSettings(next);
  applySettingsToAll();
  settingsDialog.close();
}

// ---------- 右侧工具栏 ----------

function selectToolPanel(name: string): void {
  if (rightSidebarEl.hidden) rightSidebarEl.hidden = false;
  for (const btn of document.querySelectorAll<HTMLButtonElement>(".tool-nav-btn")) {
    btn.classList.toggle("active", btn.dataset.panel === name);
  }
  for (const body of document.querySelectorAll<HTMLElement>(".tool-body")) {
    body.hidden = body.id !== `panel-${name}`;
  }
}

// ---------- 事件绑定 ----------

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

el("set-theme-mode").onclick = (event) => {
  const btn = (event.target as HTMLElement).closest("button");
  if (!btn?.dataset.value) return;
  settingsDraftMode = btn.dataset.value as ThemeMode;
  for (const b of el("set-theme-mode").querySelectorAll("button")) {
    b.classList.toggle("active", b.dataset.value === settingsDraftMode);
  }
};

filterEl.oninput = () => renderConnections();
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
el("btn-settings").onclick = openSettingsDialog;
el("foot-settings").onclick = openSettingsDialog;
el("set-cancel").onclick = () => settingsDialog.close();
el("set-save").onclick = () => void saveSettingsDialog();
el("f-pick-key").onclick = () => {
  void api?.pickKeyFile().then((p) => {
    if (p) f.keyPath.value = p;
  });
};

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

window.addEventListener("keydown", (event) => {
  const key = event.key.toLowerCase();
  if (event.ctrlKey && !event.shiftKey && key === "t") {
    event.preventDefault();
    void openDialog();
    return;
  }
  if (event.ctrlKey && event.shiftKey && key === "t") {
    event.preventDefault();
    const id = activeSessionId();
    if (id) void splitSession(id, "row");
    return;
  }
  if (event.ctrlKey && !event.shiftKey && key === "w") {
    const dialogOpen = [connectDialog, settingsDialog, hostkeyDialog, kbdDialog, passDialog].some((d) => d.open);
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
  }
});

window.addEventListener("resize", () => {
  sessions.forEach((v) => {
    if (!v.el.hidden) v.fitNow();
  });
  refreshSizeStatus();
});

function isSavedProfile(profile: ConnectionProfile): boolean {
  return savedProfiles.some((item) => item.name === profile.name);
}

function remapLayout(node: LayoutNode, idMap: Map<string, string>): LayoutNode {
  if (node.type === "leaf") {
    return { type: "leaf", sessionId: idMap.get(node.sessionId) ?? node.sessionId };
  }
  return {
    type: "split",
    dir: node.dir,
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

function createRestoredView(profile: ConnectionProfile, clientForView: EngineClient): SessionView {
  const id = `s${++seq}`;
  const view = new SessionView(id, profile, clientForView, document.createElement("div"), settings);
  view.el.remove();
  view.onRetry = () => void reconnect(view);
  view.onCloseRequest = () => void closeSession(id);
  view.onActivate = () => {
    const tab = [...tabs.values()].find((t) => containsSession(t.layout, id));
    if (tab) {
      tab.activePaneId = id;
      if (activeTabId !== tab.id) activateTab(tab.id);
      else renderTabsAndPanes();
    }
  };
  sessions.set(id, view);
  return view;
}

async function restorePane(view: SessionView): Promise<void> {
  const profile = view.profile;
  const saved = isSavedProfile(profile);
  if (saved) {
    const secret = profile.authKind === "password" ? ((await api?.revealSecret(profile.name)) ?? "") : "";
    rememberSecret(view.id, secret);
    await fillPassphrase(profile);
    if (profile.authKind === "password" && !secret) {
      view.markRestoredDisconnected();
      return;
    }
    resumeAfterHeal.add(view.id);
    await openOnView(view, secret, false);
    return;
  }
  if (profile.authKind === "password") {
    rememberSecret(view.id, "");
    view.markRestoredDisconnected();
    return;
  }
  rememberSecret(view.id, "");
  resumeAfterHeal.add(view.id);
  await openOnView(view, "", false);
}

async function rebuildFromWorkspace(workspace: WorkspaceState): Promise<void> {
  if (!workspace.tabs.length) return;
  let engine: EngineClient;
  try {
    engine = await ensureClient();
  } catch (err) {
    setEngineStatus(String(err));
    return;
  }

  emptyEl.hidden = true;
  for (const tab of workspace.tabs) {
    const profile = sanitizeProfile(tab.profile);
    if (!profile) continue;
    const paneKeys = layoutPaneKeys(tab.layout);
    if (!paneKeys.length) continue;
    const idMap = new Map<string, string>();
    const created: SessionView[] = [];
    for (const paneKey of paneKeys) {
      const view = createRestoredView(profile, engine);
      idMap.set(paneKey, view.id);
      created.push(view);
    }
    const tabId = `t${++tabSeq}`;
    const layout = remapLayout(tab.layout as LayoutNode, idMap);
    const leaves = collectLeaves(layout);
    const activePaneId = idMap.get(tab.activePaneKey) ?? leaves[0] ?? created[0]!.id;
    tabs.set(tabId, { id: tabId, profile, layout, activePaneId });
    if (!activeTabId) activeTabId = tabId;
    renderTabsAndPanes();
    await new Promise((r) => requestAnimationFrame(r));
    for (const view of created) view.fitNow();
    for (const view of created) await restorePane(view);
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
    if (!client?.connected) return;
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
    try {
      settings = await api.getSettings();
    } catch {
      // 使用默认设置
    }
  }
  applyUiTheme(settings);

  sftpPanel = new SftpPanel(el("panel-sftp"), () => client, () => api, setSessionStatus);
  tunnelPanel = new TunnelPanel(
    el("panel-tunnels"),
    () => client,
    () =>
      [...sessions.values()]
        .filter((v) => v.state === "open")
        .map((v) => ({ id: v.id, label: `${v.profile.name} (${targetLabel(v.profile)})` })),
    () => activeSessionId(),
    setSessionStatus,
  );
  statsPanel = new StatsPanel(el("panel-stats"), () => client, settings);
  snippetsPanel = new SnippetsPanel(el("panel-snippets"), () => api, (text) => {
    const view = activeSessionView();
    if (!view || view.state !== "open") return false;
    view.sendCommand(text);
    return true;
  });

  api?.onNativeThemeChanged(() => {
    sessions.forEach((v) => v.applySettings(settings));
  });
  api?.onEnginePort(onEnginePort);

  try {
    await ensureClient();
  } catch (err) {
    setEngineStatus(String(err));
  }
  await enqueueEngineWork(() => maybeRestoreWorkspace());
  void snippetsPanel.refresh();
})();
