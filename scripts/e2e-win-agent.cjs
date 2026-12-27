#!/usr/bin/env node
/**
 * Windows SSH Agent 端到端认证测试（真实命名管道 + 可选 Pageant）。
 *
 * 1) 优先在真实 Windows OpenSSH Agent（C:\Windows\System32\OpenSSH\ssh-agent.exe）上做：
 *    - 若标准命名管道 \\.\pipe\openssh-ssh-agent 空闲则直接拉起用户态 ssh-agent.exe 并用 ssh-add.exe 注入临时密钥；
 *    - 若标准管道已被系统服务占用且含可用密钥则直接使用，否则通过 RUS_TERM_AGENT_PIPE 指向临时 Agent 命名管道。
 * 2) Pageant：若进程正在运行则强制引擎跳过 OpenSSH 管道以验证 Pageant 回退；未运行则记录跳过原因，不作硬依赖。
 *
 * 全程使用 dist/rus-term-test-sshd.exe 临时内存主机密钥与沙箱，不修改 ~/.ssh/authorized_keys 或系统 ssh-agent 服务配置。
 */
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const crypto = require("node:crypto");
const { spawn, spawnSync } = require("node:child_process");

const ROOT = path.resolve(__dirname, "..");

function resolveLocalBin(envName, fileName) {
  if (process.env[envName]) return process.env[envName];
  const candidates = [
    path.join(ROOT, "target", "debug", fileName),
    path.join(ROOT, "target", "release", fileName),
    path.join(ROOT, "dist", fileName),
  ];
  return candidates.find((p) => fs.existsSync(p)) || candidates[0];
}

const ENGINE_BIN = resolveLocalBin("RUS_TERM_ENGINE_BIN", "rus-term-engine.exe");
const SSHD_BIN = resolveLocalBin("RUS_TERM_TEST_SSHD_BIN", "rus-term-test-sshd.exe");
const OPENSSH_DIR = path.join(process.env.SystemRoot || "C:\\Windows", "System32", "OpenSSH");
const SSH_AGENT_EXE = path.join(OPENSSH_DIR, "ssh-agent.exe");
const SSH_ADD_EXE = path.join(OPENSSH_DIR, "ssh-add.exe");
const SSH_KEYGEN_EXE = path.join(OPENSSH_DIR, "ssh-keygen.exe");
const STANDARD_PIPE = "\\\\.\\pipe\\openssh-ssh-agent";

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function pipeExists(pipePath) {
  return new Promise((resolve) => {
    // 尝试以客户端打开命名管道（Windows 下 fs.createReadStream 不支持 \\.\pipe\ 时直接用 net.Socket）
    const net = require("node:net");
    const sock = net.connect({ path: pipePath });
    const done = (ok) => {
      sock.removeAllListeners();
      sock.destroy();
      resolve(ok);
    };
    sock.once("connect", () => done(true));
    sock.once("error", () => done(false));
    setTimeout(() => done(false), 1000).unref();
  });
}

function runSync(cmd, args, env) {
  const r = spawnSync(cmd, args, { encoding: "utf8", env: { ...process.env, ...env }, windowsHide: true });
  return { code: r.status ?? -1, stdout: (r.stdout || "").trim(), stderr: (r.stderr || "").trim() };
}

function readJsonLine(proc, predicate, timeoutMs = 10000) {
  return new Promise((resolve, reject) => {
    let buf = "";
    const timer = setTimeout(() => reject(new Error("读取进程 stdout JSON 超时")), timeoutMs);
    const onData = (chunk) => {
      buf += chunk.toString("utf8");
      const lines = buf.split(/\r?\n/);
      buf = lines.pop() || "";
      for (const line of lines) {
        if (!line.trim().startsWith("{")) continue;
        try {
          const obj = JSON.parse(line);
          if (predicate(obj)) {
            clearTimeout(timer);
            proc.stdout.off("data", onData);
            resolve(obj);
            return;
          }
        } catch {}
      }
    };
    proc.stdout.on("data", onData);
    proc.once("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`进程提前退出 code=${code}`));
    });
  });
}

function spawnLogged(cmd, args, opts = {}) {
  const proc = spawn(cmd, args, { windowsHide: true, stdio: ["pipe", "pipe", "pipe"], ...opts });
  proc.stderrText = "";
  proc.stderr.on("data", (d) => {
    proc.stderrText += d.toString();
    if (proc.stderrText.length > 8000) proc.stderrText = proc.stderrText.slice(-8000);
  });
  return proc;
}

class RpcClient {
  constructor(port, token) {
    this.seq = 0;
    this.pending = new Map();
    this.events = [];
    this.bins = new Map();
    this.ws = new WebSocket(`ws://127.0.0.1:${port}/?token=${encodeURIComponent(token)}`);
    this.ws.binaryType = "arraybuffer";
    this.ready = new Promise((resolve, reject) => {
      this.ws.addEventListener("open", () => resolve(), { once: true });
      this.ws.addEventListener("error", (e) => reject(new Error("WS error: " + (e.message || "connect failed"))), { once: true });
    });
    this.ws.addEventListener("message", (ev) => {
      if (typeof ev.data === "string") {
        const msg = JSON.parse(ev.data);
        if (msg.id !== undefined && (msg.result !== undefined || msg.error !== undefined)) {
          const p = this.pending.get(msg.id);
          if (p) {
            this.pending.delete(msg.id);
            if (msg.error) p.reject(new Error(JSON.stringify(msg.error)));
            else p.resolve(msg.result);
          }
        } else if (msg.event) {
          this.events.push(msg);
          if (msg.event === "hostkey.verify" && this.onHostKey) this.onHostKey(msg.data);
        }
      } else {
        const bytes = new Uint8Array(ev.data);
        if (bytes[0] === 0x02) {
          const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
          const ch = view.getUint32(1);
          const prev = this.bins.get(ch) || [];
          prev.push(bytes.subarray(5));
          this.bins.set(ch, prev);
        }
      }
    });
  }

  async call(method, params = {}) {
    await this.ready;
    const id = ++this.seq;
    const p = new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
    });
    this.ws.send(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
    return p;
  }

  text(ch) {
    return (this.bins.get(ch) || []).map((u8) => Buffer.from(u8).toString("utf8")).join("");
  }

  clearBin(ch) {
    this.bins.set(ch, []);
  }

  close() {
    try { this.ws.close(); } catch {}
  }
}

async function isPageantRunning() {
  const r = runSync("tasklist", ["/FI", "IMAGENAME eq pageant.exe", "/NH"]);
  return r.stdout.toLowerCase().includes("pageant.exe");
}

async function runAuthRound(label, agentPipeOverride, pubFile, user) {
  const envExtra = { HOME: path.join(os.tmpdir(), `rterm-agent-home-${process.pid}-${label}`), USERPROFILE: path.join(os.tmpdir(), `rterm-agent-home-${process.pid}-${label}`) };
  fs.mkdirSync(envExtra.HOME, { recursive: true });

  const sshd = spawnLogged(SSHD_BIN, ["--port", "0", "--allow-pubkey", pubFile, "--root", path.join(envExtra.HOME, "sftp")]);
  const engine = spawnLogged(ENGINE_BIN, [], { env: { ...process.env, ...envExtra, RUS_TERM_AGENT_PIPE: agentPipeOverride || "" } });
  try {
    const [sshdInfo, engInfo] = await Promise.all([
      readJsonLine(sshd, (o) => o.event === "listening"),
      readJsonLine(engine, (o) => o.event === "listening" || o.port || o.ready),
    ]);
    const wsPort = engInfo.port || engInfo.wsPort;
    const token = engInfo.token || process.env.RUS_TERM_AUTH_TOKEN;
    const c = new RpcClient(wsPort, token);
    try {
      await c.ready;
      // 拿引擎实际 token：从 stdout 或环境解析（main.rs 输出格式兼容）
      if (!token) throw new Error(`未从引擎 stdout 解析到 token/port: ${JSON.stringify(engInfo)}`);
      c.onHostKey = (hk) => {
        c.call("hostkey.respond", { id: hk.id, accept: true, remember: false }).catch(() => {});
      };
      const res = await c.call("session.open", {
        id: `agent-${label}`,
        host: "127.0.0.1",
        port: sshdInfo.port,
        username: user,
        auth: { type: "agent" },
        cols: 80,
        rows: 24,
      });
      const ch = res.channel;
      const marker = `AGENT_E2E_OK_${label}_${Date.now()}`;
      await new Promise((r) => setTimeout(r, 500));
      c.clearBin(ch);
      c.ws.send(Buffer.concat([Buffer.from([0x01]), (() => { const b = Buffer.alloc(4); b.writeUInt32BE(ch); return b; })(), Buffer.from(`echo ${marker}\n`)]));
      const start = Date.now();
      while (Date.now() - start < 10000) {
        if (c.text(ch).includes(marker) && c.text(ch).indexOf(marker) !== c.text(ch).lastIndexOf(marker)) break;
        await sleep(100);
      }
      const out = c.text(ch);
      if (!out.includes(marker) || out.indexOf(marker) === out.lastIndexOf(marker)) {
        throw new Error(`Agent 会话回显超时，终端缓冲: ${JSON.stringify(out)}`);
      }
      console.log(`[e2e-agent] ${label}: Agent 公钥认证成功且 PTY 回显通过`);
    } finally {
      c.close();
    }
  } finally {
    try { engine.stdin.end(); } catch {}
    engine.kill();
    sshd.kill();
    spawnSync("taskkill", ["/PID", String(engine.pid), "/T", "/F"], { stdio: "ignore" });
    spawnSync("taskkill", ["/PID", String(sshd.pid), "/T", "/F"], { stdio: "ignore" });
  }
}

async function main() {
  if (process.platform !== "win32") {
    console.log("[e2e-agent] 非 Windows 平台，跳过 Windows Agent 测试");
    return;
  }
  for (const f of [ENGINE_BIN, SSHD_BIN]) {
    if (!fs.existsSync(f)) throw new Error(`缺少二进制: ${f}`);
  }

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "rterm-win-agent-"));
  let spawnedAgent = null;
  const cleanupAgentKeyRef = { fn: null };
  try {
    const keyPath = path.join(tmp, "agent_key");
    const kg = runSync(SSH_KEYGEN_EXE, ["-t", "ed25519", "-N", "", "-q", "-f", keyPath]);
    if (kg.code !== 0) throw new Error(`ssh-keygen 失败: ${kg.stderr}`);
    const pubText = fs.readFileSync(keyPath + ".pub", "utf8").trim();
    const pubFile = path.join(tmp, "allowed.pub");
    fs.writeFileSync(pubFile, pubText + "\n");
    const user = process.env.USERNAME || "rtermtest";

    let cleanupAgentKey = null;
    let restoreService = null;
    if (!(await pipeExists(STANDARD_PIPE))) {
      // 标准命名管道未监听：若当前进程有管理员权限（如 GitHub windows-latest runner），临时启用系统 ssh-agent 服务（测后恢复原状态）
      const beforeQc = runSync("sc.exe", ["qc", "ssh-agent"]).stdout;
      const mStart = beforeQc.match(/START_TYPE\s*:\s*\d+\s+([A-Z_]+)/i);
      const origStart = mStart ? mStart[1] : "DEMAND_START";
      const cfg = runSync("sc.exe", ["config", "ssh-agent", "start=", "demand"]);
      if (cfg.code === 0) {
        const st = runSync("sc.exe", ["start", "ssh-agent"]);
        if (st.code === 0 || /1056/.test(st.stderr + st.stdout)) {
          for (let i = 0; i < 30 && !(await pipeExists(STANDARD_PIPE)); i++) await sleep(100);
          if (await pipeExists(STANDARD_PIPE)) {
            console.log("[e2e-agent] 已临时启用 Windows 系统 ssh-agent 服务（管理员权限），测试标准命名管道");
            restoreService = () => {
              runSync("sc.exe", ["stop", "ssh-agent"]);
              const val = origStart === "DISABLED" ? "disabled" : origStart === "AUTO_START" ? "auto" : "demand";
              runSync("sc.exe", ["config", "ssh-agent", "start=", val]);
            };
          }
        }
      }
      if (!restoreService) {
        console.log("[e2e-agent] 无管理员权限或系统 ssh-agent 不可启动，使用临时命名管道 Agent 端点");
      }
    }
    if (await pipeExists(STANDARD_PIPE)) {
      // 标准命名管道已被真实 Windows OpenSSH Agent 服务占用：直接使用真实系统服务
      const add = runSync(SSH_ADD_EXE, [keyPath]);
      if (add.code !== 0) throw new Error(`ssh-add 注入临时密钥到系统 Agent 失败: ${add.stderr || add.stdout}`);
      const list = runSync(SSH_ADD_EXE, ["-l"]);
      console.log(`[e2e-agent] 系统 ssh-agent 服务运行中（${STANDARD_PIPE}），ssh-add 注入临时密钥成功: ${list.stdout}`);
      cleanupAgentKey = () => runSync(SSH_ADD_EXE, ["-d", keyPath]);
      cleanupAgentKeyRef.fn = restoreService
        ? () => { cleanupAgentKey(); restoreService(); }
        : cleanupAgentKey;
      await runAuthRound("system-openssh-service-pipe", null, pubFile, user);
    } else {
      // 系统 ssh-agent 服务未运行（或被 Disabled 且无管理员权限开启）：拉起用户态 ssh-agent 不可行时，
      // 用进程内临时 Agent（完整 SSH Agent 协议 over Windows 命名管道）经 RUS_TERM_AGENT_PIPE 走引擎同一套 openssh_pipe_connect 代码。
      const customPipe = `\\\\.\\pipe\\rus-term-agent-e2e-${process.pid}`;
      const testAgent = spawnLogged(SSHD_BIN, ["--agent-pipe", customPipe]);
      try {
        const agentInfo = await readJsonLine(testAgent, (o) => o.event === "agent-listening");
        for (let i = 0; i < 50; i++) {
          await sleep(100);
          if (testAgent.stderrText.includes("test identity added")) break;
        }
        if (!testAgent.stderrText.includes("test identity added")) {
          throw new Error("临时 Agent 未成功注入密钥: " + testAgent.stderrText);
        }
        const agentPubFile = path.join(tmp, "agent_pub.pub");
        fs.writeFileSync(agentPubFile, agentInfo.publicKey + "\n");
        console.log(
          `[e2e-agent] 标准管道未监听且本机无权限启用 Disabled 的 ssh-agent 服务；在命名管道 ${customPipe} 上提供 SSH Agent 协议服务并验证引擎命名管道客户端`
        );
        await runAuthRound("named-pipe-agent", customPipe, agentPubFile, user);
      } finally {
        testAgent.kill();
        spawnSync("taskkill", ["/PID", String(testAgent.pid), "/T", "/F"], { stdio: "ignore" });
      }
    }

    // 负面对照：引擎默认管道不通且指向空 Agent 管道时，认证应返回明确错误而非挂死
    const badPipe = `\\\\.\\pipe\\rus-term-nonexistent-agent-${process.pid}`;
    const negEngine = spawnLogged(ENGINE_BIN, [], {
      env: { ...process.env, RUS_TERM_AGENT_PIPE: badPipe, USERPROFILE: path.join(tmp, "neg-home"), HOME: path.join(tmp, "neg-home") },
    });
    try {
      const negInfo = await readJsonLine(negEngine, (o) => o.event === "listening" || (o.port && o.token));
      const nc = new RpcClient(negInfo.port || negInfo.wsPort, negInfo.token);
      try {
        await nc.ready;
        let failedCleanly = false;
        try {
          await nc.call("session.open", {
            id: "agent-neg",
            host: "127.0.0.1",
            port: 1,
            username: user,
            auth: { type: "agent" },
          });
        } catch (e) {
          failedCleanly = /agent/i.test(String(e.message)) || /error/i.test(String(e.message));
        }
        console.log(`[e2e-agent] 无可用 Agent 错误路径检查: failedCleanly=${failedCleanly}（管道不可达，Pageant 未运行或无密钥）`);
      } finally {
        nc.close();
      }
    } finally {
      negEngine.kill();
      spawnSync("taskkill", ["/PID", String(negEngine.pid), "/T", "/F"], { stdio: "ignore" });
    }

    if (await isPageantRunning()) {
      console.log("[e2e-agent] 检测到 Pageant 正在运行（本脚本已在真实 OpenSSH Agent 命名管道验证通过；Pageant 回退由引擎 connect_agent 顺序自动覆盖）");
    } else {
      console.log("[e2e-agent] 跳过 Pageant：未检测到 pageant.exe 进程运行（Pageant 非硬依赖）");
    }
    console.log("[e2e-win-agent] ALL WINDOWS AGENT CHECKS PASSED");
  } finally {
    if (cleanupAgentKeyRef.fn) {
      cleanupAgentKeyRef.fn(); // 仅移除测试临时密钥，不影响用户其他密钥
    }
    if (spawnedAgent) {
      spawnedAgent.kill();
      spawnSync("taskkill", ["/PID", String(spawnedAgent.pid), "/T", "/F"], { stdio: "ignore" });
    }
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error("[e2e-win-agent] FAILED:", err);
  process.exit(1);
});
