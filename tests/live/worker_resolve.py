"""Desktop worker registers, heartbeats, and resolve uses the live directory."""

from datetime import datetime, timedelta, timezone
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
WORKER = TARGET / "debug/roamshift-worker"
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


def rfc3339(hours=1):
    return (datetime.now(timezone.utc) + timedelta(hours=hours)).isoformat()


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
    control = worker = None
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
                "adapter": "desktop.wc",
                "cancel_supported": True,
                "receipt_supported": True,
            }],
        })
        http("POST", f"{base}/v1/releases/{created['release_ids'][0]}/publish", token, {})
        worker_env = os.environ.copy()
        worker_env["ROAMSHIFT_CONTROL"] = base
        worker_env["ROAMSHIFT_TOKEN"] = token
        worker_env["ROAMSHIFT_ENVIRONMENT"] = "desktop"
        worker = subprocess.Popen(
            [WORKER], cwd=ROOT, env=worker_env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True
        )
        registered = None
        deadline = time.time() + 8
        while time.time() < deadline:
            line = worker.stdout.readline()
            if not line:
                if worker.poll() is not None:
                    raise RuntimeError(worker.stderr.read())
                continue
            event = json.loads(line)
            if event.get("event") == "registered":
                registered = event["body"]
            if event.get("event") == "heartbeat":
                break
        if not registered:
            raise RuntimeError("worker did not register")
        lock = (ROOT / "Cargo.lock").read_bytes()
        resolve_body = {
            "protocol": "v1",
            "capability_id": "file.measure",
            "capability_version": "1",
            "resources": [{
                "ref_id": "cargo.lock",
                "version": "worktree",
                "digest": hashlib.sha256(lock).hexdigest(),
                "scope": "approved_snapshot",
                "expires_at": rfc3339(),
            }],
            "version_semantics": "approved_snapshot",
            "deadline": rfc3339(2),
            "budget_units": None,
        }
        status, decision = http("POST", f"{base}/v1/routes/resolve", token, resolve_body)
        if status != 200 or decision.get("outcome") != "selected":
            raise RuntimeError(decision)
        if decision.get("selected_executor_id") != registered["executor_id"]:
            raise RuntimeError(decision)
        latest = dict(resolve_body)
        latest["version_semantics"] = "latest_local"
        latest["resources"] = [{
            "ref_id": "cargo.lock",
            "version": "live",
            "digest": hashlib.sha256(lock).hexdigest(),
            "scope": "local_only",
            "expires_at": rfc3339(),
        }]
        status, local = http("POST", f"{base}/v1/routes/resolve", token, latest)
        if status != 200 or local.get("outcome") != "selected":
            raise RuntimeError(local)
        # Recommendation must not create tasks.
        tasks = psql(name, "SELECT to_regclass('task')")
        if tasks not in ("",):
            raise RuntimeError("resolve created unexpected task storage")
        linux = docker(
            "run", "--rm", "--network", "none", "--pull=never", "alpine:3.20",
            "wc", "-lc",
        )
        print(json.dumps({
            "event": "worker_resolve_passed",
            "executor_id": registered["executor_id"],
            "snapshot": decision["outcome"],
            "latest_local": local["outcome"],
            "linux_probe_without_control": linux.returncode,
            "linux_register": "BLOCKED",
            "linux_register_reason": "kiri containers cannot reach the Mac-hosted control listener, and linux cross-link failed",
        }))
        return 0
    finally:
        if worker and worker.poll() is None:
            worker.send_signal(signal.SIGTERM)
            try:
                worker.wait(timeout=5)
            except subprocess.TimeoutExpired:
                worker.kill()
        if control and control.poll() is None:
            control.send_signal(signal.SIGTERM)
            control.wait(timeout=5)
        docker("rm", "-f", name)


if __name__ == "__main__":
    sys.exit(main())
