/** Electron 渲染进程不支持原生 window.prompt / confirm，使用应用内 Argus 风格对话框替代。 */

export function inputDialog(title: string, initialValue = "", okLabel = "确定"): Promise<string | null> {
  return new Promise((resolve) => {
    const overlay = document.createElement("div");
    overlay.className = "dialog-overlay";
    const modal = document.createElement("div");
    modal.className = "modal";

    const h = document.createElement("h2");
    h.textContent = title;
    modal.appendChild(h);

    const input = document.createElement("input");
    input.type = "text";
    input.value = initialValue;
    input.style.cssText = "width:100%;box-sizing:border-box;padding:8px 10px;border:1px solid var(--stroke-strong);border-radius:4px;background:var(--control);color:var(--ink);font-size:13px;margin-bottom:16px;";
    modal.appendChild(input);

    const actions = document.createElement("div");
    actions.className = "modal-actions";
    const cancel = document.createElement("button");
    cancel.type = "button";
    cancel.className = "secondary-btn";
    cancel.textContent = "取消";
    const ok = document.createElement("button");
    ok.type = "button";
    ok.className = "primary-btn";
    ok.textContent = okLabel;
    actions.append(cancel, ok);
    modal.appendChild(actions);
    overlay.appendChild(modal);
    document.body.appendChild(overlay);

    const finish = (value: string | null): void => {
      overlay.remove();
      resolve(value);
    };
    cancel.onclick = () => finish(null);
    ok.onclick = () => finish(input.value.trim() ? input.value.trim() : null);
    overlay.onmousedown = (e) => {
      if (e.target === overlay) finish(null);
    };
    input.onkeydown = (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        finish(input.value.trim() ? input.value.trim() : null);
      } else if (e.key === "Escape") {
        e.preventDefault();
        finish(null);
      }
    };
    input.focus();
    input.select();
  });
}

/** 三选对话框：返回选项索引 0/1/2（Escape / 点遮罩视为取消，返回 cancelIndex） */
export function choiceDialog(
  title: string,
  message: string,
  options: [string, string, string],
  cancelIndex = 2,
): Promise<number> {
  return new Promise((resolve) => {
    const overlay = document.createElement("div");
    overlay.className = "dialog-overlay";
    const modal = document.createElement("div");
    modal.className = "modal";
    const h = document.createElement("h2");
    h.textContent = title;
    const p = document.createElement("p");
    p.className = "hostkey-body";
    p.style.cssText = "white-space:pre-wrap;word-break:break-all;";
    p.textContent = message;
    modal.append(h, p);

    const actions = document.createElement("div");
    actions.className = "modal-actions";
    const btns = options.map((label, i) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = i === 0 ? "primary-btn" : "secondary-btn";
      b.textContent = label;
      b.dataset.choiceIndex = String(i);
      b.onclick = () => finish(i);
      actions.appendChild(b);
      return b;
    });
    modal.appendChild(actions);
    overlay.appendChild(modal);
    document.body.appendChild(overlay);

    let done = false;
    const finish = (idx: number): void => {
      if (done) return;
      done = true;
      window.removeEventListener("keydown", onKey);
      overlay.remove();
      resolve(idx);
    };
    overlay.onmousedown = (e) => {
      if (e.target === overlay) finish(cancelIndex);
    };
    const onKey = (e: KeyboardEvent): void => {
      if (e.key === "Escape") {
        e.preventDefault();
        finish(cancelIndex);
      }
    };
    window.addEventListener("keydown", onKey);
    btns[0]?.focus();
  });
}

export function confirmDialog(title: string, message: string, okLabel = "确定"): Promise<boolean> {
  return new Promise((resolve) => {
    const overlay = document.createElement("div");
    overlay.className = "dialog-overlay";
    const modal = document.createElement("div");
    modal.className = "modal";

    const h = document.createElement("h2");
    h.textContent = title;
    const p = document.createElement("p");
    p.className = "hostkey-body";
    p.style.cssText = "white-space:pre-wrap;word-break:break-all;";
    p.textContent = message;
    modal.append(h, p);

    const actions = document.createElement("div");
    actions.className = "modal-actions";
    const cancel = document.createElement("button");
    cancel.type = "button";
    cancel.className = "secondary-btn";
    cancel.textContent = "取消";
    const ok = document.createElement("button");
    ok.type = "button";
    ok.className = "primary-btn";
    ok.textContent = okLabel;
    actions.append(cancel, ok);
    modal.appendChild(actions);
    overlay.appendChild(modal);
    document.body.appendChild(overlay);

    const finish = (value: boolean): void => {
      overlay.remove();
      resolve(value);
    };
    cancel.onclick = () => finish(false);
    ok.onclick = () => finish(true);
    overlay.onmousedown = (e) => {
      if (e.target === overlay) finish(false);
    };
    const onKey = (e: KeyboardEvent): void => {
      if (e.key === "Escape") {
        window.removeEventListener("keydown", onKey);
        finish(false);
      }
    };
    window.addEventListener("keydown", onKey);
    ok.focus();
  });
}
