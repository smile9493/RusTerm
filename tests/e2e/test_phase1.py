"""Phase 1 引擎回归测试：鉴权、口令/公钥认证、PTY、二进制输入输出、resize、退出、错误。

用法：python3 test_phase1.py <engine_bin>
前提：Linux 本机 127.0.0.1:22 有 sshd；测试账号默认 root（可用 TEST_USER 覆盖）。
测试用临时密钥临时授权，结束后精确删除自己那条 authorized_keys 行。
"""
import os
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ws_client import Client, WS, start_engine  # noqa: E402
from sshd_fixture import temporary_sshd  # noqa: E402

HOST = "127.0.0.1"


def run_open(c, seq, id_, auth, on_event=None, timeout=25, port=22, user="root"):
    c.send_req(seq, "session.open", {
        "id": id_, "host": HOST, "port": port,
        "username": user,
        "auth": auth, "cols": 80, "rows": 24,
    })
    return c.response(seq, timeout=timeout, on_event=on_event)


def main():
    bin_path = sys.argv[1]
    with temporary_sshd() as sshd:
        key_path = sshd["key_path"]
        s_port, s_user = sshd["port"], sshd["user"]
        proc, port, token = start_engine(bin_path, env_extra={"HOME": sshd["home"]})
        try:
            for bad in (None, "wrong-token"):
                try:
                    WS(port, bad)
                    raise AssertionError(f"unauthorized handshake accepted: {bad}")
                except ConnectionError as err:
                    assert "401" in str(err), err
            print("OK 鉴权：无令牌/错令牌均返回 401")

            c = Client(port, token)
            c.send_req(1, "engine.ping", {})
            assert c.response(1)["result"]["protocol"] == 1
            print("OK ping")

            hk = c.auto_hostkey(True, remember=False)

            pw = os.environ.get("TEST_SSH_PW")
            if pw:
                r = run_open(c, 2, "pw", {"type": "password", "password": pw}, hk, port=s_port, user=s_user)
                assert "result" in r, r
                print("OK 口令认证打开会话:", r["result"])
                c.send_req(3, "session.close", {"id": "pw"})
                c.response(3, on_event=hk)
                c.pump_until(
                    lambda cl: any(e["event"] == "session.exit" and e["data"]["id"] == "pw" for e in cl.events),
                    10, hk)

            r = run_open(c, 10, "k1", {"type": "key", "privateKeyPath": key_path}, hk, port=s_port, user=s_user)
            assert "result" in r, r
            ch = r["result"]["channel"]
            print("OK 公钥认证打开会话:", r["result"])

            marker = "RTERM_E2E_" + str(int(time.time()))
            c.bins.pop(ch, None)
            c.send_stdin_binary(ch, f"echo {marker}\n".encode())
            assert c.pump_until(lambda cl: marker.encode() in cl.bins.get(ch, b""), 15, hk), \
                f"未收到远端输出: {bytes(c.bins.get(ch, b''))[:200]}"
            print(f"OK 二进制输入帧(0x01) → 远端输出帧(0x02) 收到回显（通道 {ch}）")

            c.bins.pop(ch, None)
            c.send_req(11, "session.resize", {"id": "k1", "cols": 121, "rows": 41})
            assert "result" in c.response(11, on_event=hk)
            c.send_stdin_binary(ch, b"stty size\n")
            assert c.pump_until(lambda cl: b"41 121" in cl.bins.get(ch, b""), 15, hk), \
                bytes(c.bins.get(ch, b""))
            print("OK resize 生效（stty size = 41 121）")

            c.clear_events()
            c.send_stdin_binary(ch, b"exit\n")
            assert c.pump_until(
                lambda cl: any(e["event"] == "session.exit" and e["data"]["id"] == "k1" for e in cl.events),
                15, hk)
            assert [e for e in c.events if e["event"] == "session.exit"][-1]["data"]["code"] == 0
            print("OK session.exit code=0")

            r = run_open(c, 20, "bad", {"type": "key", "privateKeyPath": "/nonexistent-key"}, hk, port=s_port, user=s_user)
            assert "error" in r and r["error"]["code"] == -32000, r
            print("OK 失败认证返回 -32000")

            c.send_req(21, "session.write", {"id": "nope", "data": "x"})
            r = c.response(21)
            assert "error" in r and r["error"]["code"] == -32602, r
            print("OK 未知会话返回 -32602")

            c.ws.send_binary(b"abc")
            c.ws.send_binary(bytes([0x99]) + int(ch).to_bytes(4, "big") + b"x")
            c.send_req(22, "engine.ping", {})
            assert c.response(22)["result"]["protocol"] == 1
            print("OK 异常二进制帧被忽略，连接保持健康")

            c.close()
            print("ALL PHASE1 TESTS PASSED")
        finally:
            if proc.stdin:
                proc.stdin.close()
            try:
                proc.wait(timeout=5)
                print("OK 引擎收到 stdin EOF 自动退出")
            except subprocess.TimeoutExpired:
                proc.kill()
                raise AssertionError("引擎未在 stdin EOF 后退出")


if __name__ == "__main__":
    main()
