import { EngineClient, type EngineEvent, type OpenSessionParams } from "./engine-client";
import { SessionView } from "./session-view";
import type { AuthKind, BridgeApi, ConnectionProfile } from "./shared";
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
  save: el<HTMLInputElement>("f-save"),
  hint: el<HTMLDivElement>("f-hint"),
};

function el<T extends HTMLElement>(id: string): T {
  return document.getElementById(id) as T;
}

let api: BridgeApi | null = null;
let client: EngineClient | null = null;
const sessions = new Map<string, SessionView>();
let activeId: string | null = null;
let seq = 0;
let authKind: AuthKind = "password";
let savedProfiles: ConnectionProfile[] = [];

function setEngineStatus(text: string): void {
  statusEngineEl.textContent = text;
}

function setSessionStatus(text: string): void {
  statusSessionEl.textContent = text;
}

function refreshSizeStatus(): void {
  const view = activeId ? sessions.get(activeId) : undefined;
  statusSizeEl.textContent = view ? `${view.size.cols} × ${view.size.rows}` : "";
}

async function ensureClient(): Promise<EngineClient> {
  if (client?.connected) return client;
  api = window.rusTerm ?? null;
  if (!api) throw new Error("preload 桥接不可用");

  let port = await api.getEnginePort();
  if (port === null) {
    const deadline = Date.now() + 10_000;
    while (port === null && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 300));
      port = await api.getEnginePort();
    }
  }
  if (port === null) throw new Error("引擎未运行（构建产物缺失或未启动）");

  const next = new EngineClient(port);
  await next.connect();
  next.onEvent(handleEvent);
  next.onClose(() => {
    setEngineStatus("与引擎连接断开");
    client = null;
    sessions.forEach((view) => view.markClosed(null));
    renderTabs();
    refreshSizeStatus();
  });
  client = next;
  setEngineStatus(`引擎就绪  127.0.0.1:${port}`);
  return next;
}

function handleEvent(evt: EngineEvent): void {
  if (evt.event === "hostkey.verify") {
    void promptHostKey(evt.data as unknown as HostKeyRequest);
    return;
  }
  if (evt.event === "session.exit") {
    const view = sessions.get(String(evt.data.id));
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
    const who = view ? `${view.profile.username}@` : "";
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
    meta.textContent = `${profile.username}@${profile.host}:${profile.port}`;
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

function resetForm(): void {
  f.name.value = "";
  f.host.value = "";
  f.port.value = "22";
  f.username.value = "";
  f.secret.value = "";
  f.keyPath.value = "";
  f.passphrase.value = "";
  f.save.checked = false;
  f.hint.textContent = "";
  setAuthKind("password");
}

function fillForm(profile: ConnectionProfile): void {
  f.name.value = profile.name;
  f.host.value = profile.host;
  f.port.value = String(profile.port);
  f.username.value = profile.username;
  f.keyPath.value = profile.privateKeyPath ?? "";
  f.secret.value = "";
  f.passphrase.value = "";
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
  else f.keyPath.focus();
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
    name: f.name.value.trim() || `${f.username.value}@${f.host.value}`,
    host: f.host.value.trim(),
    port: Number(f.port.value) || 22,
    username: f.username.value.trim(),
    authKind,
    privateKeyPath: f.keyPath.value.trim() || undefined,
  };
  if (!profile.host || !profile.username) {
    f.hint.textContent = "主机和用户名必填";
    return;
  }
  if (profile.authKind === "key" && !profile.privateKeyPath) {
    f.hint.textContent = "请填写私钥路径";
    return;
  }

  let secret = profile.authKind === "password" ? f.secret.value : f.passphrase.value;
  if (!secret && api) secret = (await api.revealSecret(profile.name)) ?? "";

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
  activate(id);
  renderTabs();
  emptyEl.hidden = true;
  setSessionStatus(`正在连接 ${profile.username}@${profile.host}:${profile.port} ...`);

  const { cols, rows } = view.size;
  const params: OpenSessionParams = {
    id,
    host: profile.host,
    port: profile.port,
    username: profile.username,
    cols,
    rows,
    auth:
      profile.authKind === "password"
        ? { type: "password", password: secret }
        : {
            type: "key",
            privateKeyPath: profile.privateKeyPath ?? "",
            ...(secret ? { passphrase: secret } : {}),
          },
  };

  try {
    const result = await c.request<{ id: string; channel: number }>("session.open", { ...params });
    view.attach(result.channel);
    setSessionStatus(`${profile.username}@${profile.host}:${profile.port}`);
  } catch (err) {
    view.fail(String(err));
    setSessionStatus(`${profile.name} 连接失败: ${String(err)}`);
  }
  renderTabs();
  refreshSizeStatus();
}

function activate(id: string): void {
  if (!sessions.has(id)) return;
  activeId = id;
  sessions.forEach((view, key) => (key === id ? view.show() : view.hide()));
  const view = sessions.get(id)!;
  if (view.state === "open") {
    setSessionStatus(`${view.profile.username}@${view.profile.host}:${view.profile.port}`);
    view.focus();
  }
  renderTabs();
  refreshSizeStatus();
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
  const secret = api ? ((await api.revealSecret(view.profile.name)) ?? "") : "";
  await startSession(view.profile, secret);
  void closeSession(view.id, false);
}

async function closeSession(id: string, notifyEngine = true): Promise<void> {
  const view = sessions.get(id);
  if (!view) return;
  if (notifyEngine && view.state === "open") client?.notify("session.close", { id });
  view.dispose();
  sessions.delete(id);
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

void (async () => {
  setEngineStatus("等待引擎启动 ...");
  api = window.rusTerm ?? null;
  try {
    await ensureClient();
  } catch (err) {
    setEngineStatus(String(err));
  }
  await refreshSaved();
})();
