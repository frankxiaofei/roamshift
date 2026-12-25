"""Submit one read-only measure task and let the desktop worker finish it."""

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


def digest_token(token):
    return hashlib.sha256(token.encode()).hexdigest()


def http(method, url, token=None, payload=None):
    data = None if payload is None else json.dumps(payload).encode()
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    request = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=5) as response:
            raw = response.read().decode()
            return response.status, json.loads(raw) if raw else None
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
            f"('tenant-a','user-a','user','{digest_token(token)}')",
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
                "scope": "local_only",
                "effect": "read",
                "adapter": "desktop.wc",
                "cancel_supported": True,
                "receipt_supported": True,
            }],
        })
        http("POST", f"{base}/v1/releases/{created['release_ids'][0]}/publish", token, {})
        raw = (ROOT / "Cargo.lock").read_bytes()
        expected = [raw.count(b"\n"), len(raw)]
        input_digest = hashlib.sha256(raw).hexdigest()
        status, submitted = http("POST", f"{base}/v1/tasks", token, {
            "idempotency_key": "measure-1",
            "input_digest": input_digest,
            "capability": "file.measure@1",
        })
        if status != 202:
            raise RuntimeError(submitted)
        status, again = http("POST", f"{base}/v1/tasks", token, {
            "idempotency_key": "measure-1",
            "input_digest": input_digest,
            "capability": "file.measure@1",
        })
        if again.get("task_id") != submitted.get("task_id"):
            raise RuntimeError("same key did not reuse task")
        status, conflict = http("POST", f"{base}/v1/tasks", token, {
            "idempotency_key": "measure-1",
            "input_digest": input_digest,
            "capability": "file.measure@1",
            "extra": True,
        })
        if status != 409:
            raise RuntimeError(f"changed payload was not rejected: {status} {conflict}")
        worker_env = os.environ.copy()
        worker_env["ROAMSHIFT_CONTROL"] = base
        worker_env["ROAMSHIFT_TOKEN"] = token
        worker_env["ROAMSHIFT_ENVIRONMENT"] = "desktop"
        worker_env["ROAMSHIFT_INPUT"] = str(ROOT / "Cargo.lock")
        worker = subprocess.Popen(
            [WORKER], cwd=ROOT, env=worker_env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True
        )
        deadline = time.time() + 15
        task = None
        while time.time() < deadline:
            _, task = http("GET", f"{base}/v1/tasks/{submitted['task_id']}", token)
            if task and task.get("state") == "succeeded":
                break
            if worker.poll() is not None:
                raise RuntimeError(worker.stderr.read())
            time.sleep(0.3)
        if not task or task.get("state") != "succeeded":
            raise RuntimeError(f"task did not succeed: {task}")
        independent = subprocess.check_output(["wc", "-lc", str(ROOT / "Cargo.lock")], text=True).split()
        if [task["attempt"]["lines"], task["attempt"]["bytes"]] != expected:
            raise RuntimeError(task)
        if [int(independent[0]), int(independent[1])] != expected:
            raise RuntimeError("independent wc mismatch")
        print(json.dumps({
            "event": "dispatch_passed",
            "task_id": submitted["task_id"],
            "counts": expected,
            "artifact_digest": task["attempt"]["artifact_digest"],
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
