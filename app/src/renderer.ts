import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";

declare global {
  interface Window {
    rusTerm?: {
      getEnginePort: () => Promise<number | null>;
      onEnginePort: (cb: (port: number) => void) => void;
    };
  }
}

const statusEl = document.getElementById("status") as HTMLDivElement;
const container = document.getElementById("terminal") as HTMLDivElement;

const terminal = new Terminal({
  cursorBlink: true,
  fontSize: 14,
  fontFamily: "Cascadia Mono, Consolas, monospace",
  theme: { background: "#111318", foreground: "#e6e6e6" },
});
const fitAddon = new FitAddon();
terminal.loadAddon(fitAddon);
terminal.open(container);
fitAddon.fit();

window.addEventListener("resize", () => fitAddon.fit());

let ws: WebSocket | null = null;
let connectedPort: number | null = null;

function setStatus(text: string): void {
  statusEl.textContent = text;
}

function connect(port: number): void {
  if (connectedPort === port && ws && ws.readyState <= WebSocket.OPEN) return;
  connectedPort = port;
  ws?.close();

  setStatus(`connecting 127.0.0.1:${port} ...`);
  ws = new WebSocket(`ws://127.0.0.1:${port}`);

  ws.onopen = () => {
    setStatus(`connected 127.0.0.1:${port}`);
    ws?.send(JSON.stringify({ id: 1, method: "engine.ping", params: {} }));
  };
  ws.onmessage = (event) => {
    terminal.writeln(`\r\n[engine] ${String(event.data)}\r\n`);
  };
  ws.onclose = () => setStatus(`disconnected 127.0.0.1:${port}`);
  ws.onerror = () => setStatus(`connection error 127.0.0.1:${port}`);
}

async function init(): Promise<void> {
  const api = window.rusTerm;
  if (!api) {
    setStatus("preload bridge unavailable");
    return;
  }

  setStatus("waiting for engine ...");
  api.onEnginePort((port) => connect(port));

  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline) {
    const port = await api.getEnginePort();
    if (port !== null) {
      connect(port);
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, 300));
  }
  setStatus("engine not running (start the engine binary or set RUS_TERM_ENGINE)");
}

void init();
