"""Linux 真实 tmux 冒烟（Phase 7）：在临时 sshd 环境下验证引擎 session.exec 探测 list-sessions + PTY 二次 attach。

用法：python3 tests/e2e/test_tmux_smoke.py <engine_bin>
无 tmux 或无法启动临时 sshd（root 环境通常可启）时给出明确跳过说明并以 0 退出。
"""
import os
import shutil
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ws_client import Client, start_engine  # noqa: E402
from sshd_fixture import temporary_sshd  # noqa: E402


def channel_text(c):
    chunks = []
    for k, buf in c.bins.items():
        chunks.append(bytes(buf).decode("utf-8", errors="replace"))
        del c.bins[k]
    return "".join(chunks)


def main():
    bin_path = sys.argv[1]
    if not shutil.which("tmux"):
        print("SKIP: 本机未安装 tmux，跳过真实 tmux 冒烟")
        return

    seq = 1000

    def rpc(c, method, params, on_event=None):
        nonlocal seq
        seq += 1
        c.send_req(seq, method, params)
        return c.response(seq, timeout=30, on_event=on_event)

    with temporary_sshd() as sshd:
        tmux_tmpdir = tempfile.mkdtemp(prefix="rterm-tmux-sock-")
        os.chmod(tmux_tmpdir, 0o700)
        user = sshd["user"]
        key_path = sshd["key_path"]
        s_port = sshd["port"]
        session_name = f"rterm-e2e-{os.getpid()}"
        env_prefix = f"TMUX_TMPDIR={tmux_tmpdir}"
        proc, port, token = start_engine(bin_path)
        try:
            c = Client(port, token)
            hk = c.auto_hostkey(True, remember=False)

            # 先用本地命令预建会话（临时 socket 目录隔离，绝不影响真实用户的 tmux）
            subprocess_env = dict(os.environ, TMUX_TMPDIR=tmux_tmpdir)
            import subprocess

            subprocess.run(["tmux", "new-session", "-d", "-s", session_name], env=subprocess_env, check=True)

            r = rpc(c, "session.open", {
                "id": "tmux-s1", "host": sshd["host"], "port": s_port, "username": user,
                "auth": {"type": "key", "privateKeyPath": key_path}, "cols": 100, "rows": 30,
            }, on_event=hk)
            assert "result" in r, r
            open_res1 = r

            r = rpc(c, "session.exec", {
                "id": "tmux-s1",
                "command": f"{env_prefix} command -v tmux && {env_prefix} tmux list-sessions -F '#{{session_name}} #{{session_windows}} #{{session_attached}}'",
                "timeoutSecs": 10,
            }, on_event=hk)
            assert r["result"]["code"] == 0, r
            assert session_name in r["result"]["stdout"], r
            print(f"OK session.exec 探测真实 tmux 成功，list-sessions 包含 {session_name}")

            # 1) 第一次 PTY 打开并真正进入 tmux（断言 PTY 输出含 alternate-screen / 状态栏），关闭后重开二次 attach 接回
            ch1 = open_res1["result"].get("channel") or open_res1["result"].get("ch")
            assert isinstance(ch1, int), f"session.open 未返回有效 channel: {r}"
            assert c.pump_until(lambda cl: cl.bins.get(ch1) is not None, 8.0, hk), "首个 PTY 未收到 shell 输出"
            c.bins.pop(ch1, None)
            rpc(c, "session.write", {"id": "tmux-s1", "data": f"export TMUX_TMPDIR={tmux_tmpdir}; tmux attach-session -t {session_name}\r"}, on_event=hk)
            assert c.pump_until(
                lambda cl: b"\x1b[?1049h" in cl.bins.get(ch1, b"") or b"rusterm" in cl.bins.get(ch1, b"").lower(),
                10.0, hk,
            ), f"首次 attach 后 PTY 未进入 tmux 界面: {bytes(c.bins.get(ch1, b''))[-200:]!r}"
            rpc(c, "session.close", {"id": "tmux-s1"}, on_event=hk)
            c.pump_until(
                lambda cl: any(e.get("event") == "session.exit" and e.get("data", {}).get("id") == "tmux-s1" for e in cl.events),
                8.0, hk,
            )

            r = rpc(c, "session.open", {
                "id": "tmux-s2", "host": sshd["host"], "port": s_port, "username": user,
                "auth": {"type": "key", "privateKeyPath": key_path}, "cols": 100, "rows": 30,
            }, on_event=hk)
            assert "result" in r, r
            ch2 = r["result"]["channel"]
            assert c.pump_until(lambda cl: cl.bins.get(ch2) is not None, 8.0, hk), "第二个 PTY 未收到 shell 输出"
            c.bins.pop(ch2, None)
            rpc(c, "session.write", {"id": "tmux-s2", "data": f"export TMUX_TMPDIR={tmux_tmpdir}; tmux attach-session -t {session_name}\r"}, on_event=hk)
            assert c.pump_until(lambda cl: b"\x1b[?1049h" in cl.bins.get(ch2, b""), 12.0, hk), (
                f"二次 attach 后 PTY 未收到 tmux 终端序列: {bytes(c.bins.get(ch2, b''))[-200:]!r}"
            )
            deadline = time.time() + 12
            seen = False
            while time.time() < deadline:
                time.sleep(0.3)
                ls = rpc(c, "session.exec", {
                    "id": "tmux-s2",
                    "command": f"{env_prefix} tmux list-sessions -F '#{{session_name}} #{{session_attached}}'",
                    "timeoutSecs": 8,
                }, on_event=hk)
                for line in ls["result"].get("stdout", "").splitlines():
                    parts = line.split()
                    if len(parts) == 2 and parts[0] == session_name and int(parts[1]) >= 1:
                        seen = True
                        break
                if seen:
                    break
            assert seen, "二次 PTY attach-session 后 list-sessions 未显示 attached>=1"
            rpc(c, "session.exec", {
                "id": "tmux-s2", "command": f"{env_prefix} tmux set-option -t {session_name} mouse on", "timeoutSecs": 8,
            }, on_event=hk)
            gv = rpc(c, "session.exec", {
                "id": "tmux-s2", "command": f"{env_prefix} tmux show-options -t {session_name} mouse", "timeoutSecs": 8,
            }, on_event=hk)
            assert "mouse on" in gv["result"].get("stdout", ""), gv
            print("OK 关闭 PTY 后重新 attach-session 接回 + set-option mouse on 生效")

            rpc(c, "session.close", {"id": "tmux-s2"}, on_event=hk)
            c.close()
            subprocess.run(["tmux", "kill-session", "-t", session_name], env=subprocess_env, check=False)
            print("ALL REAL TMUX SMOKE PASSED")
        finally:
            proc.kill()
            shutil.rmtree(tmux_tmpdir, ignore_errors=True)


if __name__ == "__main__":
    main()
