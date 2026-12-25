#!/usr/bin/env node
/**
 * RusTerm UI E2E（Phase 4）：
 * 1) 连上 SSH 后杀掉引擎进程，断言窗口仍在、窗格重新登录、终端能再出提示符
 * 2) 同一 userData 关掉再开，断言标签数与分屏窗格数恢复
 * 3) 若存在打包产物（便携版或 unpacked），确认拉起 resources 下的引擎且状态栏显示端口
 *
 * 环境变量：
 *   RUS_TERM_ENGINE          引擎二进制（默认依次找 dist/ 与 engine/target/release）
 *   RUS_TERM_E2E_HOST        SSH 主机，默认 127.0.0.1
 *   RUS_TERM_E2E_PORT        SSH 端口，默认 22
 *   RUS_TERM_E2E_USER        SSH 用户，默认当前用户
 *   RUS_TERM_E2E_KEY         私钥路径；未设时脚本生成临时密钥并写入 ~/.ssh/authorized_keys
 *   RUS_TERM_E2E_PASSWORD    若设置则改用密码认证
 *   RUS_TERM_E2E_PACKAGED    unpacked / 便携版可执行文件路径；未设时自动探测 app/release
 *   RUS_TERM_E2E_SKIP_PACKAGED=1  跳过打包冒烟
 */
"use strict";

const { spawn, execFileSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { setTimeout: delay } = require("node:timers/promises");

const ROOT = path.resolve(__dirname, "..");
const APP_DIR = path.join(ROOT, "app");

function loadPlaywright() {
  const candidates = [
    path.join(APP_DIR, "node_modules", "playwright-core"),
    path.join(ROOT, "node_modules", "playwright-core"),
    "playwright-core",
  ];
  for (const candidate of candidates) {
    try {
      return require(candidate);
    } catch {
      // try next
    }
  }
  throw new Error("playwright-core not found; run npm install in app/");
}

function electronPath() {
  try {
    return require(path.join(APP_DIR, "node_modules", "electron"));
  } catch {
    throw new Error("electron not found; run npm install in app/");
  }
}

function fail(message) {
  throw new Error(message);
}

function assert(cond, message) {
  if (!cond) fail(message);
}

function log(message) {
  process.stdout.write(`[e2e-ui] ${message}\n`);
}

function findEngine() {
  const fromEnv = process.env.RUS_TERM_ENGINE;
  const candidates = [
    fromEnv,
    path.join(ROOT, "dist", "rus-term-engine"),
    path.join(ROOT, "dist", "rus-term-engine.exe"),
    path.join(ROOT, "engine", "target", "release", "rus-term-engine"),
    path.join(ROOT, "engine", "target", "release", "rus-term-engine.exe"),
  ].filter(Boolean);
  return candidates.find((candidate) => fs.existsSync(candidate)) ?? null;
}

function sshTarget() {
  return {
    host: process.env.RUS_TERM_E2E_HOST || "127.0.0.1",
    port: Number(process.env.RUS_TERM_E2E_PORT || "22"),
    username: process.env.RUS_TERM_E2E_USER || os.userInfo().username,
    password: process.env.RUS_TERM_E2E_PASSWORD || "",
    keyPath: process.env.RUS_TERM_E2E_KEY || "",
  };
}

function ensureTempKey(homeSsh) {
  if (process.env.RUS_TERM_E2E_PASSWORD) return { keyPath: "", cleanup: () => {} };
  if (process.env.RUS_TERM_E2E_KEY) {
    return { keyPath: process.env.RUS_TERM_E2E_KEY, cleanup: () => {} };
  }
  fs.mkdirSync(homeSsh, { recursive: true, mode: 0o700 });
  const keyPath = path.join(homeSsh, "e2e_id_ed25519");
  execFileSync("ssh-keygen", ["-t", "ed25519", "-N", "", "-f", keyPath, "-q"], { stdio: "ignore" });
  const pub = fs.readFileSync(`${keyPath}.pub`, "utf8").trim();
  const authKeys = path.join(os.homedir(), ".ssh", "authorized_keys");
  fs.mkdirSync(path.dirname(authKeys), { recursive: true, mode: 0o700 });
  fs.appendFileSync(authKeys, `${pub} rusterm-e2e-ui\n`, { mode: 0o600 });
  return {
    keyPath,
    cleanup: () => {
      try {
        const lines = fs.readFileSync(authKeys, "utf8").split(/\r?\n/);
        fs.writeFileSync(
          authKeys,
          lines.filter((line) => line && !line.includes("rusterm-e2e-ui")).join("\n") + (lines.length ? "\n" : ""),
        );
      } catch {
        // ignore cleanup errors
      }
    },
  };
}

function childPids(ppid) {
  try {
    const out = execFileSync("ps", ["-o", "pid=", "--ppid", String(ppid)], { encoding: "utf8" });
    return out
      .split(/\s+/)
      .map((value) => Number(value))
      .filter((pid) => Number.isInteger(pid) && pid > 0);
  } catch {
    return [];
  }
}

function processCmdline(pid) {
  try {
    return fs.readFileSync(`/proc/${pid}/cmdline`, "utf8").replace(/\0/g, " ").trim();
  } catch {
    try {
      return execFileSync("ps", ["-o", "args=", "-p", String(pid)], { encoding: "utf8" }).trim();
    } catch {
      return "";
    }
  }
}

function processExe(pid) {
  try {
    return fs.readlinkSync(`/proc/${pid}/exe`);
  } catch {
    return processCmdline(pid).split(" ")[0] || "";
  }
}

function findEnginePids(rootPid) {
  const found = [];
  const queue = [rootPid];
  const seen = new Set();
  while (queue.length) {
    const pid = queue.pop();
    if (!pid || seen.has(pid)) continue;
    seen.add(pid);
    for (const child of childPids(pid)) {
      queue.push(child);
      const exe = processExe(child);
      const cmd = processCmdline(child);
      if (/rus-term-engine(\.exe)?/i.test(exe) || /rus-term-engine(\.exe)?/i.test(cmd)) {
        found.push({ pid: child, exe, cmd });
      }
    }
  }
  return found;
}

async function waitFor(predicate, timeoutMs, label) {
  const deadline = Date.now() + timeoutMs;
  let last;
  while (Date.now() < deadline) {
    last = await predicate();
    if (last) return last;
    await delay(150);
  }
  fail(`timeout waiting for ${label}${last === false || last == null ? "" : `: ${last}`}`);
}

async function launchApp({ executablePath, args, env, userData }) {
  const { _electron } = loadPlaywright();
  const app = await _electron.launch({
    executablePath,
    args: [...args, `--user-data-dir=${userData}`],
    env: {
      ...process.env,
      ...env,
      DISPLAY: env.DISPLAY || process.env.DISPLAY || ":1",
      XAUTHORITY: env.XAUTHORITY || process.env.XAUTHORITY || path.join(os.homedir(), ".Xauthority"),
      ELECTRON_ENABLE_LOGGING: "1",
    },
    timeout: 30_000,
  });
  const page = await app.firstWindow({ timeout: 30_000 });
  await page.waitForLoadState("domcontentloaded");
  return { app, page };
}

async function waitEngineReady(page) {
  await waitFor(async () => {
    const text = await page.locator("#status-engine").innerText();
    return /引擎就绪\s+127\.0\.0\.1:\d+/.test(text) ? text : "";
  }, 20_000, "engine ready status");
}

async function acceptHostKeyIfNeeded(page) {
  const dialog = page.locator("#hostkey-dialog");
  try {
    await dialog.waitFor({ state: "visible", timeout: 2500 });
  } catch {
    return;
  }
  await page.locator("#hk-accept").click();
  await dialog.waitFor({ state: "hidden", timeout: 10_000 }).catch(() => {});
}

async function connectSession(page, { name, host, port, username, password, keyPath }) {
  await page.locator("#tab-add").click();
  await page.locator("#connect-dialog").waitFor({ state: "visible" });
  await page.locator("#f-name").fill(name);
  await page.locator("#f-host").fill(host);
  await page.locator("#f-port").fill(String(port));
  await page.locator("#f-username").fill(username);
  if (password) {
    await page.locator('#f-auth-kind button[data-value="password"]').click();
    await page.locator("#f-secret").fill(password);
  } else {
    await page.locator('#f-auth-kind button[data-value="key"]').click();
    await page.locator("#f-key-path").fill(keyPath);
  }
  await page.locator("#f-save").check();
  await page.locator("#f-submit").click();
  await page.locator("#connect-dialog").waitFor({ state: "hidden", timeout: 10_000 });
  await acceptHostKeyIfNeeded(page);
  await waitFor(async () => {
    const open = await page.locator("#tabs .tab.open").count();
    return open > 0;
  }, 25_000, `session ${name} open`);
}

async function terminalText(page) {
  return page.evaluate(() => {
    const visible = [...document.querySelectorAll(".term-wrap")].find((el) => !el.hidden);
    return visible ? visible.innerText : "";
  });
}

async function typeAndExpect(page, command, marker) {
  const wrap = page.locator(".term-wrap:not([hidden])");
  await wrap.click();
  await page.keyboard.type(command);
  await page.keyboard.press("Enter");
  await waitFor(async () => {
    const text = await terminalText(page);
    return text.includes(marker);
  }, 15_000, `terminal marker ${marker}`);
}

async function paneAndTabCounts(page) {
  return page.evaluate(() => ({
    tabs: document.querySelectorAll("#tabs .tab").length,
    panes: document.querySelectorAll("#terminal-host .term-wrap").length,
  }));
}

async function quitApp(electronApp) {
  try {
    await electronApp.close();
  } catch {
    // already closed
  }
}

function makeUserData() {
  return fs.mkdtempSync(path.join(os.tmpdir(), "rusterm-e2e-ud-"));
}

async function runReconnectAndRestore(enginePath) {
  const target = sshTarget();
  const homeSsh = fs.mkdtempSync(path.join(os.tmpdir(), "rusterm-e2e-ssh-"));
  const key = ensureTempKey(homeSsh);
  const userData = makeUserData();
  const isolatedHome = fs.mkdtempSync(path.join(os.tmpdir(), "rusterm-e2e-home-"));
  fs.mkdirSync(path.join(isolatedHome, ".ssh"), { recursive: true, mode: 0o700 });

  const launchEnv = {
    RUS_TERM_ENGINE: enginePath,
    HOME: isolatedHome,
    USERPROFILE: isolatedHome,
  };

  log(`launching unpackaged app with engine ${enginePath}`);
  let launched = await launchApp({
    executablePath: electronPath(),
    args: [APP_DIR],
    env: launchEnv,
    userData,
  });

  try {
    await waitEngineReady(launched.page);
    await connectSession(launched.page, {
      name: "e2e-one",
      host: target.host,
      port: target.port,
      username: target.username,
      password: target.password,
      keyPath: key.keyPath,
    });
    await typeAndExpect(launched.page, "echo RUSTERM_E2E_BEFORE", "RUSTERM_E2E_BEFORE");

    const electronPid = launched.app.process().pid;
    const beforeKill = findEnginePids(electronPid);
    assert(beforeKill.length > 0, "engine process not found before kill");
    log(`killing engine pid(s) ${beforeKill.map((item) => item.pid).join(",")}`);
    for (const item of beforeKill) {
      try {
        process.kill(item.pid, "SIGKILL");
      } catch {
        // already gone
      }
    }

    await waitFor(() => launched.app.windows().length > 0 && !launched.page.isClosed(), 5_000, "window still open");
    assert(launched.app.windows().length > 0, "window disappeared after engine kill");

    await waitEngineReady(launched.page);
    await waitFor(async () => {
      const text = await launched.page.locator("#status-engine").innerText();
      const tabs = await launched.page.locator("#tabs .tab.open").count();
      return /引擎就绪/.test(text) && tabs > 0;
    }, 25_000, "pane re-login after engine restart");

    await typeAndExpect(launched.page, "echo RUSTERM_E2E_AFTER", "RUSTERM_E2E_AFTER");
    log("engine restart: window stayed, pane re-logged in, prompt worked");

    await connectSession(launched.page, {
      name: "e2e-two",
      host: target.host,
      port: target.port,
      username: target.username,
      password: target.password,
      keyPath: key.keyPath,
    });
    const beforeQuit = await paneAndTabCounts(launched.page);
    assert(beforeQuit.tabs === 2, `expected 2 tabs before quit, got ${beforeQuit.tabs}`);
    assert(beforeQuit.panes === 2, `expected 2 panes before quit, got ${beforeQuit.panes}`);
    await delay(600);
    await quitApp(launched.app);
    launched = null;

    log("relaunching with the same userData");
    launched = await launchApp({
      executablePath: electronPath(),
      args: [APP_DIR],
      env: launchEnv,
      userData,
    });
    await waitEngineReady(launched.page);
    await waitFor(async () => {
      const counts = await paneAndTabCounts(launched.page);
      return counts.tabs === beforeQuit.tabs && counts.panes === beforeQuit.panes ? counts : null;
    }, 25_000, "workspace tab/pane restore");
    const after = await paneAndTabCounts(launched.page);
    assert(after.tabs === beforeQuit.tabs, `tab count ${after.tabs} != ${beforeQuit.tabs}`);
    assert(after.panes === beforeQuit.panes, `pane count ${after.panes} != ${beforeQuit.panes}`);
    log(`workspace restore: tabs=${after.tabs} panes=${after.panes}`);
  } finally {
    if (launched) await quitApp(launched.app);
    key.cleanup();
  }
}

function findPackagedBinary() {
  if (process.env.RUS_TERM_E2E_PACKAGED) return process.env.RUS_TERM_E2E_PACKAGED;
  const release = path.join(APP_DIR, "release");
  if (!fs.existsSync(release)) return null;
  const names = fs.readdirSync(release);
  const portable = names.find((name) => /portable/i.test(name) && name.endsWith(".exe"));
  if (portable) return path.join(release, portable);
  const unpackedDirs = [
    path.join(release, "linux-unpacked"),
    path.join(release, "win-unpacked"),
  ];
  for (const dir of unpackedDirs) {
    if (!fs.existsSync(dir)) continue;
    const entries = fs.readdirSync(dir);
    const exe = entries.find((name) => name === "rus-term-app" || name === "RusTerm" || name === "RusTerm.exe" || name.endsWith(".exe"));
    if (exe) return path.join(dir, exe);
    const nested = entries.find((name) => fs.statSync(path.join(dir, name)).isFile());
    if (nested) return path.join(dir, nested);
  }
  return null;
}

async function runPackagedSmoke() {
  if (process.env.RUS_TERM_E2E_SKIP_PACKAGED === "1") {
    log("skip packaged smoke (RUS_TERM_E2E_SKIP_PACKAGED=1)");
    return { skipped: true, reason: "skip flag" };
  }
  const binary = findPackagedBinary();
  if (!binary || !fs.existsSync(binary)) {
    log("skip packaged smoke: no portable/unpacked binary found");
    return { skipped: true, reason: "no packaged binary" };
  }
  if (process.platform !== "win32" && binary.toLowerCase().endsWith(".exe")) {
    log(`skip packaged smoke: ${binary} is a Windows binary on ${process.platform}`);
    return { skipped: true, reason: "windows binary on non-windows host" };
  }

  const userData = makeUserData();
  log(`packaged smoke launching ${binary}`);
  const launched = await launchApp({
    executablePath: binary,
    args: [],
    env: {},
    userData,
  });
  try {
    const status = await waitFor(async () => {
      const text = await launched.page.locator("#status-engine").innerText();
      return /引擎就绪\s+127\.0\.0\.1:\d+/.test(text) ? text : "";
    }, 25_000, "packaged engine port in status bar");
    const electronPid = launched.app.process().pid;
    const engines = findEnginePids(electronPid);
    assert(engines.length > 0, "packaged app did not launch an engine process");
    const resourcesHit = engines.some((item) => {
      const hay = `${item.exe} ${item.cmd}`.replace(/\\/g, "/");
      return /\/resources\/rus-term-engine(\.exe)?$/i.test(hay) || hay.includes("/resources/rus-term-engine");
    });
    assert(resourcesHit, `engine was not launched from resources: ${JSON.stringify(engines)}`);
    log(`packaged smoke ok: ${status}; engine=${engines[0].exe}`);
    return { skipped: false, status, engine: engines[0].exe };
  } finally {
    await quitApp(launched.app);
  }
}

async function main() {
  const enginePath = findEngine();
  if (!enginePath) {
    fail("no runnable engine binary; set RUS_TERM_ENGINE or build the Linux engine");
  }
  if (!fs.existsSync(path.join(APP_DIR, "dist", "main.js"))) {
    fail("app is not built; run npm run build in app/");
  }
  await runReconnectAndRestore(enginePath);
  const packaged = await runPackagedSmoke();
  log(`done; packaged=${packaged.skipped ? `skipped (${packaged.reason})` : "ok"}`);
}

main().catch((err) => {
  console.error(`[e2e-ui] FAIL: ${err && err.stack ? err.stack : err}`);
  process.exit(1);
});
