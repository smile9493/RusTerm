# 引擎 E2E 测试

覆盖：

| 脚本 | 内容 |
|---|---|
| `test_hostkey.py` | known_hosts 持久化：A 记住后写回 1 条正确条目 → B 再连免确认 → C 密钥变更时删除旧行只留新条目（含 C2 再连免确认）→ D `remember=false` 不写入 → E **哈希形式（`|1|…`）旧条目**在变更时也删净，再连免确认 |
| `test_phase1.py` | 握手令牌鉴权（无/错令牌 401）、公钥认证、二进制输入输出帧（0x01/0x02）、resize、退出码、错误码（-32000/-32602）、异常二进制帧容错、stdin EOF 自动退出；设置 `TEST_SSH_PW` 时额外测口令认证 |

## 运行方式

**从 Windows 本机一键跑**（自动编译、同步测试、在构建机上执行）：

```bash
scripts/test-engine.sh
# 需要额外测口令认证时（口令只进环境变量，不写盘）：
TEST_SSH_PW='<root口令>' bash scripts/test-engine.sh
```

**在 Linux 测试机上直接跑**（前提：`127.0.0.1:22` 有 sshd，且当前用户可用密钥登录）：

```bash
python3 tests/e2e/test_hostkey.py <engine 二进制路径>
python3 tests/e2e/test_phase1.py <engine 二进制路径>
# 或
tests/e2e/run.sh <engine 二进制路径>
```

## 测试对环境的改动（都会还原）

- 临时生成 `~/.ssh/rterm_e2e_key` 公钥并加入 `authorized_keys`：**退出时精确删除自己那一行**，临时密钥文件也会被删除；已有的 authorized_keys 条目一律不动。
- 持久化测试会改动 `~/.ssh/known_hosts` 中 127.0.0.1 的条目：**开始前备份到 `.rterm-e2e.bak`，结束时恢复**。
