"""Two disposable, explicitly paired peers. Run only in a loopback network namespace."""

import os
from pathlib import Path
import pty
import re
import signal
import socket
import stat
import subprocess as sp
import sys
import tempfile
import termios
import time
from contextlib import contextmanager


def wait_for(check, proc):
    deadline = time.monotonic() + 12
    while proc.poll() is None and time.monotonic() < deadline:
        value = check()
        if value:
            return value
        time.sleep(0.05)
    raise RuntimeError(f"{proc.args[1]} did not become ready (exit={proc.returncode})")


class Peer:
    def __init__(self, binary, home):
        self.binary = binary
        self.home = home
        self.data = home / "data" / "remote-control"
        self.data.mkdir(parents=True)
        self.runtime = home / "run"
        self.runtime.mkdir(mode=0o700)
        self.env = dict(HOME=str(home), XDG_DATA_HOME=str(home / "data"),
                        XDG_RUNTIME_DIR=str(self.runtime), PATH="/usr/bin:/bin",
                        SHELL="/bin/bash", LANG="C.UTF-8", TERM="xterm")
        (self.data / "settings.txt").write_text("public_relays=0\nlan_visible=0\nai_admin=0\n")
        self.id = self.run("id").decode().strip()

    def run(self, *args, status=0):
        result = sp.run([self.binary, *args], env=self.env, cwd=self.home,
                        stdin=sp.DEVNULL, stdout=sp.PIPE, timeout=25)
        if result.returncode != status:
            raise RuntimeError(f"{args[0]} exited {result.returncode}, expected {status}: {result.stdout!r}")
        return result.stdout

    @contextmanager
    def host(self, *options):
        log = self.home / "host.log"
        with log.open("wb") as output:
            p = sp.Popen([self.binary, "host", "--no-lan", *options], cwd=self.home,
                         env=self.env, stdin=sp.DEVNULL, stdout=output, stderr=sp.STDOUT)
            try:
                listener = wait_for(lambda: re.search(r"node: listening on [0-9.]+:(\d+)", log.read_text()), p)
                ipc = wait_for(lambda: [f for f in self.runtime.rglob("*") if f.is_socket()], p)
                if any(stat.S_IMODE(f.stat().st_mode) != 0o600 for f in ipc):
                    raise RuntimeError("IPC socket must have mode 0600")
                yield listener[1]
            except Exception:
                print(log.read_text(), file=sys.stderr)
                raise
            finally:
                p.terminate()
                try:
                    p.wait(timeout=8)
                except sp.TimeoutExpired:
                    p.kill()
                    p.wait()
                    raise
                if p.returncode not in (0, -signal.SIGTERM):
                    raise RuntimeError(f"host exited {p.returncode}: {log.read_text()}")

    def shell(self, remote):
        master, slave = pty.openpty()
        try:
            p = sp.Popen([self.binary, "shell", remote], cwd=self.home, env=self.env,
                         stdin=slave, stdout=sp.PIPE, stderr=sp.STDOUT)
            try:
                wait_for(lambda: not termios.tcgetattr(slave)[3] & termios.ICANON, p)
                # Don't put the expected marker in the input (the terminal can echo it).
                os.write(master, b"test -t 0 && printf 'RC_M1_%s\\n' PTY; exit\r")
                output, _ = p.communicate(timeout=25)
                if p.returncode or b"RC_M1_PTY" not in output:
                    raise RuntimeError(f"PTY failed: {output!r}")
            finally:
                if p.poll() is None:
                    p.kill()
                    p.wait()
        finally:
            os.close(master)
            os.close(slave)


def smoke(binary, root):
    server = Peer(binary, root / "server")
    client = Peer(binary, root / "client")
    if not server.id or not client.id or server.id == client.id:
        raise RuntimeError("expected two independent device identities")
    with server.host("--allow", client.id) as port:
        (client.data / "devices.txt").write_text(
            f"# remote-control devices v2\n{server.id}\t\tpeer\t\t127.0.0.1:{port}\n")
        with client.host():
            if server.id.encode() not in client.run("devices"):
                raise RuntimeError("paired device missing from the running client")
            if b"RC_M1_EXEC" not in client.run("exec", server.id, "printf RC_M1_EXEC"):
                raise RuntimeError("missing command output")
            client.run("exec", server.id, "exit 7", status=7)
            client.shell(server.id)
            source = client.home / "source.bin"
            dest = server.home / "received.bin"
            returned = client.home / "returned.bin"
            source.write_bytes(bytes(range(256)) * 257)
            client.run("cp", source, f"{server.id}:{dest}")
            client.run("cp", f"{server.id}:{dest}", returned)
            if not source.read_bytes() == dest.read_bytes() == returned.read_bytes():
                raise RuntimeError("file transfer changed data")
    print("PASS: isolated identities, IPC permissions, devices, exec/exit, interactive PTY, binary cp both ways")


if __name__ == "__main__":
    if {name for _, name in socket.if_nameindex()} != {"lo"}:
        sys.exit("Refusing to start peers outside an isolated loopback network namespace")
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="rc-m1-", dir="/tmp") as temp:
        smoke(Path(sys.argv[1]).resolve(strict=True), Path(temp))
