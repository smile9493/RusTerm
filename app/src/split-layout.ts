export type LayoutNode =
  | { type: "leaf"; sessionId: string }
  | { type: "split"; dir: "row" | "col"; children: [LayoutNode, LayoutNode] };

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
      children: [node, { type: "leaf", sessionId: newSessionId }],
    };
  }
  return {
    type: "split",
    dir: node.dir,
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
  return { type: "split", dir: node.dir, children: [left, right] };
}

export type RenderOptions = {
  focusedId: string | null;
  labelFor: (sessionId: string) => { title: string; subtitle: string; state: string };
  mountView: (sessionId: string, body: HTMLDivElement) => void;
  onActivate: (sessionId: string) => void;
  onClosePane: (sessionId: string) => void;
  onSplit: (sessionId: string, dir: "row" | "col") => void;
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
    btnSplitH.title = "左右分屏";
    btnSplitH.textContent = "◫";
    btnSplitH.onclick = (e) => {
      e.stopPropagation();
      opts.onSplit(node.sessionId, "row");
    };

    const btnSplitV = document.createElement("button");
    btnSplitV.type = "button";
    btnSplitV.className = "pane-btn";
    btnSplitV.title = "上下分屏";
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

  const wrap = document.createElement("div");
  wrap.className = `pane-split ${node.dir}`;
  const left = document.createElement("div");
  left.className = "pane-slot";
  left.appendChild(renderLayout(node.children[0], opts));
  const right = document.createElement("div");
  right.className = "pane-slot";
  right.appendChild(renderLayout(node.children[1], opts));
  wrap.append(left, right);
  return wrap;
}
