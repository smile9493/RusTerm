# RusTerm

基于 [russh](https://github.com/Eugeny/russh)（Rust SSH 内核）+ TypeScript 前端的桌面 SSH 终端。

## 架构

```
┌──────────────────┐   WebSocket 127.0.0.1    ┌──────────────┐   SSH    ┌──────────┐
│ Electron / TS    │ ◀──────────────────────▶ │  Rust 引擎    │ ◀──────▶ │ 远端主机  │
│ (xterm.js 渲染)  │  JSON-RPC + 二进制帧      │  (russh)     │          │          │
└──────────────────┘                          └──────────────┘          └──────────┘
```

- `engine/`：Rust 引擎，russh 负责 SSH 握手/认证/通道/PTY，以本地 WebSocket 暴露给前端
- `app/`：Electron + TypeScript + xterm.js，负责终端渲染与交互；主进程拉起引擎子进程
- 内核：Eugeny/russh v0.67.1（commit `44cdd087752f990b02e32ed6558c39050d3bc715`）

## 开发环境

本机（Windows）**不安装 Rust**；Rust 编译全部在局域网构建机 `192.168.2.227`（Debian 13）完成，编译中间产物只留在构建机上。

构建机已就绪：

| 项 | 值 |
|---|---|
| 系统 | Debian 13 (trixie) x86_64，8 核 / 7.8G 内存 / 206G 空闲 |
| Rust | rustup，1.91.0（russh 固定）+ stable |
| 系统依赖 | build-essential、cmake、pkg-config |
| crates 镜像 | rsproxy.cn |
| 内核源码 | `/root/work/russh` |
| 访问 | `ssh -i ~/.ssh/rterm_1panel root@192.168.2.227` |

## 构建流程

```bash
# 引擎：一条命令同步 + 编译（构建机执行 cargo build --release）
scripts/build-engine.sh

# 前端：本地构建（纯 JS/TS，不需要 Rust）
cd app && npm install && npm run build && npm start
```

改前端时可以不依赖本机的 Windows 引擎：`scripts/remote-engine.sh` 会在构建机启动 Linux 引擎并建 SSH 隧道，然后 `cd app && RUS_TERM_ENGINE_PORT=<脚本打印的端口> npm start` 附加上去（注意 known_hosts 与 `privateKeyPath` 按构建机的路径解析）。

手动方式：

```bash
# 1. 本机提交并推送
git push origin main

# 2. 构建机上拉取并编译（长任务用 nohup）
ssh -i ~/.ssh/rterm_1panel root@192.168.2.227 \
  'cd /root/work/RusTerm && git pull && cd engine && cargo build --release'

# 3. 拉回产物
scp -i ~/.ssh/rterm_1panel root@192.168.2.227:/root/work/RusTerm/engine/target/release/rus-term-engine ./dist/
```

未推送的改动可直接 tar + scp 上传到 `/root/work/`。

## 文档

- [AGENTS.md](AGENTS.md)：协作规则、构建机信息、约定
- [docs/PLAN.md](docs/PLAN.md)：分阶段规划
- [docs/STYLE.md](docs/STYLE.md)：界面风格参考（提取自 Argus 应用视觉体系）

## 状态

- [x] 仓库初始化、构建机就绪、russh 编译验证通过
- [x] Phase 0：工程骨架（engine 骨架 + WebSocket 冒烟通过；app 最小窗口可启动；PROTOCOL v0；远程构建脚本）
- [x] Phase 1：引擎核心（session.open/write/resize/close、密码+密钥认证、主机密钥确认、二进制帧、退出事件；E2E 测试通过）
- [x] Phase 2：Electron 前端接线（连接表单、标签页、终端输入输出、resize、hostkey 弹窗、safeStorage 凭据）；界面已按 Argus 风格重做
- [ ] Phase 3：体验增强
- [ ] Phase 4：打包发布
