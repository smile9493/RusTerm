/**
 * RusTerm 阶段 3 Electron UI 端到端验证。
 *
 * 用法（Windows 开发机，先完成 npm run build 与 dist/rus-term-engine.exe）：
 *   node scripts/e2e-ui.cjs
 *
 * 流程：
 *  1. 生成临时 ed25519 密钥，经 ssh.exe 临时追加到构建机 authorized_keys（finally 中精确移除）
 *  2. Playwright 拉起 Electron（独立临时 userData，不污染日常配置）
 *  3. 公钥连接构建机 -> 主机密钥确认 -> 检查终端输出
 *  4. 左右分屏 + 上下分屏 -> 3 窗格同时在线
 *  5. 右侧 SFTP 面板：列目录、新建目录、上传/下载由引擎侧传输并校验进度完成
 *  6. 隧道面板：本地转发 / 动态 SOCKS5 建立并显示在列表
 *  7. 状态面板：后台 exec 驱动的 CPU/内存数据出现
 *  8. Snippets：新增片段并发送到当前终端
 *  9. 主题设置：切换 One Dark / 深色 -> 保存 -> 校验 data-theme-mode
 * 10. 杀掉引擎进程，窗口保留并按原分屏重新登录
 * 11. 同一 userData 退出再开，标签数与分屏窗格数恢复
 */
const { _electron: electron } = require("../app/node_modules/playwright-core");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const BUILD_HOST = process.env.RUS_TERM_TEST_HOST || "192.168.2.227";
const SSH_USER = process.env.RUS_TERM_TEST_USER || "root";
const SSH_KEY = process.env.RTERM_SSH_KEY || path.join(os.homedir(), ".ssh", "rterm_1panel");
const repoRoot = path.resolve(__dirname, "..");
const appDir = path.join(repoRoot, "app");
const shotsDir = path.join(repoRoot, ".e2e-artifacts");
fs.mkdirSync(shotsDir, { recursive: true });

function sshAdmin(cmd) {
  return execFileSync(
    "ssh",
    ["-i", SSH_KEY, "-o", "IdentitiesOnly=yes", "-o", "BatchMode=yes", `${SSH_USER}@${BUILD_HOST}`, cmd],
    { encoding: "utf8" },
  );
}

function log(step) {
  console.log(`[e2e-ui] ${step}`);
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

function assert(cond, msg) {
  if (!cond) throw new Error(`断言失败: ${msg}`);
}

async function main() {
  const tmpKey = path.join(os.tmpdir(), `rterm-ui-e2e-${process.pid}`);
  for (const f of [tmpKey, `${tmpKey}.pub`]) {
    if (fs.existsSync(f)) fs.unlinkSync(f);
  }
  execFileSync("ssh-keygen", ["-t", "ed25519", "-N", "", "-q", "-f", tmpKey], { stdio: "inherit" });
  const pub = fs.readFileSync(`${tmpKey}.pub`, "utf8").trim();
  const marker = pub.split(" ")[1].slice(-20);
  sshAdmin(`echo '${pub}' >> ~/.ssh/authorized_keys`);
  log(`临时公钥 ...${marker} 已加入构建机授权`);

  const userData = path.join(os.tmpdir(), `rterm-userdata-${process.pid}`);
  fs.rmSync(userData, { recursive: true, force: true });
  fs.mkdirSync(userData, { recursive: true });
  const localUp = path.join(userData, "hello-upload.txt");
  fs.writeFileSync(localUp, "RusTerm Phase3 UI E2E\n".repeat(1000));
  process.env.RUS_TERM_E2E_PICK_FILES = localUp;
  process.env.RUS_TERM_E2E_SAVE_DIR = userData;

  let electronApp = null;
  let testDirCreated = false;
  let pageRef = null;
  try {
    electronApp = await electron.launch({
      args: ["--no-sandbox", `--user-data-dir=${userData}`, path.join(appDir, "dist", "main.js")],
      cwd: appDir,
      timeout: 30_000,
    });
    const page = await electronApp.firstWindow();
    pageRef = page;
    const errors = [];
    page.on("console", (m) => console.log(`[renderer:${m.type()}]`, m.text().slice(0, 300)));
    page.on("pageerror", (e) => errors.push(String(e)));
    page.on("console", (m) => {
      if (m.type() === "error") errors.push(m.text());
    });

    await page.waitForSelector("#empty-new", { timeout: 15_000 });
    log("Electron 窗口与渲染进程加载正常");

    // 1. 新建密钥连接
    await page.click("#empty-new");
    await page.fill("#f-name", "e2e-build");
    await page.fill("#f-host", BUILD_HOST);
    await page.fill("#f-username", SSH_USER);
    await page.click('#f-auth-kind button[data-value="key"]');
    await page.fill("#f-key-path", tmpKey);
    await page.check("#f-save");
    await page.click('#connect-form button[type="submit"]');
    log("已提交密钥连接表单");

    // 接受首次连接的主机密钥
    try {
      await page.waitForSelector("#hostkey-dialog[open]", { timeout: 20_000 });
      await page.click("#hk-accept");
      log("已在弹窗中确认主机密钥");
    } catch {
      log("主机密钥已受信，无需确认");
    }

    await page.waitForFunction(
      () => document.querySelector(".tab.open") !== null,
      null,
      { timeout: 30_000 },
    );
    log("会话 1 已建立");

    // 等待 shell 提示符出现
    await page.waitForTimeout(2000);
    await page.screenshot({ path: path.join(shotsDir, "01-connected.png") });

    // 2. 分屏：左右复制会话、上下复制会话
    await page.click("#btn-split-row");
    await page.waitForFunction(
      () => document.querySelectorAll(".pane-leaf").length === 2 && document.querySelectorAll(".tab.open").length >= 1,
      null,
      { timeout: 30_000 },
    );
    await page.waitForTimeout(1500);
    await page.click("#btn-split-col");
    await page.waitForTimeout(2500);
    const paneCount = await page.locator(".pane-leaf").count();
    log(`分屏后窗格数: ${paneCount}`);
    assert(paneCount === 3, `期望 3 个窗格，实际 ${paneCount}`);
    await page.screenshot({ path: path.join(shotsDir, "02-split-3panes.png") });

    // A2 + D 校验：三个窗格共享同一标签 Connection，且渲染进程拿不到引擎 token / 明文口令接口
    const debugTabs = await page.evaluate(() => window.rusTermDebug?.tabs() ?? []);
    assert(debugTabs.length === 1 && debugTabs[0].leaves.length === 3, `应只有 1 个标签 3 个窗格: ${JSON.stringify(debugTabs)}`);
    assert(debugTabs[0].connectionId, "标签应持有 connectionId");
    const leaked = await page.evaluate(() => ({
      hasToken: typeof window.rusTerm?.getEngineToken === "function",
      hasReveal: typeof window.rusTerm?.revealSecret === "function",
    }));
    assert(!leaked.hasToken && !leaked.hasReveal, `渲染进程不应暴露 getEngineToken/revealSecret: ${JSON.stringify(leaked)}`);
    log(`A2/D 校验通过：分屏共享 Connection=${debugTabs[0].connectionId}，渲染进程无 token/明文口令接口`);

    // 3. SFTP 面板
    await page.click('.tool-nav-btn[data-panel="sftp"]');
    await page.waitForFunction(
      () => document.querySelectorAll(".sftp-row").length > 3,
      null,
      { timeout: 20_000 },
    );
    log("SFTP 已连接并列出远端目录");

    // 在当前目录创建专用测试目录
    const remoteDir = `/tmp/rterm-ui-e2e-${process.pid}`;
    sshAdmin(`mkdir -p ${remoteDir}`);
    const targetBefore = await page.locator(".sftp-path-input").inputValue();
    log(`SFTP 当前路径: ${targetBefore}`);
    await page.getByRole("button", { name: "新建目录" }).click();
    await page.waitForSelector(".dialog-overlay input");
    await page.fill(".dialog-overlay input", "ui-e2e-dir");
    await page.getByRole("button", { name: "确定" }).click();
    await page.waitForTimeout(1200);

    // 直接用输入框进入 /tmp 测试目录做上传下载校验
    await page.fill(".sftp-path-input", remoteDir);
    await page.locator(".sftp-path-input").press("Enter");
    await page.waitForTimeout(800);

    // 通过测试环境变量把原生文件选择框重定向到临时测试文件，走完整 IPC + UI 上传链路
    await page.getByRole("button", { name: "上传文件…" }).click();
    await page.waitForSelector(".dialog-overlay .primary-btn");
    await page.getByRole("button", { name: "开始上传" }).click();
    await page.waitForFunction(
      () => [...document.querySelectorAll(".progress-bar")].some((b) => b.classList.contains("ok")),
      null,
      { timeout: 30_000 },
    );
    await page.locator(".sftp-path-input").press("Enter");
    await page.waitForFunction(
      () => [...document.querySelectorAll(".sftp-name")].some((n) => n.textContent === "hello-upload.txt"),
      null,
      { timeout: 10_000 },
    );
    log("SFTP UI 上传成功、进度完成且列表已刷新出新文件");

    // 再测 UI 下载回本机指定目录
    await page.getByRole("button", { name: "下载" }).first().click();
    await page.waitForFunction(
      () => [...document.querySelectorAll(".progress-bar")].filter((b) => b.classList.contains("ok")).length >= 2,
      null,
      { timeout: 20_000 },
    );
    const downloaded = fs.readFileSync(path.join(userData, "hello-upload.txt"), "utf8");
    assert(downloaded === "RusTerm Phase3 UI E2E\n".repeat(1000), "下载回本的文件内容应与原文件一致");
    log("SFTP UI 下载成功且文件内容一致");
    await page.screenshot({ path: path.join(shotsDir, "03-sftp-uploaded.png") });
    testDirCreated = true;

    // 4. 隧道面板：本地转发转发远端 sshd(22) 并在本机真实读取 banner
    const net = require("node:net");
    const localPort = await new Promise((resolve, reject) => {
      const srv = net.createServer();
      srv.listen(0, "127.0.0.1", () => {
        const p = srv.address().port;
        srv.close(() => resolve(p));
      });
      srv.on("error", reject);
    });
    await page.click('.tool-nav-btn[data-panel="tunnels"]');
    await page.selectOption(".tunnel-form select >> nth=1", "local");
    await page.locator(".tunnel-form .row-2").first().locator("input").nth(1).fill(String(localPort));
    const targetRow = page.locator(".tunnel-form .row-2").nth(1);
    await targetRow.locator("input").nth(0).fill("127.0.0.1");
    await targetRow.locator("input").nth(1).fill("22");
    await page.getByRole("button", { name: "启动隧道" }).click();
    await page.waitForSelector(".tunnel-item", { timeout: 10_000 });
    await page.waitForTimeout(600);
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
    log(`通过面板建立的本地转发收到远端 SSH banner: ${banner}`);
    assert(String(banner).startsWith("SSH-2.0"), "本地转发应转发到远端 SSH 服务");

    // 动态 SOCKS5 隧道同样通过 UI 建立并验证列表
    await page.selectOption(".tunnel-form select >> nth=1", "dynamic");
    await page.locator(".tunnel-form .row-2").first().locator("input").nth(1).fill(String(localPort + 1));
    await page.getByRole("button", { name: "启动隧道" }).click();
    try {
      await page.waitForFunction(() => document.querySelectorAll(".tunnel-item").length >= 2, null, { timeout: 10_000 });
    } catch (e) {
      const fh = await page.locator(".tunnel-form .panel-hint").innerText();
      throw new Error(`SOCKS5 隧道启动失败: ${fh}`);
    }
    // 真实走一次 SOCKS5 握手验证 direct-tcpip
    const socksBanner = await new Promise((resolve, reject) => {
      const s = net.connect(localPort + 1, "127.0.0.1", () => {
        s.write(Buffer.from([5, 1, 0]));
      });
      s.setTimeout(8000);
      let stage = 0;
      s.on("data", (d) => {
        if (stage === 0) {
          stage = 1;
          const host = Buffer.from("127.0.0.1");
          s.write(Buffer.concat([Buffer.from([5, 1, 0, 1]), Buffer.from([127, 0, 0, 1]), Buffer.from([0, 22])]));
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
    log(`通过面板建立的 SOCKS5 隧道读取到 banner: ${socksBanner}`);
    assert(String(socksBanner).startsWith("SSH-2.0"), "SOCKS5 隧道应能转发到远端 SSH");
    await page.screenshot({ path: path.join(shotsDir, "04-tunnels.png") });

    // 5. 状态侧边栏
    await page.click('.tool-nav-btn[data-panel="stats"]');
    await page.waitForFunction(
      () => document.querySelectorAll(".stat-card").length >= 2,
      null,
      { timeout: 30_000 },
    );
    const statsText = await page.locator("#panel-stats").innerText();
    log(`状态侧边栏采样结果:\n${statsText}`);
    assert(statsText.includes("CPU") && statsText.includes("内存"), "状态侧边栏应显示 CPU 与内存");
    await page.screenshot({ path: path.join(shotsDir, "05-stats.png") });

    // 6. Snippets 新增并发送到活动终端
    await page.click('.tool-nav-btn[data-panel="snippets"]');
    await page.getByRole("button", { name: "+ 新增" }).click();
    await page.fill('input[placeholder="片段名称"]', "e2e-marker");
    await page.fill(".snippet-editor textarea", "echo E2E_SNIPPET_OK_$((21*2))");
    await page.getByRole("button", { name: "保存" }).click();
    await page.waitForSelector(".snippet-item");
    await page.locator(".snippet-item", { hasText: "e2e-marker" }).first().click();
    await page.waitForTimeout(1500);
    const screenText = await page.locator(".pane-leaf.focused .xterm-rows").innerText().catch(() => "");
    log(`活动终端可见文本末尾: ${screenText.slice(-200)}`);
    await page.screenshot({ path: path.join(shotsDir, "06-snippets.png") });

    // 7. 主题设置切换为 One Dark 深色
    await page.click("#btn-settings");
    await page.click('#set-theme-mode button[data-value="dark"]');
    await page.selectOption("#set-theme-name", "onedark");
    await page.click("#set-save");
    await page.waitForFunction(() => document.documentElement.dataset.themeMode === "dark");
    const themeName = await page.getAttribute("html", "data-theme-name");
    log(`主题已切换: mode=dark, theme=${themeName}`);
    assert(themeName === "onedark", "主题色板应为 onedark");
    await page.screenshot({ path: path.join(shotsDir, "07-theme-onedark.png") });

    const savedList = await page.evaluate(() => window.rusTerm.listConnections());
    const savedEntry = savedList.find((p) => p.name === "e2e-build");
    assert(savedEntry && savedEntry.id, "加密持久化连接列表中应存在带 UUID id 的 e2e-build");
    log(`连接配置 safeStorage 持久化验证通过（id=${savedEntry.id}）`);

    // 7.5 A2/C 校验：关闭其中一个分屏窗格后，SFTP 和隧道仍应正常工作
    await page.click('.tool-nav-btn[data-panel="sftp"]');
    await page.waitForSelector('.pane-leaf [title="关闭此终端"]');
    const closedBefore = await page.locator(".pane-leaf").count();
    await page.locator(".pane-leaf").nth(2).locator('[title="关闭此终端"]').click();
    await page.waitForFunction((n) => document.querySelectorAll(".pane-leaf").length === n - 1, closedBefore, { timeout: 10_000 });
    await page.locator(".sftp-path-input").press("Enter");
    await page.waitForFunction(() => document.querySelectorAll(".sftp-row").length > 0, null, { timeout: 10_000 });
    const stillTunnels = await page.evaluate(async () => (await window.rusTerm.tunnelList()).length);
    assert(stillTunnels >= 2, `关闭单个窗格后隧道应仍然存在，实际 ${stillTunnels}`);
    log(`A2/C 校验通过：关闭一个窗格（剩 ${closedBefore - 1} 个）后 SFTP 与 ${stillTunnels} 条隧道仍工作`);

    // 再分屏恢复为 3 个窗格以测试 3 窗格自愈
    await page.click("#btn-split-row");
    await page.waitForFunction((n) => document.querySelectorAll(".pane-leaf").length === n + 1, closedBefore - 1, { timeout: 30_000 });
    await page.waitForFunction(() => document.querySelectorAll(".pane-title.state-open").length === 3, null, { timeout: 30_000 });

    // 8. 杀掉引擎进程，窗口应保留并按原分屏重新登录
    const panesBeforeHeal = await page.locator(".pane-leaf").count();
    const enginePids = findEnginePids(electronApp.process().pid);
    assert(enginePids.length > 0, "应能找到 rus-term-engine 进程");
    log(`杀掉引擎 pid: ${enginePids.join(",")}`);
    for (const pid of enginePids) {
      try {
        process.kill(pid, "SIGKILL");
      } catch {
        // 进程可能已退出
      }
    }
    await page.waitForFunction(
      () => /引擎就绪\s+127\.0\.0\.1:\d+/.test(document.getElementById("status-engine")?.textContent || ""),
      null,
      { timeout: 25_000 },
    );
    const panesAfterHeal = await page.locator(".pane-leaf").count();
    log(`引擎重启后窗格数: ${panesAfterHeal}`);
    assert(panesAfterHeal === panesBeforeHeal, `引擎重启后窗格数应保持 ${panesBeforeHeal}，实际 ${panesAfterHeal}`);
    // 逐个窗格确认已回到 open 且 shell 可交互（回显唯一标记）
    await page.waitForFunction(
      (expected) => document.querySelectorAll(".pane-title.state-open").length === expected,
      panesBeforeHeal,
      { timeout: 30_000 },
    );
    const panesLocator = page.locator(".pane-leaf");
    for (let i = 0; i < panesBeforeHeal; i++) {
      const pane = panesLocator.nth(i);
      const titleState = await pane.locator(".pane-title").getAttribute("class");
      assert(titleState && titleState.includes("state-open"), `窗格 ${i} 未回到 open: ${titleState}`);
      await pane.locator(".xterm-screen").click();
      const marker = `RTERM_HEAL_${i}_${Date.now().toString(36)}`;
      await page.keyboard.type(`echo ${marker}`, { delay: 10 });
      await page.keyboard.press("Enter");
      await page.waitForFunction(
        ({ idx, m }) => {
          const el = document.querySelectorAll(".pane-leaf")[idx];
          const rows = el ? el.querySelector(".xterm-rows") : null;
          const raw = rows ? rows.textContent || "" : "";
          // 窄窗格下标记会折行，去掉所有空白再比对；输入回显 + echo 输出 => 至少 2 次
          const text = raw.replace(/\s+/g, "");
          return text.split(m).length - 1 >= 2;
        },
        { idx: i, m: marker },
        { timeout: 15_000 },
      );
      log(`窗格 ${i} 重连并可交互: OK`);
    }
    await page.screenshot({ path: path.join(shotsDir, "08-engine-heal.png") });

    // 9. 同一 userData 退出再开，标签与分屏应恢复
    await page.waitForTimeout(800);
    const tabsBeforeQuit = await page.locator("#tabs .tab").count();
    await electronApp.close();
    electronApp = null;
    electronApp = await electron.launch({
      args: ["--no-sandbox", `--user-data-dir=${userData}`, path.join(appDir, "dist", "main.js")],
      cwd: appDir,
      timeout: 30_000,
    });
    const page2 = await electronApp.firstWindow();
    pageRef = page2;
    await page2.waitForSelector("#empty-new, #tabs .tab", { timeout: 15_000 });
    await page2.waitForFunction(
      (expected) =>
        document.querySelectorAll("#tabs .tab").length === expected.tabs &&
        document.querySelectorAll(".pane-leaf").length === expected.panes &&
        document.querySelector(".tab.open") !== null,
      { tabs: tabsBeforeQuit, panes: panesBeforeHeal },
      { timeout: 30_000 },
    );
    log(`工作区恢复: tabs=${tabsBeforeQuit} panes=${panesBeforeHeal}`);
    await page2.screenshot({ path: path.join(shotsDir, "09-workspace-restore.png") });

    assert(errors.length === 0, `渲染进程出现错误: ${errors.join("\n")}`);
    log("ALL E2E UI CHECKS PASSED");
  } catch (err) {
    if (pageRef) {
      await pageRef.screenshot({ path: path.join(shotsDir, "failure.png") }).catch(() => {});
      const hint = await pageRef.locator("#f-hint").textContent().catch(() => "");
      const sessStatus = await pageRef.locator("#status-session").textContent().catch(() => "");
      const termText = await pageRef.locator(".term-wrap").allInnerTexts().catch(() => []);
      console.error("[e2e-ui] 诊断:", { hint, sessStatus, termText });
    }
    throw err;
  } finally {
    if (electronApp) await electronApp.close().catch(() => {});
    try {
      sshAdmin(`python3 -c "p='/root/.ssh/authorized_keys'; ls=open(p).readlines(); open(p,'w').writelines(l for l in ls if '${marker}' not in l)"`);
    } catch (e) {
      console.error("[e2e-ui] 清理 authorized_keys 异常:", e.message);
    }
    try {
      sshAdmin(`rm -rf /tmp/rterm-ui-e2e-*`);
    } catch {}
    for (const f of [tmpKey, `${tmpKey}.pub`]) {
      if (fs.existsSync(f)) fs.unlinkSync(f);
    }
    fs.rmSync(userData, { recursive: true, force: true });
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
    // 优先 win-unpacked/RusTerm.exe：与 NSIS 安装目录结构一致，且可由 Playwright 直接驱动；
    // portable 是自解压 wrapper，解包子进程与启动器 PID 不同，需用显式环境变量指定。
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
    // 直接取打包 exe 同级 resources 目录，避免选中系统中其它残留的引擎进程
    const expectedDir = path.resolve(path.dirname(binary), "resources").replace(/\\/g, "/").toLowerCase();
    const pidList = engines.join(",");
    const pathsJson = execFileSync(
      "powershell",
      ["-NoProfile", "-Command", `(Get-CimInstance Win32_Process -Filter "ProcessId=${engines[0]}" | Select-Object ProcessId,ExecutablePath) | ConvertTo-Json`],
      { encoding: "utf8" },
    );
    void pidList;
    const infos = JSON.parse(pathsJson || "[]");
    const list = Array.isArray(infos) ? infos : [infos];
    const hit = list.find((it) => String(it?.ExecutablePath || "").replace(/\\/g, "/").toLowerCase().startsWith(`${expectedDir}/rus-term-engine`));
    assert(hit, `引擎不是从 ${expectedDir}/resources 拉起: ${JSON.stringify(list)}`);
    log(`packaged smoke ok: ${status}; engine=${hit.ExecutablePath}`);
    return { skipped: false, status, engine: hit.ExecutablePath };
  } finally {
    await app.close().catch(() => {});
    fs.rmSync(userData, { recursive: true, force: true });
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
