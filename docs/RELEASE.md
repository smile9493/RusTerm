# RusTerm 发布检查清单

适用于 Windows（NSIS + portable）与 Linux（AppImage + deb）正式版本发布。桌面版本号与 tag 对应（如 `0.5.0` ↔ `v0.5.0`），`PROTOCOL_VERSION` 非协议变更不升。

## 1. 发布前文档与版本

- [ ] `app/package.json` `version` 与计划 tag 一致；`app/package-lock.json` 同步。
- [ ] `README.md`（安装包名与发布说明）、`docs/PLAN.md`（当前版本表头、里程碑状态、验收记录）、`AGENTS.md`（当前状态）一致。
- [ ] 明确写入边界：安装包未代码签名、更新需手动下载安装、B1 生命周期（tmux 接回现场而非 B2 引擎续接）。

## 2. CI 与产物一致性

- [ ] 工作区干净，`main` 已推送到 `origin`。
- [ ] tag 目标 commit 对应的 GitHub Actions run（`ubuntu-latest` + `windows-latest`）均为 `success`。
- [ ] 4 个安装包必须取自 **该 tag 同一 commit 的 CI artifact**（不混用本地旧包或其它 commit 产物）：
  - `RusTerm-Setup-<version>.exe`
  - `RusTerm-<version>-portable.exe`
  - `RusTerm-<version>-x86_64.AppImage`
  - `rus-term-app_<version>_amd64.deb`
- [ ] 记录 4 个文件的精确字节数与 SHA256，写入发布说明或 `docs/PLAN.md` 发布记录。

## 3. 发布前打包冒烟（用将要上传的包）

- [ ] Windows `win-unpacked` 或便携版通过 `runPackagedSmoke`（`RUS_TERM_E2E_SKIP_DEV=1`），确认引擎进程路径为同目录 `resources/rus-term-engine.exe`。
- [ ] Linux 包在 CI 中已通过 `resources/rus-term-engine` 存在性与无头拉起检查。

## 4. Tag 与 GitHub Release

- [ ] 在已验证 CI 绿的 commit 上创建 annotated tag（`git tag -a v<version> -m "v<version>"`）并推送，核对 tag 解引用 commit 与 CI commit 一致。
- [ ] 创建 GitHub Release：`draft=false`、`prerelease=false`、`make_latest=true`，正文写明功能亮点、评审修复、未签名提示、B1 边界与 4 个产物名。
- [ ] Release 附件恰好 4 个且全部 `state=uploaded`、大小与本地一致。

## 5. 检查更新链路验收

- [ ] 匿名请求（无 token）`GET https://api.github.com/repos/smile9493/RusTerm/releases/latest` 返回 HTTP 200，`tag_name` 为 `v<version>`，含 4 个 `browser_download_url`。
- [ ] 已打包 `0.5.0` 客户端执行 `checkUpdates()`：`ok: true`、`hasUpdate: false`、`latest: "v<version>"`；设置页显示「当前已是最新版本 (0.5.0)」。
- [ ] 真实 `0.4.0` 打包客户端（或等效 `app.getVersion() = 0.4.0` 打包态）执行 `checkUpdates()`：`ok: true`、`hasUpdate: true`、`latest: "v0.5.0"`；弹出「发现新版本」对话框，点击「查看 Release」打开 `https://github.com/smile9493/RusTerm/releases/tag/v0.5.0`。
- [ ] `scripts/e2e-ui.cjs` 的 `checkUpdates` 断言已收紧：`ok === true` 时校验 `latest` semver 与结构，网络失败/403 明确打印警告日志不冒充成功。

## 6. 收尾

- [ ] 把 CI run、Release URL、4 个附件大小与 SHA256、检查更新实测输出写回 `docs/PLAN.md` 发布记录节。
- [ ] 已发布 tag 默认不移动；仅收紧测试断言等后续改动以独立 `test(...)` / `docs(...)` 提交落在 `main`。
