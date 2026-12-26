import { clampRatio } from "./shared";

export type LayoutNode =
  | { type: "leaf"; sessionId: string }
  | { type: "split"; dir: "row" | "col"; ratio?: number; children: [LayoutNode, LayoutNode] };

export function containsSession(node: LayoutNode, sessionId: string): boolean {
  if (node.type === "leaf") return node.sessionId === sessionId;
  return containsSession(node.children[0], sessionId) || containsSession(node.children[1], sessionId);
}

export function collectLeaves(node: LayoutNode): string[] {
  if (node.type === "leaf") return [node.sessionId];
  return [...collectLeaves(node.children[0]), ...collectLeaves(node.children[1])];
}

/** 把 targetId 对应的叶子替换为 [原叶子, 新会话] 的分支 */
export function splitLeaf(node: LayoutNode, targetId: string, dir: "row" | "col", newSessionId: string): LayoutNode {
  if (node.type === "leaf") {
    if (node.sessionId !== targetId) return node;
    return {
      type: "split",
      dir,
      ratio: 0.5,
      children: [node, { type: "leaf", sessionId: newSessionId }],
    };
  }
  return {
    type: "split",
    dir: node.dir,
    ratio: node.ratio ?? 0.5,
    children: [splitLeaf(node.children[0], targetId, dir, newSessionId), splitLeaf(node.children[1], targetId, dir, newSessionId)],
  };
}

/** 移除叶子；若父分支只剩一个子节点则自动折叠 */
export function removeLeaf(node: LayoutNode, sessionId: string): LayoutNode | null {
  if (node.type === "leaf") {
    return node.sessionId === sessionId ? null : node;
  }
  const left = removeLeaf(node.children[0], sessionId);
  const right = removeLeaf(node.children[1], sessionId);
  if (!left && !right) return null;
  if (!left) return right;
  if (!right) return left;
  return { type: "split", dir: node.dir, ratio: node.ratio ?? 0.5, children: [left, right] };
}

export type RenderOptions = {
  focusedId: string | null;
  labelFor: (sessionId: string) => { title: string; subtitle: string; state: string };
  mountView: (sessionId: string, body: HTMLDivElement) => void;
  onActivate: (sessionId: string) => void;
  onClosePane: (sessionId: string) => void;
  onSplit: (sessionId: string, dir: "row" | "col") => void;
  onRatioChange: (node: Extract<LayoutNode, { type: "split" }>, ratio: number) => void;
  onResizeFit: () => void;
};

export function renderLayout(node: LayoutNode, opts: RenderOptions): HTMLDivElement {
  if (node.type === "leaf") {
    const leaf = document.createElement("div");
    leaf.className = `pane-leaf${opts.focusedId === node.sessionId ? " focused" : ""}`;
    leaf.dataset.paneSession = node.sessionId;

    const meta = opts.labelFor(node.sessionId);
    const head = document.createElement("div");
    head.className = "pane-head";

    const title = document.createElement("span");
    title.className = `pane-title state-${meta.state}`;
    title.textContent = meta.title;
    title.title = meta.subtitle;

    const actions = document.createElement("div");
    actions.className = "pane-actions";

    const btnSplitH = document.createElement("button");
    btnSplitH.type = "button";
    btnSplitH.className = "pane-btn";
    btnSplitH.title = "左右分屏 (Ctrl+Shift+D)";
    btnSplitH.textContent = "◫";
    btnSplitH.onclick = (e) => {
      e.stopPropagation();
      opts.onSplit(node.sessionId, "row");
    };

    const btnSplitV = document.createElement("button");
    btnSplitV.type = "button";
    btnSplitV.className = "pane-btn";
    btnSplitV.title = "上下分屏 (Ctrl+Shift+E)";
    btnSplitV.textContent = "⬒";
    btnSplitV.onclick = (e) => {
      e.stopPropagation();
      opts.onSplit(node.sessionId, "col");
    };

    const btnClose = document.createElement("button");
    btnClose.type = "button";
    btnClose.className = "pane-btn";
    btnClose.title = "关闭此终端";
    btnClose.textContent = "×";
    btnClose.onclick = (e) => {
      e.stopPropagation();
      opts.onClosePane(node.sessionId);
    };

    actions.append(btnSplitH, btnSplitV, btnClose);
    head.append(title, actions);

    const body = document.createElement("div");
    body.className = "pane-body";
    leaf.append(head, body);
    opts.mountView(node.sessionId, body);
    leaf.addEventListener("mousedown", () => opts.onActivate(node.sessionId));
    return leaf;
  }

  const ratio = clampRatio(node.ratio);
  const wrap = document.createElement("div");
  wrap.className = `pane-split ${node.dir}`;

  const applyFlex = (r: number): void => {
    const leftFlex = `${r} 1 0px`;
    const rightFlex = `${1 - r} 1 0px`;
    left.style.flex = leftFlex;
    right.style.flex = rightFlex;
  };

  const left = document.createElement("div");
  left.className = "pane-slot";
  left.appendChild(renderLayout(node.children[0], opts));

  const divider = document.createElement("div");
  divider.className = `pane-resizer ${node.dir}`;
  divider.title = "拖动调整分屏比例（双击恢复 1:1）";
  divider.setAttribute("role", "separator");
  divider.setAttribute("aria-orientation", node.dir === "row" ? "vertical" : "horizontal");

  const right = document.createElement("div");
  right.className = "pane-slot";
  right.appendChild(renderLayout(node.children[1], opts));
  applyFlex(ratio);

  divider.addEventListener("dblclick", (e) => {
    e.stopPropagation();
    applyFlex(0.5);
    opts.onRatioChange(node, 0.5);
    opts.onResizeFit();
  });

  divider.addEventListener("mousedown", (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const rect = wrap.getBoundingClientRect();
    const total = node.dir === "row" ? rect.width : rect.height;
    if (total <= 0) return;
    divider.classList.add("dragging");
    document.body.classList.add("resizing-pane");
    const onMove = (ev: MouseEvent): void => {
      const pos = node.dir === "row" ? ev.clientX - rect.left : ev.clientY - rect.top;
      const next = clampRatio(pos / total);
      node.ratio = next;
      applyFlex(next);
      opts.onRatioChange(node, next);
      opts.onResizeFit();
    };
    const onUp = (): void => {
      divider.classList.remove("dragging");
      document.body.classList.remove("resizing-pane");
      window.removeEventListener("mousemove", onMove, true);
      window.removeEventListener("mouseup", onUp, true);
      opts.onResizeFit();
    };
    window.addEventListener("mousemove", onMove, true);
    window.addEventListener("mouseup", onUp, true);
  });

  wrap.append(left, divider, right);
  return wrap;
}
