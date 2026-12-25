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

# UI E2E（需可运行的引擎、本机或指定 SSH，以及图形显示）
# Linux 云主机可本地 cargo build 引擎；Windows 开发机仍不跑 cargo
node scripts/e2e-ui.cjs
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

## 安装（0.2.0）

Windows 开发机不编译 Rust。先把构建机产出的引擎放到 `dist/rus-term-engine.exe`，再打包：

```powershell
# 构建机交叉编译后拉回
scp -i ~/.ssh/rterm_1panel root@192.168.2.227:/root/work/RusTerm/engine/target/x86_64-pc-windows-msvc/release/rus-term-engine.exe dist/

# 本机打包（需已 npm install）
powershell -File scripts/pack-win.ps1
```

产物在 `app/release/`：

- `RusTerm-Setup-0.2.0.exe`：NSIS 安装包（按用户安装，开始菜单快捷方式）
- `RusTerm-0.2.0-portable.exe`：便携版，单文件直接运行

两者都会从 `resources/rus-term-engine.exe` 拉起引擎。当前安装包**未签名**，Windows SmartScreen 可能提示「Windows 已保护你的电脑」，选「更多信息」→「仍要运行」即可。

## 0.2.0 发布说明

- 安装：NSIS 按用户安装，或直接运行便携版。
- 未签名：SmartScreen 可能拦截，需手动允许。
- 引擎自愈：引擎进程退出后窗口保留，各窗格按原连接重新登录；旧 SSH 会话不会续上。
- 工作区恢复会保留：上次的标签、布局（当前为一标签一窗格）、活动标签。已保存连接会用保管库凭据重新登录。
- 工作区恢复不会保留：终端回滚内容、未保存密码连接的口令（恢复为断开，需点「重新连接」）、端口转发 / 隧道。

## 状态

- [x] 仓库初始化、构建机就绪、russh 编译验证通过
- [x] Phase 0：工程骨架（engine 骨架 + WebSocket 冒烟通过；app 最小窗口可启动；PROTOCOL v0；远程构建脚本）
- [x] Phase 1：引擎核心（session.open/write/resize/close、密码+密钥认证、主机密钥确认、二进制帧、退出事件；E2E 测试通过）
- [x] Phase 2：Electron 前端接线（连接表单、标签页、终端输入输出、resize、hostkey 弹窗、safeStorage 凭据）；界面已按 Argus 风格重做
- [ ] Phase 3：体验增强（主题切换、终端搜索、分屏、快捷命令、SFTP；会话恢复已在 Phase 4 落地）
- [x] Phase 4：可安装、可恢复（NSIS / 便携版、引擎自愈、工作区还原；0.2.0）
