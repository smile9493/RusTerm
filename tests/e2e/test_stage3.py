"""阶段 3 引擎 E2E：session.exec、stats、SFTP（上传/下载/进度/取消/重命名/建删目录）、隧道（local / remote / dynamic SOCKS5 / UDS）。

用法：python3 test_stage3.py <engine_bin>
前提：Linux 本机 127.0.0.1:22 有 sshd（开启 subsystem sftp 与 AllowTcpForwarding）；测试账号默认 root（可用 TEST_USER 覆盖）。
测试数据只写在临时目录，结束后清理；authorized_keys 临时条目按原约定精确移除。
"""
import os
import socket
import socketserver
import struct
import sys
import tempfile
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ws_client import Client, start_engine  # noqa: E402
from sshd_fixture import temporary_sshd  # noqa: E402

HOST = "127.0.0.1"


class EchoHandler(socketserver.BaseRequestHandler):
    def handle(self):
        self.request.sendall(b"BANNER_RTERM\n")
        try:
            while True:
                data = self.request.recv(65536)
                if not data:
                    break
                self.request.sendall(data)
        except OSError:
            pass


class UnixEchoServer:
    def __init__(self, path):
        self.path = path
        if os.path.exists(path):
            os.remove(path)
        self.srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.srv.bind(path)
        self.srv.listen(16)
        self.srv.settimeout(0.5)
        self.stop_flag = False
        self.threads = []
        self.thread = threading.Thread(target=self._accept_loop, daemon=True)
        self.thread.start()

    def _serve(self, conn):
        try:
            conn.sendall(b"BANNER_RTERM\n")
            while True:
                data = conn.recv(65536)
                if not data:
                    break
                conn.sendall(data)
        except OSError:
            pass
        finally:
            conn.close()

    def _accept_loop(self):
        while not self.stop_flag:
            try:
                conn, _ = self.srv.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            t = threading.Thread(target=self._serve, args=(conn,), daemon=True)
            t.start()
            self.threads.append(t)

    def close(self):
        self.stop_flag = True
        try:
            self.srv.close()
        except OSError:
            pass
        if os.path.exists(self.path):
            os.remove(self.path)


class UnixClient:
    """让 test 的 pump_until 模式也能同步读写 UDS（阻塞带超时，逐次读一段）"""

    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(8)
        self.sock.connect(path)

    def exchange(self, payload):
        self.sock.recv(4096)  # banner
        self.sock.sendall(payload)
        buf = b""
        while len(buf) < len(payload):
            chunk = self.sock.recv(len(payload) - len(buf))
            if not chunk:
                break
            buf += chunk
        self.sock.close()
        return buf


def tcp_exchange(host, port, payload):
    with socket.create_connection((host, port), timeout=8) as s:
        s.settimeout(8)
        banner = s.recv(4096)
        s.sendall(payload)
        buf = b""
        while len(buf) < len(payload):
            chunk = s.recv(len(payload) - len(buf))
            if not chunk:
                break
            buf += chunk
        return banner, buf


def socks5_exchange(proxy_host, proxy_port, atyp, target_host, target_port, payload):
    with socket.create_connection((proxy_host, proxy_port), timeout=10) as s:
        s.settimeout(10)
        s.sendall(b"\x05\x01\x00")
        assert s.recv(2) == b"\x05\x00", "SOCKS5 method negotiation failed"
        if atyp == 1:
            addr = socket.inet_aton(target_host)
            req = b"\x05\x01\x00\x01" + addr + struct.pack(">H", target_port)
        else:
            raw = target_host.encode()
            req = b"\x05\x01\x00\x03" + bytes([len(raw)]) + raw + struct.pack(">H", target_port)
        s.sendall(req)
        hdr = b""
        while len(hdr) < 10:
            chunk = s.recv(10 - len(hdr))
            if not chunk:
                raise AssertionError("SOCKS5 reply EOF")
            hdr += chunk
        assert hdr[1] == 0, f"SOCKS5 reply failed: {hdr!r}"
        banner = s.recv(4096)
        s.sendall(payload)
        buf = b""
        while len(buf) < len(payload):
            chunk = s.recv(len(payload) - len(buf))
            if not chunk:
                break
            buf += chunk
        return banner, buf


def main():
    bin_path = sys.argv[1]
    seq = 100

    def rpc(c, method, params, timeout=30, on_event=None):
        nonlocal seq
        seq += 1
        c.send_req(seq, method, params)
        return c.response(seq, timeout=timeout, on_event=on_event)

    with temporary_sshd() as sshd:
        user = sshd["user"]
        key_path = sshd["key_path"]
        s_port = sshd["port"]
        auth = {"type": "key", "privateKeyPath": key_path}
        proc, port, token = start_engine(bin_path)
        tmpdir = tempfile.mkdtemp(prefix="rterm-stage3-")
        echo_srv = socketserver.ThreadingTCPServer(("127.0.0.1", 0), EchoHandler)
        echo_thread = threading.Thread(target=echo_srv.serve_forever, daemon=True)
        echo_thread.start()
        echo_port = echo_srv.server_address[1]
        uds_remote_path = f"/tmp/rterm-s3-rmt-{os.getpid()}.sock"
        uds_local_path = f"/tmp/rterm-s3-loc-{os.getpid()}.sock"
        uds_rfwd_path = f"/tmp/rterm-s3-rfwd-{os.getpid()}.sock"
        uds_srv = UnixEchoServer(uds_remote_path)
        uds_local_target_srv = UnixEchoServer(uds_local_path)

        try:
            c = Client(port, token)
            hk = c.auto_hostkey(True, remember=False)
            r = rpc(c, "session.open", {
                "id": "s3", "host": HOST, "port": s_port, "username": user,
                "auth": auth, "cols": 80, "rows": 24,
            }, on_event=hk)
            assert "result" in r, r
            print("OK 打开 PTY 会话 s3")

            # 1) session.exec 后台命令不占用 PTY
            r = rpc(c, "session.exec", {"id": "s3", "command": "echo STAGE3_EXEC_OK", "timeoutSecs": 10}, on_event=hk)
            assert r["result"]["code"] == 0 and "STAGE3_EXEC_OK" in r["result"]["stdout"], r
            print("OK session.exec 后台命令返回 stdout 与退出码")

            # 2) stats 立即采样 + 周期采样
            r = rpc(c, "stats.now", {"id": "s3"}, on_event=hk)
            st = r["result"]
            assert st["mem"]["totalKb"] > 0 and st["disk"]["totalKb"] > 0 and st["uptimeSecs"] > 0, st
            print(f"OK stats.now 采样: host={st['hostname']} mem={st['mem']['totalKb']}KB disk={st['disk']['totalKb']}KB")
            rpc(c, "stats.start", {"id": "s3", "intervalSecs": 2}, on_event=hk)
            assert c.pump_until(
                lambda cl: sum(1 for e in cl.events if e["event"] == "server.stats" and e["data"].get("cpuPercent") is not None) >= 1,
                12, hk,
            ), f"未收到带 cpuPercent 的 server.stats: {[e for e in c.events if e['event'] == 'server.stats'][-2:]}"
            rpc(c, "stats.stop", {"id": "s3"}, on_event=hk)
            print("OK stats.start 周期推送 server.stats（含 CPU 利用率）")

            # 3) SFTP 复用会话连接
            r = rpc(c, "sftp.connect", {"id": "fs1", "sessionId": "s3"}, on_event=hk)
            assert "result" in r, r
            cwd = r["result"]["cwd"]
            print(f"OK sftp.connect 复用 sessionId 建立子系统（cwd={cwd}）")

            r = rpc(c, "sftp.list", {"id": "fs1", "path": tmpdir}, on_event=hk)
            assert "result" in r and isinstance(r["result"]["entries"], list), r
            sdir = f"/tmp/rterm-sftp-e2e-{int(time.time())}"
            assert "result" in rpc(c, "sftp.mkdir", {"id": "fs1", "path": sdir}, on_event=hk)

            # 上传 6MiB 文件（带首尾标记）
            total = 6 * 1024 * 1024 + 123
            payload_bytes = os.urandom(total)
            local_src = os.path.join(tmpdir, "up.bin")
            with open(local_src, "wb") as f:
                f.write(payload_bytes)
            remote_file = f"{sdir}/up.bin"
            c.clear_events()
            r = rpc(c, "sftp.upload", {
                "id": "tr-up", "sftpId": "fs1", "localPath": local_src, "remotePath": remote_file, "overwrite": True,
            }, on_event=hk)
            assert r["result"]["total"] == total, r
            assert c.pump_until(
                lambda cl: any(e["event"] == "sftp.done" and e["data"]["id"] == "tr-up" for e in cl.events),
                60, hk,
            ), f"上传超时: {c.events[-5:]}"
            done_up = [e for e in c.events if e["event"] == "sftp.done" and e["data"]["id"] == "tr-up"][-1]["data"]
            assert done_up["ok"] and done_up["bytes"] == total, done_up
            assert any(e["event"] == "sftp.progress" and e["data"]["id"] == "tr-up" for e in c.events), "缺少 sftp.progress 事件"
            print(f"OK sftp.upload {total} 字节完成并推送进度事件")

            # 重命名 + 目录列表大小校验
            remote_renamed = f"{sdir}/renamed.bin"
            assert "result" in rpc(c, "sftp.rename", {
                "id": "fs1", "oldPath": remote_file, "newPath": remote_renamed,
            }, on_event=hk)
            r = rpc(c, "sftp.list", {"id": "fs1", "path": sdir}, on_event=hk)
            found = [e for e in r["result"]["entries"] if e["name"] == "renamed.bin"]
            assert found and found[0]["size"] == total, r

            # 下载校验字节一致
            local_dst = os.path.join(tmpdir, "down.bin")
            c.clear_events()
            rpc(c, "sftp.download", {
                "id": "tr-dl", "sftpId": "fs1", "localPath": local_dst, "remotePath": remote_renamed, "overwrite": True,
            }, on_event=hk)
            assert c.pump_until(
                lambda cl: any(e["event"] == "sftp.done" and e["data"]["id"] == "tr-dl" for e in cl.events),
                60, hk,
            ), "下载超时"
            done_dl = [e for e in c.events if e["event"] == "sftp.done" and e["data"]["id"] == "tr-dl"][-1]["data"]
            assert done_dl["ok"], done_dl
            with open(local_dst, "rb") as f:
                assert f.read() == payload_bytes, "下载文件内容与源文件不一致"
            print("OK sftp.download 字节级一致 + sftp.rename / sftp.list 校验通过")

            # 传输取消（先注册传输再立即取消，确定性地命中取消分支）
            cancel_src = os.path.join(tmpdir, "cancel.bin")
            with open(cancel_src, "wb") as f:
                f.write(os.urandom(4 * 1024 * 1024))
            c.clear_events()
            nonlocal_seq_req = rpc(c, "sftp.upload", {
                "id": "tr-cancel", "sftpId": "fs1", "localPath": cancel_src,
                "remotePath": f"{sdir}/cancel.bin", "overwrite": True,
            }, on_event=hk)
            assert "result" in nonlocal_seq_req, nonlocal_seq_req
            rpc(c, "sftp.cancel", {"id": "tr-cancel"}, on_event=hk)
            assert c.pump_until(
                lambda cl: any(e["event"] == "sftp.done" and e["data"]["id"] == "tr-cancel" for e in cl.events),
                20, hk,
            ), "未收到取消传输的 sftp.done"
            done_cancel = [e for e in c.events if e["event"] == "sftp.done" and e["data"]["id"] == "tr-cancel"][-1]["data"]
            assert not done_cancel["ok"] and "cancelled" in done_cancel["error"], done_cancel
            print("OK sftp.cancel 取消进行中的传输")

            # 独立连接 SFTP（不复用会话）
            r = rpc(c, "sftp.connect", {"id": "fs2", "host": HOST, "port": s_port, "username": user, "auth": auth}, on_event=hk)
            assert "result" in r, r
            rpc(c, "sftp.disconnect", {"id": "fs2"}, on_event=hk)

            # 清理远端 SFTP 测试目录
            assert "result" in rpc(c, "sftp.remove", {"id": "fs1", "path": remote_renamed, "isDir": False}, on_event=hk)
            rpc(c, "sftp.remove", {"id": "fs1", "path": f"{sdir}/cancel.bin", "isDir": False}, on_event=hk)
            assert "result" in rpc(c, "sftp.remove", {"id": "fs1", "path": sdir, "isDir": True}, on_event=hk)
            rpc(c, "sftp.disconnect", {"id": "fs1"}, on_event=hk)
            print("OK sftp 独立连接 / sftp.remove / sftp.disconnect 通过")

            # 4) 隧道 local（direct-tcpip）
            r = rpc(c, "tunnel.start", {
                "id": "tun-local", "kind": "local", "sessionId": "s3",
                "listenHost": "127.0.0.1", "listenPort": 0,
                "targetHost": "127.0.0.1", "targetPort": echo_port,
            }, on_event=hk)
            assert "result" in r and r["result"]["listenPort"] > 0, r
            lp = r["result"]["listenPort"]
            banner, got = tcp_exchange("127.0.0.1", lp, b"local-forward-hello" * 100)
            assert banner == b"BANNER_RTERM\n" and got == b"local-forward-hello" * 100, (banner, len(got))
            assert "result" in rpc(c, "tunnel.stop", {"id": "tun-local"}, on_event=hk)
            assert c.pump_until(lambda cl: any(e["event"] == "tunnel.state" and e["data"]["id"] == "tun-local" and e["data"]["state"] == "closed" for e in cl.events), 5, hk)
            print(f"OK 本地端口转发 local（127.0.0.1:{lp} → {echo_port}）与 tunnel.stop")

            # 5) 隧道 dynamic（SOCKS5）
            r = rpc(c, "tunnel.start", {
                "id": "tun-socks", "kind": "dynamic", "sessionId": "s3",
                "listenHost": "127.0.0.1", "listenPort": 0,
            }, on_event=hk)
            assert "result" in r, r
            sp = r["result"]["listenPort"]
            for atyp in (1, 3):
                banner, got = socks5_exchange("127.0.0.1", sp, atyp, "127.0.0.1", echo_port, f"socks5-atyp-{atyp}".encode() * 200)
                assert banner == b"BANNER_RTERM\n" and got == f"socks5-atyp-{atyp}".encode() * 200
            rpc(c, "tunnel.stop", {"id": "tun-socks"}, on_event=hk)
            print("OK 动态 SOCKS5 代理（IPv4 与域名 ATYP 均通过 direct-tcpip 打通）")

            # 6) 隧道 remote（tcpip_forward + forwarded-tcpip 回调）
            r = rpc(c, "tunnel.start", {
                "id": "tun-remote", "kind": "remote", "sessionId": "s3",
                "listenHost": "127.0.0.1", "listenPort": 0,
                "targetHost": "127.0.0.1", "targetPort": echo_port,
            }, on_event=hk)
            assert "result" in r and r["result"]["listenPort"] > 0, r
            rp = r["result"]["listenPort"]
            banner, got = tcp_exchange("127.0.0.1", rp, b"remote-forward-payload" * 128)
            assert banner == b"BANNER_RTERM\n" and got == b"remote-forward-payload" * 128, (banner, len(got))
            rpc(c, "tunnel.stop", {"id": "tun-remote"}, on_event=hk)
            print(f"OK 远端端口转发 remote（服务端端口 {rp} 回连本地目标 {echo_port}）")

            # 7) Unix socket 转发：uds-local（本地 UDS → 远端 UDS）与 uds-remote（远端 UDS → 本地 UDS）
            r = rpc(c, "tunnel.start", {
                "id": "tun-uds-l", "kind": "uds-local", "sessionId": "s3",
                "localSocket": uds_local_path + ".fwd", "remoteSocket": uds_remote_path,
            }, on_event=hk)
            assert "result" in r, r
            uc = UnixClient(uds_local_path + ".fwd")
            assert uc.exchange(b"uds-local-ping" * 50) == b"uds-local-ping" * 50
            rpc(c, "tunnel.stop", {"id": "tun-uds-l"}, on_event=hk)
            print("OK uds-local 本地 Unix socket → 远端 Unix socket 转发")

            r = rpc(c, "tunnel.start", {
                "id": "tun-uds-r", "kind": "uds-remote", "sessionId": "s3",
                "remoteSocket": uds_rfwd_path, "localSocket": uds_local_path,
            }, on_event=hk)
            assert "result" in r, r
            assert c.pump_until(lambda cl: os.path.exists(uds_rfwd_path), 5, hk), "远端 streamlocal socket 未创建"
            uc = UnixClient(uds_rfwd_path)
            assert uc.exchange(b"uds-remote-ping" * 50) == b"uds-remote-ping" * 50
            rpc(c, "tunnel.stop", {"id": "tun-uds-r"}, on_event=hk)
            print("OK uds-remote 远端 Unix socket → 本地 Unix socket 转发")

            # tunnel.stop 异步发出停止信号，远端取消 streamlocal 转发完成后后台任务才从表移除
            deadline = time.time() + 5.0
            while True:
                r = rpc(c, "tunnel.list", {}, on_event=hk)
                if r["result"]["tunnels"] == [] or all(t["state"] != "active" for t in r["result"]["tunnels"] if t["id"].startswith("tun-")):
                    break
                assert time.time() < deadline, r
                time.sleep(0.1)

            # 8) A2：Connection 解耦 —— 同一 connectionId 开两个 PTY + SFTP + 隧道，关 PTY 不影响兄弟通道
            r = rpc(c, "connection.open", {
                "host": HOST, "port": s_port, "username": user, "auth": auth, "keepaliveSecs": 30,
            }, on_event=hk)
            assert "result" in r and r["result"]["connectionId"], r
            cid = r["result"]["connectionId"]
            r = rpc(c, "session.open", {"id": "a2-p1", "connectionId": cid, "cols": 80, "rows": 24}, on_event=hk)
            assert r["result"]["connectionId"] == cid, r
            ch1 = r["result"]["channel"]
            r2 = rpc(c, "session.open", {"id": "a2-p2", "connectionId": cid}, on_event=hk)
            assert r2["result"]["connectionId"] == cid, r
            ch2 = r2["result"]["channel"]
            rpc(c, "sftp.connect", {"id": "a2-fs", "connectionId": cid}, on_event=hk)
            rpc(c, "tunnel.start", {
                "id": "a2-tun", "kind": "local", "connectionId": cid,
                "listenHost": "127.0.0.1", "listenPort": 0,
                "targetHost": "127.0.0.1", "targetPort": echo_port,
            }, on_event=hk)
            lp2 = [t for t in rpc(c, "tunnel.list", {}, on_event=hk)["result"]["tunnels"] if t["id"] == "a2-tun"][0]["listenPort"]
            # 关掉第一个 PTY
            rpc(c, "session.close", {"id": "a2-p1"}, on_event=hk)
            assert c.pump_until(lambda cl: any(e["event"] == "session.exit" and e["data"]["id"] == "a2-p1" for e in cl.events), 10, hk)
            # 第二个 PTY 仍存活
            c.bins.pop(ch2, None)
            a2mark = b"A2_P2_ALIVE_OK"
            c.send_stdin_binary(ch2, b"echo " + a2mark + b"\n")
            assert c.pump_until(lambda cl: a2mark in cl.bins.get(ch2, b""), 10, hk), "关闭兄弟 PTY 后第二个 PTY 失效"
            # SFTP 与隧道仍可用
            assert "result" in rpc(c, "sftp.list", {"id": "a2-fs", "path": "/tmp"}, on_event=hk)
            _, got = tcp_exchange("127.0.0.1", lp2, b"a2-tunnel-after-pty-close")
            assert got == b"a2-tunnel-after-pty-close"
            # 再把第二个 PTY 也关掉：只要 SFTP/隧道仍持有 Connection，连接本身不中断
            rpc(c, "session.close", {"id": "a2-p2"}, on_event=hk)
            assert c.pump_until(lambda cl: any(e["event"] == "session.exit" and e["data"]["id"] == "a2-p2" for e in cl.events), 10, hk)
            assert "result" in rpc(c, "sftp.list", {"id": "a2-fs", "path": "/tmp"}, on_event=hk)
            _, got = tcp_exchange("127.0.0.1", lp2, b"a2-tunnel-after-all-ptys-closed")
            assert got == b"a2-tunnel-after-all-ptys-closed"
            print("OK A2 Connection 解耦：关闭单个乃至全部 PTY 后，同连接 SFTP 与隧道继续工作")
            rpc(c, "sftp.disconnect", {"id": "a2-fs"}, on_event=hk)
            rpc(c, "tunnel.stop", {"id": "a2-tun"}, on_event=hk)
            assert c.pump_until(lambda cl: any(e["event"] == "tunnel.state" and e["data"]["id"] == "a2-tun" and e["data"]["state"] == "closed" for e in cl.events), 5, hk)
            rpc(c, "connection.close", {"id": cid}, on_event=hk)

            c.send_req(999, "session.close", {"id": "s3"})
            c.response(999, on_event=hk)
            c.close()
            print("ALL STAGE3 E2E TESTS PASSED")
        finally:
            echo_srv.shutdown()
            echo_srv.server_close()
            uds_srv.close()
            uds_local_target_srv.close()
            for p in (uds_local_path + ".fwd",):
                if os.path.exists(p):
                    os.remove(p)
            import shutil
            shutil.rmtree(tmpdir, ignore_errors=True)
            if proc.stdin:
                proc.stdin.close()
            try:
                proc.wait(timeout=5)
                print("OK 引擎收到 stdin EOF 自动退出")
            except Exception:
                proc.kill()
                raise


if __name__ == "__main__":
    main()
