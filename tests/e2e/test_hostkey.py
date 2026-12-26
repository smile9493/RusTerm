"""主机密钥持久化测试：记住 → 免确认 → 变更替换旧条目 → 不记住则不写入。

用法：python3 test_hostkey.py <engine_bin>
前提：Linux 本机 127.0.0.1:22 有 sshd；脚本临时改动 ~/.ssh/known_hosts 并备份还原。
"""
import base64
import hashlib
import hmac
import os
import shutil
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ws_client import Client, TemporaryAuthorizedKey, start_engine  # noqa: E402
from sshd_fixture import temporary_sshd  # noqa: E402

HOST = "127.0.0.1"


class KnownHosts:
    def __init__(self):
        self.path = os.path.expanduser("~/.ssh/known_hosts")
        os.makedirs(os.path.dirname(self.path), exist_ok=True)
        self.backup = self.path + ".rterm-e2e.bak"
        if os.path.exists(self.path):
            shutil.copy2(self.path, self.backup)
        else:
            open(self.path, "w").close()

    def _lines(self):
        return open(self.path).read().splitlines()

    def host_lines(self):
        out = []
        for line in self._lines():
            f = line.split()
            if len(f) >= 3 and f[0] in (HOST, f"[{HOST}]:22"):
                out.append(line)
        return out

    def remove_host(self):
        keep = [
            l for l in self._lines()
            if not (l.split() and l.split()[0] in (HOST, f"[{HOST}]:22"))
        ]
        open(self.path, "w").write("\n".join(keep) + ("\n" if keep else ""))

    def append_fake_entry(self, fake_pub):
        with open(self.path, "a") as f:
            f.write(f"{HOST} {fake_pub}\n")

    def append_hashed_fake_entry(self, fake_pub):
        salt = os.urandom(20)
        digest = hmac.new(salt, HOST.encode(), hashlib.sha1).digest()
        hashed = f"|1|{base64.b64encode(salt).decode()}|{base64.b64encode(digest).decode()}"
        with open(self.path, "a") as f:
            f.write(f"{hashed} {fake_pub}\n")
        return hashed

    def real_keyscan(self):
        out = subprocess.run(
            ["ssh-keyscan", "-t", "ed25519", HOST],
            capture_output=True, text=True, timeout=10, check=True,
        ).stdout
        for line in out.splitlines():
            if line and not line.startswith("#"):
                return line.split(None, 2)[2]
        raise RuntimeError("ssh-keyscan 无结果")

    def restore(self):
        if os.path.exists(self.backup):
            shutil.move(self.backup, self.path)
        else:
            os.remove(self.path)


def open_and_close(c, seq, id_, key_path, remember, port=22, user="root"):
    st = {"hk": None}

    def on_event(evt):
        if evt["event"] == "hostkey.verify":
            st["hk"] = evt["data"]
            c.send_req(f"hk-{seq}", "hostkey.respond", {
                "id": evt["data"]["id"], "accept": True, "remember": remember,
            })

    c.send_req(seq, "session.open", {
        "id": id_, "host": HOST, "port": port,
        "username": user,
        "auth": {"type": "key", "privateKeyPath": key_path},
        "cols": 80, "rows": 24,
    })
    r = c.response(seq, timeout=25, on_event=on_event)
    assert "result" in r, r
    c.send_req(seq + 500, "session.close", {"id": id_})
    c.response(seq + 500, on_event=on_event)
    return st


def main():
    with temporary_sshd() as sshd:
        key_path = sshd["key_path"]
        s_port, s_user = sshd["port"], sshd["user"]
        fake_key_path = os.path.join(sshd["home"], "fake_ed25519")
        subprocess.run(["ssh-keygen", "-t", "ed25519", "-N", "", "-q", "-f", fake_key_path], check=True, stdin=subprocess.DEVNULL)
        fake_pub = open(fake_key_path + ".pub").read().strip()
        key = type("K", (), {"pub": fake_pub})()

        class SshdKnownHosts(KnownHosts):
            def __init__(self):
                super().__init__()
                self.port = s_port

            def host_lines(self):
                tag = f"[{HOST}]:{self.port}" if self.port != 22 else HOST
                return [
                    l for l in self._lines()
                    if l.split() and (l.split()[0] == tag or self._hashed_matches(l.split()[0], tag))
                ]

            @staticmethod
            def _hashed_matches(field, tag):
                if not field.startswith("|1|"):
                    return False
                try:
                    salt_b64, hash_b64 = field[3:].split("|", 1)
                    salt = base64.b64decode(salt_b64)
                    expected = base64.b64encode(
                        hmac.new(salt, tag.encode(), hashlib.sha1).digest()
                    ).decode()
                    return hmac.compare_digest(expected, hash_b64)
                except Exception:
                    return False

            def remove_host(self):
                tag = f"[{HOST}]:{self.port}" if self.port != 22 else HOST
                keep = [
                    l for l in self._lines()
                    if not (l.split() and (l.split()[0] == tag or self._hashed_matches(l.split()[0], tag)))
                ]
                open(self.path, "w").write("\n".join(keep) + ("\n" if keep else ""))

            def append_hashed_fake_entry(self, fake_pub):
                tag = f"[{HOST}]:{self.port}" if self.port != 22 else HOST
                salt = os.urandom(20)
                digest = hmac.new(salt, tag.encode(), hashlib.sha1).digest()
                hashed = f"|1|{base64.b64encode(salt).decode()}|{base64.b64encode(digest).decode()}"
                with open(self.path, "a") as f:
                    f.write(f"{hashed} {fake_pub}\n")
                return hashed

            def append_fake_entry(self, fake_pub):
                tag = f"[{HOST}]:{self.port}" if self.port != 22 else HOST
                with open(self.path, "a") as f:
                    f.write(f"{tag} {fake_pub}\n")

            def real_keyscan(self):
                out = subprocess.run(
                    ["ssh-keyscan", "-p", str(self.port), "-t", "ed25519", HOST],
                    capture_output=True, text=True, timeout=10, check=True,
                ).stdout
                for line in out.splitlines():
                    if line and not line.startswith("#"):
                        return line.split(None, 2)[2]
                raise RuntimeError("ssh-keyscan 无结果")

        old_home = os.environ.get("HOME")
        os.environ["HOME"] = sshd["home"]
        kh = SshdKnownHosts()
        proc, port, token = start_engine(sys.argv[1], env_extra={"HOME": sshd["home"]})
        try:
            c = Client(port, token)
            c.send_req(1, "engine.ping", {})
            assert c.response(1)["result"]["protocol"] == 1

            kh.remove_host()
            st = open_and_close(c, 10, "A", key_path, True, s_port, s_user)
            assert st["hk"] is not None and st["hk"]["changed"] is False, st
            hl = kh.host_lines()
            assert len(hl) == 1 and hl[0].split(None, 2)[2] == kh.real_keyscan(), f"写入不符: {hl}"
            print("OK A 未知主机选择记住 → 写入 1 条正确条目")

            st = open_and_close(c, 20, "B", key_path, True, s_port, s_user)
            assert st["hk"] is None, f"不该再弹确认: {st['hk']}"
            print("OK B 第二次连接不再弹确认")

            kh.append_fake_entry(key.pub)
            assert len(kh.host_lines()) == 2
            st = open_and_close(c, 30, "C", key_path, True, s_port, s_user)
            assert st["hk"] is not None and st["hk"]["changed"] is True, st
            hl = kh.host_lines()
            assert len(hl) == 1 and hl[0].split(None, 2)[2] == kh.real_keyscan(), f"替换失败: {hl}"
            print("OK C 密钥变更选择记住 → 删除旧行、只保留 1 条正确条目")

            st = open_and_close(c, 35, "C2", key_path, True, s_port, s_user)
            assert st["hk"] is None, "替换后仍触发确认"
            print("OK C2 变更记住后再连免确认")

            kh.remove_host()
            st = open_and_close(c, 40, "D", key_path, False, s_port, s_user)
            assert st["hk"] is not None and kh.host_lines() == [], f"不该写入: {kh.host_lines()}"
            print("OK D 不记住 → known_hosts 未被写入")

            # E) 哈希形式的旧条目（|1|...）在密钥变更时也要被删掉
            kh.remove_host()
            hashed = kh.append_hashed_fake_entry(key.pub)
            st = open_and_close(c, 50, "E", key_path, True, s_port, s_user)
            assert st["hk"] is not None and st["hk"]["changed"] is True, \
                f"哈希条目应触发变更: {st['hk']}"
            content = open(kh.path).read()
            assert hashed not in content, "旧哈希条目未被删除"
            hl = kh.host_lines()
            assert len(hl) == 1 and hl[0].split(None, 2)[2] == kh.real_keyscan(), f"替换结果异常: {hl}"
            st = open_and_close(c, 55, "E2", key_path, True, s_port, s_user)
            assert st["hk"] is None, "替换哈希条目后仍弹确认"
            print("OK E 哈希条目(|1|)旧行已删 + 换明文新 key，再连免确认")

            c.close()
            print("ALL HOSTKEY PERSISTENCE TESTS PASSED")
        finally:
            kh.restore()
            if old_home is not None:
                os.environ["HOME"] = old_home
            if proc.stdin:
                proc.stdin.close()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()


if __name__ == "__main__":
    main()
