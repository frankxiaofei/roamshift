"""Start the real control service on loopback, probe health, then SIGTERM it."""

import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parents[2]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
BIN = TARGET / "debug/roamshift-control"


def free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def get(url):
    request = urllib.request.Request(url, headers={"x-request-id": "boot-check"})
    with urllib.request.urlopen(request, timeout=2) as response:
        body = json.loads(response.read().decode())
        return response.status, dict(response.headers), body


def refuse_nonlocal():
    env = os.environ.copy()
    env["ROAMSHIFT_BIND"] = "0.0.0.0:7480"
    env.pop("ROAMSHIFT_ALLOW_NONLOCAL", None)
    result = subprocess.run(
        [BIN],
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        timeout=3,
        check=False,
    )
    if result.returncode == 0:
        raise RuntimeError("non-loopback bind was accepted")
    if "non-loopback" not in result.stderr and "non-loopback" not in result.stdout:
        raise RuntimeError(result.stderr or result.stdout or "missing refusal reason")


def main():
    if not BIN.exists():
        raise SystemExit(f"missing {BIN}")
    refuse_nonlocal()
    port = free_port()
    env = os.environ.copy()
    env["ROAMSHIFT_BIND"] = f"127.0.0.1:{port}"
    proc = subprocess.Popen(
        [BIN],
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        deadline = time.time() + 5
        listening = None
        while time.time() < deadline:
            line = proc.stdout.readline()
            if not line:
                if proc.poll() is not None:
                    raise RuntimeError(proc.stderr.read())
                continue
            event = json.loads(line)
            if event.get("event") == "listening":
                listening = event
                break
        if not listening:
            raise RuntimeError("control service did not report listening")
        health_status, health_headers, health = get(f"http://127.0.0.1:{port}/healthz")
        ready_status, _, ready = get(f"http://127.0.0.1:{port}/readyz")
        if health_status != 200 or health.get("status") != "ok":
            raise RuntimeError(f"health failed: {health}")
        if ready_status != 200 or ready.get("status") not in ("ready", "ready_no_database"):
            raise RuntimeError(f"ready failed: {ready}")
        if health_headers.get("x-request-id") != "boot-check" and health_headers.get("X-Request-Id") != "boot-check":
            # urllib may normalize header names.
            if "boot-check" not in str(health_headers):
                raise RuntimeError(f"missing request id: {health_headers}")
        proc.send_signal(signal.SIGTERM)
        try:
            code = proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            raise RuntimeError("control service ignored SIGTERM")
        if code != 0:
            raise RuntimeError(f"control exit {code}: {proc.stderr.read()}")
        print(json.dumps({
            "event": "control_boot_passed",
            "addr": listening["addr"],
            "health": health,
            "ready": ready,
        }))
        return 0
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)


if __name__ == "__main__":
    sys.exit(main())
