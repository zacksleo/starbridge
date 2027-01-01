#!/usr/bin/env python3
"""Manage StarBridge in the HarmonyOS terminal, outside the HAP sandbox."""
import argparse
import fcntl
import getpass
import json
import os
from pathlib import Path
import secrets
import shlex
import shutil
import signal
import stat
import tempfile
import subprocess
import sys
import time

ROOT = Path("/data/storage/el2/base/files/StarBridgeAgent")
BIN = Path(__file__).resolve().parent / "bin"
PID = ROOT / "agent.pid"


BEGIN = "# >>> StarBridge Agent (managed) >>>"
END = "# <<< StarBridge Agent (managed) <<<"
ADDED_NEWLINE = "# StarBridge added the preceding line break"


def configure_autostart(home, enabled):
    """Register with HiShell. Do not replace the user's login scripts or shell."""
    command = shlex.join([sys.executable, str(Path(__file__).resolve()), "autostart"])
    block = f"""{BEGIN}
# Start only in a local, interactive terminal. Ignore remote commands and nested agent shells.
case $- in
  *i*) if [ -z "${{SSH_CONNECTION:-}}${{SSH_TTY:-}}${{STARBRIDGE_AGENT_CHILD:-}}" ]; then
         {command} </dev/null >/dev/null 2>&1 &
       fi ;;
esac
{END}
"""
    profiles = [home / ".zshrc"]
    # Creating a previously absent .bash_profile would bypass the user's .profile.
    if (home / ".bash_profile").is_file():
        profiles.append(home / ".bash_profile")
    changes = {}
    for path in profiles:
        if path.is_symlink():
            raise RuntimeError(f"Refusing to replace a symbolic link: {path}")
        old = path.read_bytes() if path.exists() else b""
        before, marker, rest = old.partition(BEGIN.encode())
        if marker:
            body, end, after = rest.partition(END.encode())
            if (not end or BEGIN.encode() in body + after or END.encode() in before + after
                    or (before and not before.endswith(b"\n")) or (after and not after.startswith(b"\n"))):
                raise RuntimeError(f"Ambiguous StarBridge block in {path}")
            if body.startswith(("\n" + ADDED_NEWLINE + "\n").encode()):
                before = before.removesuffix(b"\n")
            clean = before + after.removeprefix(b"\n")
        elif END.encode() in old:
            raise RuntimeError(f"Incomplete StarBridge block in {path}")
        else:
            clean = old
        new = clean
        if enabled:
            if clean and not clean.endswith(b"\n"):
                new += b"\n" + block.replace(BEGIN, BEGIN + "\n" + ADDED_NEWLINE, 1).encode()
            else:
                new += block.encode()
        if old != new:
            changes[path] = new
    for path, data in changes.items():
        # Same directory for atomic replacement on the HarmonyOS shared filesystem.
        with tempfile.NamedTemporaryFile(dir=home, delete=False) as f:
            temp = Path(f.name)
            f.write(data)
        try:
            if path.exists():
                temp.chmod(stat.S_IMODE(path.stat().st_mode))
            temp.replace(path)
        finally:
            temp.unlink(missing_ok=True)


def boot_id():
    try:
        return Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    except OSError:
        # Some HarmonyOS builds restrict procfs. Use an approximation of boot time instead.
        if hasattr(time, "CLOCK_BOOTTIME"):
            return str(int(time.time() - time.clock_gettime(time.CLOCK_BOOTTIME)))
        return ""


def manually_stopped():
    marker = ROOT / "stopped-boot"
    if not marker.exists():
        return False
    previous, current = marker.read_text(), boot_id()
    if previous.isdecimal() and current.isdecimal():
        return abs(int(current) - int(previous)) < 10
    return bool(current and previous == current)


def running():
    if not PID.exists():
        return None
    try:
        pid = int(PID.read_text())
        if pid <= 1:
            return None
        os.kill(pid, 0)
        if Path(f"/proc/{pid}/exe").resolve() == BIN / "starbridge-client":
            return pid
    except (ProcessLookupError, PermissionError, FileNotFoundError, ValueError):
        pass
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["login", "start", "stop", "status", "mcp", "enable", "disable", "autostart"])
    action = parser.parse_args().action
    os.umask(0o077)
    ROOT.mkdir(mode=0o700, exist_ok=True)
    with (ROOT / "launch.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        manage(action)


def manage(action):
    if action in ("enable", "disable"):
        enabled = action == "enable"
        if enabled and not (ROOT / "session.enc").is_file():
            sys.exit("Login before enabling automatic startup")
        configure_autostart(Path.home(), enabled)
        if enabled:
            (ROOT / "autostart").touch()
            (ROOT / "stopped-boot").unlink(missing_ok=True)
        else:
            (ROOT / "autostart").unlink(missing_ok=True)
        print("HiShell startup " + ("enabled" if enabled else "disabled"))
        return
    if action == "autostart" and (not (ROOT / "autostart").exists()
                                  or not (ROOT / "session.enc").is_file() or manually_stopped()):
        return
    args = ["--data-dir", str(ROOT)]
    if action == "mcp":
        print(json.dumps({"mcpServers": {"starbridge": {
            "command": str(BIN / "starbridge-mcp"), "args": args}}}, indent=2))
        return
    pid = running()
    if action == "stop":
        (ROOT / "stopped-boot").write_text(boot_id())
        if pid:
            os.kill(pid, signal.SIGTERM)
            for _ in range(100):
                if not running():
                    break
                time.sleep(.1)
            else:
                sys.exit("Agent did not exit")
        print("Stopped")
        return
    if action == "status":
        print("HiShell startup:", "enabled" if (ROOT / "autostart").exists() else "disabled")
        source = ROOT / "started-by"
        if pid and source.is_file():
            print("Launch:", source.read_text().strip())
    if pid or action == "status":
        print(f"Running (PID {pid})" if pid else "Stopped")
        return
    (ROOT / "stopped-boot").unlink(missing_ok=True)
    if not (ROOT / "hostname").exists():
        name = os.environ.get("STARBRIDGE_HOSTNAME") or "MateBook-" + secrets.token_hex(3)
        (ROOT / "hostname").write_text(name)
    cmd = [str(BIN / "starbridge-client"), "--agent", *args]
    buf = None
    if action == "login":
        form = dict(server_url=input("Server URL: ").strip(),
                    username=input("User: ").strip(),
                    password=getpass.getpass("Password: "))
        buf = (json.dumps(form) + "\n").encode()
        cmd.append("--login-stdin")
    env = {**os.environ, "STARBRIDGE_AGENT_CHILD": "1",
           "STARBRIDGE_HOSTNAME": (ROOT / "hostname").read_text().strip(),
           "TMPDIR": "/data/storage/el2/base/cache"}
    if not os.access(env.get("SHELL", ""), os.X_OK):
        env["SHELL"] = shutil.which("bash") or shutil.which("zsh") or "/system/bin/sh"
    with (ROOT / "agent.log").open("ab") as log:
        p = subprocess.Popen(cmd, stdin=subprocess.PIPE if buf else subprocess.DEVNULL,
                             stdout=log, stderr=log, cwd=ROOT, start_new_session=True,
                             env=env)
        if buf:
            p.stdin.write(buf)
            p.stdin.close()
        PID.write_text(str(p.pid))
        (ROOT / "started-by").write_text(f"{action} {int(time.time())} PID {p.pid}")
        if action == "autostart":
            log.write(f"HiShell startup {int(time.time())} PID {p.pid}\n".encode())
        try:
            p.wait(timeout=3)
            sys.exit(f"Agent exited ({p.returncode}). See {log.name}")
        except subprocess.TimeoutExpired:
            print(f"Started (PID {p.pid}). Logs in {ROOT}/logs")


if __name__ == "__main__":
    main()
