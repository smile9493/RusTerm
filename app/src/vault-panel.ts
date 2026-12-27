import type { BridgeApi, KeyEntrySummary, SharedCredentialSummary, StoredProfileSummary } from "./shared";
import { inputDialog } from "./ui-dialog";
function el<K extends keyof HTMLElementTagNameMap>(tag: K, className?: string, text?: string): HTMLElementTagNameMap[K] {
  const n = document.createElement(tag);
  if (className) n.className = className;
  if (text !== undefined) n.textContent = text;
  return n;
}

export class VaultPanel {
  private keys: KeyEntrySummary[] = [];
  private profiles: StoredProfileSummary[] = [];
  private credentials: SharedCredentialSummary[] = [];
  private syncedOnce = false;
  private inlineEditor: HTMLDivElement;
  private listEl: HTMLDivElement;
  private statusEl: HTMLDivElement;

  constructor(
    container: HTMLElement,
    private getApi: () => BridgeApi | null,
    private onProfilesChanged: () => Promise<void>,
    private onImportForProfile?: (keyId: string) => void,
    private options?: { hideBackupActions?: boolean; hideTitle?: boolean },
  ) {
    void onImportForProfile;
    const root = el("div", "vault-panel");

    if (!this.options?.hideTitle) {
      const head = el("div", "panel-head");
      head.appendChild(el("h3", undefined, "凭据与密钥库"));
      const actions = el("div", "panel-head-actions");
      if (!this.options?.hideBackupActions) {
        const exportBtn = el("button", "small-btn", "导出备份…");
        exportBtn.type = "button";
        exportBtn.onclick = () => void this.exportBackup();
        const importBtnTop = el("button", "small-btn", "导入备份…");
        importBtnTop.type = "button";
        importBtnTop.onclick = () => void this.importBackup();
        actions.appendChild(exportBtn);
        actions.appendChild(importBtnTop);
      }
      const refreshBtn = el("button", "text-btn", "刷新");
      refreshBtn.type = "button";
      refreshBtn.onclick = () => void this.refresh();
      actions.appendChild(refreshBtn);
      head.appendChild(actions);
      root.appendChild(head);
    }

    this.statusEl = el("div", "panel-hint", "私钥加密保存在 userData/keys，主进程登录时才解密。");
    root.appendChild(this.statusEl);

    this.inlineEditor = el("div", "vault-editor");
    this.inlineEditor.hidden = true;
    root.appendChild(this.inlineEditor);

    this.listEl = el("div", "vault-scroll");
    root.appendChild(this.listEl);
    container.appendChild(root);
  }

  /** 首次打开面板时同步已保存连接与 ~/.ssh/config IdentityFile 中存在的私钥 */
  async onShow(): Promise<void> {
    const api = this.getApi();
    if (api && !this.syncedOnce) {
      this.syncedOnce = true;
      try {
        this.keys = await api.syncKnownKeys();
      } catch {}
    }
    await this.refresh();
  }

  async refresh(): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    const [keys, profiles, credentials] = await Promise.all([api.listKeys(), api.listConnections(), api.listSharedCredentials()]);
    this.keys = keys;
    this.profiles = profiles;
    this.credentials = credentials;
    this.render();
  }

  getKeysCache(): KeyEntrySummary[] {
    return this.keys;
  }

  async loadKeys(): Promise<KeyEntrySummary[]> {
    const api = this.getApi();
    if (!api) return [];
    this.keys = await api.listKeys();
    return this.keys;
  }

  /** 打开系统文件选择器导入私钥，返回导入后的 keyId（取消返回 null） */
  async importViaDialog(name?: string): Promise<string | null> {
    const api = this.getApi();
    if (!api) return null;
    // 先询问口令（无口令直接确定），再弹文件选择器；口令只用于本次推导公钥指纹，不写入 index.json
    const passphrase = await inputDialog(
      "导入私钥：若有私钥口令请先输入，无口令直接点「选择文件」",
      "",
      "选择文件",
      true,
    );

    const res = await api.importKeyFile(undefined, name, passphrase);
    if (!res.ok || !res.key) {
      if (res.error && res.error !== "已取消") this.setStatus(res.error, true);
      return null;
    }
    this.keys = await api.listKeys();
    this.render();
    this.setStatus(res.duplicate ? `密钥已在库中：${res.key.name}` : `已导入密钥：${res.key.name}`);
    return res.key.id;
  }

  private setStatus(text: string, isError = false): void {
    this.statusEl.textContent = text;
    this.statusEl.style.color = isError ? "var(--danger, #c42b1c)" : "";
  }

  private render(): void {
    this.listEl.replaceChildren();

    const keySection = el("div", "vault-section");
    const keyHead = el("div", "section-subhead vault-row-between");
    keyHead.appendChild(el("span", undefined, `密钥库（${this.keys.length}）`));
    const keyBtns = el("div", "vault-actions");
    const genBtn = el("button", "small-btn", "生成…");
    genBtn.type = "button";
    genBtn.onclick = () => void this.generateKeyFlow();
    const importBtn = el("button", "small-btn", "导入私钥…");
    importBtn.type = "button";
    importBtn.onclick = () => void this.importViaDialog();
    keyBtns.appendChild(genBtn);
    keyBtns.appendChild(importBtn);
    keyHead.appendChild(keyBtns);
    keySection.appendChild(keyHead);

    if (!this.keys.length) {
      keySection.appendChild(el("div", "vault-empty", "库中还没有私钥，点击「导入私钥…」将文件加密复制入库。"));
    }

    for (const key of this.keys) {
      const card = el("div", "vault-card");
      const top = el("div", "vault-row-between");
      top.appendChild(el("strong", "vault-name", key.name));
      top.appendChild(el("span", "vault-tag", key.algorithm));
      card.appendChild(top);

      const fp = el("div", "vault-mono", key.fingerprint);
      fp.title = key.fingerprint;
      card.appendChild(fp);

      const metaText = `${key.encrypted ? "带口令加密" : "无口令"} · ${key.sourceFileName}`;
      card.appendChild(el("div", "vault-meta", metaText));
      card.appendChild(el("div", "vault-meta", key.usedBy.length ? `使用方：${key.usedBy.join("、")}` : "未被连接引用"));

      const btnRow = el("div", "vault-actions");
      const renameBtn = el("button", "row-btn", "重命名");
      renameBtn.type = "button";
      renameBtn.onclick = () => this.openInlineEditor(`重命名密钥：${key.name}`, key.name, false, async (value) => {
        const res = await this.getApi()?.renameKey(key.id, value);
        if (res && !res.ok) this.setStatus(res.error ?? "重命名失败", true);
        await this.refresh();
      });
      btnRow.appendChild(renameBtn);

      const pubBtn = el("button", "row-btn", "复制公钥");
      pubBtn.type = "button";
      pubBtn.onclick = () => void this.copyPublicKey(key);
      btnRow.appendChild(pubBtn);

      const deployBtn = el("button", "row-btn", "部署到连接…");
      deployBtn.type = "button";
      deployBtn.onclick = () => void this.deployKeyFlow(key);
      btnRow.appendChild(deployBtn);

      const delBtn = el("button", "row-btn", "删除");
      delBtn.type = "button";
      delBtn.onclick = () => {
        if (key.usedBy.length) {
          this.setStatus(`无法删除「${key.name}」：仍被 ${key.usedBy.join("、")} 引用，请先改绑其它密钥。`, true);
          return;
        }
        this.openInlineEditor(`确认删除密钥「${key.name}」？此操作不可恢复。输入 DELETE 确认`, "", false, async (value) => {
          if (value.trim() !== "DELETE") {
            this.setStatus("已取消删除（未输入 DELETE）");
            return;
          }
          const res = await this.getApi()?.deleteKey(key.id);
          if (res && !res.ok) this.setStatus(res.error ?? "删除失败", true);
          else this.setStatus(`已删除密钥：${key.name}`);
          await this.refresh();
        });
      };
      btnRow.appendChild(delBtn);
      card.appendChild(btnRow);
      keySection.appendChild(card);
    }
    this.listEl.appendChild(keySection);

    const sharedSection = el("div", "vault-section");
    const shHead = el("div", "section-subhead vault-row-between");
    shHead.appendChild(el("span", undefined, `共享凭据（${this.credentials.length}）`));
    const shBtns = el("div", "vault-actions");
    const newCredBtn = el("button", "small-btn", "新建密码…");
    newCredBtn.type = "button";
    newCredBtn.onclick = () => void this.newSharedCredentialFlow("password");
    const newPpBtn = el("button", "small-btn", "新建口令…");
    newPpBtn.type = "button";
    newPpBtn.onclick = () => void this.newSharedCredentialFlow("passphrase");
    shBtns.appendChild(newCredBtn);
    shBtns.appendChild(newPpBtn);
    shHead.appendChild(shBtns);
    sharedSection.appendChild(shHead);
    sharedSection.appendChild(el("div", "vault-meta", "多条连接可引用同一凭据条目；修改凭据会同时作用于所有引用它的连接。"));
    for (const c of this.credentials) {
      const card = el("div", "vault-card");
      card.dataset.credId = c.id;
      card.dataset.testid = "shared-cred-card";
      const top = el("div", "vault-row-between");
      top.appendChild(el("strong", "vault-name", c.name));
      top.appendChild(el("span", "vault-tag", c.kind === "password" ? "密码" : "口令"));
      card.appendChild(top);
      card.appendChild(el("div", "vault-meta", c.usedBy.length ? `被引用：${c.usedBy.join("、")}` : "未被连接引用"));
      const row = el("div", "vault-actions");
      const upd = el("button", "row-btn", "更新值");
      upd.type = "button";
      upd.onclick = () => this.openInlineEditor(`更新共享凭据「${c.name}」（留空取消）`, "", true, async (v) => {
        if (!v) return;
        const r = await this.getApi()?.saveSharedCredential({ id: c.id, name: c.name, kind: c.kind, secret: v });
        this.setStatus(r?.ok ? `已更新共享凭据「${c.name}」，引用它的连接将使用新值` : (r?.error || "更新失败"), !r?.ok);
        await this.refresh();
      });
      const del = el("button", "row-btn", "删除");
      del.type = "button";
      del.onclick = async () => {
        const r = await this.getApi()?.deleteSharedCredential(c.id);
        if (!r) return;
        this.setStatus(r.ok ? `已删除共享凭据「${c.name}」` : (r.error || "删除失败"), !r.ok);
        await this.refresh();
      };
      const ren = el("button", "row-btn", "改名");
      ren.type = "button";
      ren.onclick = () => this.openInlineEditor(`重命名共享凭据「${c.name}」`, c.name, false, async (v) => {
        if (!v.trim()) return;
        const r = await this.getApi()?.saveSharedCredential({ id: c.id, name: v.trim(), kind: c.kind });
        this.setStatus(r?.ok ? "已重命名共享凭据" : (r?.error || "重命名失败"), !r?.ok);
        await this.refresh();
      });
      row.appendChild(upd);
      row.appendChild(ren);
      row.appendChild(del);
      card.appendChild(row);
      sharedSection.appendChild(card);
    }
    this.listEl.appendChild(sharedSection);

    const credSection = el("div", "vault-section");
    credSection.appendChild(el("div", "section-subhead", `已保存连接的口令（${this.profiles.length}）`));
    if (!this.profiles.length) {
      credSection.appendChild(el("div", "vault-empty", "尚无已保存的连接。"));
    }
    for (const p of this.profiles) {
      const card = el("div", "vault-card");
      card.dataset.profileId = p.id || "";
      card.appendChild(el("strong", "vault-name", p.name));
      const flags: string[] = [];
      if (p.hasSecret) flags.push("已保存密码");
      if (p.hasPassphrase) flags.push("已保存私钥口令");
      const sharedMarks: string[] = [];
      if (p.secretId) sharedMarks.push("密码引用共享凭据");
      if (p.passphraseId) sharedMarks.push("口令引用共享凭据");
      card.appendChild(el("div", "vault-meta", (flags.length ? flags.join(" / ") : "未保存口令") + (sharedMarks.length ? `（${sharedMarks.join("、")}）` : "")));
      if (p.privateKeyId) {
        const k = this.keys.find((x) => x.id === p.privateKeyId);
        card.appendChild(el("div", "vault-meta", `密钥库：${k ? k.name : "（密钥已不存在，请重新选择）"}`));
      } else if (p.privateKeyPath) {
        card.appendChild(el("div", "vault-meta", `外部路径：${p.privateKeyPath}`));
      }

      const btnRow = el("div", "vault-actions");
      const updPassBtn = el("button", "row-btn", "更新密码");
      updPassBtn.type = "button";
      updPassBtn.onclick = () => {
        this.openInlineEditor(`为「${p.name}」设置新登录密码`, "", true, async (value) => {
          if (!value) return;
          const res = await this.getApi()?.updateVaultSecret(p.id || p.name, value);
          if (res && !res.ok) this.setStatus(res.error ?? "更新失败", true);
          else this.setStatus(`已更新「${p.name}」的已保存密码`);
          await this.refresh();
          await this.onProfilesChanged();
        });
      };
      btnRow.appendChild(updPassBtn);

      if (this.credentials.some((c) => c.kind === "password")) {
        const bindSel = document.createElement("select");
        bindSel.className = "vault-select";
        bindSel.dataset.testid = "profile-bind-select";
        const opt0 = document.createElement("option");
        opt0.value = "";
        opt0.textContent = "绑定共享密码…";
        bindSel.appendChild(opt0);
        for (const c of this.credentials.filter((x) => x.kind === "password")) {
          const o = document.createElement("option");
          o.value = c.id;
          o.textContent = `用「${c.name}」的密码`;
          bindSel.appendChild(o);
        }
        bindSel.value = p.secretId || "";
        bindSel.onchange = async () => {
          await this.getApi()?.bindCredential(p.id || p.name, "password", bindSel.value || null);
          this.setStatus(bindSel.value ? `已为「${p.name}」绑定共享密码` : `已解绑「${p.name}」的共享密码`);
          await this.refresh();
          await this.onProfilesChanged();
        };
        btnRow.appendChild(bindSel);
      }

      if (p.hasSecret) {
        const clearPassBtn = el("button", "row-btn", "清除密码");
        clearPassBtn.type = "button";
        clearPassBtn.onclick = () => void this.doClear(p, "secret");
        btnRow.appendChild(clearPassBtn);
      }

      if (p.privateKeyId || p.authKind === "key") {
        const updPpBtn = el("button", "row-btn", "更新私钥口令");
        updPpBtn.type = "button";
        updPpBtn.onclick = () => {
          this.openInlineEditor(`为「${p.name}」设置私钥口令`, "", true, async (value) => {
            const res = await this.getApi()?.savePassphrase(p.id || p.name, value || null);
            if (res && !res.ok) this.setStatus("保存口令失败", true);
            else this.setStatus(value ? `已保存「${p.name}」的私钥口令` : `已清除「${p.name}」的私钥口令`);
            await this.refresh();
            await this.onProfilesChanged();
          });
        };
        btnRow.appendChild(updPpBtn);
      }

      if (p.hasPassphrase) {
        const clearPpBtn = el("button", "row-btn", "清除私钥口令");
        clearPpBtn.type = "button";
        clearPpBtn.onclick = () => void this.doClear(p, "passphrase");
        btnRow.appendChild(clearPpBtn);
      }
      card.appendChild(btnRow);
      credSection.appendChild(card);
    }
    this.listEl.appendChild(credSection);
  }

  private async doClear(p: StoredProfileSummary, kind: "secret" | "passphrase"): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    const key = p.id || p.name;
    const res = kind === "secret" ? await api.clearVaultSecret(key) : await api.clearVaultPassphrase(key);
    this.setStatus(res.ok ? `已清除「${p.name}」的${kind === "secret" ? "密码" : "私钥口令"}，下次连接将重新询问` : "清除失败", !res.ok);
    await this.refresh();
    await this.onProfilesChanged();
  }

  private openInlineEditor(
    title: string,
    initial: string,
    isSecret: boolean,
    onSubmit: (value: string) => Promise<void>,
  ): void {
    this.inlineEditor.replaceChildren();
    this.inlineEditor.hidden = false;
    this.inlineEditor.appendChild(el("div", "vault-editor-title", title));
    const input = document.createElement("input");
    input.type = isSecret ? "password" : "text";
    input.className = "vault-editor-input";
    input.value = initial;
    input.autocomplete = "off";
    const inputWrap = el("div", "input-with-btn");
    inputWrap.appendChild(input);
    this.inlineEditor.appendChild(inputWrap);
    if (isSecret) {
      const genBtn = el("button", "small-btn", "随机生成");
      genBtn.type = "button";
      genBtn.onclick = () => void (async () => {
        const api = this.getApi();
        if (api) input.value = await api.generatePassword(20);
      })();
      inputWrap.appendChild(genBtn);
    }
    const row = el("div", "vault-actions");
    const okBtn = el("button", "small-btn primary-btn", "确定");
    okBtn.type = "button";
    okBtn.onclick = () => void (async () => {
      const val = input.value;
      this.closeEditor();
      await onSubmit(val);
    })();
    const cancelBtn = el("button", "small-btn", "取消");
    cancelBtn.type = "button";
    cancelBtn.onclick = () => this.closeEditor();
    input.onkeydown = (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        okBtn.click();
      } else if (e.key === "Escape") {
        this.closeEditor();
      }
    };
    row.appendChild(okBtn);
    row.appendChild(cancelBtn);
    this.inlineEditor.appendChild(row);
    setTimeout(() => input.focus(), 0);
  }

  private async exportBackup(): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    const pw = await inputDialog("设置备份口令（至少 4 位；换机导入全靠此口令解密）", "", "下一步", true);
    if (!pw) return;
    if (pw.length < 4) { this.setStatus("备份口令至少 4 位", true); return; }
    const confirmPw = await inputDialog("再次输入备份口令确认", "", "导出备份", true);
    if (confirmPw !== pw) { this.setStatus("两次输入的备份口令不一致，已取消", true); return; }
    this.setStatus("正在导出加密备份包…");
    const res = await api.exportVaultBackup(pw);
    if (res.ok) this.setStatus(`备份已导出：${res.filePath}（含密钥与凭据，已用口令加密）`);
    else if (res.error !== "已取消导出") this.setStatus(res.error || "导出失败", true);
  }

  private async importBackup(): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    const pw = await inputDialog("输入备份包的备份口令", "", "导入", true);
    if (!pw) return;
    const res = await api.importVaultBackup({ password: pw });
    if (res.ok && res.summary) {
      this.setStatus(`导入完成：新增 ${res.summary.keysAdded} 把密钥、${res.summary.credsAdded} 条凭据、${res.summary.profilesAdded} 条连接`);
    } else if (res.error !== "已取消导入") {
      this.setStatus(res.error || "导入失败", true);
    }
    await this.refresh();
    await this.onProfilesChanged();
  }

  private async generateKeyFlow(): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    const name = await inputDialog("新密钥名称（将直接加密入库，不写入 ~/.ssh）", "my-ed25519", "下一步");
    if (!name) return;
    const typeStr = await inputDialog("输入算法：ed25519（默认）或 rsa（RSA 3072）", "ed25519", "下一步");
    if (typeStr === null) return;
    const type = typeStr.trim().toLowerCase() === "rsa" ? "rsa" : "ed25519";
    const pass = await inputDialog("设置私钥口令（强烈建议设置；无口令直接确定）", "", "生成并入库", true);
    if (pass === null) return;
    this.setStatus("正在生成密钥对并加密入库…");
    const res = await api.generateKey({ type, name, passphrase: pass || null });
    if (!res.ok || !res.key) { this.setStatus(res.error || "生成失败", true); return; }
    await this.refresh();
    await this.onProfilesChanged();
    this.setStatus(`已生成 ${type.toUpperCase()} 密钥「${res.key.name}」并加密入库${pass ? "" : "（未设口令）"}。可点击「部署到连接…」写入目标机。`);
  }

  private async copyPublicKey(key: KeyEntrySummary): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    const res = await api.getPublicKey(key.id);
    if (!res.ok || !res.publicKey) { this.setStatus(res.error || "读取公钥失败", true); return; }
    try {
      await navigator.clipboard.writeText(res.publicKey);
      this.setStatus(`已复制「${key.name}」的公钥到剪贴板（公钥不含私钥信息）`);
    } catch {
      this.setStatus(`公钥：${res.publicKey}`);
    }
  }

  private async deployKeyFlow(key: KeyEntrySummary): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    if (!this.profiles.length) { this.setStatus("暂无已保存连接，请先保存一条连接再部署公钥", true); return; }
    const names = this.profiles.map((p) => p.name);
    const choice = await inputDialog(`部署到哪个已保存连接？可选：${names.join(" / ")}（输入序号或名称）`, "1", "下一步");
    if (!choice) return;
    const idx = Number(choice) - 1;
    const target = (Number.isInteger(idx) && this.profiles[idx]) ? this.profiles[idx]
      : this.profiles.find((p) => p.name === choice || p.id === choice);
    if (!target || !target.id) { this.setStatus("未匹配到该连接", true); return; }
    this.setStatus(`正在用已保存凭据连接「${target.name}」并部署公钥…`);
    const res = await api.deployPublicKey(key.id, target.id);
    this.setStatus(res.ok ? `部署成功：${target.name} 的 authorized_keys 已包含「${key.name}」公钥` : (res.error || "部署失败"), !res.ok);
  }

  private async newSharedCredentialFlow(kind: "password" | "passphrase"): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    const name = await inputDialog("共享凭据名称（如：NAS 通用密码）", "", "下一步");
    if (!name) return;
    const secret = await inputDialog("输入密码；若需强随机密码，可在连接表单点「生成」后填入", "", "保存", true);
    if (!secret) return;
    const res = await api.saveSharedCredential({ name, kind, secret });
    if (!res.ok) { this.setStatus(res.error || "新建失败", true); return; }
    await this.refresh();
    this.setStatus(`已新建共享凭据「${name}」`);
  }

  private closeEditor(): void {
    this.inlineEditor.hidden = true;
    this.inlineEditor.replaceChildren();
  }
}
