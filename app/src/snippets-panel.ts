import type { BridgeApi, ConnectionProfile, Snippet, SnippetPackInfo, SnippetRisk } from "./shared";

function el<K extends keyof HTMLElementTagNameMap>(tag: K, className?: string, text?: string): HTMLElementTagNameMap[K] {
  const n = document.createElement(tag);
  if (className) n.className = className;
  if (text !== undefined) n.textContent = text;
  return n;
}

export type SnippetVars = { host: string; user: string; port: string; name: string };

export function expandSnippetVars(text: string, vars: SnippetVars): string {
  return text
    .replace(/\{\{\s*host\s*\}\}/gi, vars.host)
    .replace(/\{\{\s*user\s*\}\}/gi, vars.user)
    .replace(/\{\{\s*port\s*\}\}/gi, vars.port)
    .replace(/\{\{\s*name\s*\}\}/gi, vars.name);
}

export function riskLabel(risk?: SnippetRisk): string | null {
  if (risk === "mutate") return "变更";
  if (risk === "deploy") return "部署";
  return null;
}

export class SnippetsPanel {
  private snippets: Snippet[] = [];
  private packs: SnippetPackInfo[] = [];
  private listEl: HTMLDivElement;
  private editorEl: HTMLDivElement;
  private nameInput: HTMLInputElement;
  private cmdInput: HTMLTextAreaElement;
  private groupInput: HTMLInputElement;
  private shortcutInput: HTMLInputElement;
  private noEnterInput: HTMLInputElement;
  private riskSelect: HTMLSelectElement;
  private editingId: string | null = null;
  private filterInput: HTMLInputElement;
  private groupFilter: HTMLSelectElement;
  private packsToggleBtn: HTMLButtonElement;
  private packsBoxEl: HTMLDivElement;
  private packsListEl: HTMLDivElement;
  private packImportMsgEl: HTMLDivElement;
  private packsExpanded = false;

  constructor(
    container: HTMLElement,
    private getApi: () => BridgeApi | null,
    /** 统一执行入口：负责锁屏拦截、风险确认、变量替换与回车控制；insertOnly=true 强制只插入 */
    private executeSnippet: (snippet: Snippet, insertOnly: boolean) => Promise<boolean>,
    private varsForActive: () => SnippetVars,
    private currentProfile: () => ConnectionProfile | undefined,
    private onChanged?: () => void,
  ) {
    void currentProfile;
    const root = el("div", "snippets-panel");
    container.appendChild(root);

    const head = el("div", "panel-head");
    head.appendChild(el("h3", undefined, "命令片段"));
    const addBtn = el("button", "text-btn", "+ 新增");
    addBtn.type = "button";
    addBtn.onclick = () => this.openEditor(null);
    head.appendChild(addBtn);

    this.packsToggleBtn = el("button", "snippet-packs-toggle");
    this.packsToggleBtn.type = "button";
    this.packsToggleBtn.title = "查看、启用/禁用或导入指令包";
    this.packsToggleBtn.onclick = () => {
      this.packsExpanded = !this.packsExpanded;
      this.renderPackManager();
    };
    this.packsBoxEl = el("div", "snippet-packs-box");
    this.packsBoxEl.hidden = true;
    this.packsListEl = el("div", "snippet-packs-list");
    const importBtn = el("button", "small-btn", "导入 JSON 指令包…");
    importBtn.type = "button";
    importBtn.onclick = () => void this.importPack();
    const packFoot = el("div", "snippet-pack-foot");
    packFoot.append(importBtn, el("span", "snippet-pack-note", "导入后默认禁用"));
    this.packImportMsgEl = el("div", "snippet-pack-msg");
    this.packImportMsgEl.hidden = true;
    this.packsBoxEl.append(this.packsListEl, packFoot, this.packImportMsgEl);
    this.renderPackToggleLabel();

    this.filterInput = document.createElement("input");
    this.filterInput.type = "search";
    this.filterInput.className = "panel-filter";
    this.filterInput.placeholder = "筛选片段名称或命令";
    this.filterInput.oninput = () => this.renderList();

    this.groupFilter = document.createElement("select");
    this.groupFilter.className = "panel-select";
    this.groupFilter.title = "按分组筛选片段";
    this.groupFilter.onchange = () => this.renderList();
    const filterRow = el("div", "snippet-filter-row");
    filterRow.append(this.filterInput, this.groupFilter);

    this.editorEl = el("div", "snippet-editor");
    this.editorEl.hidden = true;
    this.nameInput = document.createElement("input");
    this.nameInput.placeholder = "片段名称";
    this.cmdInput = document.createElement("textarea");
    this.cmdInput.rows = 3;
    this.cmdInput.placeholder = "命令内容，支持 {{host}} {{user}} {{port}} {{name}} 变量";
    this.cmdInput.className = "mono";
    const metaRow = el("div", "snippet-meta-row");
    this.groupInput = document.createElement("input");
    this.groupInput.placeholder = "分组（可选）";
    this.shortcutInput = document.createElement("input");
    this.shortcutInput.placeholder = "快捷键 如 Ctrl+Alt+1";
    this.shortcutInput.addEventListener("keydown", (ev) => {
      if (ev.key === "Tab") return;
      ev.preventDefault();
      const parts: string[] = [];
      if (ev.ctrlKey) parts.push("Ctrl");
      if (ev.altKey) parts.push("Alt");
      if (ev.shiftKey) parts.push("Shift");
      if (ev.metaKey) parts.push("Meta");
      if (["Control", "Shift", "Alt", "Meta"].includes(ev.key)) return;
      parts.push(ev.key.length === 1 ? ev.key.toUpperCase() : ev.key);
      this.shortcutInput.value = parts.join("+");
    });
    metaRow.append(this.groupInput, this.shortcutInput);

    const optRow = el("div", "snippet-opt-row");
    this.riskSelect = document.createElement("select");
    this.riskSelect.className = "panel-select";
    this.riskSelect.title = "命令风险级别：只读命令直接执行，变更/部署命令执行前弹确认";
    for (const [value, label] of [
      ["read", "风险：只读 (read)"],
      ["mutate", "风险：变更 (mutate)"],
      ["deploy", "风险：部署 (deploy)"],
    ] as const) {
      const opt = document.createElement("option");
      opt.value = value;
      opt.textContent = label;
      this.riskSelect.appendChild(opt);
    }
    const noEnterLabel = el("label", "checkbox compact");
    this.noEnterInput = document.createElement("input");
    this.noEnterInput.type = "checkbox";
    noEnterLabel.append(this.noEnterInput, el("span", undefined, "只插入不回车"));
    optRow.append(this.riskSelect, noEnterLabel);

    const edBtns = el("div", "panel-actions-row");
    const saveBtn = el("button", "primary-btn small", "保存");
    saveBtn.type = "button";
    saveBtn.onclick = () => void this.saveEditor();
    const cancelBtn = el("button", "small-btn", "取消");
    cancelBtn.type = "button";
    cancelBtn.onclick = () => {
      this.editorEl.hidden = true;
      this.editingId = null;
    };
    edBtns.append(saveBtn, cancelBtn);
    this.editorEl.append(this.nameInput, this.cmdInput, metaRow, optRow, edBtns);

    const hint = el("div", "panel-hint", "单击执行；「仅插入」先放入终端再手动回车。包内片段只读。");
    this.listEl = el("div", "snippet-list");
    root.append(head, this.packsToggleBtn, this.packsBoxEl, filterRow, this.editorEl, hint, this.listEl);
    void this.refresh();
  }

  private renderPackToggleLabel(): void {
    const total = this.packs.length;
    const enabled = this.packs.filter((p) => p.enabled).length;
    this.packsToggleBtn.textContent = `指令包（已启用 ${enabled}/${total}）  ${this.packsExpanded ? "▾" : "▸"}`;
  }

  private renderPackManager(): void {
    this.renderPackToggleLabel();
    this.packsBoxEl.hidden = !this.packsExpanded;
    this.packsListEl.replaceChildren();
    for (const p of this.packs) {
      const row = el("div", "snippet-pack-row");
      row.dataset.packId = p.id;
      const main = el("label", "snippet-pack-main");
      const cb = document.createElement("input");
      cb.type = "checkbox";
      cb.checked = p.enabled;
      cb.onchange = () => {
        const next = cb.checked;
        void this.getApi()
          ?.setSnippetPackEnabled(p.id, next)
          .then(() => this.refresh())
          .catch((err) => {
            cb.checked = !next;
            this.showPackMessage((err as Error).message || String(err), true);
          });
      };
      const titleWrap = el("span", "snippet-pack-title-wrap");
      const nameLine = el("div", "snippet-pack-name-line");
      nameLine.append(el("span", "snippet-pack-name", p.name), el("span", "snippet-pack-ver", `v${p.version} · ${p.count} 条`));
      titleWrap.appendChild(nameLine);
      if (p.description) titleWrap.appendChild(el("div", "snippet-pack-desc", p.description));
      main.append(cb, titleWrap);
      row.appendChild(main);

      const side = el("div", "snippet-pack-side");
      side.appendChild(el("span", "snippet-pack-badge", p.builtin ? "内置" : "导入"));
      if (!p.builtin) {
        const rm = el("button", "row-btn danger", "卸载");
        rm.type = "button";
        rm.onclick = () => {
          void this.getApi()
            ?.removeSnippetPack(p.id)
            .then(() => this.refresh())
            .catch((err) => this.showPackMessage((err as Error).message || String(err), true));
        };
        side.appendChild(rm);
      }
      row.appendChild(side);
      this.packsListEl.appendChild(row);
    }
  }

  private showPackMessage(text: string, isError: boolean): void {
    this.packImportMsgEl.hidden = false;
    this.packImportMsgEl.textContent = text;
    this.packImportMsgEl.classList.toggle("error", isError);
  }

  private async importPack(): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    try {
      const res = await api.importSnippetPack();
      if (!res.ok) {
        if (res.error && res.error !== "已取消") this.showPackMessage(`导入失败：${res.error}`, true);
        return;
      }
      this.showPackMessage(`已导入指令包 ${res.packId}（默认禁用，勾选上方开关即可启用）`, false);
      await this.refresh();
      this.onChanged?.();
    } catch (err) {
      this.showPackMessage(`导入失败：${(err as Error).message || String(err)}`, true);
    }
  }

  private refreshSeq = 0;

  async refresh(): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    const seq = ++this.refreshSeq;
    const [list, packs] = await Promise.all([api.listSnippets(), api.listSnippetPacks().catch(() => [])]);
    if (seq !== this.refreshSeq) return;
    this.snippets = list;
    this.packs = packs;
    this.renderPackManager();
    this.renderGroupFilter();
    this.renderList();
    this.listEl.dataset.renderedCount = String(list.length);
  }

  private renderGroupFilter(): void {
    const prev = this.groupFilter.value;
    const groups = [...new Set(this.snippets.map((s) => s.group?.trim()).filter((g): g is string => Boolean(g)))].sort();
    this.groupFilter.replaceChildren();
    const all = document.createElement("option");
    all.value = "";
    all.textContent = "全部分组";
    this.groupFilter.appendChild(all);
    for (const g of groups) {
      const opt = document.createElement("option");
      opt.value = g;
      opt.textContent = g;
      this.groupFilter.appendChild(opt);
    }
    this.groupFilter.value = groups.includes(prev) ? prev : "";
  }

  private openEditor(s: Snippet | null): void {
    this.editingId = s?.id ?? null;
    this.nameInput.value = s?.name ?? "";
    this.cmdInput.value = s?.command ?? "";
    this.groupInput.value = s?.group ?? "";
    this.shortcutInput.value = s?.shortcut ?? "";
    this.noEnterInput.checked = Boolean(s?.noEnter);
    this.riskSelect.value = s?.risk === "mutate" || s?.risk === "deploy" ? s.risk : "read";
    this.editorEl.hidden = false;
    this.nameInput.focus();
  }

  private async saveEditor(): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    const name = this.nameInput.value.trim();
    const command = this.cmdInput.value;
    if (!name || !command.trim()) return;
    try {
      this.snippets = await api.saveSnippet({
        id: this.editingId ?? `snip-${Date.now()}`,
        name,
        command,
        group: this.groupInput.value.trim() || undefined,
        shortcut: this.shortcutInput.value.trim() || undefined,
        noEnter: this.noEnterInput.checked,
        risk: this.riskSelect.value as SnippetRisk,
      });
      this.renderGroupFilter();
      this.editorEl.hidden = true;
      this.editingId = null;
      this.renderList();
      this.onChanged?.();
    } catch (err) {
      this.nameInput.title = (err as Error).message || String(err);
    }
  }

  private renderList(): void {
    this.listEl.replaceChildren();
    const q = this.filterInput.value.trim().toLowerCase();
    const group = this.groupFilter.value;
    const packNames = new Map(this.packs.map((p) => [p.id, p.name]));
    const items = this.snippets.filter((s) => {
      if (group && (s.group || "") !== group) return false;
      if (!q) return true;
      return `${s.name} ${s.command} ${s.group ?? ""} ${s.shortcut ?? ""}`.toLowerCase().includes(q);
    });
    for (const s of items) {
      const isPack = Boolean(s.packId);
      const item = el("div", `snippet-item${isPack ? " pack-item" : ""}`);
      item.dataset.snippetId = s.id;
      const top = el("div", "snippet-top");
      const nameWrap = el("span", "snippet-name-wrap");
      nameWrap.appendChild(el("span", "snippet-name", s.name));
      const rl = riskLabel(s.risk);
      if (rl) nameWrap.appendChild(el("span", `risk-badge risk-${s.risk}`, rl));
      top.appendChild(nameWrap);
      const btns = el("div", "snippet-actions");
      const insertOnly = el("button", "row-btn", "仅插入");
      insertOnly.type = "button";
      insertOnly.onclick = (e) => {
        e.stopPropagation();
        void this.executeSnippet(s, true);
      };
      btns.appendChild(insertOnly);
      if (!isPack) {
        const edit = el("button", "row-btn", "编辑");
        edit.type = "button";
        edit.onclick = (e) => {
          e.stopPropagation();
          this.openEditor(s);
        };
        const del = el("button", "row-btn danger", "删");
        del.type = "button";
        del.onclick = (e) => {
          e.stopPropagation();
          void this.getApi()
            ?.deleteSnippet(s.id)
            .then((list) => {
              this.snippets = list;
              this.renderGroupFilter();
              this.renderList();
              this.onChanged?.();
            })
            .catch(() => undefined);
        };
        btns.append(edit, del);
      } else {
        const copy = el("button", "row-btn", "复制为我的片段");
        copy.type = "button";
        copy.onclick = (e) => {
          e.stopPropagation();
          void this.getApi()
            ?.saveSnippet({
              id: `snip-${Date.now()}`,
              name: s.name,
              command: s.command,
              group: s.group,
              noEnter: s.noEnter,
              risk: s.risk ?? "read",
            })
            .then((list) => {
              this.snippets = list;
              this.renderGroupFilter();
              this.renderList();
              this.onChanged?.();
            })
            .catch(() => undefined);
        };
        btns.appendChild(copy);
      }
      top.appendChild(btns);

      const cmd = el("pre", "snippet-cmd mono", s.command);
      item.append(top, cmd);
      const metaBits: string[] = [];
      if (s.packId) metaBits.push(`来源包: ${packNames.get(s.packId) ?? s.packId}`);
      if (s.group) metaBits.push(`分组: ${s.group}`);
      if (s.shortcut) metaBits.push(`快捷键: ${s.shortcut}`);
      if (s.noEnter) metaBits.push("只插入");
      if (metaBits.length) {
        item.appendChild(el("div", "snippet-tags", metaBits.join(" · ")));
      }
      item.onclick = () => {
        void this.executeSnippet(s, false);
      };
      this.listEl.appendChild(item);
    }
    if (!items.length) this.listEl.appendChild(el("div", "conn-empty", "没有匹配的命令片段。"));
  }
}
