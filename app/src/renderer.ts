import { EngineClient, type EngineEvent, type OpenSessionParams } from "./engine-client";
import { SessionView } from "./session-view";
import type { BridgeApi, ConnectionProfile } from "./shared";
import "./styles.css";

declare global {
  interface Window {
    rusTerm?: BridgeApi;
  }
}

const tabsEl = document.getElementById("tabs") as HTMLDivElement;
const hostEl = document.getElementById("terminal-host") as HTMLDivElement;
const statusEl = document.getElementById("status") as HTMLDivElement;
const emptyEl = document.getElementById("empty") as HTMLDivElement;
const connectDialog = document.getElementById("connect-dialog") as HTMLDialogElement;
const hostkeyDialog = document.getElementById("hostkey-dialog") as HTMLDialogElement;

const f = {
  name: el<HTMLInputElement>("f-name"),
  host: el<HTMLInputElement>("f-host"),
  port: el<HTMLInputElement>("f-port"),
  username: el<HTMLInputElement>("f-username"),
  authKind: el<HTMLSelectElement>("f-auth-kind"),
  secret: el<HTMLInputElement>("f-secret"),
  keyPath: el<HTMLInputElement>("f-key-path"),
  save: el<HTMLInputElement>("f-save"),
  saved: el<HTMLSelectElement>("f-saved"),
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

function setStatus(text: string): void {
  statusEl.textContent = text;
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
    setStatus("与引擎连接断开");
    client = null;
    sessions.forEach((view) => view.markClosed(null));
    renderTabs();
  });
  client = next;
  setStatus(`引擎已连接 127.0.0.1:${port}`);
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
      setStatus(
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
    setStatus(message);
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
    const detail = el("hk-detail");
    title.textContent = req.changed ? "主机密钥已变更！" : "确认主机密钥";
    const who = view ? `${view.profile.username}@` : "";
    detail.textContent = `${who}${req.host}:${req.port}\n${req.algorithm}  SHA256 指纹:\n${req.fingerprint}`;
    el<HTMLSpanElement>("hk-changed").hidden = !req.changed;

    const accept = el("hk-accept");
    const reject = el("hk-reject");
    const answer = async (ok: boolean) => {
      accept.onclick = null;
      reject.onclick = null;
      hostkeyDialog.close();
      try {
        await client?.request("hostkey.respond", { id: req.id, accept: ok });
      } catch (err) {
        setStatus(`主机密钥应答失败: ${String(err)}`);
      }
      resolve();
    };
    accept.onclick = () => void answer(true);
    reject.onclick = () => void answer(false);
    hostkeyDialog.showModal();
  });
}

async function refreshSaved(): Promise<void> {
  if (!api) return;
  const list = await api.listConnections();
  f.saved.replaceChildren();
  const placeholder = document.createElement("option");
  placeholder.value = "";
  placeholder.textContent = list.length ? "（未选择已保存连接）" : "（暂无已保存连接）";
  f.saved.appendChild(placeholder);
  for (const profile of list) {
    const opt = document.createElement("option");
    opt.value = profile.name;
    opt.textContent = `${profile.name} — ${profile.username}@${profile.host}:${profile.port}`;
    f.saved.appendChild(opt);
  }
}

function openDialog(): void {
  f.hint.textContent = "";
  void refreshSaved();
  connectDialog.showModal();
  f.host.focus();
}

async function loadSaved(name: string): Promise<void> {
  if (!api || !name) return;
  const list = await api.listConnections();
  const profile = list.find((item) => item.name === name);
  if (!profile) return;
  f.name.value = profile.name;
  f.host.value = profile.host;
  f.port.value = String(profile.port);
  f.username.value = profile.username;
  f.authKind.value = profile.authKind;
  f.keyPath.value = profile.privateKeyPath ?? "";
  f.secret.value = "";
  syncAuthFields();
  f.hint.textContent = "已载入保存的连接；口令留空则使用已加密保存的凭据。";
}

function syncAuthFields(): void {
  const isPassword = f.authKind.value === "password";
  f.secret.hidden = !isPassword;
  el("f-secret-label").hidden = !isPassword;
  f.keyPath.hidden = isPassword;
  el("f-key-label").hidden = isPassword;
}

async function submitConnect(): Promise<void> {
  const profile: ConnectionProfile = {
    name: f.name.value.trim() || `${f.username.value}@${f.host.value}`,
    host: f.host.value.trim(),
    port: Number(f.port.value) || 22,
    username: f.username.value.trim(),
    authKind: f.authKind.value as ConnectionProfile["authKind"],
    privateKeyPath: f.keyPath.value.trim() || undefined,
  };
  if (!profile.host || !profile.username) {
    f.hint.textContent = "主机和用户名必填";
    return;
  }

  let secret = f.secret.value;
  if (!secret && api) secret = (await api.revealSecret(profile.name)) ?? "";

  if (f.save.checked && api) {
    const res = await api.saveConnection(profile, secret || null);
    if (!res.ok) {
      f.hint.textContent = res.error ?? "保存失败";
      return;
    }
    if (secret && res.ok && res.storedSecret === false) {
      f.hint.textContent = "连接已保存，但系统凭据存储不可用，口令未保存。";
    }
  }

  connectDialog.close();
  await startSession(profile, secret);
}

async function startSession(profile: ConnectionProfile, secret: string): Promise<void> {
  let c: EngineClient;
  try {
    c = await ensureClient();
  } catch (err) {
    setStatus(String(err));
    return;
  }

  const id = `s${++seq}`;
  const view = new SessionView(id, profile, c, hostEl);
  sessions.set(id, view);
  activate(id);
  renderTabs();
  emptyEl.hidden = true;
  setStatus(`正在连接 ${profile.username}@${profile.host}:${profile.port} ...`);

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
        : { type: "key", privateKeyPath: profile.privateKeyPath ?? "" },
  };

  try {
    const result = await c.request<{ id: string; channel: number }>("session.open", { ...params });
    view.attach(result.channel);
    setStatus(`${profile.name} 已连接（通道 ${result.channel}）`);
  } catch (err) {
    view.fail(String(err));
    setStatus(`${profile.name} 连接失败: ${String(err)}`);
  }
  renderTabs();
}

function activate(id: string): void {
  if (!sessions.has(id)) return;
  activeId = id;
  sessions.forEach((view, key) => (key === id ? view.show() : view.hide()));
  renderTabs();
}

function renderTabs(): void {
  tabsEl.replaceChildren();
  for (const [id, view] of sessions) {
    const tab = document.createElement("div");
    tab.className = `tab${id === activeId ? " active" : ""}${view.state === "closed" ? " closed" : ""}`;
    tab.dataset.sessionId = id;

    const label = document.createElement("span");
    label.className = "tab-label";
    const suffix =
      view.state === "connecting" ? "…" : view.state === "closed" ? ` (退出${view.exitCode ?? "?"})` : "";
    label.textContent = `${view.profile.name}${suffix}`;

    const close = document.createElement("button");
    close.className = "tab-close";
    close.textContent = "×";
    close.title = "关闭会话";
    close.onclick = (event) => {
      event.stopPropagation();
      void closeSession(id);
    };

    tab.onclick = () => activate(id);
    tab.appendChild(label);
    tab.appendChild(close);
    tabsEl.appendChild(tab);
  }

  const add = document.createElement("button");
  add.className = "tab-add";
  add.id = "tab-add";
  add.textContent = "+ 新建连接";
  add.onclick = openDialog;
  tabsEl.appendChild(add);

  if (activeId && sessions.get(activeId)?.state === "closed") {
    const retry = document.createElement("button");
    retry.className = "tab-retry";
    retry.id = "tab-retry";
    retry.textContent = "重新连接";
    const view = sessions.get(activeId)!;
    retry.onclick = () => void reconnect(view);
    tabsEl.appendChild(retry);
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
      renderTabs();
    }
  } else {
    renderTabs();
  }
}

f.authKind.onchange = syncAuthFields;
f.saved.onchange = () => void loadSaved(f.saved.value);
// 提交按钮是 type=submit，必须拦截默认提交，否则页面会重新加载丢失状态
el("connect-form").onsubmit = (event) => {
  event.preventDefault();
  void submitConnect();
};
el("f-cancel").onclick = () => connectDialog.close();
el("f-delete").onclick = () => {
  if (!api || !f.saved.value) return;
  void api.deleteConnection(f.saved.value).then(refreshSaved);
};
el("empty-new").onclick = openDialog;

void (async () => {
  setStatus("等待引擎启动 ...");
  try {
    await ensureClient();
    openDialog();
  } catch (err) {
    setStatus(String(err));
    openDialog();
  }
})();
