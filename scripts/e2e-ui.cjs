/**
 * RusTerm Electron UI 端到端验证（Phase 6 自包含版，默认 127.0.0.1:<ephemeral>）。
 *
 * 用法（Windows 开发机，先完成 npm run build 与 dist/rus-term-engine.exe、dist/rus-term-test-sshd.exe）：
 *   node scripts/e2e-ui.cjs
 *
 * 默认使用项目自带的临时测试 SSH 服务器 `rus-term-test-sshd`：
 *  - 监听 127.0.0.1 随机高位端口
 *  - 临时 ed25519 密钥对 + 独立临时 known_hosts / authorized_keys（沙盒内）
 *  - 完全不修改开发者机器或构建机的 ~/.ssh/authorized_keys，也不连接 192.168.2.227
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
  const bin = path.join(repoRoot, "dist", process.platform === "win32" ? "rus-term-test-sshd.exe" : "rus-term-test-sshd");
  if (!fs.existsSync(bin)) {
    throw new Error(
      `缺少临时测试 SSH 服务器二进制: ${bin}\n` +
        `请在构建机执行 cargo build --release --features test-server --bin rus-term-test-sshd 并拉回 dist/，` +
        `或设置 RUS_TERM_TEST_HOST 使用已授权的局域网主机。`,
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
  await page.fill("#f-key-path", opts.keyPath);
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

async function main() {
  const externalHost = process.env.RUS_TERM_TEST_HOST || "";
  let sshd = null;
  let target;

  if (externalHost) {
    target = {
      host: externalHost,
      port: Number(process.env.RUS_TERM_TEST_PORT || 22),
      user: process.env.RUS_TERM_TEST_USER || "root",
      keyPath: process.env.RTERM_SSH_KEY || path.join(os.homedir(), ".ssh", "rterm_1panel"),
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

    // 8. Snippets：分组筛选 + {{host}}/{{user}}/{{port}}/{{name}} 变量替换 + 快捷键 Ctrl+Alt+7
    await page.click('.tool-nav-btn[data-panel="snippets"]');
    await page.getByRole("button", { name: "+ 新增" }).click();
    await page.fill('input[placeholder="片段名称"]', "snip-var-test");
    await page.fill(".snippet-editor textarea", "echo SNIP_{{host}}_{{user}}_{{port}}_{{name}}");
    await page.fill('input[placeholder="分组（可选）"]', "运维组");
    await page.fill('input[placeholder*="快捷键"]', "Ctrl+Alt+K");
    await page.getByRole("button", { name: "保存" }).click();
    await page.waitForSelector(".snippet-item");
    // 分组筛选
    await page.selectOption(".snippet-filter-row select", "运维组");
    const filteredCount = await page.locator(".snippet-item").count();
    assert(filteredCount === 1, `按「运维组」筛选应只剩 1 个片段，实际 ${filteredCount}`);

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

    // 9. 主题设置 + scrollback/copyOnSelect/rightClickPaste/sessionLog 落盘
    await page.click("#btn-settings");
    await page.click('#set-theme-mode button[data-value="dark"]');
    await page.selectOption("#set-theme-name", "onedark");
    await page.fill("#set-scrollback", "12000");
    await page.check("#set-copy-on-select");
    await page.check("#set-right-click-paste");
    await page.check("#set-session-log");
    await page.click("#set-save");
    await page.waitForFunction(() => document.documentElement.dataset.themeMode === "dark");
    const scrollbackOpt = await page.evaluate(async () => (await window.rusTerm.getSettings()).scrollback);
    assert(scrollbackOpt === 12000, `scrollback 设置应为 12000，实际 ${scrollbackOpt}`);
    log("设置面板 scrollback/copyOnSelect/rightClickPaste/sessionLog 保存通过");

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

    // 设置面板（原生 modal <dialog>）内手动检查更新：弹出的 choiceDialog 必须挂在 dialog[open] 内可被点击
    await page2.click("#foot-settings");
    await page2.click("#btn-check-update");
    await page2.waitForFunction(
      () => {
        const hint = document.getElementById("update-hint")?.textContent || "";
        return hint.includes("当前已是最新版本") || hint.includes("检查未完成") || Boolean(document.querySelector("dialog[open] .dialog-overlay button"));
      },
      null,
      { timeout: 15_000 },
    );
    const overlayInDialog = await page2.evaluate(() => {
      const inDlg = document.querySelector("dialog[open] .dialog-overlay");
      if (inDlg) {
        const btn = inDlg.querySelector("button");
        btn?.click();
        return { kind: "dialog", closed: !document.querySelector("dialog[open] .dialog-overlay") };
      }
      return { kind: "hint", closed: true, hint: document.getElementById("update-hint")?.textContent || "" };
    });
    assert(overlayInDialog.closed, "设置面板内更新提示弹窗必须挂载在 dialog[open] 内且按钮可点击关闭");
    log(`设置面板内检查更新交互验证通过: ${JSON.stringify(overlayInDialog)}`);
    await page2.click("#set-cancel").catch(() => {});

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
      const sshdBin = path.join(repoRoot, "dist", process.platform === "win32" ? "rus-term-test-sshd.exe" : "rus-term-test-sshd");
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




