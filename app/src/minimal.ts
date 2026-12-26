import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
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

let sessionId = "";
let connectionId = "";

function setStatus(text: string): void {
  statusEl.textContent = text;
}

async function connect(): Promise<void> {
  const bridge = window.rusTerm;
  if (!bridge) {
    setStatus("preload 桥接不可用");
    return;
  }
  bridge.onPtyOutput(sessionId || "__pending__", () => {});

  const openedConn = await bridge.openConnection({
    profile: {
      name: host.value.trim(),
      host: host.value.trim(),
      port: Number(port.value) || 22,
      username: user.value.trim(),
      authKind: "password",
    },
    secret: pass.value,
  });
  connectionId = openedConn.connectionId;
  const sid = `minimal-${Date.now()}`;
  sessionId = sid;
  bridge.onPtyOutput(sid, (data) => term.write(data));
  await bridge.openPty({ connectionId, id: sid, cols: term.cols, rows: term.rows });
  setStatus(`已连接 ${user.value}@${host.value}:${port.value}`);
  term.focus();
}

term.onData((data) => {
  if (sessionId) window.rusTerm?.ptyWrite(sessionId, data);
});

term.onResize(({ cols, rows }) => {
  if (sessionId) void window.rusTerm?.ptyResize(sessionId, cols, rows);
});

window.addEventListener("resize", () => fit.fit());
form.onsubmit = (event) => {
  event.preventDefault();
  if (connectionId) {
    void window.rusTerm?.closeConnection(connectionId);
    connectionId = "";
    sessionId = "";
  }
  connect().catch((err) => setStatus(String(err)));
};
