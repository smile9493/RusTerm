import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { EngineClient, FRAME_STDIN } from "./engine-client";
import "@xterm/xterm/css/xterm.css";
import "./minimal.css";

const terminalEl = document.getElementById("terminal") as HTMLDivElement;
const statusEl = document.getElementById("status") as HTMLSpanElement;
const form = document.getElementById("bar") as HTMLFormElement;
const host = document.getElementById("host") as HTMLInputElement;
const port = document.getElementById("port") as HTMLInputElement;
const user = document.getElementById("user") as HTMLInputElement;
const pass = document.getElementById("pass") as HTMLInputElement;

const term = new Terminal({ cursorBlink: true, fontSize: 14 });
const fit = new FitAddon();
term.loadAddon(fit);
term.open(terminalEl);
fit.fit();

let client: EngineClient | null = null;
let channel = 0;
let sessionId = "";

function setStatus(text: string): void {
  statusEl.textContent = text;
}

async function connect(): Promise<void> {
  const bridge = (
    window as unknown as { rusTerm?: { getEnginePort?: () => Promise<number | null> } }
  ).rusTerm;
  const enginePort = bridge ? ((await bridge.getEnginePort?.()) ?? null) : null;
  if (enginePort === null) {
    setStatus("引擎未启动");
    return;
  }

  client = new EngineClient(enginePort);
  await client.connect();
  client.onBinary((chan, data) => {
    if (chan === channel) term.write(data);
  });
  client.onEvent((evt) => {
    if (evt.event === "session.exit") setStatus(`会话结束 code=${String(evt.data.code)}`);
    if (evt.event === "session.error") setStatus(String(evt.data.message));
  });
  client.onClose(() => setStatus("与引擎断开"));

  const opened = await client.request<{ id: string; channel: number }>("session.open", {
    id: "s1",
    host: host.value.trim(),
    port: Number(port.value) || 22,
    username: user.value.trim(),
    auth: { type: "password", password: pass.value },
    cols: term.cols,
    rows: term.rows,
  });
  sessionId = opened.id;
  channel = opened.channel;
  setStatus(`已连接 ${user.value}@${host.value}:${port.value}（通道 ${channel}）`);
  term.focus();
}

// 输入走二进制帧：[FRAME_STDIN][channel BE][utf8]
const encoder = new TextEncoder();
term.onData((data) => {
  if (!client) return;
  const bytes = encoder.encode(data);
  const frame = new Uint8Array(5 + bytes.length);
  frame[0] = FRAME_STDIN;
  new DataView(frame.buffer).setUint32(1, channel, false);
  frame.set(bytes, 5);
  client.sendBinary(frame);
});

term.onResize(({ cols, rows }) => {
  if (client && sessionId) client.notify("session.resize", { id: sessionId, cols, rows });
});

window.addEventListener("resize", () => fit.fit());
form.onsubmit = (event) => {
  event.preventDefault();
  connect().catch((err) => setStatus(String(err)));
};
