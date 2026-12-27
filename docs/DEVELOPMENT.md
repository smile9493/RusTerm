# RusTerm 开发规范、代码风格与运维手册

> **适用对象**：所有参与 RusTerm 开发的贡献者与 AI 编码代理。
> 本文件是硬性工程约束，与 `AGENTS.md`（协作与安全铁律）、`docs/GPUI_MIGRATION_PLAN.md`（架构路线）、`docs/STYLE.md`（视觉规范）配套使用。冲突时优先级：`AGENTS.md` 安全约束 > `docs/GPUI_MIGRATION_PLAN.md` 架构决策 > 本文件代码风格 > 旧代码习惯。

---

## 1. 代码长度与模块规模硬上限（避免长代码）

「先写着再说」导致 2000 行单文件和 300 行函数，是本项目历史代码（`renderer.ts` 2343 行、`styles.css` 3194 行、`server.rs` 746 行）最主要的技术债。**新写代码（含原生 GPUI 版 `src-gpui/` 与 `crates/`）必须遵守以下上限**，不靠自觉，由 `cargo clippy` 配置、评审与检查脚本共同约束。

| 对象 | 推荐值 | 硬上限 | 超限处理 |
|---|---|---|---|
| 普通 Rust 源文件（非测试、非纯数据表） | ≤ 400 行 | **800 行** | 按职责拆子模块（如 `panels/sftp.rs` 拆 `panels/sftp/mod.rs` + `tree.rs` + `transfer_queue.rs`） |
| Rust 单个函数 / 方法（含闭包主体） | ≤ 40 行 | **100 行** | 提取具名辅助函数；禁止用「注释分段」假装拆分 |
| Rust 单个 `impl` 块 | ≤ 200 行 | **350 行** | 按职责拆多个 `impl` 到同模块子文件（如 `impl SftpState` 的传输逻辑放 `transfer.rs`） |
| `match` 单分支体 | ≤ 15 行 | **30 行** | 超过 15 行就把分支体提取为函数，保持 `match` 一眼看清分派结构 |
| 函数参数个数 | ≤ 5 个 | **7 个**（clippy `too_many_arguments` 默认 7，不开豁免） | 封装成 `*Params` / `*Options` 结构体（避免像旧 `establish` 传 7 个位置参数） |
| TS / 脚本文件（`scripts/`、并存期 `app/` 维护） | ≤ 300 行 | **600 行**（`scripts/`） | 拆出 `lib/` 纯函数模块；`app/` 老文件只减不增 |
| CSS / `theme.json` 规则块 | 单选择器 ≤ 8 条属性 | 单文件 ≤ 1200 行 | 按组件拆文件或收敛为 `theme.json` token |
| 单行宽度 | ≤ 100 字符 | **120 字符** | 换行或把长条件/长文案提取为具名常量；禁止横向滚动才能读完的代码 |

**豁免必须显式、最小化**：
- 单元测试断言、`test_sshd` 协议应答表、内置 `linux-ops` 命令定义等数据密集型代码可超行数，但文件头部必须写 `//! 数据表` 说明，且**不含业务控制流**。
- 严禁写 `#[allow(clippy::too_many_lines)]` 或大范围 `#[allow(...)]` 绕过 lint。确需局部豁免第三方绑定胶水代码时，必须带 `reason = "..."` 写明理由，且一个函数只允许豁免一次。

---

## 2. Rust 代码风格（原生 GPUI 主方向）

### 2.1 工具链与格式化、Lint

- Edition `2024`，workspace `rust-toolchain.toml` 固定 `channel = "1.101.0"`，组件 `rustfmt`、`clippy`。
- 提交前必须在本机执行并通过：
  ```powershell
  cargo fmt --all --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  node scripts/check-repo-hygiene.mjs
  ```
- `Cargo.toml` workspace 统一开启 lint（M0 建根 workspace 时写入）：
  ```toml
  [workspace.lints.rust]
  unsafe_op_in_unsafe_fn = "deny"

  [workspace.lints.clippy]
  all = { level = "warn", priority = -1 }
  too_many_lines = { level = "warn", priority = 0 } # 阈值默认 100 行
  too_many_arguments = "warn"
  unwrap_used = "warn"                               # 库代码与 UI 状态更新中禁止裸 unwrap
  expect_used = "warn"
  ```
- `rustfmt.toml`（M0 创建）固定：`edition = "2024"`, `max_width = 100`, `use_small_heuristics = "Default"`，不自定义花哨排版。

### 2.2 分层与依赖纪律（防止循环依赖与巨石模块）

- **单向依赖图**：`rus-term-core` / `rus-term-terminal` / `rus-term-vault` → `rus-term-view-logic`（纯数据/纯逻辑）→ `src-gpui`（GPUI 视图与状态编排）。**禁止反向依赖**（例如 core 里 `use crate::gpui` 或直接 `cx.notify()`）。
- `rus-term-view-logic`、`rus-term-vault`、`rus-term-core` **绝不依赖 `gpui` 或 `gpui-kit`**。需要与 UI 通信时只返回/发送 Rust 数据类型（`CoreEvent`、枚举、`Arc` 快照）。
- `src-gpui` 里只放：
  - `Render` / `Element` 实现、鼠标键盘事件监听、`div()` 样式编排；
  - 把用户操作转成 `CoreHandle` 调用的薄 glue（单个事件处理器 ≤ 30 行，复杂逻辑下沉到 `rus-term-view-logic`）。
- 不在 UI `render()` 里做同步文件读写、正则全量重编译、网络请求或加密计算：
  - 正则编译一次缓存在 `RegexSet` / `LazyLock`；
  - 配置/历史 JSON 修改走防抖保存（如 300ms 合并写盘），不在每次击键时同步 `fs::write`；
  - `cx.notify()` 只在视图数据真实变化时调用；PTY 输出按帧（≤ 60Hz）合并通知，不每字节触发。

### 2.3 错误处理、日志与安全

- 用 `thiserror` 定义各 crate 自己的错误枚举（如 `CoreError`、`VaultError`、`TerminalError`），UI/应用入口边界用 `anyhow::Result`；**禁止把 `Result<_, String>` 当新 API 的返回类型**（旧 `engine` 里的 `Result<Value, String>` 在抽入 `rus-term-core` 时一并改为强类型错误）。
- 错误链保留上下文（`.context("open pty channel")`），用户可见弹窗给友好中文说明，底层英文/调试细节写进 `tracing` 日志；**日志绝不打印密码、私钥内容、passphrase、token、完整认证协商载荷**（主机指纹 SHA256 可以打）。
- 异步任务（Tokio）里：
  - 不持有 `std::sync::MutexGuard` 跨 `.await`（用 `tokio::sync::Mutex` 或短作用域先取后放）；
  - 不在 async 上下文里做阻塞磁盘大读写（用 `tokio::fs` 或 `spawn_blocking`）；
  - 后台任务必须有取消/退出路径（`CancellationToken` 或 `Drop` 时 close channel），防止连接关闭后僵尸任务继续重试或写日志。
- `unsafe`：非必要不写；只有调用 Windows API（DPAPI、句柄、DPI 等）必须用时，把 `unsafe` 收敛在最小封装函数内并写 SAFETY 注释。

---

## 3. 反冗余与可维护性规则

1. **不提前抽象、不复制粘贴三次**：
   - 第一次直接写具体实现；第二次在相邻位置允许显式重复（保持清晰）；第三次或结构稳定后再提取通用函数/组件。
   - 禁止造「万能 `utils.rs` / `common.rs`」：工具函数必须归属到业务域模块（`history/redact.rs`、`terminal/keys.rs`），公共模块文件 ≤ 150 行且无跨域杂物。
2. **禁止死代码与注释掉的旧实现**：
   - 替换旧逻辑时**直接删除旧代码**，靠 `git diff` 和 Git 历史回溯，绝不留大段 `// 旧写法...` 或 `/* ... */` 块。发现未使用函数/字段当场删掉（Rust `#[allow(dead_code)]` 仅限跨 crate 公共导出确有用的 API，且需注明原因）。
3. **单一事实来源（SSOT）**：
   - 主题颜色、字号、间距只在 `resources/theme.json`（原生）或 `docs/STYLE.md` 对应 token 定义一次，**禁止在组件里散写十六进制颜色魔法数字**（`rgb(0x0067c0)` 散落各处是不允许的；应读主题字段）。
   - 配置项只在 `Settings` struct 定义一次（`serde(default)` 集中默认值函数），不要在读取处各写一套默认值。
4. **不要炫技式抽象**：
   - 能写普通函数就不用宏；三层嵌套闭包能拆成具名函数就拆。
   - 布尔参数超过 2 个（`foo(true, false)` 看不出含义）改用枚举（如 `RiskLevel`、`ConfirmMode`）。
5. **状态单一归属**：
   - 每个会话/标签的状态只在一个 struct 里维护（原生版由会话控制器持有 `SessionState`，UI 只渲染投影），不要同时存在「面板里一份、窗口 struct 一份、channel 里又缓存一份」三处手动同步。跨视图同步通过显式消息事件，不靠定时器盲目全量刷新。
6. **注释写「为什么」，不复述代码**：
   - 公共类型、协议/格式魔数（如 `RT01` 头、`v10` AES-GCM nonce 长度）、安全边界（锁屏清空内存凭据）必须写中文 doc 注释；
   - 显而易见的 `i += 1; // 加一` 之类废话注释不写；TODO 必须带条件或里程碑（如 `// TODO(M3): 接入 Vault 锁屏清理`），不写裸 `// TODO` 永远遗留。

---

## 4. UI 与交互代码规则（原生 GPUI）

- 视觉严格遵循 `docs/STYLE.md` 与 `resources/theme.json`：中性灰分层、1px 细边框、`#0067c0` 强调色、菜单/提示不加投影（只有对话框用遮罩+投影）、中文标题不靠超重字重区分层级。
- 复用组件：按钮、输入框、下拉、tooltip、modal 优先用 `gpui-kit` / `gpui-component` 自带组件（参考 Argus `src-gpui/src/frontend.rs` 的 `gpui_kit::init` 体系）；自定义 `div()` 只用来排版和容器装饰，不手搓第三套按钮状态机。
- 每个面板一个目录/文件（如 `src-gpui/src/panels/sftp/`），面板对外只暴露 `new(cx)`、必要的 `set_*` 更新入口和发出的命令回调，不把内部 DOM 式子元素句柄暴露给 `shell.rs`。
- 弹窗与异步回调：窗口已关闭/会话已断开时回调必须能安全忽略（检查句柄/实体有效性），不 `unwrap`；弹窗遮罩点击或 Esc 关闭时取消未完成的后台提示等待，防止 `oneshot` 挂死。

---

## 5. Git 工作流、提交、合并与推送纪律

### 5.1 基本规则

1. **小步、单一职责 commit**：一个 commit 只做一件事（Conventional Commits 英文标题，如 `docs: add GPUI migration plan and development rules`、`feat(core): extract ssh session manager into core crate`）。
   - 标题 ≤ 72 字符，祈使句、不加句号；一个 commit 改动的主题能用一句话说清楚。不要把「顺手格式化 30 个无关文件」「重构 A」和「加功能 B」混在一个 commit 里。
   - 格式化/大规模 rename 与逻辑改动**分开提交**。
2. **先本地提交、合并与整理，不必频繁 push**：
   - 日常开发与每个里程碑（M0/M1/…）内部，**在本地分支正常 commit，阶段完成或每天收工前在本机确认可编译即可**，不需要每改一点就 push 到公开 GitHub 仓库。
   - 只有当：① 需要同步到另一台机器/备份里程碑；② 提 PR / 合入 `main`；③ 发布 CI 打包时，才 `git push`。
3. **合入 `main` 前把分支整理干净**：
   - 功能分支（如 `feat/gpui-native`）在本地开发过程中可以有零散 WIP commit，但在**推入公开远程分支或发起合并进 `main` 之前**，通过交互式变基/软重置整理成**按逻辑单元组织的少量干净 commit**（或 squash merge 成清晰的阶段性 commit），不要推几十个 `fix`、`fix2`、`wip` 到公开仓库。
   - 合并到 `main` 必须通过 Pull Request 或本地 `--no-ff` 合并（保留清晰的合并节点），禁止把未跑过测试和卫生检查的工作区直接推上 `main`。
4. **禁止改写已公开的 `main` 历史**（`main` 不 `push --force`）；自己的未合并私有特性分支整理后如需覆盖远端特性分支，必须 `--force-with-lease` 且确认该分支没有别人协作。

### 5.2 Commit 前强制检查清单

每次准备 commit 前，执行：

```powershell
node scripts/check-repo-hygiene.mjs --staged   # 检查暂存区内容
git diff --staged --stat                        # 核对改了哪些文件、有没有夹带无关文件
cargo fmt --all --check                         # 改了 Rust 时
cargo clippy --workspace --all-targets -- -D warnings
```

然后用 `git add <明确的文件路径>` 暂存，**禁止无脑 `git add -A` 或 `git add .` 后直接 commit**——这是把本地 `.env`、日志、测试输出、个人配置推进公开仓库的最常见原因。

---

## 6. 开源公开仓库禁入清单（绝对不许提交）

本仓库托管在公开 GitHub（任何人可见，且 Git 历史会永久保留——**一旦提交再删掉文件，秘密仍在历史里，必须作废轮换**）。以下任何内容**不得进入暂存区和 commit**：

### 6.1 凭据与密钥类

- 任何真实私钥文件：`id_rsa`、`id_ed25519`、`id_ecdsa`、`id_dsa`（有无 `.pub`/无扩展名都算；测试临时密钥只能在运行时临时目录生成）、`*.pem`、`*.key`、`*.ppk`、`*.p12`、`*.pfx`、`*_rsa`、`*_ed25519`（非 `.pub`）。
- 真实 `known_hosts`、`authorized_keys`、`ssh_config`（个人真实副本）、`~/.ssh/config` 导出备份。
- 真实口令、API Token、GitHub PAT（`ghp_` / `gho_` / `github_pat_`）、`RUS_TERM_AUTH_TOKEN` 真实值、`.env` / `.env.*`（只允许提交 `.env.example`，里面只能放占位符）。
- 本机应用真实数据文件：`connections.json`（含内网主机）、`credentials.json`、`workspace.json`、`settings.json`、`command-history.json`、`Local State`（Chromium DPAPI 密钥）、`*vault*.json`（除测试用合成假数据 fixture，文件头需注释 `synthetic`）、`rusterm-backup-*.json`。
- **测试 fixture 规则**：测试需要的密码/私钥/主机一律在测试运行时生成临时密钥对，或硬编码明显虚构的值（如 `example.invalid`、`user@example.invalid`、密码 `"test-pass-123"` 且注明 `synthetic`）。

### 6.2 个人环境、内网与本地路径信息

- **个人绝对路径**：带具体本机用户名的家目录路径、或本机磁盘上代码根目录的绝对路径。
  - 文档里写相对仓库根的路径（`docs/STYLE.md`）或环境变量占位（`$ARGUS_DIR` / `<Argus checkout>`）。
  - 代码里通过 `env!("CARGO_MANIFEST_DIR")`、`dirs` crate、`%APPDATA%`、`std::env::temp_dir()` 等运行时推导，不写死盘符。
- **私人内网拓扑**：真实内网 RFC1918 私有地址（`192.168.*` / `10.*` / `172.16-31.*`）、内网主机名、堡垒机真实账号与地址、真实私钥文件名。
  - 示例 IP 用 RFC 5737 文档保留段（`192.0.2.1`、`198.51.100.1`、`203.0.113.10`）或 `127.0.0.1` / `example.invalid`。
  - 远程构建机连接参数只从环境变量读：`RTERM_BUILD_HOST`（未设置时报错提示用户配置，不给真实内网默认值）、`RTERM_SSH_KEY`（默认 `$HOME/.ssh/id_ed25519` 通用名）、`RTERM_BUILD_DIR`（默认 `~/work/RusTerm`）。
  - `AGENTS.md` 可保留「本机环境专有运维备注」？——**不可以**。本仓库是公开仓库，`AGENTS.md` 本身也会进公开 GitHub。所有本机私有的服务器地址/密钥名应写在**本机私有、不入库的 `AGENTS.local.md`（加入 `.gitignore`）**里，公开的 `AGENTS.md` 只写「见 `AGENTS.local.md` 或环境变量 `RTERM_BUILD_HOST`」。

### 6.3 编译产物、缓存与大二进制

- `target/`、`dist/`、`app/dist/`、`app/release/`、`node_modules/`、`.e2e-artifacts/`、`*.exe`、`*.dll`、`*.pdb`、`*.lib`、`*.AppImage`、`*.deb`、`*.zip`（发布包只上传 GitHub Release 附件，**绝不提交进 Git**）。
- 唯一例外：
  - `app/build/icon.ico` / `icon.png` 等必要的应用图标资源（单个 < 200 KB）；
  - 若日后启用交叉编译方案才需要的预编译着色器（路线 B 本机构建则不需要，不预存 `.cso`）；
  - `vendor/` 中纯源码（GPUI vendor 三件套全是 `.rs` / `.hlsl` / 文本资源，已核实不含二进制）。

---

## 7. 本地开发环境运维手册

### 7.1 工具链安装与升级（Windows 本机）

- **Rust**：`rustup toolchain install 1.101.0-x86_64-pc-windows-msvc --component rustfmt,clippy`。不要手动去改 `%USERPROFILE%\.cargo\config.toml` 写死本机代理/镜像后忘记（公开仓库不提交 `.cargo/config.toml` 个人路径；如项目需统一镜像配置，提交到仓库共享 `.cargo/config.toml` 前确认不含 token 与个人路径）。
- **MSVC**：VS 2022 Build Tools（VCTools + Win11 SDK），安装脚本 `scripts/setup-msvc.ps1`（M0 提供）。
- **本机私有配置（不入库）**：
  - `AGENTS.local.md`：记录本机 Argus 源码路径、旧远程构建机 IP/密钥路径、本机代理设置等，已列入 `.gitignore`。
  - 环境变量：
    - `RTERM_SSH_KEY`：可选，本机测试用 SSH 私钥路径（默认测试都用自包含 `test_sshd` 临时密钥，无需此变量）；
    - `RTERM_BUILD_HOST` / `RTERM_BUILD_DIR`：可选旧远程构建机参数；
    - `RUS_TERM_DATA_DIR`：原生版数据目录覆盖，开发调试建议指向 `%LOCALAPPDATA%\RusTermDev`，避免污染正式数据 `%APPDATA%\RusTerm`。

### 7.2 测试与隔离纪律

- 测试用的 SSH 服务一律用 `rus-term-core` 的自包含 `test_sshd`（随机监听 `127.0.0.1` 端口、临时 RSA/ed25519 密钥、临时 known_hosts），**禁止修改真实 `~/.ssh/authorized_keys`、禁止默认连接任何局域网真实机器**。确需连真实机器做手动验收时，只能显式传环境变量 `RUS_TERM_TEST_HOST` 运行一次性命令，不写入测试源码默认值。
- E2E 跑完必须清理临时进程（`test_sshd`、Electron、原生 `rus-term.exe`）和临时目录；`scripts/check-repo-hygiene.mjs` 之外可用 `git status --ignored` 检查没有产生非预期新文件。

### 7.3 仓库定期维护

- 每月或每个里程碑检查一次：`git status --ignored` 确认未跟踪文件都在预期内；`git ls-files -s | findstr /R "\.exe \.dll \.pdb \.bin"` 确认没有二进制混入。
- 如果误把秘密提交进本地 commit（尚未 push）：**立即用 `git reset` / `git restore --staged` 撤回并改写该本地 commit**，不要 push。
- 如果误 push 了秘密到公开远程：**先当作已泄露处理——立即在对应服务吊销/轮换该密码或密钥**，再清理 Git 历史并强推；只删文件不改密码是无效的。
