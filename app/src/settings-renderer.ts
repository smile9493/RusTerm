import { VaultPanel } from "./vault-panel";
import { applyUiTheme } from "./theme";
import { inputDialog } from "./ui-dialog";
import type { AppSettings, ThemeMode, ThemeName } from "./shared";

void (async () => {
const api = window.rusTerm ?? null;

function el<T extends HTMLElement = HTMLElement>(id: string): T {
  return document.getElementById(id) as T;
}

let settings: AppSettings = api ? await api.getSettings() : ({} as AppSettings);
let settingsDraftMode: ThemeMode = settings.themeMode;
let activeSection = "appearance";

const navBtns = Array.from(document.querySelectorAll<HTMLButtonElement>(".settings-nav-btn"));

function showSection(section: string): void {
  const target = document.getElementById(`settings-sec-${section}`) ? section : "appearance";
  activeSection = target;
  for (const btn of navBtns) btn.classList.toggle("active", btn.dataset.section === target);
  for (const sec of document.querySelectorAll<HTMLElement>(".settings-section")) {
    sec.hidden = sec.id !== `settings-sec-${target}`;
  }
  // 外观与终端等配置页显示底部保存；凭证与备份页自带即时生效操作
  const instantOnly = target === "vault" || target === "backup";
  el("set-save").style.display = instantOnly ? "none" : "";
  void (target === "vault" ? vaultPanel.onShow() : Promise.resolve());
}

function displayFontFamily(stack: string): string {
  const first = stack.split(",")[0]?.trim() ?? stack;
  return first.replace(/^["']|["']$/g, "") || stack;
}

function resolveFontFamily(shown: string, current: string): string {
  const value = shown.trim();
  if (!value) return current;
  if (value === current || value === displayFontFamily(current)) return current;
  if (value.includes(",")) return value;
  const quoted = /\s/.test(value) ? `"${value}"` : value;
  return `${quoted}, "Cascadia Code", Consolas, monospace`;
}

function fillForm(s: AppSettings): void {
  settingsDraftMode = s.themeMode;
  for (const btn of el("set-theme-mode").querySelectorAll("button")) {
    btn.classList.toggle("active", btn.dataset.value === settingsDraftMode);
  }
  el<HTMLSelectElement>("set-theme-name").value = s.themeName;
  el<HTMLInputElement>("set-font-family").value = displayFontFamily(s.fontFamily);
  el<HTMLInputElement>("set-font-size").value = String(s.fontSize);
  el<HTMLInputElement>("set-stats-enabled").checked = s.statsEnabled;
  el<HTMLInputElement>("set-stats-interval").value = String(s.statsIntervalSec);
  el<HTMLInputElement>("set-scrollback").value = String(s.scrollback ?? 5000);
  el<HTMLInputElement>("set-copy-on-select").checked = Boolean(s.copyOnSelect);
  el<HTMLInputElement>("set-right-click-paste").checked = Boolean(s.rightClickPaste);
  el<HTMLInputElement>("set-session-log").checked = Boolean(s.sessionLogEnabled);
  el<HTMLInputElement>("set-osc52").checked = s.osc52Enabled !== false;
  el<HTMLInputElement>("set-osc7").checked = Boolean(s.osc7FollowEnabled);
  el<HTMLInputElement>("set-highlight").checked = s.highlightEnabled !== false;
}

const vaultPanel = new VaultPanel(el("settings-vault-host"), () => api, async () => undefined, undefined, {
  hideBackupActions: true,
  hideTitle: true,
});
el("btn-vault-refresh").onclick = () => void vaultPanel.refresh();

for (const btn of navBtns) {
  btn.onclick = () => showSection(btn.dataset.section || "appearance");
}

el("set-theme-mode").onclick = (event) => {
  const btn = (event.target as HTMLElement).closest("button");
  if (!btn?.dataset.value) return;
  settingsDraftMode = btn.dataset.value as ThemeMode;
  for (const b of el("set-theme-mode").querySelectorAll("button")) {
    b.classList.toggle("active", b.dataset.value === settingsDraftMode);
  }
};

async function saveSettingsForm(): Promise<void> {
  if (!api) return;
  const next: AppSettings = {
    ...settings,
    themeMode: settingsDraftMode,
    themeName: el<HTMLSelectElement>("set-theme-name").value as ThemeName,
    fontFamily: resolveFontFamily(el<HTMLInputElement>("set-font-family").value, settings.fontFamily),
    fontSize: Number(el<HTMLInputElement>("set-font-size").value) || 13,
    statsEnabled: el<HTMLInputElement>("set-stats-enabled").checked,
    statsIntervalSec: Number(el<HTMLInputElement>("set-stats-interval").value) || 5,
    scrollback: Math.min(50000, Math.max(500, Number(el<HTMLInputElement>("set-scrollback").value) || 5000)),
    copyOnSelect: el<HTMLInputElement>("set-copy-on-select").checked,
    rightClickPaste: el<HTMLInputElement>("set-right-click-paste").checked,
    sessionLogEnabled: el<HTMLInputElement>("set-session-log").checked,
    osc52Enabled: el<HTMLInputElement>("set-osc52").checked,
    osc7FollowEnabled: el<HTMLInputElement>("set-osc7").checked,
    highlightEnabled: el<HTMLInputElement>("set-highlight").checked,
  };
  settings = await api.saveSettings(next);
  applyUiTheme(settings);
  el("settings-footer-hint").textContent = "已保存并应用到主窗口";
}

async function runUpdateCheck(): Promise<void> {
  if (!api) return;
  const hint = el("update-hint");
  hint.textContent = "正在检查 GitHub Releases…";
  const res = await api.checkUpdates();
  if (res.ok && res.hasUpdate && res.url) {
    await api.openExternalUrl(res.url);
    hint.textContent = `发现新版本 ${res.latest}，已打开 Release 页面`;
    return;
  }
  if (res.ok) hint.textContent = `当前已是最新版本 (${res.current})`;
  else hint.textContent = `检查未完成：${res.error || "网络不可用"}（不影响使用）`;
}

el("set-save").onclick = () => void saveSettingsForm();
el("set-cancel").onclick = () => window.close();
el("btn-check-update").onclick = () => void runUpdateCheck();

el("set-lock-pin-btn").onclick = async () => {
  if (!api) return;
  const st = await api.getLockState();
  const pin = await inputDialog(st.hasPin ? "输入新 PIN 修改（留空则清除 PIN）" : "设置锁屏 PIN（4–16 位，留空取消）", "", "保存", true);
  if (pin === null) return;
  const res = await api.setLockPin(pin || null);
  el("lock-pin-state").textContent = res.ok ? (pin ? "已设置锁屏 PIN" : "已清除锁屏 PIN") : (res.error || "PIN 设置失败");
  settings = { ...settings, lockPinEnabled: Boolean(pin) };
};

// 备份与恢复独立页：与 VaultPanel 相同的导出/导入流程
el("btn-settings-export").onclick = async () => {
  if (!api) return;
  const hint = el("backup-status-hint");
  const pw = await inputDialog("设置备份口令（至少 4 位；换机导入全靠此口令解密）", "", "下一步", true);
  if (!pw) return;
  if (pw.length < 4) { hint.textContent = "备份口令至少 4 位"; return; }
  const confirmPw = await inputDialog("再次输入备份口令确认", "", "导出备份", true);
  if (confirmPw !== pw) { hint.textContent = "两次输入的备份口令不一致，已取消"; return; }
  const res = await api.exportVaultBackup(pw);
  hint.textContent = res.ok ? `备份已导出：${res.filePath}` : (res.error || "导出失败");
};

el("btn-settings-import").onclick = async () => {
  if (!api) return;
  const hint = el("backup-status-hint");
  const pw = await inputDialog("输入备份包的备份口令", "", "导入", true);
  if (!pw) return;
  const res = await api.importVaultBackup({ password: pw });
  hint.textContent = res.ok && res.summary
    ? `导入完成：新增 ${res.summary.keysAdded} 把密钥、${res.summary.credsAdded} 条凭据、${res.summary.profilesAdded} 条连接`
    : (res.error || "导入失败");
};

// ---------- 锁屏（与主窗口同步） ----------

let lockedUi = false;

function applyLockOverlay(locked: boolean, hasPin: boolean): void {
  lockedUi = locked;
  const overlay = el("lock-overlay");
  overlay.hidden = !locked;
  if (locked) {
    const pinInput = el<HTMLInputElement>("lock-pin-input");
    pinInput.style.display = hasPin ? "" : "none";
    pinInput.value = "";
    el("lock-err").textContent = "";
    setTimeout(() => (hasPin ? pinInput : el("lock-unlock-btn")).focus(), 20);
  }
}

async function enterLock(): Promise<void> {
  if (!api || lockedUi) return;
  await api.lockEnter();
}

async function tryUnlock(): Promise<void> {
  if (!api) return;
  const pinInput = el<HTMLInputElement>("lock-pin-input");
  const pin = pinInput.style.display === "none" ? "" : pinInput.value;
  const ok = await api.lockVerify(pin);
  if (!ok) { el("lock-err").textContent = "PIN 不正确，请重试"; return; }
}

el("lock-unlock-btn").onclick = () => void tryUnlock();
el("lock-pin-input").onkeydown = (e) => {
  if (e.key === "Enter") { e.preventDefault(); void tryUnlock(); }
};

window.addEventListener("keydown", (event) => {
  if (lockedUi) { event.preventDefault(); event.stopPropagation(); return; }
  const key = event.key.toLowerCase();
  if (event.ctrlKey && event.shiftKey && key === "l") {
    event.preventDefault();
    event.stopPropagation();
    void enterLock();
  }
}, true);

if (api) {
  api.onSettingsChanged((next) => {
    settings = next;
    applyUiTheme(next);
  });
  api.onVaultChanged(() => {
    void vaultPanel.refresh();
  });
  api.onLockChanged((locked) => {
    if (locked) void api.getLockState().then((st) => applyLockOverlay(true, st.hasPin));
    else applyLockOverlay(false, false);
  });
  api.onSettingsOpenSection((section) => showSection(section));
  api.onNativeThemeChanged(() => {
    void api.getSettings().then((s) => applyUiTheme(s));
  });
  window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => applyUiTheme(settings));
  void api.getLockState().then((st) => {
    if (st.locked) applyLockOverlay(true, st.hasPin);
  });
}

applyUiTheme(settings);
fillForm(settings);
el("update-hint").textContent = "仅检查 GitHub Release，不自动下载";
const initialSection = new URLSearchParams(window.location.search).get("section") || "appearance";
showSection(initialSection);
(window as unknown as { rusTermSettingsDebug?: unknown }).rusTermSettingsDebug = {
  activeSection: () => activeSection,
  isLocked: () => lockedUi,
};
})();
