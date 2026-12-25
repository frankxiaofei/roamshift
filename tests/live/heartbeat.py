"""Heartbeat with real database time: stale executors leave the catalog."""

import hashlib
import json
import os
from pathlib import Path
import secrets
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request
import uuid

ROOT = Path(__file__).resolve().parents[2]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
CONTROL = TARGET / "debug/roamshift-control"
CONTEXT = os.environ.get("ROAMSHIFT_DOCKER_CONTEXT", "kiri")


def docker(*args, timeout=60):
    return subprocess.run(
        ["docker", "--context", CONTEXT, *args],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=timeout, check=False,
    )


def free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def digest(token):
    return hashlib.sha256(token.encode()).hexdigest()


def http(method, url, token=None, payload=None):
    data = None if payload is None else json.dumps(payload).encode()
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    request = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=5) as response:
            return response.status, json.loads(response.read().decode())
    except urllib.error.HTTPError as error:
        raw = error.read().decode()
        try:
            parsed = json.loads(raw)
        except json.JSONDecodeError:
            parsed = {"raw": raw}
        return error.code, parsed


def wait_pg(name):
    for _ in range(40):
        if docker("exec", name, "pg_isready", "-U", "roamshift", "-d", "roamshift").returncode == 0:
            return
        time.sleep(0.5)
    raise RuntimeError("postgres not ready")


def psql(name, sql):
    result = docker(
        "exec", name, "psql", "-U", "roamshift", "-d", "roamshift",
        "-v", "ON_ERROR_STOP=1", "-tA", "-c", sql,
    )
    if result.returncode != 0:
        raise RuntimeError(result.stderr or result.stdout)
    return result.stdout.strip()


def start_control(url, port):
    env = os.environ.copy()
    env["DATABASE_URL"] = url
    env["ROAMSHIFT_MIGRATIONS"] = str(ROOT / "migrations")
    env["ROAMSHIFT_BIND"] = f"127.0.0.1:{port}"
    proc = subprocess.Popen(
        [CONTROL], cwd=ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True
    )
    deadline = time.time() + 8
    while time.time() < deadline:
        line = proc.stdout.readline()
        if line and json.loads(line).get("event") == "listening":
            return proc
        if proc.poll() is not None:
            raise RuntimeError(proc.stderr.read())
    proc.kill()
    raise RuntimeError("control did not listen")


def main():
    image = docker("image", "inspect", "postgres:16-alpine", "--format", "{{.Id}}")
    if image.returncode != 0:
        print(json.dumps({"status": "BLOCKED", "reason": "postgres image missing"}))
        return 2
    password = secrets.token_hex(16)
    pg_port = free_port()
    name = f"roamshift-pg-{uuid.uuid4().hex[:12]}"
    started = docker(
        "run", "-d", "--name", name, "--label", "roamshift.test=postgres",
        "-e", "POSTGRES_USER=roamshift", "-e", f"POSTGRES_PASSWORD={password}",
        "-e", "POSTGRES_DB=roamshift", "-p", f"127.0.0.1:{pg_port}:5432",
        image.stdout.strip(),
    )
    if started.returncode != 0:
        raise RuntimeError(started.stderr)
    url = f"postgres://roamshift:{password}@127.0.0.1:{pg_port}/roamshift"
    control = None
    try:
        wait_pg(name)
        env = os.environ.copy()
        env["DATABASE_URL"] = url
        env["ROAMSHIFT_MIGRATIONS"] = str(ROOT / "migrations")
        migrated = subprocess.run([CONTROL, "migrate", "up"], cwd=ROOT, env=env, capture_output=True, text=True)
        if migrated.returncode != 0:
            raise RuntimeError(migrated.stderr)
        token = secrets.token_hex(24)
        psql(name, "INSERT INTO tenant (tenant_id) VALUES ('tenant-a')")
        psql(
            name,
            "INSERT INTO principal (tenant_id, subject_id, kind, token_digest) VALUES "
            f"('tenant-a','user-a','user','{digest(token)}')",
        )
        port = free_port()
        control = start_control(url, port)
        base = f"http://127.0.0.1:{port}"
        schema = hashlib.sha256(b"file.measure.v1").hexdigest()
        _, created = http("POST", f"{base}/v1/agents", token, {
            "protocol": "v1",
            "name": "measure",
            "capabilities": [{
                "capability_id": "file.measure",
                "version": "1",
                "schema_digest": schema,
                "scope": "approved_snapshot",
                "effect": "read",
                "adapter": "linux.wc",
                "cancel_supported": True,
                "receipt_supported": True,
            }],
        })
        release_id = created["release_ids"][0]
        http("POST", f"{base}/v1/releases/{release_id}/publish", token, {})
        start_id = uuid.uuid4().hex
        _, registered = http("POST", f"{base}/v1/executors/register", token, {
            "protocol": "v1",
            "start_id": start_id,
            "capability_versions": ["file.measure@1"],
            "environment": "desktop",
            "capacity": 1,
            "proof_ref": f"device-proof:{start_id}",
        })
        executor_id = registered["executor_id"]
        epoch = registered["session_epoch"]
        binary = hashlib.sha256(CONTROL.read_bytes()).hexdigest()
        status, beat = http("POST", f"{base}/v1/executors/{executor_id}/heartbeat", token, {
            "protocol": "v1",
            "session_epoch": epoch,
            "seq": 1,
            "free_slots": 1,
            "binary_digest": binary,
            "capability_digest": schema,
        })
        if status != 200:
            raise RuntimeError(beat)
        status, replay = http("POST", f"{base}/v1/executors/{executor_id}/heartbeat", token, {
            "protocol": "v1",
            "session_epoch": epoch,
            "seq": 1,
            "free_slots": 1,
            "binary_digest": binary,
            "capability_digest": schema,
        })
        if status == 200:
            raise RuntimeError("replayed heartbeat extended the session")
        _, listed = http("GET", f"{base}/v1/executors", token)
        if len(listed["executors"]) != 1:
            raise RuntimeError(listed)
        time.sleep(46)
        _, stale = http("GET", f"{base}/v1/executors", token)
        if stale["executors"]:
            raise RuntimeError(f"stale executor still listed: {stale}")
        new_start = uuid.uuid4().hex
        _, reconnected = http("POST", f"{base}/v1/executors/register", token, {
            "protocol": "v1",
            "start_id": new_start,
            "capability_versions": ["file.measure@1"],
            "environment": "desktop",
            "capacity": 1,
            "proof_ref": f"device-proof:{new_start}",
        })
        if reconnected["executor_id"] != executor_id or reconnected["session_epoch"] != epoch + 1:
            raise RuntimeError(reconnected)
        status, old = http("POST", f"{base}/v1/executors/{executor_id}/heartbeat", token, {
            "protocol": "v1",
            "session_epoch": epoch,
            "seq": 2,
            "free_slots": 1,
            "binary_digest": binary,
            "capability_digest": schema,
        })
        if status == 200:
            raise RuntimeError("old session epoch heartbeat was accepted")
        print(json.dumps({
            "event": "heartbeat_passed",
            "executor_id": executor_id,
            "old_epoch": epoch,
            "new_epoch": reconnected["session_epoch"],
            "waited_seconds": 46,
        }))
        return 0
    finally:
        if control and control.poll() is None:
            control.send_signal(signal.SIGTERM)
            control.wait(timeout=5)
        docker("rm", "-f", name)


if __name__ == "__main__":
    sys.exit(main())
