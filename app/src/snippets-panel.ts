import type { BridgeApi, Snippet } from "./shared";

function el<K extends keyof HTMLElementTagNameMap>(tag: K, className?: string, text?: string): HTMLElementTagNameMap[K] {
  const n = document.createElement(tag);
  if (className) n.className = className;
  if (text !== undefined) n.textContent = text;
  return n;
}

export class SnippetsPanel {
  private snippets: Snippet[] = [];
  private listEl: HTMLDivElement;
  private editorEl: HTMLDivElement;
  private nameInput: HTMLInputElement;
  private cmdInput: HTMLTextAreaElement;
  private noEnterInput: HTMLInputElement;
  private editingId: string | null = null;
  private filterInput: HTMLInputElement;

  constructor(
    container: HTMLElement,
    private getApi: () => BridgeApi | null,
    private sendToActive: (text: string) => boolean,
  ) {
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

    this.editorEl = el("div", "snippet-editor");
    this.editorEl.hidden = true;
    this.nameInput = document.createElement("input");
    this.nameInput.placeholder = "片段名称";
    this.cmdInput = document.createElement("textarea");
    this.cmdInput.rows = 3;
    this.cmdInput.placeholder = "命令内容，如 tail -f /var/log/syslog";
    this.cmdInput.className = "mono";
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
    this.editorEl.append(this.nameInput, this.cmdInput, noEnterLabel, edBtns);

    const hint = el("div", "panel-hint", "单击插入并执行；「仅插入」只填入当前终端光标处。");
    this.listEl = el("div", "snippet-list");
    root.append(head, this.filterInput, this.editorEl, hint, this.listEl);
    void this.refresh();
  }

  async refresh(): Promise<void> {
    const api = this.getApi();
    if (!api) return;
    this.snippets = await api.listSnippets();
    this.renderList();
  }

  private openEditor(s: Snippet | null): void {
    this.editingId = s?.id ?? null;
    this.nameInput.value = s?.name ?? "";
    this.cmdInput.value = s?.command ?? "";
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
      noEnter: this.noEnterInput.checked,
    });
    this.editorEl.hidden = true;
    this.editingId = null;
    this.renderList();
  }

  private renderList(): void {
    this.listEl.replaceChildren();
    const q = this.filterInput.value.trim().toLowerCase();
    const items = this.snippets.filter((s) => !q || `${s.name} ${s.command}`.toLowerCase().includes(q));
    for (const s of items) {
      const item = el("div", "snippet-item");
      const top = el("div", "snippet-top");
      top.appendChild(el("span", "snippet-name", s.name));
      const btns = el("div", "snippet-actions");
      const insertOnly = el("button", "row-btn", "仅插入");
      insertOnly.type = "button";
      insertOnly.onclick = (e) => {
        e.stopPropagation();
        this.sendToActive(s.command);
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
          this.renderList();
        });
      };
      btns.append(insertOnly, edit, del);
      top.appendChild(btns);

      const cmd = el("pre", "snippet-cmd mono", s.command);
      item.append(top, cmd);
      item.onclick = () => {
        const suffix = s.noEnter ? "" : "\r";
        this.sendToActive(s.command + suffix);
      };
      this.listEl.appendChild(item);
    }
    if (!items.length) this.listEl.appendChild(el("div", "conn-empty", "没有匹配的命令片段。"));
  }
}
