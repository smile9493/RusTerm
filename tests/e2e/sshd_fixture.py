"""自包含临时 OpenSSH sshd 启动器（供 tests/e2e/*.py 使用）。

- 监听 127.0.0.1 随机高位端口，使用临时 HostKey 与临时 AuthorizedKeysFile。
- 不修改系统 /etc/ssh/sshd_config，不读写用户 ~/.ssh/authorized_keys 或 known_hosts。
- 默认以当前非 root 用户身份启动（若环境只有 root，可设置 TEST_USER 并用 su/runuser 运行测试）。
- 若机器上确实没有 /usr/sbin/sshd，回退到 127.0.0.1:22 并在结束时精确还原临时公钥。
"""
import contextlib
import os
import pwd
import shutil
import socket
import subprocess
import tempfile


def _free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


@contextlib.contextmanager
def temporary_sshd():
    sshd_bin = shutil.which("sshd") or ("/usr/sbin/sshd" if os.path.exists("/usr/sbin/sshd") else None)
    keyscan = shutil.which("ssh-keyscan")
    user = os.environ.get("TEST_USER")
    if user is None and sshd_bin:
        try:
            entry = pwd.getpwuid(os.geteuid())
            user = entry.pw_name if os.geteuid() != 0 else os.environ.get("SUDO_USER") or "nobody"
        except KeyError:
            user = None

    tmpdir = tempfile.mkdtemp(prefix="rterm-test-sshd-")
    try:
        if os.geteuid() == 0 and not os.environ.get("TEST_USER"):
            user = "root"
        can_spawn = bool(sshd_bin and user)
        if can_spawn:
            # sshd privilege separation 目录
            if not os.path.isdir("/run/sshd"):
                if os.geteuid() == 0:
                    os.makedirs("/run/sshd", mode=0o755, exist_ok=True)
                else:
                    subprocess.run(["sudo", "-n", "mkdir", "-p", "/run/sshd"], check=False)
                    subprocess.run(["sudo", "-n", "chmod", "755", "/run/sshd"], check=False)
            host_key = os.path.join(tmpdir, "ssh_host_ed25519_key")
            client_key = os.path.join(tmpdir, "id_ed25519")
            auth_keys = os.path.join(tmpdir, "authorized_keys")
            subprocess.run(["ssh-keygen", "-t", "ed25519", "-N", "", "-q", "-f", host_key], check=True, stdin=subprocess.DEVNULL)
            subprocess.run(["ssh-keygen", "-t", "ed25519", "-N", "", "-q", "-f", client_key], check=True, stdin=subprocess.DEVNULL)
            shutil.copyfile(client_key + ".pub", auth_keys)
            os.chmod(auth_keys, 0o600)
            os.chmod(tmpdir, 0o755)

            port = _free_port()
            cfg_path = os.path.join(tmpdir, "sshd_config")
            with open(cfg_path, "w") as f:
                f.write(
                    f"Port {port}\n"
                    f"ListenAddress 127.0.0.1\n"
                    f"HostKey {host_key}\n"
                    f"PidFile {tmpdir}/sshd.pid\n"
                    f"AuthorizedKeysFile {auth_keys}\n"
                    "StrictModes no\n"
                    "UsePAM no\n"
                    "PubkeyAuthentication yes\n"
                    "PasswordAuthentication no\n"
                    "Subsystem sftp internal-sftp\n"
                    "AllowTcpForwarding yes\n"
                    "AllowStreamLocalForwarding yes\n"
                    "StreamLocalBindUnlink yes\n"
                    "PermitTunnel no\n"
                    "X11Forwarding no\n"
                    "PrintMotd no\n"
                    "AcceptEnv LANG LC_*\n"
                )
            test = subprocess.run([sshd_bin, "-t", "-f", cfg_path], capture_output=True, text=True)
            if test.returncode == 0:
                proc = subprocess.Popen([sshd_bin, "-D", "-f", cfg_path], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
                # 等待端口就绪
                ready = False
                for _ in range(50):
                    try:
                        with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                            ready = True
                            break
                    except OSError:
                        import time
                        time.sleep(0.1)
                if ready:
                    try:
                        yield {"host": "127.0.0.1", "port": port, "user": user, "key_path": client_key, "home": tmpdir}
                    finally:
                        proc.terminate()
                        try:
                            proc.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            proc.kill()
                    return
                proc.terminate()
            print(f"[test-sshd] 临时 sshd 无法启动，回退到系统 127.0.0.1:22: {test.stderr.strip()}")

        # 回退路径：系统 22 端口 + 临时公钥（精确追加、精确移除）
        port = int(os.environ.get("TEST_PORT", "22"))
        user = os.environ.get("TEST_USER", "root")
        client_key = os.path.join(tmpdir, "id_fallback_ed25519")
        subprocess.run(["ssh-keygen", "-t", "ed25519", "-N", "", "-q", "-f", client_key], check=True, stdin=subprocess.DEVNULL)
        pub = open(client_key + ".pub").read().strip()
        ak = os.path.expanduser("~/.ssh/authorized_keys")
        os.makedirs(os.path.dirname(ak), exist_ok=True)
        before = open(ak, "rb").read() if os.path.exists(ak) else None
        with open(ak, "a") as f:
            f.write(("\n" if before and not before.endswith(b"\n") else "") + pub + "\n")
        try:
            yield {"host": "127.0.0.1", "port": port, "user": user, "key_path": client_key, "home": os.path.expanduser("~")}
        finally:
            if before is None:
                if os.path.exists(ak):
                    os.remove(ak)
            else:
                with open(ak, "wb") as f:
                    f.write(before)
    finally:
        shutil.rmtree(tmpdir, ignore_errors=True)
