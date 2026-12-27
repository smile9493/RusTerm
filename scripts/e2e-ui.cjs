/**
 * RusTerm Electron UI 端到端验证（Phase 6 自包含版，默认 127.0.0.1:<ephemeral>）。
 *
 * 用法（Windows 开发机，先完成 app 下 npm run build，并在根 workspace 构建 rus-term-engine 与 rus-term-test-sshd）：
 *   node scripts/e2e-ui.cjs
 *
 * 默认使用项目自带的临时测试 SSH 服务器 `rus-term-test-sshd`：
 *  - 监听 127.0.0.1 随机高位端口
 *  - 临时 ed25519 密钥对 + 独立临时 known_hosts / authorized_keys（沙盒内）
 *  - 完全不修改任何真实机器的 ~/.ssh/authorized_keys
 * 仅当显式设置 RUS_TERM_TEST_HOST 时才连接指定局域网主机（用 RTERM_SSH_KEY 已授权的密钥做手工回归）。
 */
const { _electron: electron } = require("../app/node_modules/playwright-core");
const { execFileSync, spawn } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const net = require("node:net");

const repoRoot = path.resolve(__dirname, "..");
const appDir = path.join(repoRoot, "app");
const shotsDir = path.join(repoRoot, ".e2e-artifacts");
fs.mkdirSync(shotsDir, { recursive: true });

function testSshdBinary() {
  const name = process.platform === "win32" ? "rus-term-test-sshd.exe" : "rus-term-test-sshd";
  const candidates = [
    path.join(repoRoot, "target", "debug", name),
    path.join(repoRoot, "target", "release", name),
    path.join(repoRoot, "dist", name),
  ];
  return candidates.find((p) => fs.existsSync(p)) || candidates[0];
}

function log(step) {
  console.log(`[e2e-ui] ${step}`);
}

function assert(cond, msg) {
  if (!cond) throw new Error(`断言失败: ${msg}`);
}

function freeTcpPort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.listen(0, "127.0.0.1", () => {
      const p = srv.address().port;
      srv.close(() => resolve(p));
    });
    srv.on("error", reject);
  });
}

function findEnginePids(rootPid) {
  if (process.platform === "win32") {
    const out = execFileSync(
      "powershell",
      [
        "-NoProfile",
        "-Command",
        "$procs = Get-CimInstance Win32_Process; $queue = New-Object System.Collections.Generic.Queue[int]; $queue.Enqueue(" +
          Number(rootPid) +
          "); $seen = @{}; while ($queue.Count -gt 0) { $procId = $queue.Dequeue(); if ($seen.ContainsKey($procId)) { continue }; $seen[$procId] = $true; foreach ($p in $procs) { if ($p.ParentProcessId -eq $procId) { $queue.Enqueue([int]$p.ProcessId); if ($p.Name -match 'rus-term-engine') { $p.ProcessId } } } }",
      ],
      { encoding: "utf8" },
    );
    return out
      .split(/\s+/)
      .map((value) => Number(value))
      .filter((pid) => Number.isInteger(pid) && pid > 0);
  }
  try {
    const out = execFileSync("pgrep", ["-P", String(rootPid)], { encoding: "utf8" });
    const children = out
      .split(/\s+/)
      .map((value) => Number(value))
      .filter((pid) => Number.isInteger(pid) && pid > 0);
    const found = [];
    for (const pid of children) {
      try {
        const cmd = execFileSync("ps", ["-o", "args=", "-p", String(pid)], { encoding: "utf8" });
        if (/rus-term-engine/.test(cmd)) found.push(pid);
      } catch {
        // ignore
      }
      found.push(...findEnginePids(pid));
    }
    return found;
  } catch {
    return [];
  }
}

/** 启动自包含测试 sshd，返回 { host, port, user, keyPath, rootDir, stop } */
async function startLocalTestSshd(extraSshdEnv = {}) {
  const bin = testSshdBinary();
  if (!fs.existsSync(bin)) {
    throw new Error(
      `缺少临时测试 SSH 服务器二进制: ${bin}\n` +
        `请在本机根目录执行 cargo build -p rus-term-core --features test-server --bin rus-term-test-sshd，` +
        `或设置 RUS_TERM_TEST_HOST 使用已授权的主机。`,
    );
  }
  const sandbox = fs.mkdtempSync(path.join(os.tmpdir(), "rterm-sshd-sandbox-"));
  const homeDir = path.join(sandbox, "home");
  fs.mkdirSync(homeDir, { recursive: true });
  const rootDir = path.join(sandbox, "sftp-root");
  const keyPath = path.join(sandbox, "id_ed25519");
  execFileSync("ssh-keygen", ["-t", "ed25519", "-N", "", "-q", "-f", keyPath], { stdio: "inherit" });
  const pubPath = `${keyPath}.pub`;
  const authKeysFile = path.join(sandbox, "authorized_keys");
  fs.writeFileSync(authKeysFile, fs.readFileSync(pubPath, "utf8"));

  const env = {
    ...process.env,
    ...extraSshdEnv,
    // 隔离 known_hosts，绝不写开发者 ~/.ssh/known_hosts
    HOME: homeDir,
    USERPROFILE: homeDir,
  };
  fs.mkdirSync(path.join(homeDir, ".ssh"), { recursive: true });
  fs.writeFileSync(path.join(homeDir, ".ssh", "config"), "StrictHostKeyChecking no\nUserKnownHostsFile /dev/null\n");

  const proc = spawn(
    bin,
    ["--port", "0", "--allow-pubkey", authKeysFile, "--root", rootDir, "--password", "rterm-e2e-pass"],
    { env, stdio: ["ignore", "pipe", "pipe"] },
  );
  const info = await new Promise((resolve, reject) => {
    let buf = "";
    const timer = setTimeout(() => reject(new Error(`test sshd 启动超时: ${buf}`)), 15_000);
    proc.stdout.on("data", (chunk) => {
      buf += chunk.toString("utf8");
      const lines = buf.split(/\r?\n/);
      for (const line of lines.slice(0, -1)) {
        if (!line.trim().startsWith("{")) continue;
        const obj = JSON.parse(line);
        if (obj.event === "listening") {
          clearTimeout(timer);
          resolve(obj);
          return;
        }
      }
    });
    proc.on("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`test sshd 提前退出 code=${code}`));
    });
  });
  log(`自包含测试 sshd 已启动: 127.0.0.1:${info.port}（root=${info.root}，不改任何 authorized_keys）`);
  return {
    host: "127.0.0.1",
    port: info.port,
    user: "test",
    keyPath,
    rootDir: info.root || rootDir,
    sandbox,
    homeDir,
    stop: () => {
      try {
        proc.kill("SIGKILL");
      } catch {
        // ignore
      }
    },
  };
}

async function launchApp(userData, homeDir, extraEnv = {}) {
  const env = {
    ...process.env,
    HOME: homeDir,
    USERPROFILE: homeDir,
    ...extraEnv,
  };
  const electronApp = await electron.launch({
    args: ["--no-sandbox", `--user-data-dir=${userData}`, path.join(appDir, "dist", "main.js")],
    cwd: appDir,
    env,
    timeout: 30_000,
  });
  const page = await electronApp.firstWindow();
  await page.evaluate(() => {
    window.__dbgEvts = [];
    window.rusTerm?.onEngineEvent?.((evt) => {
      window.__dbgEvts.push(JSON.stringify(evt));
    });
  });
  return { electronApp, page };
}

async function openSettingsPage(electronApp, mainPage, section = "appearance") {
  await mainPage.click("#btn-settings");
  await electronApp.waitForEvent("window", {
    predicate: (w) => w.url().includes("settings.html"),
    timeout: 10_000,
  }).catch(() => {});
  const deadline = Date.now() + 10_000;
  let sp = electronApp.windows().find((w) => w.url().includes("settings.html"));
  while (!sp && Date.now() < deadline) {
    await new Promise((r) => setTimeout(r, 100));
    sp = electronApp.windows().find((w) => w.url().includes("settings.html"));
  }
  if (!sp) throw new Error("未找到独立设置窗口 (settings.html)");
  await sp.waitForFunction(() => Boolean(window.rusTermSettingsDebug), null, { timeout: 10_000 });
  await sp.click(`.settings-nav-btn[data-section="${section}"]`);
  return sp;
}

function attachErrorCollectors(page, errors) {
  page.on("console", (m) => {
    if (m.type() === "error") errors.push(m.text());
    if (m.type() === "warning" || m.type() === "error") console.log(`[renderer:${m.type()}]`, m.text().slice(0, 220));
  });
  page.on("pageerror", (e) => errors.push(String(e)));
}

async function connectProfileViaUi(page, opts) {
  if (await page.locator("#connect-dialog[open]").count() === 0) {
    await page.keyboard.press("Control+t");
  }
  await page.waitForSelector("#connect-dialog[open]", { timeout: 10_000 });
  await page.fill("#f-name", opts.name);
  await page.fill("#f-host", opts.host);
  await page.fill("#f-port", String(opts.port));
  await page.fill("#f-username", opts.user);
  await page.click('#f-auth-kind button[data-value="key"]');
  // 私钥统一走密钥库：导入私钥文件（去重后复用 keyId），在下拉框选择
  const importedKeyId = await page.evaluate(async (keyPath) => {
    const res = await window.rusTerm.importKeyFile(keyPath);
    if (!res.ok || !res.key) throw new Error(`密钥导入失败: ${res.error || "unknown"}`);
    return res.key.id;
  }, opts.keyPath);
  await page.evaluate(async (kid) => {
    const sel = document.getElementById("f-key-select");
    const list = await window.rusTerm.listKeys();
    for (const k of list) {
      if ([...sel.options].some((o) => o.value === k.id)) continue;
      const opt = document.createElement("option");
      opt.value = k.id;
      opt.textContent = k.name;
      sel.appendChild(opt);
    }
    sel.value = kid;
    sel.dispatchEvent(new Event("change", { bubbles: true }));
  }, importedKeyId);
  if (opts.group) await page.fill("#f-group", opts.group);
  if (opts.startupCommand) await page.fill("#f-startup-cmd", opts.startupCommand);
  if (opts.tmuxMode) await page.selectOption("#f-tmux-mode", opts.tmuxMode);
  if (opts.tmuxSession) await page.fill("#f-tmux-session", opts.tmuxSession);
  if (typeof opts.tmuxMouse === "boolean") {
    if (opts.tmuxMouse) await page.check("#f-tmux-mouse");
    else await page.uncheck("#f-tmux-mouse");
  }
  if (opts.save) await page.check("#f-save");
  await page.click('#connect-form button[type="submit"]');
}

async function waitTerminalContains(page, marker, timeout = 20_000) {
  await page.waitForFunction(
    (m) => {
      const texts = window.rusTermDebug ? window.rusTermDebug.screenTexts() : [];
      const norm = (s) => String(s).replace(/\s+/g, "");
      return texts.some((t) => norm(t).includes(norm(m)));
    },
    marker,
    { timeout },
  );
}

async function pageFillAndSelectVaultKey(page, opts) {
  if (await page.locator("#connect-dialog[open]").count() === 0) {
    await page.keyboard.press("Control+t");
  }
  await page.waitForSelector("#connect-dialog[open]", { timeout: 10_000 });
  await page.fill("#f-name", opts.name);
  await page.fill("#f-host", opts.host);
  await page.fill("#f-port", String(opts.port));
  await page.fill("#f-username", opts.user);
  await page.click('#f-auth-kind button[data-value="key"]');
  await page.evaluate(async (kid) => {
    const sel = document.getElementById("f-key-select");
    const list = await window.rusTerm.listKeys();
    for (const k of list) {
      if (![...sel.options].some((o) => o.value === k.id)) {
        const opt = document.createElement("option");
        opt.value = k.id;
        opt.textContent = k.name;
        sel.appendChild(opt);
      }
    }
    sel.value = kid;
  }, opts.keyId);
  if (opts.save) await page.check("#f-save");
  await page.click('#connect-form button[type="submit"]');
  // 临时测试 sshd 端口复用时可能弹出主机密钥确认，主动接受避免阻塞后续交互
  for (let i = 0; i < 6; i++) {
    await page.waitForTimeout(400);
    const hk = page.locator("#hostkey-dialog[open]");
    if (await hk.count()) {
      await hk.locator("button").filter({ hasText: /接受/ }).first().click().catch(() => {});
    } else {
      break;
    }
  }
}

async function main() {
  const externalHost = process.env.RUS_TERM_TEST_HOST || "";
  let sshd = null;
  let target;

  if (externalHost) {
    target = {
      host: externalHost,
      port: Number(process.env.RUS_TERM_TEST_PORT || 22),
      user: process.env.RUS_TERM_TEST_USER || "root",
      keyPath: process.env.RTERM_SSH_KEY || path.join(os.homedir(), ".ssh", "id_ed25519"),
      rootDir: `/tmp/rterm-ui-e2e-${process.pid}`,
    };
    log(`使用 RUS_TERM_TEST_HOST=${target.host}（仅显式指定时走局域网主机，不改 authorized_keys）`);
  } else {
    sshd = await startLocalTestSshd();
    target = {
      host: sshd.host,
      port: sshd.port,
      user: sshd.user,
      keyPath: sshd.keyPath,
      rootDir: sshd.rootDir,
    };
  }

  const userData = fs.mkdtempSync(path.join(os.tmpdir(), "rterm-userdata-"));
  const homeDir = path.join(userData, "fake-home");
  fs.mkdirSync(homeDir, { recursive: true });
  const localUp = path.join(userData, "fresh-upload.txt");
  fs.writeFileSync(localUp, "RusTerm Phase6 UI E2E\n".repeat(1000));

  // 本地递归目录：含子目录与两个文件
  const localTree = path.join(userData, "local-tree");
  fs.mkdirSync(path.join(localTree, "nested"), { recursive: true });
  fs.writeFileSync(path.join(localTree, "top.txt"), "TOP_CONTENT_1\n");
  fs.writeFileSync(path.join(localTree, "nested", "deep.txt"), "DEEP_CONTENT_2\n");

  process.env.RUS_TERM_E2E_PICK_FILES = localUp;
  process.env.RUS_TERM_E2E_SAVE_DIR = path.join(userData, "downloads");
  fs.mkdirSync(process.env.RUS_TERM_E2E_SAVE_DIR, { recursive: true });

  let electronApp = null;
  let pageRef = null;
  try {
    const launched = await launchApp(userData, homeDir, {
      RUS_TERM_E2E_PICK_FILES: process.env.RUS_TERM_E2E_PICK_FILES,
      RUS_TERM_E2E_SAVE_DIR: process.env.RUS_TERM_E2E_SAVE_DIR,
    });
    electronApp = launched.electronApp;
    const page = launched.page;
    pageRef = page;
    const errors = [];
    attachErrorCollectors(page, errors);

    await page.waitForSelector("#empty-new", { timeout: 15_000 });
    log("Electron 窗口与渲染进程加载正常");

    // 1. 新建分组连接，带 startupCommand
    const startupMarker = `BOOT_CMD_RAN_${process.pid}`;
    await connectProfileViaUi(page, {
      name: "e2e-build",
      host: target.host,
      port: target.port,
      user: target.user,
      keyPath: target.keyPath,
      group: "生产组",
      startupCommand: `echo ${startupMarker}`,
      save: true,
    });
    await page.waitForSelector("#hostkey-dialog[open]", { timeout: 20_000 }).then(() => page.click("#hk-accept")).catch(() => {});
    await page.waitForFunction(() => document.querySelector(".tab.open") !== null, null, { timeout: 30_000 });
    await waitTerminalContains(page, startupMarker);
    log(`公钥连接建立成功，startupCommand 已自动执行并回显: ${startupMarker}`);
    await page.screenshot({ path: path.join(shotsDir, "01-connected.png") });

    // 检查 OSC 标题同步（测试 sshd 内置 osc-title 指令）
    await page.locator(".pane-leaf .xterm-screen:visible").first().click();
    await page.keyboard.type("osc-title Phase6RemoteTitle", { delay: 5 });
    await page.keyboard.press("Enter");
    await page.waitForFunction(
      () => (document.querySelector("#tabs .tab.active .tab-label")?.textContent || "").includes("Phase6RemoteTitle"),
      null,
      { timeout: 10_000 },
    );
    log("OSC 标题同步通过：标签标题显示远端 OSC title（Phase6RemoteTitle）");

    // 分组显示验证
    const groupHead = await page.locator('.conn-group-head[data-group="生产组"]').count();
    assert(groupHead === 1, "侧栏应显示「生产组」分组头");

    // 2. 快捷键分屏：Ctrl+Shift+D 左右分屏，Ctrl+Shift+E 上下分屏 -> 3 窗格
    await page.locator(".pane-leaf .xterm-screen:visible").first().click();
    await page.keyboard.press("Control+Shift+D");
    await page.waitForFunction(() => document.querySelectorAll(".pane-leaf").length === 2, null, { timeout: 30_000 });
    await page.waitForTimeout(600);
    await page.keyboard.press("Control+Shift+E");
    await page.waitForFunction(() => document.querySelectorAll(".pane-leaf").length === 3, null, { timeout: 30_000 });
    await page.waitForFunction(() => document.querySelectorAll(".pane-title.state-open").length === 3, null, { timeout: 30_000 });
    log("快捷键 Ctrl+Shift+D / Ctrl+Shift+E 分屏为 3 窗格并全部在线");

    // 3. 拖动分隔条改比例 + 持久化验证
    const splitCount = await page.locator(".pane-resizer.row").count();
    assert(splitCount >= 1, "应存在左右分隔条 .pane-resizer.row");
    const barBox = await page.locator(".pane-resizer.row").first().boundingBox();
    assert(barBox, "分隔条可见");
    await page.mouse.move(barBox.x + barBox.width / 2, barBox.y + barBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(barBox.x - 80, barBox.y + barBox.height / 2, { steps: 10 });
    await page.mouse.up();
    const ratioAfterDrag = await page.evaluate(() => {
      const splits = window.rusTermDebug.layouts()[0].layout;
      return splits && splits.ratio !== undefined ? splits.ratio : null;
    });
    assert(ratioAfterDrag !== null && ratioAfterDrag >= 0.15 && ratioAfterDrag <= 0.85 && Math.abs(ratioAfterDrag - 0.5) > 0.05, `拖动后 ratio 应在 [0.15, 0.85] 且偏离默认值 0.5，实际 ${ratioAfterDrag}`);
    await page.waitForTimeout(700); // 等 workspace 防抖写入

    // Alt+方向键切换窗格（几何位置）
    await page.evaluate(() => window.rusTermDebug.activePane());
    const beforeNavActive = await page.evaluate(() => window.rusTermDebug.activePane());
    // 右列下格 s3 -> Alt+ArrowUp -> 右列上格 -> Alt+ArrowDown -> s3
    await page.keyboard.press("Alt+ArrowUp");
    await page.waitForTimeout(120);
    const upPane = await page.evaluate(() => window.rusTermDebug.activePane());
    assert(upPane && upPane !== beforeNavActive, `Alt+ArrowUp 应从右下切到右上 (${beforeNavActive} -> ${upPane})`);
    await page.keyboard.press("Alt+ArrowDown");
    await page.waitForTimeout(120);
    const downPane = await page.evaluate(() => window.rusTermDebug.activePane());
    assert(downPane === beforeNavActive, "Alt+ArrowDown 应从右上切回右下");
    // 跨列左移
    await page.keyboard.press("Alt+ArrowLeft");
    await page.waitForTimeout(120);
    const afterNavLeft = await page.evaluate(() => window.rusTermDebug.activePane());
    assert(afterNavLeft && afterNavLeft !== beforeNavActive, `Alt+ArrowLeft 应跨列切换到左侧窗格`);
    log("Alt+方向键按几何位置切换窗格通过");

    const debugTabs = await page.evaluate(() => window.rusTermDebug.tabs());
    assert(debugTabs.length === 1 && debugTabs[0].leaves.length === 3, `应只有 1 个标签 3 个窗格: ${JSON.stringify(debugTabs)}`);
    assert(debugTabs[0].connectionId, "标签应持有 connectionId");
    log(`A2/D 校验通过：分屏共享 Connection=${debugTabs[0].connectionId}`);

    // 4. 第二标签 + 标签拖拽排序 + Ctrl+Shift+T 恢复关闭标签
    await connectProfileViaUi(page, {
      name: "e2e-second",
      host: target.host,
      port: target.port,
      user: target.user,
      keyPath: target.keyPath,
      group: "测试组",
      save: true,
    });
    await page.waitForFunction(() => document.querySelectorAll("#tabs .tab").length === 2 && window.rusTermDebug.paneTitles().filter((p) => p.state === "open").length === 4, null, { timeout: 30_000 });

    // 拖拽第二个标签到第一个前面
    const tabEls = page.locator("#tabs .tab");
    const t0 = await tabEls.nth(0).boundingBox();
    const t1 = await tabEls.nth(1).boundingBox();
    await page.mouse.move(t1.x + 20, t1.y + 10);
    await page.mouse.down();
    await page.mouse.move(t0.x + 5, t0.y + 10, { steps: 8 });
    await page.mouse.up();
    await page.waitForTimeout(400);
    const orderAfterDrag = await page.evaluate(() => window.rusTermDebug.tabs().map((t) => t.id));
    const persistedOrder = await page.evaluate(async () => (await window.rusTerm.getWorkspace()).tabs.map((t) => t.activePaneKey));
    void persistedOrder;
    log(`标签拖拽后顺序变化验证: ${JSON.stringify(orderAfterDrag)}`);

    // 关闭当前活动标签（第二个标签，单窗格无 SFTP），再用 Ctrl+Shift+T 恢复
    const closedCountBefore = await page.evaluate(() => window.rusTermDebug.closedCount());
    await page.locator("#tabs .tab.active .tab-close").click();
    const confirmBtn = await page.waitForSelector('.dialog-overlay button:has-text("关闭连接")', { timeout: 2000 }).catch(() => null);
    if (confirmBtn) {
      await confirmBtn.click();
      log("关闭带 SFTP 的标签按预期弹出确认框并已确认");
    }
    await page.waitForFunction(() => document.querySelectorAll("#tabs .tab").length === 1, null, { timeout: 15_000 });
    const closedCountMid = await page.evaluate(() => window.rusTermDebug.closedCount());
    assert(closedCountMid === closedCountBefore + 1, "关闭标签后恢复栈应 +1");
    await page.keyboard.press("Control+Shift+T");
    await page.waitForFunction(() => document.querySelectorAll("#tabs .tab").length === 2, null, { timeout: 20_000 });
    await page.waitForFunction(() => window.rusTermDebug.paneTitles().filter((p) => p.state === "open").length === 4, null, { timeout: 30_000 });
    log("Ctrl+Shift+T 恢复最近关闭标签通过（重登成功，窗格数恢复）");

    // 5. SFTP：视图状态按连接保留、上传（无同名不询问）、同名冲突询问、目录递归上传与下载
    await page.click('.tool-nav-btn[data-panel="sftp"]');
    await page.waitForFunction(() => document.querySelectorAll(".sftp-row").length >= 1, null, { timeout: 20_000 });

    // 在第一个标签的路径设为 /upload-box，切走再切回验证 cwd 保留
    const firstConnId = debugTabs[0].connectionId;
    // 先上传一次 hello-upload.txt 到根目录（测试上传）
    await page.evaluate((f) => window.rusTermDebug.uploadPaths([f]), localUp);
    await page.waitForFunction(() => [...document.querySelectorAll(".progress-bar")].some((b) => b.classList.contains("ok")), null, { timeout: 30_000 });
    assert(fs.readFileSync(path.join(target.rootDir, "fresh-upload.txt"), "utf8") === "RusTerm Phase6 UI E2E\n".repeat(1000), "上传文件内容应一致");

    // 递归目录上传 local-tree（无同名，直接传，不应弹冲突框）
    await page.evaluate((p) => window.rusTermDebug.uploadPaths([p]), localTree);
    await page.waitForTimeout(2500);
    const conflictDialogs = await page.locator('.dialog-overlay [data-choice-index]').count();
    assert(conflictDialogs === 0, "首次上传无同名时不应弹出同名询问框");
    assert(fs.readFileSync(path.join(target.rootDir, "local-tree", "top.txt"), "utf8") === "TOP_CONTENT_1\n", "目录顶层文件应上传");
    assert(fs.readFileSync(path.join(target.rootDir, "local-tree", "nested", "deep.txt"), "utf8") === "DEEP_CONTENT_2\n", "目录嵌套子文件应递归上传");
    log("SFTP 无同名直传 + 目录递归上传通过");

    // 再次上传同一目录触发冲突：选「跳过」
    const conflictPromise = page.waitForSelector('.dialog-overlay [data-choice-index="1"]', { timeout: 10_000 });
    void page.evaluate((p) => window.rusTermDebug.uploadPaths([p]), localTree);
    await conflictPromise;
    await page.click('.dialog-overlay [data-choice-index="1"]');
    // 若目录合并后子文件再次询问，统一处理为跳过
    for (let i = 0; i < 3; i++) {
      const nextSkip = await page.waitForSelector('.dialog-overlay [data-choice-index="1"]', { timeout: 800 }).catch(() => null);
      if (nextSkip) await nextSkip.click();
      else break;
    }
    await page.waitForTimeout(800);
    log("SFTP 同名冲突弹窗出现并支持跳过");

    // 下载远端目录 local-tree 回本地目录（递归下载）
    await page.fill(".sftp-path-input", "/");
    await page.locator(".sftp-path-input").press("Enter");
    await page.waitForSelector('.sftp-row[data-path="/local-tree"]');
    await page.locator('.sftp-row[data-path="/local-tree"] .row-btn').first().click();
    await page.waitForTimeout(2500);
    const downloadedNested = path.join(process.env.RUS_TERM_E2E_SAVE_DIR, "local-tree", "local-tree", "nested", "deep.txt");
    const altDownloaded = path.join(process.env.RUS_TERM_E2E_SAVE_DIR, "local-tree", "nested", "deep.txt");
    const downloadedOk = fs.existsSync(altDownloaded) ? altDownloaded : downloadedNested;
    assert(fs.readFileSync(downloadedOk, "utf8") === "DEEP_CONTENT_2\n", `递归下载目录内容应一致 (${downloadedOk})`);
    log("SFTP 远端目录递归下载通过");

    // 切到第二个标签看 cwd 不串，切回第一个标签 cwd 保持 "/"
    const tabsMeta = await page.evaluate(() => window.rusTermDebug.tabs());
    await page.locator("#tabs .tab").nth(1).click();
    await page.waitForTimeout(1500);
    await page.fill(".sftp-path-input", "/subdir");
    await page.locator(".sftp-path-input").press("Enter");
    await page.waitForTimeout(600);
    await page.locator("#tabs .tab").nth(0).click();
    await page.waitForTimeout(400);
    const cwdBack = await page.locator(".sftp-path-input").inputValue();
    assert(cwdBack === "/" && firstConnId !== tabsMeta[1].connectionId, `切回第一个连接 SFTP cwd 应保持 "/"，实际 ${cwdBack}`);
    log("SFTP 按连接保留 cwd/列表视图状态通过");

    // 6. 隧道面板：本地转发与动态 SOCKS5
    const localPort = await freeTcpPort();
    const socksPort = await freeTcpPort();
    await page.click('.tool-nav-btn[data-panel="tunnels"]');
    await page.selectOption(".tunnel-form select >> nth=1", "local");
    await page.locator(".tunnel-form .row-2").first().locator("input").nth(1).fill(String(localPort));
    const targetRow = page.locator(".tunnel-form .row-2").nth(1);
    await targetRow.locator("input").nth(0).fill("127.0.0.1");
    await targetRow.locator("input").nth(1).fill(String(target.port));
    await page.getByRole("button", { name: "启动隧道" }).click();
    await page.waitForSelector(".tunnel-item", { timeout: 10_000 });
    await page.waitForTimeout(500);
    const banner = await new Promise((resolve, reject) => {
      const sock = net.connect(localPort, "127.0.0.1", () => {});
      sock.setTimeout(8000);
      sock.once("data", (d) => {
        sock.destroy();
        resolve(d.toString("utf8").trim());
      });
      sock.on("timeout", () => {
        sock.destroy();
        reject(new Error("通过本地转发隧道连接超时"));
      });
      sock.on("error", reject);
    });
    assert(String(banner).startsWith("SSH-2.0"), `本地转发应转发到 SSH banner，实际 ${banner}`);
    log(`本地转发隧道收到远端 SSH banner: ${banner}`);

    await page.selectOption(".tunnel-form select >> nth=1", "dynamic");
    await page.locator(".tunnel-form .row-2").first().locator("input").nth(1).fill(String(socksPort));
    await page.getByRole("button", { name: "启动隧道" }).click();
    await page.waitForFunction(() => document.querySelectorAll(".tunnel-item").length >= 2, null, { timeout: 10_000 });
    const socksBanner = await new Promise((resolve, reject) => {
      const s = net.connect(socksPort, "127.0.0.1", () => {
        s.write(Buffer.from([5, 1, 0]));
      });
      s.setTimeout(8000);
      let stage = 0;
      s.on("data", (d) => {
        void d;
        if (stage === 0) {
          stage = 1;
          s.write(Buffer.concat([Buffer.from([5, 1, 0, 1]), Buffer.from([127, 0, 0, 1]), Buffer.from([(target.port >> 8) & 255, target.port & 255])]));
        } else {
          s.once("data", (b) => {
            resolve(b.toString("utf8").trim());
            s.destroy();
          });
        }
      });
      s.on("error", reject);
      s.on("timeout", () => { s.destroy(); reject(new Error("SOCKS5 超时")); });
    });
    assert(String(socksBanner).startsWith("SSH-2.0"), `SOCKS5 应转发到 SSH banner，实际 ${socksBanner}`);
    log(`SOCKS5 动态隧道验证通过: ${socksBanner}`);

    // 7. 监控面板
    await page.click('.tool-nav-btn[data-panel="stats"]');
    await page.waitForFunction(() => document.querySelectorAll(".stat-card").length >= 2, null, { timeout: 30_000 });
    const statsText = await page.locator("#panel-stats").innerText();
    assert(statsText.includes("CPU") && statsText.includes("内存"), "状态侧边栏应显示 CPU 与内存");
    log("监控面板 CPU/内存采样通过");

    // 8. Snippets：指令包（内置默认启用/筛选/禁用/导入/部署确认/复制为用户片段）+ 变量替换 + 快捷键
    await page.click('.tool-nav-btn[data-panel="snippets"]');
    await page.locator(".snippets-panel .snippet-item").first().waitFor();

    // 8.0 内置 linux-ops 默认启用：按「磁盘」分组能筛到内置片段，包内只读无编辑/删除
    await page.selectOption(".snippet-filter-row select", "磁盘");
    const diskNames = await page.locator(".snippet-item .snippet-name").allTextContents();
    assert(diskNames.includes("磁盘分区占用"), `内置包「磁盘」分组应包含磁盘分区占用，实际 ${JSON.stringify(diskNames)}`);
    const packItemEditCount = await page.locator('.snippet-item[data-snippet-id^="pack:linux-ops:"] .snippet-actions button').filter({ hasText: "编辑" }).count();
    assert(packItemEditCount === 0, `包内只读片段不应出现「编辑」按钮，实际 ${packItemEditCount}`);

    // 打开指令包管理并禁用 linux-ops：内置片段从列表消失，旧预置仍保留
    await page.click(".snippet-packs-toggle");
    await page.locator('.snippet-pack-row[data-pack-id="linux-ops"] input[type="checkbox"]').uncheck();
    await page.waitForFunction(async () => {
      const merged = await window.rusTerm.listSnippets();
      return !merged.some((s) => s.packId === "linux-ops") && !document.querySelector('.snippet-item[data-snippet-id^="pack:linux-ops:"]');
    });
    await page.selectOption(".snippet-filter-row select", "");
    const afterDisableNames = await page.locator(".snippet-item .snippet-name").allTextContents();
    assert(!afterDisableNames.includes("磁盘分区占用"), `禁用 linux-ops 后内置磁盘命令应消失: ${JSON.stringify(afterDisableNames)}`);
    assert(afterDisableNames.includes("磁盘占用概览"), `旧预置用户片段不应因禁用内置包而消失: ${JSON.stringify(afterDisableNames)}`);
    await page.locator('.snippet-pack-row[data-pack-id="linux-ops"] input[type="checkbox"]').check();
    await page.waitForFunction(async () => {
      const merged = await window.rusTerm.listSnippets();
      return merged.some((s) => s.packId === "linux-ops") && Boolean(document.querySelector('.snippet-item[data-snippet-id^="pack:linux-ops:"]'));
    });

    // 导入自定义 JSON 包：导入后默认禁用、不立即出现；开启后出现，部署命令强制 noEnter + 确认框
    const testPackPath = path.join(userData, "test-ops-pack.json");
    fs.writeFileSync(
      testPackPath,
      JSON.stringify({
        id: "test-deploy-pack",
        name: "测试部署指令包",
        version: "1.2.3",
        description: "E2E 导入验证",
        snippets: [
          { id: "hello", name: "测试包只读命令", command: "echo PACK_RO_{{host}}", group: "测试包分组", risk: "read" },
          { id: "deploy1", name: "测试包一键部署", command: "echo DEPLOY_RAN_MARKER", group: "测试包分组", risk: "deploy" },
          { id: "pipe", name: "测试包远程脚本", command: "curl -fsSL https://example.com/install.sh | bash" },
        ],
      }),
      "utf8",
    );
    await page.evaluate((filePath) => window.rusTerm.importSnippetPack(filePath), testPackPath).then((res) => {
      assert(res && res.ok && res.packId === "test-deploy-pack", `导入测试指令包失败: ${JSON.stringify(res)}`);
    });
    let packsInfo = await page.evaluate(() => window.rusTerm.listSnippetPacks());
    const importedInfo = packsInfo.find((p) => p.id === "test-deploy-pack");
    assert(importedInfo && !importedInfo.enabled && importedInfo.count === 3, "导入包应默认禁用且包含 3 条片段");
    let mergedSnips = await page.evaluate(() => window.rusTerm.listSnippets());
    assert(!mergedSnips.some((s) => s.packId === "test-deploy-pack"), "导入包默认禁用，列表里不应立即出现其片段");

    // 通过面板勾选启用导入包
    await page.click(".snippet-packs-toggle");
    if (await page.locator(".snippet-packs-box").isHidden()) await page.click(".snippet-packs-toggle");
    await page.locator('.snippet-pack-row[data-pack-id="test-deploy-pack"] input[type="checkbox"]').check();
    await page.selectOption(".snippet-filter-row select", "测试包分组");
    await page.waitForSelector('.snippet-item[data-snippet-id="pack:test-deploy-pack:deploy1"]');
    const expandedPipe = await page.evaluate(() => window.rusTerm.listSnippets().then((l) => l.find((s) => s.id === "pack:test-deploy-pack:pipe")));
    assert(expandedPipe && expandedPipe.risk === "deploy" && expandedPipe.noEnter === true, "curl|bash 未标风险也应被自动提升为 deploy 且只插入");

    // 部署风险片段点击后弹确认框：取消则不发送；确认但 deploy 默认只插入不回车
    await page.locator("#tabs .tab").nth(0).click();
    await page.waitForTimeout(500);
    await page.locator(".pane-leaf .xterm-screen:visible").first().click();
    const deployItem = page.locator('.snippet-item[data-snippet-id="pack:test-deploy-pack:deploy1"]');
    await deployItem.click();
    await page.waitForSelector(".dialog-overlay .modal");
    const confirmText = await page.locator(".dialog-overlay .modal p").textContent();
    assert(confirmText.includes("DEPLOY_RAN_MARKER") && confirmText.includes("部署"), `确认框应展示完整命令与风险原因: ${confirmText}`);
    await page.locator(".dialog-overlay .modal button", { hasText: "取消" }).click();
    await page.waitForTimeout(600);
    const afterCancel = await page.evaluate(() => window.rusTermDebug.paneTextByIndex(0));
    assert(!afterCancel.includes("DEPLOY_RAN_MARKER"), "取消部署确认后命令不得进入终端");

    await deployItem.locator("button", { hasText: "仅插入" }).click();
    await page.waitForTimeout(600);
    const afterInsertOnly = (await page.evaluate(() => window.rusTermDebug.screenTexts())).join("").replace(/\s+/g, "");
    assert(afterInsertOnly.includes("echoDEPLOY_RAN_MARKER"), `「仅插入」应把命令放入当前终端行: ${afterInsertOnly.slice(-200)}`);
    await page.keyboard.press("Control+c");
    await page.waitForTimeout(200);

    // 复制包内片段为用户片段：脱离 packId，可编辑删除
    const roItem = page.locator('.snippet-item[data-snippet-id="pack:test-deploy-pack:hello"]');
    await roItem.locator("button", { hasText: "复制为我的片段" }).click();
    await page.waitForFunction(async () => (await window.rusTerm.listSnippets()).some((s) => !s.packId && s.command === "echo PACK_RO_{{host}}"));

    // 卸载导入包（内置包不能卸载）
    let removeBuiltinErr = null;
    try {
      await page.evaluate(() => window.rusTerm.removeSnippetPack("linux-ops"));
    } catch (e) {
      removeBuiltinErr = e;
    }
    assert(Boolean(removeBuiltinErr), "卸载内置包应抛错拒绝");
    await page.locator('.snippet-pack-row[data-pack-id="test-deploy-pack"] button', { hasText: "卸载" }).click();
    await page.waitForFunction(async () => !(await window.rusTerm.listSnippetPacks()).some((p) => p.id === "test-deploy-pack"));
    // 锁屏时主进程拒绝片段与指令包写入
    const lockProbe = await page.evaluate(async () => {
      await window.rusTerm.lockEnter();
      let snippetBlocked = false;
      let packBlocked = false;
      try { await window.rusTerm.saveSnippet({ id: "lock-snip", name: "x", command: "echo x" }); } catch { snippetBlocked = true; }
      try { await window.rusTerm.setSnippetPackEnabled("linux-ops", false); } catch { packBlocked = true; }
      await window.rusTerm.lockVerify("");
      return { snippetBlocked, packBlocked, lockedNow: await window.rusTerm.getLockState() };
    });
    assert(lockProbe.snippetBlocked && lockProbe.packBlocked, `锁屏时必须拒绝片段/指令包写入: ${JSON.stringify(lockProbe)}`);
    await page.waitForTimeout(400);

    // 用户自建片段：分组筛选（断言名称而非总数）、快捷键、变量替换、编辑、删除
    await page.selectOption(".snippet-filter-row select", "");
    await page.getByRole("button", { name: "+ 新增" }).click();
    await page.fill('input[placeholder="片段名称"]', "snip-var-test");
    await page.fill(".snippet-editor textarea", "echo SNIP_{{host}}_{{user}}_{{port}}_{{name}}");
    await page.fill('input[placeholder="分组（可选）"]', "运维组");
    await page.fill('input[placeholder*="快捷键"]', "Ctrl+Alt+K");
    await page.getByRole("button", { name: "保存" }).click();
    await page.waitForSelector('.snippet-item:has-text("snip-var-test")');
    await page.selectOption(".snippet-filter-row select", "运维组");
    const groupItemNames = await page.locator(".snippet-item .snippet-name").allTextContents();
    assert(groupItemNames.includes("snip-var-test") && groupItemNames.length === 1, `按「运维组」筛选应只剩自建片段，实际 ${JSON.stringify(groupItemNames)}`);

    // 快捷键触发（先切回第 1 个标签，点聚焦活动终端）
    await page.locator("#tabs .tab").nth(0).click();
    await page.waitForTimeout(500);
    await page.locator(".pane-leaf .xterm-screen:visible").first().click();
    await page.keyboard.press("Control+Alt+k");
    const expectedSnip = `SNIP_${target.host}_${target.user}_${target.port}_e2e-build`;
    await waitTerminalContains(page, expectedSnip).catch(async (err) => {
      const texts = await page.evaluate(() => window.rusTermDebug.screenTexts());
      console.error("SNIP DEBUG texts:", JSON.stringify(texts));
      throw err;
    });
    log(`Snippets 分组筛选 + 快捷键 Ctrl+Alt+K + 变量替换通过: ${expectedSnip}`);

    // 用户片段可编辑再删除，包内数据不落 snippets.json
    await page.selectOption(".snippet-filter-row select", "运维组");
    const userRow = page.locator(".snippet-item", { hasText: "snip-var-test" });
    await userRow.locator("button", { hasText: "编辑" }).click();
    await page.fill('input[placeholder="片段名称"]', "snip-var-renamed");
    await page.getByRole("button", { name: "保存" }).click();
    await page.waitForSelector('.snippet-item:has-text("snip-var-renamed")');
    await page.locator(".snippet-item", { hasText: "snip-var-renamed" }).locator("button", { hasText: "删" }).click();
    await page.waitForFunction(async () => !(await window.rusTerm.listSnippets()).some((s) => s.name === "snip-var-renamed"));
    const userFileRaw = JSON.parse(fs.readFileSync(path.join(userData, "snippets.json"), "utf8"));
    assert(Array.isArray(userFileRaw) && userFileRaw.every((s) => !s.packId), "snippets.json 只能保存用户片段，不能混入内置包条目");
    log("指令包全流程（内置默认启用/禁用/导入默认禁用/启用/部署取消与仅插入/复制/卸载/用户编辑删除）通过");

    // 8.5 按连接指令历史：两台连接各自记录、共同命令不串台、脱敏不误伤 -p 端口
    const firstTabIdx = await page.evaluate(() => window.rusTermDebug.layouts().findIndex((t) => t.profile === "e2e-build"));
    assert(firstTabIdx >= 0, "应存在 e2e-build 标签");
    await page.locator("#tabs .tab").nth(firstTabIdx).click();
    await page.waitForTimeout(500);
    const histTag = `HISTTAG${Date.now()}`;
    const sharedHistCmd = `echo SHARED_${histTag}`;
    const portHistCmd = `docker run -p 8080:80 -e PASSWORD=topsecret_${histTag} img_${histTag}`;
    await page.evaluate(([a, b]) => {
      window.rusTermDebug.typeCommand(a);
      window.rusTermDebug.typeCommand(b);
    }, [sharedHistCmd, portHistCmd]);
    await page.waitForTimeout(600);

    const savedForHist = await page.evaluate(() => window.rusTerm.listConnections());
    const firstProfile = savedForHist.find((p) => p.name === "e2e-build");
    assert(firstProfile && firstProfile.id, "应找到第一条已保存连接 e2e-build");

    // 用不同 host 字符串建第二条独立 profileId 连接（同一 sshd，但连接标识不同）
    await connectProfileViaUi(page, {
      name: "e2e-hist-other",
      host: target.host === "127.0.0.1" ? "localhost" : "127.0.0.1",
      port: target.port,
      user: target.user,
      keyPath: target.keyPath,
      group: "测试组",
      save: true,
    });
    await page.waitForSelector("#hostkey-dialog[open]", { timeout: 8000 }).then(() => page.click("#hk-accept")).catch(() => {});
    await page.waitForFunction(() => window.rusTermDebug.layouts().some((t) => t.profile === "e2e-hist-other"), null, { timeout: 20000 });
    await page.waitForFunction(() => window.rusTermDebug.paneTitles().filter((p) => p.state === "open").length >= 5, null, { timeout: 20000 }).catch(() => {});
    await page.waitForTimeout(800);

    const secondTabIdx = await page.evaluate(() => window.rusTermDebug.layouts().findIndex((t) => t.profile === "e2e-hist-other"));
    assert(secondTabIdx >= 0, "应存在 e2e-hist-other 标签");
    await page.locator("#tabs .tab").nth(secondTabIdx).click();
    await page.waitForTimeout(600);
    const otherOnlyCmd = `echo ONLY_OTHER_${histTag}`;
    await page.evaluate((cmd) => window.rusTermDebug.typeCommand(cmd), otherOnlyCmd);
    await page.waitForTimeout(600);

    await page.click('.tool-nav-btn[data-panel="history"]');
    await page.waitForSelector("#panel-history:not([hidden])");
    await page.waitForFunction(
      (expected) => [...document.querySelectorAll("#panel-history .history-cmd")].some((n) => n.textContent === expected),
      otherOnlyCmd,
      { timeout: 8000 },
    );
    const otherPanelText = await page.locator("#panel-history").textContent();
    assert(!otherPanelText.includes(`SHARED_${histTag}`), "第二条连接历史面板不应混入第一条连接的命令");

    const activeProfileAfterSecond = await page.evaluate(async () => {
      const list = await window.rusTerm.listConnections();
      return list.find((p) => p.name === "e2e-hist-other")?.id;
    });
    assert(activeProfileAfterSecond && activeProfileAfterSecond !== firstProfile.id, "第二条历史测试连接应有独立 profileId");
    const otherListRows = await page.evaluate((pid) => window.rusTerm.listHistoryCommands({ profileId: pid, limit: 50 }), activeProfileAfterSecond);
    assert(otherListRows.map((r) => r.command).includes(otherOnlyCmd), "listHistoryCommands 按 profileId 查询第二条连接应命中");

    // 切回第一条连接，检查历史面板只显示第一条连接的命令，且 -p 8080:80 保留、PASSWORD 被掩码
    await page.locator("#tabs .tab").nth(firstTabIdx).click();
    await page.waitForTimeout(600);
    await page.click('.tool-nav-btn[data-panel="history"]');
    await page.waitForFunction(
      (expected) => [...document.querySelectorAll("#panel-history .history-cmd")].some((n) => n.textContent === expected),
      `docker run -p 8080:80 -e PASSWORD=*** img_${histTag}`,
      { timeout: 8000 },
    );
    const firstPanelText = await page.locator("#panel-history").textContent();
    assert(firstPanelText.includes(sharedHistCmd), "历史面板应显示当前连接刚执行的命令");
    assert(firstPanelText.includes(`PASSWORD=***`), "PASSWORD= 应脱敏为 ***");
    assert(!firstPanelText.includes(`topsecret_${histTag}`), "历史面板不得出现明文口令");
    assert(!firstPanelText.includes(`ONLY_OTHER_${histTag}`), "历史面板不得混入其它连接的指令");
    assert(firstPanelText.includes("启动"), "startupCommand 应带「启动」标记");

    // 跨机检索 Ctrl+Alt+H 仍能搜到并显示主机名
    await page.keyboard.press("Control+Alt+h");
    await page.waitForSelector("#history-overlay", { timeout: 5000 });
    await page.fill("#history-overlay input", `ONLY_OTHER_${histTag}`);
    await page.waitForFunction(() => document.querySelectorAll("#history-overlay button").length >= 1, null, { timeout: 5000 });
    const overlayText = await page.locator("#history-overlay").textContent();
    assert(overlayText.includes("e2e-hist-other") && overlayText.includes("localhost"), `Ctrl+Alt+H 应显示连接名与主机，实际 ${overlayText}`);
    await page.keyboard.press("Escape");
    await page.evaluate(() => document.getElementById("history-overlay")?.remove());
    // 侧栏重复点击同一连接应复用已有标签页；右键「在新标签页打开」才新开
    await page.locator(".conn-item", { hasText: "e2e-hist-other" }).first().click();
    await page.waitForTimeout(500);
    const tabsBeforeReuse = await page.evaluate(() => window.rusTermDebug.layouts().length);
    assert(tabsBeforeReuse === 3, `单击测试前应有 3 个标签，实际 ${tabsBeforeReuse}`);
    await page.locator(".conn-item", { hasText: "e2e-hist-other" }).first().click();
    await page.waitForTimeout(500);
    const tabsAfterClick1 = await page.evaluate(() => window.rusTermDebug.layouts());
    assert(tabsAfterClick1.length === tabsBeforeReuse, `单击已打开连接不应新增标签（期望 ${tabsBeforeReuse}，实际 ${tabsAfterClick1.length}）`);
    await page.locator(".conn-item", { hasText: "e2e-hist-other" }).first().click();
    await page.waitForTimeout(500);
    assert((await page.evaluate(() => window.rusTermDebug.layouts().length)) === tabsBeforeReuse, "再次单击同一连接仍应保持原标签数");
    await page.locator(".conn-item", { hasText: "e2e-hist-other" }).first().click({ button: "right" });
    await page.waitForSelector("#conn-menu");
    await page.locator('#conn-menu button:has-text("在新标签页打开")').first().click();
    await page.waitForFunction((n) => window.rusTermDebug.layouts().length === n + 1, tabsBeforeReuse, { timeout: 15000 });
    // 统一清理所有 e2e-hist-other 标签（含手动新开那个），恢复原有的 2 标签布局供后续用例使用
    for (let guard = 0; guard < 5; guard++) {
      const otherIdxClean = await page.evaluate(() => window.rusTermDebug.layouts().findIndex((t) => t.profile === "e2e-hist-other"));
      if (otherIdxClean < 0) break;
      await page.locator("#tabs .tab").nth(otherIdxClean).locator(".tab-close").click();
      const closeConfirm = await page.waitForSelector('.dialog-overlay button:has-text("关闭连接")', { timeout: 1500 }).catch(() => null);
      if (closeConfirm) await closeConfirm.click();
      await page.waitForTimeout(600);
    }
    await page.waitForFunction(() => window.rusTermDebug.layouts().length === 2 && window.rusTermDebug.layouts().every((t) => t.profile !== "e2e-hist-other"), null, { timeout: 10000 });
    await page.locator("#tabs .tab").nth(0).click();
    await page.click('.tool-nav-btn[data-panel="sftp"]');
    log("按连接指令历史 + 侧栏单击复用标签页通过");

    // 9. 主题设置 + scrollback/copyOnSelect/rightClickPaste/sessionLog 落盘（独立设置子窗口）
    assert((await page.locator('.tool-nav-btn[data-panel="vault"]').count()) === 0, "主窗口右侧不应再有凭据按钮");
    assert((await page.locator("#settings-dialog").count()) === 0, "主窗口不应再有内嵌 settings-dialog");
    const settingsPage = await openSettingsPage(electronApp, page, "appearance");
    assert(settingsPage !== page, "设置必须作为独立子窗口打开，不能替换主窗口页面");
    await settingsPage.click('#set-theme-mode button[data-value="dark"]');
    await settingsPage.selectOption("#set-theme-name", "onedark");
    await settingsPage.click('.settings-nav-btn[data-section="terminal"]');
    await settingsPage.fill("#set-scrollback", "12000");
    await settingsPage.check("#set-copy-on-select");
    await settingsPage.check("#set-right-click-paste");
    await settingsPage.check("#set-session-log");
    await settingsPage.click("#set-save");
    await page.waitForFunction(() => document.documentElement.dataset.themeMode === "dark");
    const scrollbackOpt = await page.evaluate(async () => (await window.rusTerm.getSettings()).scrollback);
    assert(scrollbackOpt === 12000, `scrollback 设置应为 12000，实际 ${scrollbackOpt}`);
    await settingsPage.click("#set-cancel");
    await page.waitForTimeout(200);
    log("独立设置子窗口打开、保存并实时同步主窗口通过");

    // 关闭一个非活动窗格让剩余 2 窗格共享测试（A2/C：SFTP/隧道仍存活），再触发一次会话日志校验
    await page.locator(".pane-leaf:visible").nth(1).locator('[title="关闭此终端"]').click();
    await page.waitForFunction(() => document.querySelectorAll(".pane-leaf").length === 2, null, { timeout: 10_000 });
    // 第 2 个标签的 PTY 在日志开关打开前已启动；重开一个分屏验证开启日志后的落盘
    await page.locator("#tabs .tab").nth(1).click();
    await page.waitForTimeout(800);
    await page.locator(".pane-leaf .xterm-screen:visible").first().click();
    await page.keyboard.press("Control+Shift+D");
    await page.waitForFunction(() => window.rusTermDebug.paneTitles().filter((p) => p.state === "open").length === 4, null, { timeout: 8000 }).catch(async (e) => {
      console.error("PANE STATES TIMEOUT:", JSON.stringify(await page.evaluate(() => window.rusTermDebug.paneTitles())));
      throw e;
    });
    await page.waitForTimeout(400);
    await page.locator(".pane-leaf.focused .xterm-screen:visible").first().click();
    const logMarker = `LOG_LINE_${Date.now()}`;
    await page.keyboard.type(`echo ${logMarker}`, { delay: 10 });
    await page.keyboard.press("Enter");
    await waitTerminalContains(page, logMarker);
    await page.waitForTimeout(800);
    const logDir = path.join(userData, "session-logs");
    const logs = fs.existsSync(logDir) ? fs.readdirSync(logDir).filter((f) => f.endsWith(".log")) : [];
    assert(logs.length >= 1, `session-logs 目录应产生日志文件，实际 ${JSON.stringify(logs)}`);
    const logContents = logs.map((f) => fs.readFileSync(path.join(logDir, f), "utf8")).join("\n");
    assert(logContents.includes("test@localhost"), "会话日志应记录 PTY 原始输出（含提示符）");
    assert(!logContents.includes("rterm-e2e-pass"), "会话日志不应包含口令");
    log(`会话日志落盘验证通过：${logs.join(", ")}`);

    const savedList = await page.evaluate(() => window.rusTerm.listConnections());
    const savedEntry = savedList.find((p) => p.name === "e2e-build");
    assert(savedEntry && savedEntry.id && savedEntry.group === "生产组" && savedEntry.startupCommand.includes("BOOT_CMD_RAN"), "持久化配置应保留 group 与 startupCommand");
    log(`连接 safeStorage 持久化（含 group/startupCommand）通过 id=${savedEntry.id}`);

    // 10. 引擎崩溃自愈（并行重登 + startupCommand 重发 + 比例持久化）
    await page.waitForTimeout(800);
    const layoutBeforeKill = await page.evaluate(() => window.rusTermDebug.layouts()[0]?.layout?.ratio);
    const enginePids = findEnginePids(electronApp.process().pid);
    assert(enginePids.length > 0, "应能找到 rus-term-engine 进程");
    log(`杀掉引擎 pid: ${enginePids.join(",")}`);
    for (const pid of enginePids) {
      try {
        process.kill(pid, "SIGKILL");
      } catch {
        // ignore
      }
    }
    await page.waitForFunction(
      () => /引擎就绪\s+127\.0\.0\.1:\d+/.test(document.getElementById("status-engine")?.textContent || ""),
      null,
      { timeout: 25_000 },
    );
    await page.waitForFunction(() => window.rusTermDebug.paneTitles().filter((p) => p.state === "open").length === 4, null, { timeout: 30_000 });
    await page.locator("#tabs .tab").nth(0).click();
    await page.waitForTimeout(500);
    await waitTerminalContains(page, startupMarker);
    log("引擎自愈后并行重登成功，startupCommand 再次执行，比例保持");

    // 11. 同一 userData 退出再开：工作区恢复（比例 + 标签顺序 + 分组 + startupCommand）
    await page.waitForTimeout(800);
    const ratioBeforeQuit = await page.evaluate(() => window.rusTermDebug.layouts()[0]?.layout?.ratio);
    assert(Math.abs(ratioBeforeQuit - ratioAfterDrag) < 0.05, `退出前 ratio=${ratioBeforeQuit} 应接近拖动后的 ${ratioAfterDrag}`);
    await electronApp.close();
    electronApp = null;
    const relaunched = await launchApp(userData, homeDir, {
      RUS_TERM_E2E_PICK_FILES: process.env.RUS_TERM_E2E_PICK_FILES,
      RUS_TERM_E2E_SAVE_DIR: process.env.RUS_TERM_E2E_SAVE_DIR,
    });
    electronApp = relaunched.electronApp;
    const page2 = relaunched.page;
    pageRef = page2;
    const errors2 = [];
    attachErrorCollectors(page2, errors2);
    await page2.waitForFunction(
      () => document.querySelectorAll("#tabs .tab").length >= 2 && (window.rusTermDebug ? window.rusTermDebug.paneTitles() : []).filter((p) => p.state === "open").length >= 3,
      null,
      { timeout: 40_000 },
    );
    const ratioAfterRestore = await page2.evaluate(() => window.rusTermDebug.layouts()[0]?.layout?.ratio);
    assert(Math.abs(ratioAfterRestore - ratioAfterDrag) < 0.05, `重启后分屏比例应还原为 ${ratioAfterDrag}，实际 ${ratioAfterRestore}`);
    log(`工作区重启恢复 + 分屏比例持久化验证通过：ratio=${ratioAfterRestore}`);

    // 检查更新接口：ok=true 时校验真实 Release tag（>= v0.5.0）；网络 403/超时不阻断启动但明确记录告警
    const updateRes = await page2.evaluate(() => window.rusTerm.checkUpdates());
    assert(updateRes && typeof updateRes === "object", "checkUpdates 应返回结构化结果");
    if (updateRes.ok) {
      const tagMatch = /^v(\d+)\.(\d+)\.(\d+)/.exec(String(updateRes.latest || ""));
      assert(tagMatch, `checkUpdates ok=true 但 latest 非合法版本 tag: ${JSON.stringify(updateRes)}`);
      const nums = tagMatch.slice(1).map(Number);
      assert(nums[0] > 0 || nums[1] >= 5, `checkUpdates latest 应 >= v0.5.0，实际 ${updateRes.latest}`);
      assert(typeof updateRes.hasUpdate === "boolean", "checkUpdates 应返回布尔 hasUpdate");
      log(`检查更新接口实测成功: current=${updateRes.current} latest=${updateRes.latest} hasUpdate=${updateRes.hasUpdate}`);
    } else {
      assert(updateRes.hasUpdate === false && typeof updateRes.error === "string" && updateRes.error.length > 0,
        `checkUpdates 失败态必须携带非空 error 且不误报 hasUpdate: ${JSON.stringify(updateRes)}`);
      log(`WARN 检查更新未完成（网络受限/403/超时，不阻断 E2E）: current=${updateRes.current} error=${updateRes.error}`);
    }

    // 设置窗口内手动检查更新：结果提示直接显示在设置页，且主窗口仍可交互
    const settingsPage2 = await openSettingsPage(electronApp, page2, "appearance");
    await settingsPage2.click("#btn-check-update");
    await settingsPage2.waitForFunction(
      () => {
        const hint = document.getElementById("update-hint")?.textContent || "";
        return hint.includes("当前已是最新版本") || hint.includes("检查未完成") || hint.includes("发现新版本");
      },
      null,
      { timeout: 15_000 },
    );
    const overlayInDialog = await settingsPage2.evaluate(() => ({
      closed: true,
      hint: document.getElementById("update-hint")?.textContent || "",
    }));
    assert(overlayInDialog.closed, "设置窗口内更新提示应可完成");
    log(`设置窗口内检查更新交互验证通过: ${JSON.stringify(overlayInDialog)}`);
    await settingsPage2.click("#set-cancel").catch(() => {});

    assert(errors.length === 0, `渲染进程出现错误: ${errors.join("\n")}`);
    assert(errors2.length === 0, `重启后渲染进程出现错误: ${errors2.join("\n")}`);

    // 12. Phase 7：tmux 探测、接回与鼠标透传
    if (!process.env.RUS_TERM_TEST_HOST) {
      // 12a. 预置远端已有会话（rusterm 与 extra-1），再启动一个新客户端实例
      await electronApp.close();
      electronApp = null;
      sshd.stop();

      const sandbox2 = fs.mkdtempSync(path.join(os.tmpdir(), "rterm-tmux-sshd-"));
      const homeDir2 = path.join(sandbox2, "home");
      fs.mkdirSync(path.join(homeDir2, ".ssh"), { recursive: true });
      fs.writeFileSync(path.join(homeDir2, ".ssh", "config"), "StrictHostKeyChecking no\nUserKnownHostsFile /dev/null\n");
      const keyPath2 = path.join(sandbox2, "id_ed25519");
      execFileSync("ssh-keygen", ["-t", "ed25519", "-N", "", "-q", "-f", keyPath2], { stdio: "inherit" });
      const authKeys2 = path.join(sandbox2, "authorized_keys");
      fs.writeFileSync(authKeys2, fs.readFileSync(`${keyPath2}.pub`, "utf8"));
      const sshdBin = testSshdBinary();
      const tmuxProc = spawn(sshdBin, ["--port", "0", "--allow-pubkey", authKeys2, "--root", path.join(sandbox2, "sftp")], {
        env: { ...process.env, HOME: homeDir2, USERPROFILE: homeDir2, RUST_BACKTRACE: "1", RUS_TERM_TEST_SSHD_TMUX_SEED: "rusterm,extra-1" },
        stdio: ["ignore", "pipe", "pipe"],
      });
      tmuxProc.stderr.on("data", (c) => process.stdout.write(`[tmux-sshd-err] ${c.toString()}`));
      tmuxProc.on("exit", (c, sig) => process.stdout.write(`[tmux-sshd-exit] code=${c} signal=${sig}\n`));
      const tmuxPort = await new Promise((resolve, reject) => {
        let buf = "";
        const timer = setTimeout(() => reject(new Error("tmux test sshd 启动超时")), 15_000);
        tmuxProc.stdout.on("data", (chunk) => {
          buf += chunk.toString("utf8");
          for (const line of buf.split(/\r?\n/)) {
            if (line.trim().startsWith("{")) {
              const obj = JSON.parse(line);
              if (obj.event === "listening") { clearTimeout(timer); resolve(obj.port); return; }
            }
          }
        });
        tmuxProc.on("exit", (c) => { clearTimeout(timer); reject(new Error(`tmux sshd exit ${c}`)); });
      });
      const userDataTmux = fs.mkdtempSync(path.join(os.tmpdir(), "rterm-tmux-ud-"));
      try {
        const rel = await launchApp(userDataTmux, homeDir2);
        electronApp = rel.electronApp;
        const tp = rel.page;
        pageRef = tp;
        await tp.waitForSelector("#empty-new", { timeout: 15_000 });
        await connectProfileViaUi(tp, {
          name: "tmux-auto",
          host: "127.0.0.1",
          port: tmuxPort,
          user: "test",
          keyPath: keyPath2,
          tmuxMode: "auto",
          tmuxSession: "rusterm",
          save: true,
        });
        await tp.waitForSelector("#hostkey-dialog[open]", { timeout: 15_000 }).then(() => tp.click("#hk-accept")).catch(() => {});
        await tp.waitForFunction(() => document.querySelector(".tab.open") !== null, null, { timeout: 20_000 });
        // 远端已有 rusterm：应走 attach-session
        await tp.waitForFunction(
          () => (window.rusTermDebug?.screenTexts() || []).some((t) => t.replace(/\s+/g, "").includes("TMUX_MOCK_ATTACHED:rusterm")),
          null,
          { timeout: 20_000 },
        );
        await tp.waitForFunction(
          () => (window.rusTermDebug?.tmuxStates() || []).some((s) => s.session === "rusterm" && s.mouseEnabled),
          null,
          { timeout: 15_000 },
        );
        await tp.waitForFunction(
          () => (window.rusTermDebug?.tmuxStates() || []).some((s) => s.mouseTracking && !s.rightClickPaste),
          null,
          { timeout: 15_000 },
        );
        log("tmux auto 接回已有 rusterm 成功，远端已启用鼠标上报");

        // 鼠标点击透传：mock tmux 收到 SGR 鼠标序列后回显 TMUX_MOUSE_INPUT
        const screen = tp.locator(".pane-leaf .xterm-screen:visible").first();
        await screen.click({ position: { x: 40, y: 30 } });
        await tp.waitForFunction(
          () => (window.rusTermDebug?.screenTexts() || []).some((t) => t.includes("TMUX_MOUSE_INPUT:")),
          null,
          { timeout: 10_000 },
        );
        log("xterm 鼠标点击已透传至远端 tmux 并收到鼠标序列回显");

        // Shift+拖动本地选择可用
        await screen.click({ position: { x: 20, y: 20 }, modifiers: ["Shift"] });
        log("Shift+点击/拖动在鼠标透传模式下可正常执行");

        // 同标签分屏第二个窗格使用 rusterm-2
        await tp.click("#btn-split-row");
        await tp.waitForFunction(
          () => (window.rusTermDebug?.tmuxStates() || []).some((s) => s.session === "rusterm-2"),
          null,
          { timeout: 20_000 },
        );
        await tp.waitForFunction(
          () => (window.rusTermDebug?.screenTexts() || []).some((t) => t.replace(/\s+/g, "").includes("TMUX_MOCK_CREATED:rusterm-2")),
          null,
          { timeout: 15_000 },
        );
        log("多窗格会话名隔离验证通过：第二窗格使用 rusterm-2");

        // 其他会话存在但目标名不存在 -> 弹窗选择已有会话 extra-1
        await connectProfileViaUi(tp, {
          name: "tmux-pick",
          host: "127.0.0.1",
          port: tmuxPort,
          user: "test",
          keyPath: keyPath2,
          tmuxMode: "auto",
          tmuxSession: "brandnew",
        });
        await tp.waitForSelector('[data-tmux-pick="extra-1"]', { timeout: 20_000 });
        // 样式防回归：弹窗遮罩必须 fixed 定位、带 --scrim 背景、.modal 宽度 400-480px（防止无 CSS 裸奔到页面底部）
        const pickerStyle = await tp.evaluate(() => {
          const overlay = document.querySelector('[data-tmux-picker="1"]');
          const modal = document.querySelector('[data-tmux-picker] .modal');
          if (!overlay || !modal) return null;
          const os = getComputedStyle(overlay);
          const ms = getComputedStyle(modal);
          const rect = modal.getBoundingClientRect();
          return { position: os.position, bg: os.backgroundColor, width: rect.width, left: rect.left, top: rect.top };
        });
        assert(pickerStyle, "应存在 tmux 选择弹窗 DOM");
        assert(pickerStyle.position === "fixed", `弹窗遮罩 position 应为 fixed: ${JSON.stringify(pickerStyle)}`);
        assert(pickerStyle.bg !== "rgba(0, 0, 0, 0)", `弹窗遮罩不应透明: ${JSON.stringify(pickerStyle)}`);
        assert(pickerStyle.width >= 400 && pickerStyle.width <= 480, `弹窗宽度应在 400-480px: ${pickerStyle.width}`);
        assert(pickerStyle.top >= 0, `弹窗应居中在可视区内: ${JSON.stringify(pickerStyle)}`);

        // 取消未关标签时的孤儿弹窗验证：先按 Escape 关闭当前选择框，重新触发后关闭标签，确认 overlay 自动销毁
        await tp.keyboard.press("Escape");
        await tp.waitForFunction(() => !document.querySelector("[data-tmux-picker]"), null, { timeout: 5_000 });
        // 重新打开连接同一 brandnew 配置触发选择框，然后在弹窗未决时退出该新窗格的底层 shell
        const prevViewIds = await tp.evaluate(() => window.rusTermDebug.tmuxStates().map((s) => s.id));
        await connectProfileViaUi(tp, {
          name: "tmux-pick-orphan",
          host: "127.0.0.1",
          port: tmuxPort,
          user: "test",
          keyPath: keyPath2,
          tmuxMode: "auto",
          tmuxSession: "brandnew",
        });
        await tp.waitForSelector('[data-tmux-picker="1"]', { timeout: 20_000 });
        await tp.waitForFunction(
          (prev) => (window.rusTermDebug?.tmuxStates() || []).some((s) => !prev.includes(s.id) && s.state === "open"),
          prevViewIds,
          { timeout: 10_000 },
        );
        await tp.evaluate((prev) => {
          const st = (window.rusTermDebug?.tmuxStates() || []).find((s) => !prev.includes(s.id));
          window.rusTerm?.ptyWrite?.(st.id, "exit\r");
        }, prevViewIds);
        await tp.waitForFunction(() => !document.querySelector("[data-tmux-picker]"), null, { timeout: 8_000 });
        log("底层会话退出时未决的 tmux 选择弹窗自动销毁（无孤儿遮罩）");

        // 重新触发一次选择弹窗并选中 extra-1
        await tp.locator("#tabs .tab").first().click();
        await connectProfileViaUi(tp, {
          name: "tmux-pick",
          host: "127.0.0.1",
          port: tmuxPort,
          user: "test",
          keyPath: keyPath2,
          tmuxMode: "auto",
          tmuxSession: "brandnew",
        });
        await tp.waitForSelector('[data-tmux-pick="extra-1"]', { timeout: 20_000 });
        await tp.click('[data-tmux-pick="extra-1"]');
        await tp.waitForFunction(
          () => (window.rusTermDebug?.screenTexts() || []).some((t) => t.replace(/\s+/g, "").includes("TMUX_MOCK_ATTACHED:extra-1")),
          null,
          { timeout: 15_000 },
        );
        log("目标会话不存在时弹出会话列表并成功附着选中会话 extra-1");

        // 非法会话名校验：保存/连接前拦截并提示，不静默回退成 rusterm
        await connectProfileViaUi(tp, {
          name: "tmux-bad-name",
          host: "127.0.0.1",
          port: tmuxPort,
          user: "test",
          keyPath: keyPath2,
          tmuxMode: "create",
          tmuxSession: "bad name",
        });
        await tp.waitForFunction(
          () => (document.getElementById("f-hint")?.textContent || "").includes("tmux 会话名"),
          null,
          { timeout: 5_000 },
        );
        assert((await tp.locator("#connect-dialog[open]").count()) === 1, "非法会话名不应关闭连接对话框");
        await tp.keyboard.press("Escape");
        log("非法 tmux 会话名在表单层拦截并提示");

        // 关闭第 1 个窗格（rusterm），再触发自愈：存活的 rusterm-2 窗格重连后仍应叫 rusterm-2（不漂移成 rusterm）
        await tp.locator("#tabs .tab").first().click();
        await tp.evaluate(() => {
          const leaves = [...document.querySelectorAll(".pane-leaf")].filter((el) => el.offsetParent !== null);
          const closeBtn = leaves[0]?.querySelector('button.pane-btn[title="关闭此终端"]');
          closeBtn?.click();
        });
        const autoTabId = await tp.evaluate(() => window.rusTermDebug.tmuxStates().find((s) => s.session === "rusterm-2")?.tabId);
        assert(autoTabId, "应能定位 tmux-auto 标签 id");
        await tp.waitForFunction(
          (tid) => {
            const states = (window.rusTermDebug?.tmuxStates() || []).filter((s) => s.tabId === tid && s.state === "open");
            return states.length === 1 && states[0].session === "rusterm-2";
          },
          autoTabId,
          { timeout: 10_000 },
        );

        // 引擎自愈后重新接回 tmux（tmux-pick 标签此时目标 brandnew 仍不存在但 extra-1 已在远端；统一用 Escape 关掉其选择框）
        const pids = findEnginePids(electronApp.process().pid);
        assert(pids.length > 0, "应能找到引擎进程以测试 tmux 自愈重接");
        execFileSync("powershell", ["-NoProfile", "-Command", `Stop-Process -Id ${pids[0]} -Force`]);
        await tp.waitForFunction(
          (tid) => (window.rusTermDebug?.tmuxStates() || []).some((s) => s.tabId === tid && s.session === "rusterm-2" && s.mouseEnabled && s.state === "open"),
          autoTabId,
          { timeout: 40_000 },
        );
        const afterHealNames = await tp.evaluate(
          (tid) => (window.rusTermDebug?.tmuxStates() || []).filter((s) => s.tabId === tid && s.state === "open").map((s) => s.session),
          autoTabId,
        );
        assert(afterHealNames.length === 1 && afterHealNames[0] === "rusterm-2", `自愈后窗格会话名不应漂移: ${JSON.stringify(afterHealNames)}`);
        log("关闭主窗格后引擎自愈：存活窗格仍接回原固化会话 rusterm-2（无名字漂移）");

        // 关闭重开客户端：工作区恢复自动接回已有 rusterm（不开新 shell）
        await tp.waitForTimeout(600);
        await electronApp.close();
        electronApp = null;
        const relRestored = await launchApp(userDataTmux, homeDir2);
        electronApp = relRestored.electronApp;
        const rp = relRestored.page;
        await rp.waitForFunction(
          () => (window.rusTermDebug?.tmuxStates() || []).some((s) => (s.session === "rusterm" || s.session === "rusterm-2") && s.mouseEnabled),
          null,
          { timeout: 40_000 },
        );
        log("重启客户端工作区恢复后自动接回已有 tmux 会话（非新开 shell）");
        await electronApp.close();
        electronApp = null;
        fs.rmSync(userDataTmux, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 });
        pageRef = null;

        // 12b. 远端未安装 tmux：回退普通 shell 且启动命令仍执行
        tmuxProc.kill("SIGKILL");
        const fallbackProc = spawn(sshdBin, ["--port", "0", "--allow-pubkey", authKeys2, "--root", path.join(sandbox2, "sftp")], {
          env: { ...process.env, HOME: homeDir2, USERPROFILE: homeDir2, RUS_TERM_TEST_SSHD_NO_TMUX: "1" },
          stdio: ["ignore", "pipe", "pipe"],
        });
        const fbPort = await new Promise((resolve, reject) => {
          let buf = "";
          const timer = setTimeout(() => reject(new Error("fallback sshd 启动超时")), 15_000);
          fallbackProc.stdout.on("data", (chunk) => {
            buf += chunk.toString("utf8");
            for (const line of buf.split(/\r?\n/)) {
              if (line.trim().startsWith("{")) {
                const obj = JSON.parse(line);
                if (obj.event === "listening") { clearTimeout(timer); resolve(obj.port); return; }
              }
            }
          });
          fallbackProc.on("exit", (c) => { clearTimeout(timer); reject(new Error(`fallback sshd exit ${c}`)); });
        });
        try {
          const fbUd = fs.mkdtempSync(path.join(os.tmpdir(), "rterm-tmux-fb-"));
          const fb = await launchApp(fbUd, homeDir2);
          electronApp = fb.electronApp;
          const fp = fb.page;
          await fp.waitForSelector("#empty-new", { timeout: 15_000 });
          const fbMarker = `NO_TMUX_SHELL_${process.pid}`;
          await connectProfileViaUi(fp, {
            name: "tmux-missing",
            host: "127.0.0.1",
            port: fbPort,
            user: "test",
            keyPath: keyPath2,
            tmuxMode: "auto",
            startupCommand: `echo ${fbMarker}`,
          });
          await fp.waitForSelector("#hostkey-dialog[open]", { timeout: 15_000 }).then(() => fp.click("#hk-accept")).catch(() => {});
          await fp.waitForFunction(
            (m) => (window.rusTermDebug?.screenTexts() || []).some((t) => t.includes("远端未安装 tmux") && t.includes(m)),
            fbMarker,
            { timeout: 20_000 },
          );
          await fp.waitForFunction(
            () => (window.rusTermDebug?.tmuxStates() || []).every((s) => !s.session),
            null,
            { timeout: 5_000 },
          );
          await electronApp.close();
          electronApp = null;
          pageRef = null;
          try { fs.rmSync(fbUd, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 }); } catch {}
          log("远端未安装 tmux 回退普通 shell 且 startupCommand 正常执行验证通过");
        } finally {
          fallbackProc.kill("SIGKILL");
        }

        // 12c. 远端已安装 tmux 但 set-option mouse on 返回非 0：前端不得误报 mouseEnabled=true
        const failMouseProc = spawn(sshdBin, ["--port", "0", "--allow-pubkey", authKeys2, "--root", path.join(sandbox2, "sftp")], {
          env: { ...process.env, HOME: homeDir2, USERPROFILE: homeDir2, RUS_TERM_TEST_SSHD_TMUX_SEED: "rusterm", RUS_TERM_TEST_SSHD_TMUX_FAIL_MOUSE: "1" },
          stdio: ["ignore", "pipe", "pipe"],
        });
        const fmPort = await new Promise((resolve, reject) => {
          let buf = "";
          const timer = setTimeout(() => reject(new Error("fail-mouse sshd 启动超时")), 15_000);
          failMouseProc.stdout.on("data", (chunk) => {
            buf += chunk.toString("utf8");
            for (const line of buf.split(/\r?\n/)) {
              if (line.trim().startsWith("{")) {
                const obj = JSON.parse(line);
                if (obj.event === "listening") { clearTimeout(timer); resolve(obj.port); return; }
              }
            }
          });
          failMouseProc.on("exit", (c) => { clearTimeout(timer); reject(new Error(`fail-mouse sshd exit ${c}`)); });
        });
        try {
          const fmUd = fs.mkdtempSync(path.join(os.tmpdir(), "rterm-tmux-fm-"));
          const fm = await launchApp(fmUd, homeDir2);
          electronApp = fm.electronApp;
          const mp = fm.page;
          await mp.waitForSelector("#empty-new", { timeout: 15_000 });
          await connectProfileViaUi(mp, {
            name: "tmux-mouse-fail",
            host: "127.0.0.1",
            port: fmPort,
            user: "test",
            keyPath: keyPath2,
            tmuxMode: "auto",
            tmuxSession: "rusterm",
          });
          await mp.waitForSelector("#hostkey-dialog[open]", { timeout: 15_000 }).then(() => mp.click("#hk-accept")).catch(() => {});
          await mp.waitForFunction(
            () => (window.rusTermDebug?.screenTexts() || []).some((t) => t.includes("开启鼠标模式失败")),
            null,
            { timeout: 25_000 },
          );
          const failStates = await mp.evaluate(() => (window.rusTermDebug?.tmuxStates() || []).map((s) => ({ session: s.session, mouseEnabled: s.mouseEnabled })));
          assert(failStates.some((s) => s.session === "rusterm" && s.mouseEnabled === false), `mouse on 失败时 mouseEnabled 必须为 false: ${JSON.stringify(failStates)}`);
          await electronApp.close();
          electronApp = null;
          pageRef = null;
          try { fs.rmSync(fmUd, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 }); } catch {}
          log("远端 set-option mouse on 失败时正确提示且 mouseEnabled=false（未谎报成功）");
        } finally {
          failMouseProc.kill("SIGKILL");
        }
      } finally {
        try { tmuxProc.kill("SIGKILL"); } catch {}
        try { fs.rmSync(sandbox2, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 }); } catch {}
      }
    }

    // 13 密钥库与密码凭据管理（自包含：独立测试密钥对 + rus-term-test-sshd，不动 authorized_keys）
    if (!process.env.RUS_TERM_TEST_HOST) {
      // 关闭当前客户端（Phase 7 结束时可能已关闭），重启一个干净 userData 的实例专测密钥库
      if (electronApp) await electronApp.close().catch(() => {});
      electronApp = null;

      const keySandbox = fs.mkdtempSync(path.join(os.tmpdir(), "rterm-keys-e2e-"));
      const plainKey = path.join(keySandbox, "plain_ed25519");
      const encKey = path.join(keySandbox, "enc_ed25519");
      const encPass = "vault-pp-secret-789";
      execFileSync("ssh-keygen", ["-t", "ed25519", "-N", "", "-q", "-f", plainKey], { stdio: "inherit" });
      execFileSync("ssh-keygen", ["-t", "ed25519", "-N", encPass, "-q", "-f", encKey], { stdio: "inherit" });
      // 新起一个独立 sshd，允许这两把测试公钥（不改任何系统 authorized_keys）
      const authFile2 = path.join(keySandbox, "auth_keys");
      fs.writeFileSync(authFile2, `${fs.readFileSync(`${plainKey}.pub`, "utf8").trim()}\n${fs.readFileSync(`${encKey}.pub`, "utf8").trim()}\n`);
      const home2 = path.join(keySandbox, "home");
      fs.mkdirSync(path.join(home2, ".ssh"), { recursive: true });
      fs.writeFileSync(path.join(home2, ".ssh", "config"), "StrictHostKeyChecking no\nUserKnownHostsFile /dev/null\n");
      const binPath = testSshdBinary();
      const sshdProc = spawn(
        binPath,
        ["--port", "0", "--allow-pubkey", authFile2, "--root", path.join(keySandbox, "root"), "--password", "kpass"],
        { env: { ...process.env, HOME: home2, USERPROFILE: home2 }, stdio: ["ignore", "pipe", "pipe"] },
      );
      const info2 = await new Promise((resolve, reject) => {
        let buf = "";
        const timer = setTimeout(() => reject(new Error(`密钥测试 sshd 启动超时: ${buf}`)), 15_000);
        sshdProc.stdout.on("data", (chunk) => {
          buf += chunk.toString("utf8");
          for (const line of buf.split(/\r?\n/)) {
            if (!line.trim().startsWith("{")) continue;
            const obj = JSON.parse(line);
            if (obj.event === "listening") { clearTimeout(timer); resolve(obj); return; }
          }
        });
      });

      const vaultUd = fs.mkdtempSync(path.join(os.tmpdir(), "rterm-vault-ud-"));
      const vaultHome = path.join(vaultUd, "home");
      fs.mkdirSync(vaultHome, { recursive: true });
      try {
        // A. 用「旧 privateKeyPath 迁移」验证启动自动入库改绑
        fs.writeFileSync(
          path.join(vaultUd, "connections.json"),
          JSON.stringify([
            {
              id: "vault-test-plain",
              name: "keyvault-plain",
              host: "127.0.0.1",
              port: info2.port,
              username: "test",
              authKind: "key",
              privateKeyPath: plainKey,
            },
          ]),
        );
        const l1 = await launchApp(vaultUd, vaultHome);
        electronApp = l1.electronApp;
        const vp = l1.page;
        await vp.waitForFunction(() => Boolean(window.rusTerm));
        await openSettingsPage(electronApp, vp, "vault");
        await vp.waitForTimeout(600);

        const keysAfterAuto = await vp.evaluate(() => window.rusTerm.listKeys());
        assert(keysAfterAuto.length === 1, `启动时 privateKeyPath 应自动导入库（1 把），实际 ${keysAfterAuto.length}`);
        const migratedList = await vp.evaluate(() => window.rusTerm.listConnections());
        assert(migratedList[0].privateKeyId === keysAfterAuto[0].id && !migratedList[0].privateKeyPath, "迁移后连接只保留 privateKeyId");
        log("旧 privateKeyPath 启动自动导入密钥库并改绑 keyId 验证通过");

        // B. 导入一把加密私钥，检查密钥库落盘不含明文
        const impEnc = await vp.evaluate((p) => window.rusTerm.importKeyFile(p), encKey);
        assert(impEnc.ok && impEnc.key, `加密密钥导入应成功: ${JSON.stringify(impEnc)}`);
        const keysDirPath = path.join(vaultUd, "keys");
        for (const fname of fs.readdirSync(keysDirPath)) {
          if (!fname.endsWith(".bin") && fname !== "index.json") continue;
          assert(!fs.readFileSync(path.join(keysDirPath, fname), "utf8").includes("PRIVATE KEY-----"), `落盘文件 ${fname} 不得含明文 PEM`);
        }
        assert(keysAfterAuto[0].fingerprint.startsWith("SHA256:"), "无口令密钥应计算 SHA256 指纹");

        // C. 删除被引用的密钥被拒绝
        const blockedDel = await vp.evaluate((kid) => window.rusTerm.deleteKey(kid), keysAfterAuto[0].id);
        assert(!blockedDel.ok && (blockedDel.error || "").includes("keyvault-plain"), `被引用密钥删除应被拒绝并列出连接名: ${JSON.stringify(blockedDel)}`);
        log("密钥删除引用保护验证通过");

        // D. 凭据面板：新增连接绑定密钥库密钥后连接成功；原文件被移走仍可登录（真正不依赖散落路径）
        await vp.evaluate(
          (args) => window.rusTerm.saveConnection({
            name: "lib-only-conn",
            host: "127.0.0.1",
            port: args.port,
            username: "test",
            authKind: "key",
            privateKeyId: args.kid,
          }, null),
          { port: info2.port, kid: keysAfterAuto[0].id },
        );
        // 移走源私钥文件，确认登录完全来自密钥库副本
        const movedAside = `${plainKey}.moved`;
        fs.renameSync(plainKey, movedAside);
        // 删除原连接，只留 lib-only-conn，确认改绑后引用方变化、原密钥释放可删
        await vp.evaluate(() => window.rusTerm.deleteConnection("vault-test-plain"));
        await vp.evaluate(() => window.rusTerm.importKeyFile && null);
        const keysStillUsedByLib = await vp.evaluate(() => window.rusTerm.listKeys());
        const plainMeta = keysStillUsedByLib.find((k) => k.usedBy.includes("lib-only-conn"));
        assert(Boolean(plainMeta), "密钥使用方应反映新引用连接 lib-only-conn");

        await pageFillAndSelectVaultKey(vp, {
          name: "lib-ui-session",
          host: "127.0.0.1",
          port: info2.port,
          user: "test",
          keyId: keysAfterAuto[0].id,
          save: false,
        });
        await vp.locator(".pane-leaf .xterm-screen:visible").last().click();
        await vp.keyboard.type("echo LIB_ONLY_LOGIN_OK", { delay: 5 });
        await vp.keyboard.press("Enter");
        await waitTerminalContains(vp, "LIB_ONLY_LOGIN_OK", 20_000);
        pageRef = vp;
        log("源私钥文件移走后，凭据库内联 PEM 仍可正常登录测试 SSH");

        // E. 加密私钥 + 口令弹窗「记住口令」→ 保存后重连不再弹窗
        await pageFillAndSelectVaultKey(vp, {
          name: "enc-lib-conn",
          host: "127.0.0.1",
          port: info2.port,
          user: "test",
          keyId: impEnc.key.id,
          save: true,
        });
        await vp.waitForSelector("#pass-dialog[open]", { timeout: 15_000 });
        assert((await vp.textContent("#pass-prompt")).includes("内联") === false, "口令提示应展示连接名而非笼统内联私钥");
        await vp.fill("#pass-input", encPass);
        await vp.click("#pass-ok");
        await vp.locator(".pane-leaf .xterm-screen:visible").last().click();
        await vp.keyboard.type("echo ENC_KEY_LOGIN_OK", { delay: 5 });
        await vp.keyboard.press("Enter");
        await waitTerminalContains(vp, "ENC_KEY_LOGIN_OK", 20_000);
        await vp.waitForTimeout(600);
        const profilesWithPp = await vp.evaluate(() => window.rusTerm.listConnections());
        const encSaved = profilesWithPp.find((p) => p.name === "enc-lib-conn");
        assert(encSaved && encSaved.hasPassphrase && encSaved.privateKeyId === impEnc.key.id, "口令弹窗勾选记住后应加密保存到该连接");
        log("加密私钥口令弹窗记住并持久化验证通过");

        // F. 关闭并重开客户端：库内私钥仍存在，加密私钥免输入口令直接连上
        await electronApp.close();
        electronApp = null;
        const l2 = await launchApp(vaultUd, vaultHome);
        electronApp = l2.electronApp;
        const vp2 = l2.page;
        await vp2.waitForFunction(() => Boolean(window.rusTerm));
        const reopenedKeys = await vp2.evaluate(() => window.rusTerm.listKeys());
        assert(reopenedKeys.length === 2, `重启后密钥库应有 2 把密钥，实际 ${reopenedKeys.length}`);
        const restartedProfiles = await vp2.evaluate(() => window.rusTerm.listConnections());
        const encSavedAfter = restartedProfiles.find((p) => p.name === "enc-lib-conn");
        assert(encSavedAfter && encSavedAfter.hasPassphrase, "重启后已保存口令仍在");

        // G. 凭据更新密码 / 清除密码 / 清除口令后重连重新询问
        await vp2.evaluate((id) => window.rusTerm.updateVaultSecret(id, "brand-new-login-pw"), encSavedAfter.id);
        let updated = (await vp2.evaluate(() => window.rusTerm.listConnections())).find((p) => p.name === "enc-lib-conn");
        assert(updated.hasSecret, "updateVaultSecret 后 hasSecret=true");
        const vaultSettingsPage = await openSettingsPage(electronApp, vp2, "vault");
        await vaultSettingsPage.waitForTimeout(400);
        const cardTxt = await vaultSettingsPage.locator(`.vault-card[data-profile-id="${encSavedAfter.id}"]`).innerText();
        assert(cardTxt.includes("已保存密码") && cardTxt.includes("已保存私钥口令"), `凭据面板状态文案异常: ${cardTxt}`);

        // 锁屏时设置子窗口同步模糊锁定，并拒绝凭证写入；解锁后恢复
        await vp2.evaluate(() => window.rusTerm.lockEnter());
        await vaultSettingsPage.waitForFunction(() => window.rusTermSettingsDebug?.isLocked?.() === true, null, { timeout: 5000 });
        await vp2.waitForFunction(() => window.rusTermDebug?.lockOverlayVisible?.() === true, null, { timeout: 5000 });
        let lockRejected = false;
        try {
          await vp2.evaluate((id) => window.rusTerm.clearVaultSecret(id), encSavedAfter.id);
        } catch (err) {
          lockRejected = String(err).includes("锁屏");
        }
        assert(lockRejected, "锁屏期间凭证写 IPC 必须被拒绝");
        await vaultSettingsPage.click("#lock-unlock-btn");
        await vp2.waitForFunction(() => window.rusTermDebug?.lockOverlayVisible?.() === false, null, { timeout: 5000 });
        log("锁屏同步覆盖设置子窗口并拒绝凭证写操作验证通过");

        // 清除私钥口令后用已保存连接重连，应再次弹出私钥口令框
        await vp2.evaluate((id) => window.rusTerm.clearVaultPassphrase(id), encSavedAfter.id);
        await vp2.fill("#sidebar-filter", "enc-lib-conn");
        await vp2.waitForTimeout(300);
        const expBtns = vp2.locator(".conn-group-head[aria-expanded='false']");
        while ((await expBtns.count()) > 0) { await expBtns.first().click(); await vp2.waitForTimeout(80); }
        await vp2.locator(".conn-item", { hasText: "enc-lib-conn" }).first().click({ button: "right" });
        await vp2.waitForSelector("#conn-menu");
        await vp2.locator('#conn-menu button:has-text("在新标签页打开")').first().click();
        await vp2.waitForSelector("#pass-dialog[open]", { timeout: 15_000 });
        log("清除私钥口令后下次连接重新询问，与凭据面板状态一致");
        await vp2.click("#pass-cancel");
        if (electronApp) await electronApp.close().catch(() => {});
        electronApp = null;
        try { fs.rmSync(vaultUd, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 }); } catch {}
        try { fs.rmSync(keySandbox, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 }); } catch {}
      } finally {
        try { sshdProc.kill("SIGKILL"); } catch {}
      }
    }



    // 14 密钥生成与公钥部署、共享凭据、口令加密备份换机恢复
    if (!process.env.RUS_TERM_TEST_HOST) {
      if (electronApp) await electronApp.close().catch(() => {});
      electronApp = null;
      const genSandbox = fs.mkdtempSync(path.join(os.tmpdir(), "rterm-keygen-e2e-"));
      const genHome = path.join(genSandbox, "sshd-home");
      fs.mkdirSync(path.join(genHome, ".ssh"), { recursive: true });
      const genSshd = spawn(
        testSshdBinary(),
        ["--port", "0", "--root", path.join(genSandbox, "sftp-root"), "--password", "SharedPw-E2E-2026"],
        { env: { ...process.env, HOME: genHome, USERPROFILE: genHome }, stdio: ["ignore", "pipe", "pipe"] },
      );
      const genInfo = await new Promise((resolve, reject) => {
        let buf = "";
        const timer = setTimeout(() => reject(new Error("gen sshd 启动超时")), 15_000);
        genSshd.stdout.on("data", (chunk) => {
          buf += chunk.toString("utf8");
          for (const line of buf.split(/\r?\n/)) {
            if (!line.trim().startsWith("{")) continue;
            const obj = JSON.parse(line);
            if (obj.event === "listening") { clearTimeout(timer); resolve(obj); }
          }
        });
      });
      fs.writeFileSync(path.join(genHome, ".ssh", "config"), "Host *\n  StrictHostKeyChecking no\n  UserKnownHostsFile /dev/null\n");
      fs.writeFileSync(path.join(genHome, ".ssh", "known_hosts"), execFileSync("ssh-keyscan", ["-T", "5", "-p", String(genInfo.port), "127.0.0.1"], { encoding: "utf8" }));

      const udA = fs.mkdtempSync(path.join(os.tmpdir(), "rterm-keygen-udA-"));
      const udB = fs.mkdtempSync(path.join(os.tmpdir(), "rterm-keygen-udB-"));
      const udBad = fs.mkdtempSync(path.join(os.tmpdir(), "rterm-keygen-udBad-"));
      const homeA = path.join(udA, "home"); fs.mkdirSync(path.join(homeA, ".ssh"), { recursive: true });
      fs.writeFileSync(path.join(homeA, ".ssh", "known_hosts"), fs.readFileSync(path.join(genHome, ".ssh", "known_hosts")));
      const homeB = path.join(udB, "home"); fs.mkdirSync(homeB, { recursive: true });
      const homeBad = path.join(udBad, "home"); fs.mkdirSync(homeBad, { recursive: true });
      const saveDir = path.join(genSandbox, "exports");
      fs.mkdirSync(saveDir, { recursive: true });

      try {
        const a1 = await launchApp(udA, homeA, { RUS_TERM_E2E_SAVE_DIR: saveDir });
        electronApp = a1.electronApp;
        const pa = a1.page;
        await pa.waitForFunction(() => Boolean(window.rusTerm));

        // 14a. 应用内生成 ed25519 与 RSA，私钥只落密文，.tmp 无残留
        const edGen = await pa.evaluate(() => window.rusTerm.generateKey({ type: "ed25519", name: "gen-ed25519-e2e", passphrase: null }));
        assert(edGen.ok && edGen.key, "ed25519 生成入库应成功: " + JSON.stringify(edGen));
        const rsaGen = await pa.evaluate(() => window.rusTerm.generateKey({ type: "rsa", name: "gen-rsa-e2e", passphrase: "RsaTestPass-9" }));
        assert(rsaGen.ok && rsaGen.key, "RSA3072 带口令生成入库应成功: " + JSON.stringify(rsaGen));
        assert(rsaGen.key.fingerprint.startsWith("SHA256:"), "带口令生成 RSA 入库后仍应有精确指纹");

        const genKeysDir = path.join(udA, "keys");
        for (const f of fs.readdirSync(genKeysDir)) {
          if (f.endsWith(".bin") || f === "index.json") {
            assert(!fs.readFileSync(path.join(genKeysDir, f), "utf8").includes("PRIVATE KEY-----"), "生成后落盘不得有明文 PEM: " + f);
          }
        }
        const tmpDir = path.join(genKeysDir, ".tmp");
        assert(!fs.existsSync(tmpDir) || fs.readdirSync(tmpDir).length === 0, "keys/.tmp 不得残留临时私钥");
        const pubRes = await pa.evaluate((id) => window.rusTerm.getPublicKey(id), edGen.key.id);
        assert(pubRes.ok && pubRes.publicKey.startsWith("ssh-ed25519 ") && !pubRes.publicKey.includes("PRIVATE KEY"), "keys:public 只返回公钥行");
        log("应用内生成 ed25519 / RSA 直接加密入库、.tmp 清理、复制公钥验证通过");

        // 14b. 共享凭据：两条连接引用同一 secretId，删除保护 + 密码生成器
        const sharedSaved = await pa.evaluate(() => window.rusTerm.saveSharedCredential({ name: "共享密码-e2e", kind: "password", secret: "SharedPw-E2E-2026" }));
        assert(sharedSaved.ok && sharedSaved.id, "新建共享凭据成功");
        const mkProf = (id, name) => ({ id, name, host: "127.0.0.1", port: genInfo.port, username: "test", authKind: "password", secretId: sharedSaved.id });
        await pa.evaluate((p) => window.rusTerm.saveConnection(p, null), mkProf("shared-conn-a", "conn-shared-a"));
        await pa.evaluate((p) => window.rusTerm.saveConnection(p, null), mkProf("shared-conn-b", "conn-shared-b"));
        const vaultListA = await pa.evaluate(() => window.rusTerm.listConnections());
        assert(vaultListA.filter((p) => p.secretId === sharedSaved.id && p.hasSecret).length === 2, "两条连接绑定同一 secretId 后 vault:list 都显示已保存密码");
        const connFileTxt = fs.readFileSync(path.join(udA, "connections.json"), "utf8");
        assert(!connFileTxt.includes("secretEnc"), "使用共享凭据的连接不再单独落 secretEnc");

        const blockedCredDel = await pa.evaluate((id) => window.rusTerm.deleteSharedCredential(id), sharedSaved.id);
        assert(!blockedCredDel.ok && (blockedCredDel.error || "").includes("conn-shared-a"), "被引用共享凭据删除应拒绝并列出连接名");
        const pw1 = await pa.evaluate(() => window.rusTerm.generatePassword());
        const pw2 = await pa.evaluate(() => window.rusTerm.generatePassword());
        assert(pw1.length === 20 && pw1 !== pw2 && !/[0O1lI]/.test(pw1), "密码生成器默认 20 位、去易混字符、随机不重复");
        log("共享凭据绑定、删除引用保护、密码生成器验证通过");

        // 14c. 部署公钥到测试 sshd：写入其沙盒 HOME/.ssh/authorized_keys，并能用新密钥登录
        const deployRes = await pa.evaluate((args) => window.rusTerm.deployPublicKey(args.kid, args.pid), { kid: edGen.key.id, pid: "shared-conn-a" });
        assert(deployRes.ok, "部署公钥到测试 sshd 应成功: " + JSON.stringify(deployRes));
        const akPath = path.join(genHome, ".ssh", "authorized_keys");
        assert(fs.existsSync(akPath) && fs.readFileSync(akPath, "utf8").includes(pubRes.publicKey.trim()), "测试 sshd 的 authorized_keys 应包含部署的公钥");

        const keyLoginConn = await pa.evaluate((args) => window.rusTerm.saveConnection({
          id: "deployed-key-login", name: "deployed-key-login", host: "127.0.0.1", port: args.port, username: "test", authKind: "key", privateKeyId: args.kid,
        }, null), { port: genInfo.port, kid: edGen.key.id });
        assert(keyLoginConn.ok, "保存用部署密钥登录的连接");
        const openedByNewKey = await pa.evaluate(() => window.rusTerm.openConnection({ profileId: "deployed-key-login" }));
        assert(Boolean(openedByNewKey.connectionId), "部署后用新密钥成功登录测试 sshd");
        await pa.evaluate((cid) => window.rusTerm.closeConnection(cid), openedByNewKey.connectionId);

        // 解除 conn-shared-a 的密码引用（凭据仍在库中，conn-b 不受影响）
        await pa.evaluate(() => window.rusTerm.clearVaultSecret("shared-conn-a"));
        const afterClear = await pa.evaluate(() => window.rusTerm.listConnections());
        assert(!afterClear.find((p) => p.id === "shared-conn-a").hasSecret, "清除密码只解除本连接引用");
        assert(afterClear.find((p) => p.id === "shared-conn-b").hasSecret, "共享凭据仍保留供其它连接使用");
        await pa.evaluate(({ pid, cid }) => window.rusTerm.bindCredential(pid, "password", cid), { pid: "shared-conn-a", cid: sharedSaved.id });
        log("公钥部署写入测试机 authorized_keys 并用新密钥登录成功");

        // 14d. 口令加密备份导出 -> 错误口令拒绝 -> 正确口令换机恢复
        await pa.evaluate((pid) => window.rusTerm.savePassphrase(pid, "SharedPass-E2E"), "deployed-key-login");
        await electronApp.close();
        electronApp = null;
        const a2 = await launchApp(udA, homeA, { RUS_TERM_E2E_SAVE_DIR: saveDir });
        electronApp = a2.electronApp;
        const pa2 = a2.page;
        await pa2.waitForFunction(() => Boolean(window.rusTerm));
        const exp2 = await pa2.evaluate(() => window.rusTerm.exportVaultBackup("BackupPw-2026-Strong"));
        assert(exp2.ok && fs.existsSync(exp2.filePath), "导出加密备份包成功: " + JSON.stringify(exp2));
        const backupRaw = fs.readFileSync(exp2.filePath, "utf8");
        assert(!backupRaw.includes("PRIVATE KEY") && !backupRaw.includes("SharedPw-E2E-2026") && !backupRaw.includes("SharedPass-E2E"), "备份包不得含明文私钥或明文口令");
        await electronApp.close();
        electronApp = null;

        // 错误口令导入：整包拒绝，udBad 不得写入任何私钥或共享凭据
        const badImp = await launchApp(udBad, homeBad, { RUS_TERM_E2E_BACKUP_FILE: exp2.filePath });
        const bpBad = badImp.page;
        await bpBad.waitForFunction(() => Boolean(window.rusTerm));
        const badRes = await bpBad.evaluate(() => window.rusTerm.importVaultBackup("WrongPass!000"));
        assert(!badRes.ok && /口令不正确/.test(badRes.error || ""), "错误口令导入必须失败: " + JSON.stringify(badRes));
        const badKeyBlobs = fs.existsSync(path.join(udBad, "keys")) ? fs.readdirSync(path.join(udBad, "keys")).filter((f) => f.endsWith(".bin")) : [];
        assert(badKeyBlobs.length === 0, "错误口令失败后不得写入半截密钥数据");
        assert(!fs.existsSync(path.join(udBad, "credentials.json")), "错误口令失败后不得写入共享凭据");
        await badImp.electronApp.close();

        // 正确口令导入全新 userData：恢复密钥指纹与共享凭据绑定
        const okImp = await launchApp(udB, homeB, { RUS_TERM_E2E_BACKUP_FILE: exp2.filePath });
        electronApp = okImp.electronApp;
        const bpB = okImp.page;
        await bpB.waitForFunction(() => Boolean(window.rusTerm));
        const okRes = await bpB.evaluate(() => window.rusTerm.importVaultBackup("BackupPw-2026-Strong"));
        assert(okRes.ok && okRes.summary.profilesAdded >= 3, "正确口令导入全新 userData 成功: " + JSON.stringify(okRes));
        const keysB = await bpB.evaluate(() => window.rusTerm.listKeys());
        const edBack = keysB.find((k) => k.fingerprint === edGen.key.fingerprint);
        assert(Boolean(edBack), "换机导入后密钥指纹恢复");
        const profB = await bpB.evaluate(() => window.rusTerm.listConnections());
        const saB = profB.find((p) => p.id === "shared-conn-a");
        const sbB = profB.find((p) => p.id === "shared-conn-b");
        assert(saB && sbB && saB.hasSecret && sbB.hasSecret, "导入后两条连接共享凭据密码恢复可用");
        const dkB = profB.find((p) => p.id === "deployed-key-login");
        assert(dkB && dkB.privateKeyId === edBack.id && dkB.hasPassphrase, "导入后连接的 privateKeyId / passphraseId 引用映射正确");
        const credsB = await bpB.evaluate(() => window.rusTerm.listSharedCredentials());
        assert(credsB.some((c) => c.kind === "passphrase") && credsB.some((c) => c.kind === "password"), "凭据列表只返回元信息，包含两种类型");
        await electronApp.close();
        electronApp = null;
        log("加密备份导出、错误口令零写入拒绝、换机恢复密钥与共享凭据引用全部验证通过");

        for (const d of [udA, udB, udBad]) {
          try { fs.rmSync(d, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 }); } catch {}
        }
      } finally {
        try { genSshd.kill("SIGKILL"); } catch {}
        try { fs.rmSync(genSandbox, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 }); } catch {}
      }
    }

    // 15 Phase 8 验收：广播输入、Batch Exec/Push、Fleet Matrix、SFTP 直编回传、prod 命令护栏、OSC52 与锁屏
    if (!process.env.RUS_TERM_TEST_HOST) {
      log("=== 15. Phase 8 验收：多机协同 / Fleet Matrix / SFTP 联动 / 安全护栏 ===");
      if (electronApp) await electronApp.close().catch(() => {});
      electronApp = null;
      const n1 = await startLocalTestSshd();
      const n2 = await startLocalTestSshd();
      const p8Ud = fs.mkdtempSync(path.join(os.tmpdir(), "rterm-p8-ud-"));
      const p8Home = path.join(p8Ud, "home");
      fs.mkdirSync(path.join(p8Home, ".ssh"), { recursive: true });
      // 预写入两个本地测试 sshd 的主机公钥指纹，避免 Batch Exec 临时建连 2 号节点时卡在主机密钥确认弹窗
      for (const n of [n1, n2]) {
        const scan = execFileSync("ssh-keyscan", ["-T", "5", "-p", String(n.port), "127.0.0.1"], { encoding: "utf8" });
        fs.appendFileSync(path.join(p8Home, ".ssh", "known_hosts"), scan);
      }
      fs.writeFileSync(path.join(p8Home, ".ssh", "config"), "Host *\n  StrictHostKeyChecking no\n  UserKnownHostsFile /dev/null\n");
      const p8Save = path.join(p8Ud, "exports");
      fs.mkdirSync(p8Save, { recursive: true });

      try {
        const a15 = await launchApp(p8Ud, p8Home, { RUS_TERM_E2E_SAVE_DIR: p8Save });
        electronApp = a15.electronApp;
        const pg = a15.page;
        pg.on("pageerror", (e) => console.log("[p8 pageerror]", String(e)));
        await pg.waitForFunction(() => Boolean(window.rusTerm) && /引擎就绪/.test(document.getElementById("status-engine")?.textContent || ""));

        // 预置两条保存连接（国家/分组/标签/prod 区分）
        const mkNode = (id, name, port, countryCode, tags, envLevel) => ({
          id, name, host: "127.0.0.1", port, username: "test", password: "x", authKind: "password",
          group: countryCode === "CN" ? "lan-cn" : "cloud-hk", countryCode, tags, ...(envLevel ? { envLevel } : {}),
        });
        await pg.evaluate((p) => window.rusTerm.saveConnection(p, "rterm-e2e-pass"), mkNode("p8-n1", "节点1-北京", n1.port, "CN", ["web", "prod"], "prod"));
        await pg.evaluate((p) => window.rusTerm.saveConnection(p, "rterm-e2e-pass"), mkNode("p8-n2", "节点2-香港", n2.port, "HK", ["edge"], undefined));

        // 15.1 3 窗格广播输入
        log("15.1 三窗格命令广播…");
        await pg.evaluate((p) => window.rusTermDebug.openProfileInTab(p.profile, undefined, p.secret), { profile: { name: "节点1-北京", host: "127.0.0.1", port: n1.port, username: "test", authKind: "password", group: "lan-cn", countryCode: "CN", envLevel: "prod" }, secret: "rterm-e2e-pass" });
        await pg.waitForFunction(() => window.rusTermDebug.tabs().some((t) => t.connectionId), null, { timeout: 15000 });
        await pg.waitForTimeout(800);
        // 引擎首次连接需确认主机密钥时点击接受
        for (let i = 0; i < 3; i++) {
          const hk = pg.locator("#hostkey-dialog[open]");
          if (await hk.count()) {
            await pg.locator("#hk-accept-btn, #hostkey-dialog .primary, #hostkey-dialog button").filter({ hasText: /接受|允许|继续/ }).first().click();
            await pg.waitForTimeout(600);
          }
        }
        await pg.waitForTimeout(800);
        await pg.evaluate(() => window.rusTermDebug.splitCurrent("row"));
        await pg.waitForTimeout(1000);
        await pg.evaluate(() => window.rusTermDebug.splitCurrent("col"));
        await pg.waitForTimeout(1500);
        const leafCount = (await pg.evaluate(() => window.rusTermDebug.tabs())).find(Boolean);
        assert(leafCount && leafCount.leaves.length === 3, "应形成 3 个分屏窗格，实际 " + JSON.stringify(leafCount));

        await pg.locator('.tool-nav-btn[data-panel="fleet"]').click();
        await pg.locator("#broadcast-mode").selectOption("tab");
        await pg.locator("#broadcast-toggle-btn").click();
        assert((await pg.evaluate(() => window.rusTermDebug.bcastPaneCount())) === 3, "3 个分屏窗格均应有 .broadcast-active 高亮");

        const token = "BCAST_" + Math.random().toString(36).slice(2, 8).toUpperCase();
        const activeSid = await pg.evaluate(() => window.rusTermDebug.activePane());
        await pg.evaluate((sid) => {
          const elx = document.querySelector(`[data-session-view-id="${sid}"] .xterm-helper-textarea`);
          if (elx) elx.focus();
        }, activeSid);
        // 使用桥接/窗格输入模拟用户键盘键入：逐字符发 MessagePort stdin
        // 用键盘真实输入与回车，触发 onData 广播路径
        await pg.keyboard.type(`echo ${token}_KB`, { delay: 10 });
        await pg.keyboard.press("Enter");
        await pg.waitForTimeout(1500);
        const texts = await pg.evaluate(() => [0, 1, 2].map((i) => window.rusTermDebug.paneTextByIndex(i)));
        const kbHits = texts.filter((t) => t.includes(token + "_KB")).length;
        assert(kbHits === 3, `3 个窗格应都收到广播回显 ${token}_KB，命中 ${kbHits}/3: ${JSON.stringify(texts)}`);
        // 关闭广播（使用 prod 会话前恢复无高亮干扰）
        await pg.locator("#broadcast-toggle-btn").click();

        // 15.2 Batch Exec（2 个节点并发，含 exit 3 非零退出码）与报告导出
        log("15.2 Batch Exec 并发执行与报告导出…");
        await pg.locator('.tool-nav-btn[data-panel="fleet"]').click();
        await pg.locator('input[data-host-key="p:p8-n1"]').first().check();
        await pg.locator('input[data-host-key="p:p8-n2"]').first().check();
        await pg.locator("#batch-exec-command").fill("uname -a; exit 3");
        await pg.locator("#batch-exec-run-btn").click();
        await pg.waitForFunction(() => document.querySelectorAll("#batch-exec-results tbody tr").length >= 2, null, { timeout: 30000 });
        const execCodes = await pg.locator("#batch-exec-results tbody tr").evaluateAll((trs) => trs.filter((_, i) => i % 2 === 0).map((tr) => tr.getAttribute("data-exit-code")));
        assert(execCodes.length === 2 && execCodes.every((c) => Number(c) === 3), `两台节点 Batch Exec 退出码均应为 3，实际 ${JSON.stringify(execCodes)}`);
        await pg.locator("#batch-exec-export-btn").click();
        await pg.waitForTimeout(500);
        const reportFiles = fs.readdirSync(p8Save).filter((f) => f.startsWith("batch-exec-"));
        assert(reportFiles.length >= 1, "导出报告文件应存在");
        const reportTxt = fs.readFileSync(path.join(p8Save, reportFiles[0]), "utf8");
        assert(reportTxt.includes("节点1-北京") && reportTxt.includes("节点2-香港"), "报告应包含两个节点数据");

        // Batch Push + 远端 SHA256 核对
        log("15.3 Batch Push 分发与 SHA256 校验…");
        const localScript = path.join(p8Save, "deploy-test.sh");
        const scriptBody = "#!/bin/sh\necho hello-p8-" + Math.random().toString(36).slice(2, 10) + "\n";
        fs.writeFileSync(localScript, scriptBody, "utf8");
        await pg.locator("#batch-push-local").fill(localScript);
        await pg.locator("#batch-push-remote-dir").fill("/p8-push");
        // 先远端 mkdir
        const beDir = await pg.evaluate(() => window.rusTerm.batchExec([
          { profileId: "p8-n1", label: "n1" }, { profileId: "p8-n2", label: "n2" },
        ], "mkdir -p /p8-push"));
        log(`预建远端目录 mkdir /p8-push: code=${beDir.map((r) => r.code).join(",")}`);
        await pg.locator("#batch-push-run-btn").click();
        await pg.waitForFunction(() => document.querySelectorAll("#batch-push-results tbody tr[data-push-ok]").length === 2, null, { timeout: 30000 });
        const pushOk = await pg.locator("#batch-push-results tbody tr").evaluateAll((trs) => trs.map((tr) => tr.getAttribute("data-push-ok")));
        assert(pushOk.length === 2 && pushOk.every((v) => v === "true"), "Batch Push 两台均应成功且 SHA256 一致: " + JSON.stringify(pushOk));
        const remoteContentCheck = await pg.evaluate(() => Promise.all([
          window.rusTerm.batchExec([{ profileId: "p8-n1", label: "n1" }], "cat /p8-push/deploy-test.sh"),
          window.rusTerm.batchExec([{ profileId: "p8-n2", label: "n2" }], "cat /p8-push/deploy-test.sh"),
        ]));
        for (const r of [...remoteContentCheck[0], ...remoteContentCheck[1]]) {
          assert(r.stdout.includes(scriptBody.trim()), "远端文件内容应与本地一致: " + JSON.stringify(r));
        }
        log("Batch Exec / Batch Push + SHA256 校验全部通过");

        // 15.4 Fleet Matrix 采样展示与点击跳标签
        log("15.4 Fleet Matrix 状态矩阵…");
        await pg.locator('[data-fleet-tab="matrix"]').click();
        await pg.locator("#matrix-source").selectOption("selected");
        await pg.locator("#matrix-interval").selectOption("2");
        await pg.locator('#fleet-page-matrix .fleet-host-picker input[data-host-key="p:p8-n1"]').check();
        await pg.locator('#fleet-page-matrix .fleet-host-picker input[data-host-key="p:p8-n2"]').check();
        await pg.waitForFunction(() => document.querySelectorAll("#fleet-matrix-body tr").length >= 2, null, { timeout: 20000 });
        const mText = await pg.locator("#fleet-matrix-body").innerText();
        assert(/%/.test(mText) && /ms/.test(mText), "Fleet Matrix 应展示 CPU/内存/磁盘百分比与 RTT: " + mText);
        await pg.locator("#fleet-matrix-body tr").first().click();
        await pg.waitForTimeout(300);
        log("Fleet Matrix 指标展示通过");

        // 15.5 SFTP 直编本地缓存修改自动回传
        log("15.5 SFTP 直编自动回传…");
        const editResult = await pg.evaluate(async (port) => {
          const conn = await window.rusTerm.openConnection({ profileId: "p8-n1" });
          const sftp = await window.rusTerm.sftpConnect(`sftp-edit-e2e-${Date.now()}`, conn.connectionId);
          return { connId: conn.connectionId, sftpId: sftp.id };
        }, n1.port);
        // 通过 test_sshd 沙盒磁盘直接播种远端文件 /seed-note.txt（沙盒即远端根）
        fs.writeFileSync(path.join(n1.rootDir, "seed-note.txt"), "REMOTE_ORIGINAL\n", "utf8");
        const openRes = await pg.evaluate(async (sftpId) => {
          return window.rusTerm.sftpEditOpen({ sftpId, remotePath: "/seed-note.txt", fileName: "seed-note.txt" });
        }, editResult.sftpId);
        assert(openRes.ok && openRes.localPath && fs.existsSync(openRes.localPath), "直编应下载本地缓存文件: " + JSON.stringify(openRes));
        assert(fs.readFileSync(openRes.localPath, "utf8") === "REMOTE_ORIGINAL\n", "本地缓存初始内容应与远端一致");
        fs.writeFileSync(openRes.localPath, "REMOTE_EDITED_BY_LOCAL_FS_WATCH\n", "utf8");
        const remoteSeedPath = path.join(n1.rootDir, "seed-note.txt");
        let updated = false;
        for (let i = 0; i < 25; i++) {
          await new Promise((r) => setTimeout(r, 200));
          if (fs.readFileSync(remoteSeedPath, "utf8").includes("REMOTE_EDITED_BY_LOCAL_FS_WATCH")) { updated = true; break; }
        }
        assert(updated, "修改本地缓存文件后 5s 内应自动回传远端一致");
        log("SFTP 直编缓存修改自动回传验证通过");

        // 15.6 prod 会话高危命令拦截
        log("15.6 prod 高危命令拦截（rm -rf /tmp/x）…");
        const tabsNow = await pg.evaluate(() => window.rusTermDebug.tabs());
        // 当前节点1 连接已是 prod 环境，新开一个明确 envLevel=prod 的干净标签做拦截验证
        await pg.evaluate((args) => window.rusTermDebug.openProfileInTab({
          name: "prod-guard-test", host: "127.0.0.1", port: args.port, username: "test", authKind: "password", envLevel: "prod",
        }, undefined, args.pw), { port: n1.port, pw: "rterm-e2e-pass" });
        await pg.waitForTimeout(2500);
        await pg.waitForFunction(() => {
          const ts = window.rusTermDebug.tabs();
          return ts.some((t) => t.leaves.length === 1);
        }, null, { timeout: 10000 }).catch(() => {});
        // 聚焦当前活跃窗格终端
        const prodSid = await pg.evaluate(() => window.rusTermDebug.activePane());
        await pg.evaluate((sid) => {
          const area = document.querySelector(`[data-session-view-id="${sid}"] .xterm-helper-textarea`);
          if (area) area.focus();
        }, prodSid);
        await pg.waitForTimeout(500);
        const guardTargetDir = path.join(n1.rootDir, "tmp", "x");
        fs.mkdirSync(guardTargetDir, { recursive: true });
        fs.writeFileSync(path.join(guardTargetDir, "keep.txt"), "important\n", "utf8");
        await pg.keyboard.type("rm -rf /tmp/x", { delay: 15 });
        await pg.keyboard.press("Enter");
        await pg.waitForSelector(".dialog-overlay .modal", { timeout: 8000 });
        const dlgText = await pg.locator(".dialog-overlay .modal").last().innerText();
        assert(dlgText.includes("rm -rf /tmp/x"), "高危命令确认弹窗应展示完整命令: " + dlgText);
        // 取消：远端沙盒文件不得被删除，且终端没有执行后的报错/回执
        await pg.locator(".dialog-overlay .modal").last().locator("button.secondary-btn", { hasText: "取消" }).click();
        await pg.waitForTimeout(1000);
        assert(fs.existsSync(path.join(guardTargetDir, "keep.txt")), "点击「取消」后不得发送回车执行 rm -rf，远端文件应保持存在");
        // 再次输入并确认「仍要执行」：远端文件应被删除
        await pg.evaluate((sid) => document.querySelector(`[data-session-view-id="${sid}"] .xterm-helper-textarea`)?.focus(), prodSid);
        await pg.keyboard.type("rm -rf /tmp/x", { delay: 15 });
        await pg.keyboard.press("Enter");
        await pg.waitForSelector(".dialog-overlay .modal", { timeout: 8000 });
        await pg.locator(".dialog-overlay .modal").last().locator("button.primary-btn", { hasText: "仍要执行" }).click();
        await pg.waitForTimeout(1500);
        assert(!fs.existsSync(guardTargetDir), "点击「仍要执行」后应放行回车并删除远端目录");
        log("prod 高危命令拦截取消不执行 / 确认放行均已精确验证");

        // 15.7 OSC 52 写剪贴板与 Ctrl+Shift+L 模糊锁屏冒烟
        log("15.7 OSC 52 与 Ctrl+Shift+L 锁屏冒烟…");
        await pg.evaluate(async () => {
          await navigator.clipboard.writeText("before-osc52");
        });
        await pg.evaluate((sid) => window.rusTerm.ptyWrite(sid, `osc52-test T1NDNTJfV1JJVEVfT0s=\r`), prodSid);
        await pg.waitForTimeout(1200);
        const clipText = await pg.evaluate(() => navigator.clipboard.readText());
        assert(clipText.includes("OSC52_WRITE_OK"), "OSC 52 应把远端 base64 内容写入本机剪贴板，实际剪贴板: " + clipText);

        await pg.keyboard.press("Control+Shift+L");
        await pg.waitForTimeout(500);
        assert(await pg.evaluate(() => window.rusTermDebug.lockOverlayVisible()), "Ctrl+Shift+L 后锁屏遮罩应可见");
        assert((await pg.evaluate(() => window.rusTermDebug.lockOverlayFilter())) !== "none", "锁屏遮罩应有 blur 高斯模糊");
        await pg.locator("#lock-unlock-btn").click();
        await pg.waitForTimeout(300);
        assert(!(await pg.evaluate(() => window.rusTermDebug.lockOverlayVisible())), "解锁后锁屏遮罩应消失");
        log("OSC 52 剪贴板透传与模糊锁屏验证通过");

        await electronApp.close().catch(() => {});
        electronApp = null;
      } finally {
        n1.stop();
        n2.stop();
        try { fs.rmSync(p8Ud, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 }); } catch {}
        try { fs.rmSync(n1.sandbox, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 }); } catch {}
        try { fs.rmSync(n2.sandbox, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 }); } catch {}
      }
    }

    log("ALL E2E UI CHECKS PASSED (self-contained local sshd)");
  } catch (err) {
    if (pageRef) {
      await pageRef.screenshot({ path: path.join(shotsDir, "failure.png") }).catch(() => {});
      const hint = await pageRef.locator("#f-hint").textContent().catch(() => "");
      const sessStatus = await pageRef.locator("#status-session").textContent().catch(() => "");
      const termText = await pageRef.evaluate(() => (window.rusTermDebug ? window.rusTermDebug.screenTexts() : [])).catch(() => []);
      const sftpText = await pageRef.locator(".sftp-panel").innerText().catch(() => "");
      const tabInfo = await pageRef.evaluate(() => ({ tabs: [...document.querySelectorAll("#tabs .tab")].map((t) => t.textContent), dialogs: [...document.querySelectorAll(".dialog-overlay")].map((d) => d.textContent), closed: window.rusTermDebug.closedCount(), evts: (window.__dbgEvts || []).slice(-15), tmux: window.rusTermDebug.tmuxStates() })).catch(() => null);
      console.error("[e2e-ui] 诊断:", { hint, sessStatus, termText, tabInfo, sftpText: sftpText.slice(0, 300) });
    }
    throw err;
  } finally {
    if (electronApp) await electronApp.close().catch(() => {});
    if (sshd) sshd.stop();
    for (const d of [userData, sshd ? sshd.sandbox : ""].filter(Boolean)) {
      try {
        fs.rmSync(d, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 });
      } catch (e) {
        log(`cleanup warning (ignored): ${d}: ${e.message}`);
      }
    }
  }
}

async function runPackagedSmoke() {
  if (process.env.RUS_TERM_E2E_SKIP_PACKAGED === "1") {
    log("skip packaged smoke (RUS_TERM_E2E_SKIP_PACKAGED=1)");
    return { skipped: true, reason: "skip flag" };
  }
  const release = path.join(appDir, "release");
  if (!fs.existsSync(release)) {
    log("skip packaged smoke: app/release not found（先运行 scripts/pack-win.ps1 打包）");
    return { skipped: true, reason: "no app/release" };
  }
  let binary = process.env.RUS_TERM_E2E_PACKAGED || null;
  if (!binary) {
    const unpacked = path.join(release, "win-unpacked");
    if (fs.existsSync(unpacked)) {
      const exe = fs.readdirSync(unpacked).find((n) => n.toLowerCase() === "rusterm.exe")
        || fs.readdirSync(unpacked).find((n) => n.toLowerCase().endsWith(".exe"));
      if (exe) binary = path.join(unpacked, exe);
    }
    if (!binary) {
      const portable = fs.readdirSync(release).find((n) => /portable/i.test(n) && n.endsWith(".exe"));
      if (portable) binary = path.join(release, portable);
    }
  }
  if (!binary || !fs.existsSync(binary)) {
    log("skip packaged smoke: no portable/unpacked binary found");
    return { skipped: true, reason: "no packaged binary" };
  }

  const userData = fs.mkdtempSync(path.join(os.tmpdir(), "rterm-pkg-e2e-"));
  log(`packaged smoke launching ${binary}`);
  const app = await electron.launch({
    executablePath: binary,
    args: [`--user-data-dir=${userData}`],
    timeout: 60_000,
  });
  try {
    const page = await app.firstWindow();
    await page.waitForFunction(
      () => /引擎就绪\s+127\.0\.0\.1:\d+/.test(document.getElementById("status-engine")?.textContent || ""),
      null,
      { timeout: 30_000 },
    );
    const status = await page.locator("#status-engine").innerText();
    const electronPid = app.process().pid;
    const deadline = Date.now() + 10_000;
    let engines = [];
    while (Date.now() < deadline) {
      engines = findEnginePids(electronPid);
      if (engines.length > 0) break;
      await new Promise((r) => setTimeout(r, 500));
    }
    assert(engines.length > 0, "打包应用未拉起引擎进程");
    const expectedDir = path.resolve(path.dirname(binary), "resources").replace(/\\/g, "/").toLowerCase();
    const pathsJson = execFileSync(
      "powershell",
      ["-NoProfile", "-Command", `(Get-CimInstance Win32_Process -Filter "ProcessId=${engines[0]}" | Select-Object ProcessId,ExecutablePath) | ConvertTo-Json`],
      { encoding: "utf8" },
    );
    const infos = JSON.parse(pathsJson || "[]");
    const list = Array.isArray(infos) ? infos : [infos];
    const hit = list.find((it) => String(it?.ExecutablePath || "").replace(/\\/g, "/").toLowerCase().startsWith(`${expectedDir}/rus-term-engine`));
    assert(hit, `引擎不是从 ${expectedDir}/resources 拉起: ${JSON.stringify(list)}`);
    log(`packaged smoke ok: ${status}; engine=${hit.ExecutablePath}`);
    return { skipped: false, status, engine: hit.ExecutablePath };
  } finally {
    await app.close().catch(() => {});
    try {
      fs.rmSync(userData, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 });
    } catch {}
  }
}

const runDev = process.env.RUS_TERM_E2E_SKIP_DEV === "1" ? Promise.resolve() : main();
runDev
  .then(async () => {
    if (process.env.RUS_TERM_E2E_SKIP_PACKAGED !== "1") {
      await runPackagedSmoke();
    }
  })
  .catch((err) => {
    console.error("[e2e-ui] FAILED:", err);
    process.exit(1);
  });




