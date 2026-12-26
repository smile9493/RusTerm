"""RusTerm 引擎 WS 测试客户端：带握手令牌、JSON-RPC 与 5 字节二进制帧解析。

帧格式：frame_type(u8) + channel_id(u32 BE) + payload
  0x01 PTY_STDIN / 0x02 PTY_STDOUT / 0x03 PTY_STDERR
"""
import base64
import json
import os
import socket
import struct
import subprocess
import time

FRAME_STDIN = 0x01
FRAME_STDOUT = 0x02
FRAME_STDERR = 0x03


class TemporaryAuthorizedKey:
    """临时把测试公钥加进 authorized_keys，退出时精确删除自己那一行。

    不碰用户已有的任何条目；测试结束时连同临时密钥文件一并清理。
    """

    def __init__(self, key_path):
        self.key_path = key_path
        self.pub = None
        self.auth_keys = os.path.expanduser("~/.ssh/authorized_keys")

    def __enter__(self):
        created = False
        if not os.path.exists(self.key_path):
            subprocess.run(["ssh-keygen", "-t", "ed25519", "-N", "", "-q", "-f", self.key_path], check=True)
            created = True
        self._created = created
        self.pub = open(self.key_path + ".pub").read().strip()
        os.makedirs(os.path.dirname(self.auth_keys), exist_ok=True)
        lines = open(self.auth_keys).read().splitlines() if os.path.exists(self.auth_keys) else []
        if self.pub not in lines:
            with open(self.auth_keys, "a") as f:
                f.write(self.pub + "\n")
        return self

    def __exit__(self, *exc):
        if os.path.exists(self.auth_keys):
            kept = [l for l in open(self.auth_keys).read().splitlines() if l.strip() and l.strip() != self.pub]
            open(self.auth_keys, "w").write("\n".join(kept) + ("\n" if kept else ""))
        if getattr(self, "_created", False):
            for suffix in ("", ".pub"):
                p = self.key_path + suffix
                if os.path.exists(p):
                    os.remove(p)
        return False



class WS:
    def __init__(self, port, token):
        self.s = socket.create_connection(("127.0.0.1", port), timeout=10)
        key = base64.b64encode(os.urandom(16)).decode()
        path = f"/?token={token}" if token is not None else "/"
        req = (
            f"GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\n"
            f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )
        self.s.sendall(req.encode())
        resp = b""
        while b"\r\n\r\n" not in resp:
            chunk = self.s.recv(1024)
            if not chunk:
                break
            resp += chunk
        self.status = resp.split(b"\r\n")[0].decode()
        if b" 101 " not in resp.split(b"\r\n")[0]:
            self.s.close()
            raise ConnectionError(self.status)

    def _recv_exact(self, n):
        buf = b""
        while len(buf) < n:
            chunk = self.s.recv(n - len(buf))
            if not chunk:
                raise EOFError
            buf += chunk
        return buf

    def _send_frame(self, opcode, data):
        mask = os.urandom(4)
        hdr = bytearray([0x80 | opcode])
        n = len(data)
        if n < 126:
            hdr.append(0x80 | n)
        elif n < 65536:
            hdr.append(0x80 | 126)
            hdr += struct.pack(">H", n)
        else:
            hdr.append(0x80 | 127)
            hdr += struct.pack(">Q", n)
        hdr += mask
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
        self.s.sendall(bytes(hdr) + masked)

    def send(self, obj):
        self._send_frame(1, json.dumps(obj).encode())

    def send_binary(self, data):
        self._send_frame(2, data)

    def recv(self, timeout=0.5):
        self.s.settimeout(timeout)
        while True:
            b1, b2 = self._recv_exact(2)
            op = b1 & 0x0F
            ln = b2 & 0x7F
            if ln == 126:
                ln = struct.unpack(">H", self._recv_exact(2))[0]
            elif ln == 127:
                ln = struct.unpack(">Q", self._recv_exact(8))[0]
            payload = self._recv_exact(ln)
            if op == 1:
                return ("text", json.loads(payload.decode()))
            if op == 2:
                return ("bin", payload)
            if op == 8:
                return ("close", payload)
            if op == 9:
                self._send_frame(10, payload)

    def close(self):
        try:
            self.s.close()
        except OSError:
            pass


class Client:
    def __init__(self, port, token):
        self.ws = WS(port, token)
        self.events = []
        self.bins = {}
        self.pending = {}

    def send_req(self, rid, method, params):
        self.ws.send({"id": rid, "method": method, "params": params})

    def send_stdin_binary(self, channel, data):
        self.ws.send_binary(bytes([FRAME_STDIN]) + struct.pack(">I", channel) + data)

    def auto_hostkey(self, accept=True, remember=False):
        def handler(evt):
            if evt["event"] == "hostkey.verify":
                self.events.append(evt)
                self.send_req("hk-" + str(evt["data"]["id"]), "hostkey.respond", {
                    "id": evt["data"]["id"], "accept": accept, "remember": remember,
                })
            else:
                self.events.append(evt)
        return handler

    def pump_until(self, pred, timeout=15.0, on_event=None):
        deadline = time.time() + timeout
        while time.time() < deadline:
            if pred(self):
                return True
            try:
                kind, payload = self.ws.recv(timeout=min(0.5, max(0.05, deadline - time.time())))
            except socket.timeout:
                continue
            if kind == "bin":
                if len(payload) < 5:
                    continue
                kind_b = payload[0]
                chan = struct.unpack(">I", payload[1:5])[0]
                if kind_b in (FRAME_STDOUT, FRAME_STDERR):
                    self.bins.setdefault(chan, bytearray()).extend(payload[5:])
            elif kind == "text":
                msg = payload
                if "event" in msg:
                    if on_event:
                        on_event(msg)
                    else:
                        self.events.append(msg)
                else:
                    self.pending[msg.get("id")] = msg
        return pred(self)

    def response(self, rid, timeout=25.0, on_event=None):
        ok = self.pump_until(lambda c: rid in c.pending, timeout=timeout, on_event=on_event)
        if not ok:
            raise TimeoutError(f"no response for id={rid}; events={self.events[-3:]}")
        return self.pending.pop(rid)

    def clear_events(self):
        self.events = []

    def close(self):
        self.ws.close()


def start_engine(bin_path, cwd=None, env_extra=None):
    """以子进程启动引擎并保持 stdin 打开，返回 (proc, port, token)。"""
    env = os.environ.copy()
    if env_extra:
        env.update(env_extra)
    proc = subprocess.Popen(
        [bin_path], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=open("/tmp/rterm-e2e-engine.err", "wb"), text=True, cwd=cwd, env=env,
    )
    line = proc.stdout.readline()
    info = json.loads(line)
    assert info["event"] == "listening", info
    return proc, info["port"], info["token"]
