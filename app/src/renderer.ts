import { EngineClient, type EngineEvent, type OpenSessionParams, type OpenSessionResult } from "./engine-client";
import { SessionView } from "./session-view";
import {
  emptyWorkspace,
  layoutPaneKeys,
  paneLayout,
  sanitizeProfile,
  sanitizeWorkspace,
  type AuthKind,
  type BridgeApi,
  type ConnectionProfile,
  type WorkspaceState,
  type WorkspaceTab,
} from "./shared";
import "./styles.css";

declare global {
  interface Window {
    rusTerm?: BridgeApi;
  }
}

const tabsEl = document.getElementById("tabs") as HTMLDivElement;
const hostEl = document.getElementById("terminal-host") as HTMLDivElement;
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
let activeId: string | null = null;
let seq = 0;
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

function setEngineStatus(text: string): void {
  statusEngineEl.textContent = text;
}

function setSessionStatus(text: string): void {
  statusSessionEl.textContent = text;
}

function refreshSizeStatus(): void {
  const view = activeId ? sessions.get(activeId) : undefined;
  if (!view) {
    statusSizeEl.textContent = "";
    return;
  }
  const rtt = sessionRtt.get(view.id);
  statusSizeEl.textContent = rtt === undefined ? `${view.size.cols} × ${view.size.rows}` : `${view.size.cols} × ${view.size.rows} · ${rtt} ms`;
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

async function resolveSecret(view: SessionView, allowVault: boolean): Promise<string | null> {
  const cached = sessionSecrets.get(view.id);
  if (cached) return cached;
  if (allowVault && api) {
    const fromVault = (await api.revealSecret(view.profile.name)) ?? "";
    if (fromVault) {
      sessionSecrets.set(view.id, fromVault);
      return fromVault;
    }
  }
  if (view.profile.authKind === "password") return null;
  return cached ?? "";
}

function rememberSecret(id: string, secret: string): void {
  if (secret) sessionSecrets.set(id, secret);
  else if (!sessionSecrets.has(id)) sessionSecrets.set(id, "");
}

async function openOnView(view: SessionView, secret: string, silent: boolean): Promise<boolean> {
  const c = client;
  if (!c?.connected) {
    view.fail("引擎连接未就绪");
    return false;
  }
  view.setClient(c);
  const { cols, rows } = view.size;
  const profile = view.profile;
  const params: OpenSessionParams = {
    id: view.id,
    host: profile.host,
    cols,
    rows,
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
    if (view.id === activeId) setSessionStatus(result.target ?? targetLabel(profile));
    return true;
  } catch (err) {
    view.fail(String(err));
    if (view.id === activeId) setSessionStatus(`${profile.name} 连接失败: ${String(err)}`);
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
        if (view.id === activeId) setSessionStatus(`${view.profile.name || view.profile.host} 缺少凭据，请点击重新连接`);
        continue;
      }
      await openOnView(view, secret, true);
    }
    const focused = activeId ? sessions.get(activeId) : undefined;
    if (focused?.state === "open") {
      focused.focus();
      setSessionStatus(targetLabel(focused.profile));
    }
    // 当前界面尚未接入 SFTP / 监控；隧道按计划不自动重放。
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
    if (id === activeId) refreshSizeStatus();
    return;
  }
  if (evt.event === "session.disconnected") {
    const view = sessions.get(String(evt.data.id));
    const name = view?.profile.name || view?.profile.host || "会话";
    setSessionStatus(`${name} 连接已断开，可点击「重新连接」恢复`);
    return;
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
    return;
  }
  if (evt.event === "session.error") {
    const view = sessions.get(String(evt.data.id));
    const message = String(evt.data.message ?? "会话错误");
    view?.notice(message);
    setSessionStatus(message);
  }
}

type HostKeyRequest = {
  id: string;
  host: string;
  port: number;
  fingerprint: string;
  algorithm: string;
  known: boolean;
  changed: boolean;
};

function promptHostKey(req: HostKeyRequest): Promise<void> {
  return new Promise((resolve) => {
    const view = sessions.get(req.id);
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

/** keyboard-interactive / 2FA 动态表单：echo=false 的项渲染为密码框 */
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
    return (client?.request("auth.passphrase.respond", { id, passphrase: null }) ?? Promise.resolve()).then(
      () => undefined,
      () => undefined,
    );
  }
  return new Promise((resolve) => {
    const id = String(data.id ?? "");
    el("pass-prompt").textContent = String(data.prompt || "请输入私钥口令");
    const input = el<HTMLInputElement>("pass-input");
    input.value = "";
    const sessionId = String(data.sessionId ?? "");
    const done = async (value: string | null) => {
      passDialog.close();
      if (value && sessionId) rememberSecret(sessionId, value);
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

    const edit = document.createElement("button");
    edit.type = "button";
    edit.className = "conn-action";
    edit.title = "编辑";
    edit.textContent = "✎";
    edit.onclick = (event) => {
      event.stopPropagation();
      openDialog(profile);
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

    actions.append(edit, del);
    item.append(body, actions);
    item.onclick = () => void connectSaved(profile);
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

function openDialog(profile?: ConnectionProfile): void {
  resetForm();
  if (profile) {
    fillForm(profile);
    f.hint.textContent = "已载入保存的连接；口令留空则使用已加密保存的凭据。";
  }
  connectDialog.showModal();
  if (!profile) f.host.focus();
  else if (profile.authKind === "password") f.secret.focus();
  else if (profile.authKind === "key") f.keyPath.focus();
  else f.host.focus();
}

async function connectSaved(profile: ConnectionProfile): Promise<void> {
  const secret = api ? ((await api.revealSecret(profile.name)) ?? "") : "";
  if (profile.authKind === "password" && !secret) {
    openDialog(profile);
    f.hint.textContent = "这条连接没有保存密码，请输入后再连。";
    return;
  }
  if (profile.authKind === "key" && !profile.privateKeyPath) {
    openDialog(profile);
    f.hint.textContent = "请填写私钥路径。";
    return;
  }
  await startSession(profile, secret);
}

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

  let secret = profile.authKind === "password" ? f.secret.value : profile.authKind === "key" ? f.passphrase.value : "";
  if (!secret && (profile.authKind === "password" || profile.authKind === "key") && api) {
    secret = (await api.revealSecret(profile.name)) ?? "";
  }

  if (f.save.checked && api) {
    const res = await api.saveConnection(profile, secret || null);
    if (!res.ok) {
      f.hint.textContent = res.error ?? "保存失败";
      return;
    }
    if (secret && res.storedSecret === false) {
      f.hint.textContent = "连接已保存，但系统凭据存储不可用，口令未保存。";
    }
    await refreshSaved();
  }

  connectDialog.close();
  await startSession(profile, secret);
}

function buildAuth(profile: ConnectionProfile, secret: string): OpenSessionParams["auth"] {
  switch (profile.authKind) {
    case "password":
      return { type: "password", password: secret };
    case "key":
      return {
        type: "key",
        ...(profile.privateKeyPath ? { privateKeyPath: profile.privateKeyPath } : {}),
        ...(secret ? { passphrase: secret } : {}),
      };
    case "agent":
      return { type: "agent" };
    case "keyboard-interactive":
      return { type: "keyboard-interactive" };
    default:
      return { type: "auto" };
  }
}

async function startSession(profile: ConnectionProfile, secret: string): Promise<void> {
  let c: EngineClient;
  try {
    c = await ensureClient();
  } catch (err) {
    setEngineStatus(String(err));
    return;
  }

  const id = `s${++seq}`;
  const view = new SessionView(id, profile, c, hostEl);
  view.onRetry = () => void reconnect(view);
  view.onCloseRequest = () => void closeSession(id);
  sessions.set(id, view);
  rememberSecret(id, secret);
  resumeAfterHeal.add(id);
  activate(id);
  renderTabs();
  emptyEl.hidden = true;
  setSessionStatus(`正在连接 ${targetLabel(profile)} ...`);
  schedulePersist();
  await openOnView(view, secret, false);
}

function activate(id: string): void {
  if (!sessions.has(id)) return;
  activeId = id;
  sessions.forEach((view, key) => (key === id ? view.show() : view.hide()));
  const view = sessions.get(id)!;
  if (view.state === "open") {
    setSessionStatus(targetLabel(view.profile));
    view.focus();
  } else if (view.state === "closed") {
    setSessionStatus(`${view.profile.name || view.profile.host} 已断开，请点击重新连接`);
  }
  renderTabs();
  refreshSizeStatus();
  schedulePersist();
}

function renderTabs(): void {
  tabsEl.replaceChildren();
  for (const [id, view] of sessions) {
    const tab = document.createElement("div");
    tab.className = `tab ${view.state}${id === activeId ? " active" : ""}`;
    tab.dataset.sessionId = id;
    tab.setAttribute("role", "tab");

    const dot = document.createElement("span");
    dot.className = "tab-dot";

    const label = document.createElement("span");
    label.className = "tab-label";
    const suffix = view.state === "connecting" ? " …" : view.state === "closed" ? " · 已结束" : "";
    label.textContent = `${view.profile.name}${suffix}`;

    const close = document.createElement("button");
    close.className = "tab-close";
    close.type = "button";
    close.textContent = "×";
    close.title = "关闭会话";
    close.onclick = (event) => {
      event.stopPropagation();
      void closeSession(id);
    };

    tab.onclick = () => activate(id);
    tab.append(dot, label, close);
    tabsEl.appendChild(tab);
  }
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
    openDialog(view.profile);
    f.hint.textContent = "请输入口令后连接。";
    return;
  }
  rememberSecret(view.id, secret);
  resumeAfterHeal.add(view.id);
  view.prepareEngineRestart("正在重新连接…");
  setSessionStatus(`正在连接 ${targetLabel(view.profile)} ...`);
  await openOnView(view, secret, false);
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
  if (activeId === id) {
    const nextId = [...sessions.keys()].at(-1) ?? null;
    if (nextId) {
      activate(nextId);
    } else {
      activeId = null;
      emptyEl.hidden = false;
      setSessionStatus("");
      renderTabs();
      refreshSizeStatus();
    }
  } else {
    renderTabs();
  }
  schedulePersist();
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
el("connect-form").onsubmit = (event) => {
  event.preventDefault();
  void submitConnect();
};
el("f-cancel").onclick = () => {
  connectDialog.close();
  sessions.get(activeId ?? "")?.focus();
};
el("empty-new").onclick = () => openDialog();
el("tab-add").onclick = () => openDialog();
el("sidebar-new").onclick = () => openDialog();

hostEl.addEventListener("mousedown", () => {
  sessions.get(activeId ?? "")?.focus();
});

hostEl.addEventListener("contextmenu", (event) => {
  const view = activeId ? sessions.get(activeId) : undefined;
  if (!view || view.state !== "open") return;
  event.preventDefault();
  showTermMenu(event.clientX, event.clientY);
});

termMenu.onclick = (event) => {
  const action = (event.target as HTMLElement).dataset.action;
  const view = activeId ? sessions.get(activeId) : undefined;
  if (!view) return;
  if (action === "copy") view.copySelection();
  if (action === "paste") view.pasteClipboard();
  hideTermMenu();
};

window.addEventListener("click", (event) => {
  if (!termMenu.hidden && !termMenu.contains(event.target as Node)) hideTermMenu();
});

window.addEventListener("keydown", (event) => {
  const key = event.key.toLowerCase();
  if (event.ctrlKey && !event.shiftKey && key === "t") {
    event.preventDefault();
    openDialog();
    return;
  }
  if (event.ctrlKey && !event.shiftKey && key === "w") {
    event.preventDefault();
    if (activeId) void closeSession(activeId);
    return;
  }
  if (event.ctrlKey && event.key === "Tab") {
    event.preventDefault();
    const ids = [...sessions.keys()];
    if (ids.length < 2 || !activeId) return;
    const idx = ids.indexOf(activeId);
    const next = event.shiftKey ? ids[(idx - 1 + ids.length) % ids.length] : ids[(idx + 1) % ids.length];
    activate(next);
    return;
  }
  if (event.ctrlKey && event.shiftKey && key === "c") {
    const view = activeId ? sessions.get(activeId) : undefined;
    if (view?.hasSelection()) {
      event.preventDefault();
      view.copySelection();
    }
    return;
  }
  if (event.ctrlKey && event.shiftKey && key === "v") {
    const view = activeId ? sessions.get(activeId) : undefined;
    if (view?.state === "open") {
      event.preventDefault();
      view.pasteClipboard();
    }
  }
});

window.addEventListener("resize", () => {
  sessions.get(activeId ?? "")?.fitNow();
  refreshSizeStatus();
});

function isSavedProfile(profile: ConnectionProfile): boolean {
  return savedProfiles.some((item) => item.name === profile.name);
}

function snapshotWorkspace(): WorkspaceState {
  const tabs: WorkspaceTab[] = [];
  for (const view of sessions.values()) {
    const profile = sanitizeProfile(view.profile);
    if (!profile) continue;
    tabs.push({
      profile,
      layout: paneLayout(view.id),
      activePaneKey: view.id,
    });
  }
  const ids = [...sessions.keys()];
  const activeTabIndex = Math.max(0, ids.indexOf(activeId ?? ""));
  return {
    version: emptyWorkspace().version,
    activeTabIndex: ids.length ? activeTabIndex : 0,
    tabs,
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
  const view = new SessionView(id, profile, clientForView, hostEl);
  view.onRetry = () => void reconnect(view);
  view.onCloseRequest = () => void closeSession(id);
  sessions.set(id, view);
  return view;
}

async function restorePane(profile: ConnectionProfile, clientForView: EngineClient): Promise<void> {
  const view = createRestoredView(profile, clientForView);
  const saved = isSavedProfile(profile);
  if (saved) {
    const secret = api ? ((await api.revealSecret(profile.name)) ?? "") : "";
    rememberSecret(view.id, secret);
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
  const restoredIds: string[] = [];
  for (const tab of workspace.tabs) {
    const profile = sanitizeProfile(tab.profile);
    if (!profile) continue;
    const paneKeys = layoutPaneKeys(tab.layout);
    const panes = paneKeys.length ? paneKeys : [tab.activePaneKey];
    // 当前界面仍是一标签一窗格：按布局中的窗格逐个恢复；多余窗格会成为独立标签，直到分屏落地。
    for (const _paneKey of panes) {
      const before = sessions.size;
      await restorePane(profile, engine);
      const created = [...sessions.keys()].at(-1);
      if (created && sessions.size > before) restoredIds.push(created);
    }
  }

  if (!restoredIds.length) {
    emptyEl.hidden = sessions.size === 0;
    return;
  }
  const index = Math.min(Math.max(workspace.activeTabIndex, 0), restoredIds.length - 1);
  activate(restoredIds[index] ?? restoredIds[0]!);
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
  api?.onEnginePort(onEnginePort);
  try {
    await ensureClient();
  } catch (err) {
    setEngineStatus(String(err));
  }
  await refreshSaved();
  await maybeRestoreWorkspace();
})();
