import type { BridgeApi, ConnectionProfile, Snippet } from "./shared";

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

export class SnippetsPanel {
  private snippets: Snippet[] = [];
  private listEl: HTMLDivElement;
  private editorEl: HTMLDivElement;
  private nameInput: HTMLInputElement;
  private cmdInput: HTMLTextAreaElement;
  private groupInput: HTMLInputElement;
  private shortcutInput: HTMLInputElement;
  private noEnterInput: HTMLInputElement;
  private editingId: string | null = null;
  private filterInput: HTMLInputElement;
  private groupFilter: HTMLSelectElement;

  constructor(
    container: HTMLElement,
    private getApi: () => BridgeApi | null,
    private sendToActive: (text: string) => boolean,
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

    const noEnterLabel = el("label", "checkbox compact");
    this.noEnterInput = document.createElement("input");
    this.noEnterInput.type = "checkbox";
    noEnterLabel.append(this.noEnterInput, el("span", undefined, "插入后不自动回车（先检查再执行）"));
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
    this.editorEl.append(this.nameInput, this.cmdInput, metaRow, noEnterLabel, edBtns);

    const hint = el("div", "panel-hint", "单击执行；支持 {{host}} {{user}} {{port}} {{name}} 与快捷键触发。");
    this.listEl = el("div", "snippet-list");
    root.append(head, filterRow, this.editorEl, hint, this.listEl);
    void this.refresh();
  }

  async refresh(): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    this.snippets = await api.listSnippets();
    this.renderGroupFilter();
    this.renderList();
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
    this.editorEl.hidden = false;
    this.nameInput.focus();
  }

  private async saveEditor(): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    const name = this.nameInput.value.trim();
    const command = this.cmdInput.value;
    if (!name || !command.trim()) return;
    this.snippets = await api.saveSnippet({
      id: this.editingId ?? `snip-${Date.now()}`,
      name,
      command,
      group: this.groupInput.value.trim() || undefined,
      shortcut: this.shortcutInput.value.trim() || undefined,
      noEnter: this.noEnterInput.checked,
    });
    this.renderGroupFilter();
    this.editorEl.hidden = true;
    this.editingId = null;
    this.renderList();
    this.onChanged?.();
  }

  private renderList(): void {
    this.listEl.replaceChildren();
    const q = this.filterInput.value.trim().toLowerCase();
    const group = this.groupFilter.value;
    const items = this.snippets.filter((s) => {
      if (group && (s.group || "") !== group) return false;
      if (!q) return true;
      return `${s.name} ${s.command} ${s.group ?? ""} ${s.shortcut ?? ""}`.toLowerCase().includes(q);
    });
    for (const s of items) {
      const item = el("div", "snippet-item");
      item.dataset.snippetId = s.id;
      const top = el("div", "snippet-top");
      top.appendChild(el("span", "snippet-name", s.name));
      const btns = el("div", "snippet-actions");
      const insertOnly = el("button", "row-btn", "仅插入");
      insertOnly.type = "button";
      insertOnly.onclick = (e) => {
        e.stopPropagation();
        this.sendToActive(expandSnippetVars(s.command, this.varsForActive()));
      };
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
        void this.getApi()?.deleteSnippet(s.id).then((list) => {
          this.snippets = list;
          this.renderGroupFilter();
          this.renderList();
          this.onChanged?.();
        });
      };
      btns.append(insertOnly, edit, del);
      top.appendChild(btns);

      const cmd = el("pre", "snippet-cmd mono", s.command);
      item.append(top, cmd);
      const metaBits: string[] = [];
      if (s.group) metaBits.push(`分组: ${s.group}`);
      if (s.shortcut) metaBits.push(`快捷键: ${s.shortcut}`);
      if (metaBits.length) {
        item.appendChild(el("div", "snippet-tags", metaBits.join(" · ")));
      }
      item.onclick = () => {
        const expanded = expandSnippetVars(s.command, this.varsForActive());
        const suffix = s.noEnter ? "" : "\r";
        this.sendToActive(expanded + suffix);
      };
      this.listEl.appendChild(item);
    }
    if (!items.length) this.listEl.appendChild(el("div", "conn-empty", "没有匹配的命令片段。"));
  }
}
