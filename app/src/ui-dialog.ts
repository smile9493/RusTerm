/** Electron 渲染进程不支持原生 window.prompt / confirm，使用应用内 Argus 风格对话框替代。 */

/** 挂到当前打开的原生 <dialog> 内（modal <dialog> 在 top layer 会拦截非子树指针事件），否则挂 body */
function mountTopLayer(overlay: HTMLDivElement): () => void {
  const openDialogs = document.querySelectorAll("dialog[open]");
  const parent = openDialogs.length > 0 ? openDialogs[openDialogs.length - 1]! : document.body;
  parent.appendChild(overlay);
  return () => {
    overlay.remove();
  };
}

export function inputDialog(title: string, initialValue = "", okLabel = "确定", isPassword = false): Promise<string | null> {
  return new Promise((resolve) => {
    const overlay = document.createElement("div");
    overlay.className = "dialog-overlay";
    const modal = document.createElement("div");
    modal.className = "modal";

    const h = document.createElement("h2");
    h.textContent = title;
    modal.appendChild(h);

    const input = document.createElement("input");
    input.type = isPassword ? "password" : "text";
    input.autocomplete = "off";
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
    const closeOverlay = mountTopLayer(overlay);

    const finish = (value: string | null): void => {
      closeOverlay();
      resolve(value);
    };
    cancel.onclick = () => finish(null);
    const readVal = () => (isPassword ? input.value : input.value.trim());
    ok.onclick = () => finish(readVal() || (isPassword && input.value ? input.value : null));
    overlay.onmousedown = (e) => {
      if (e.target === overlay) finish(null);
    };
    input.onkeydown = (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        finish(readVal() || (isPassword && input.value ? input.value : null));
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
    const closeOverlay = mountTopLayer(overlay);

    let done = false;
    const finish = (idx: number): void => {
      if (done) return;
      done = true;
      window.removeEventListener("keydown", onKey);
      closeOverlay();
      resolve(idx);
    };
    overlay.onmousedown = (e) => {
      if (e.target === overlay) finish(cancelIndex);
    };
    const onKey = (e: KeyboardEvent): void => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        finish(cancelIndex);
      }
    };
    window.addEventListener("keydown", onKey, true);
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
    const closeOverlay = mountTopLayer(overlay);

    const finish = (value: boolean): void => {
      window.removeEventListener("keydown", onKey);
      closeOverlay();
      resolve(value);
    };
    cancel.onclick = () => finish(false);
    ok.onclick = () => finish(true);
    overlay.onmousedown = (e) => {
      if (e.target === overlay) finish(false);
    };
    const onKey = (e: KeyboardEvent): void => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        finish(false);
      }
    };
    window.addEventListener("keydown", onKey, true);
    ok.focus();
  });
}
