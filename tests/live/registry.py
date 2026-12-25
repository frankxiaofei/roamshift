"""Register two real local executor processes against the control service."""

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
    workers = []
    try:
        wait_pg(name)
        env = os.environ.copy()
        env["DATABASE_URL"] = url
        env["ROAMSHIFT_MIGRATIONS"] = str(ROOT / "migrations")
        migrated = subprocess.run([CONTROL, "migrate", "up"], cwd=ROOT, env=env, capture_output=True, text=True)
        if migrated.returncode != 0:
            raise RuntimeError(migrated.stderr)
        token_a = secrets.token_hex(24)
        token_b = secrets.token_hex(24)
        psql(name, "INSERT INTO tenant (tenant_id) VALUES ('tenant-a'), ('tenant-b')")
        psql(
            name,
            "INSERT INTO principal (tenant_id, subject_id, kind, token_digest) VALUES "
            f"('tenant-a','user-a','user','{digest(token_a)}'),"
            f"('tenant-b','user-b','user','{digest(token_b)}')",
        )
        port = free_port()
        control = start_control(url, port)
        base = f"http://127.0.0.1:{port}"
        schema = hashlib.sha256(b"file.measure.v1").hexdigest()
        status, created = http("POST", f"{base}/v1/agents", token_a, {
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
        if status != 200:
            raise RuntimeError(created)
        release_id = created["release_ids"][0]
        status, published = http("POST", f"{base}/v1/releases/{release_id}/publish", token_a, {})
        if status != 200:
            raise RuntimeError(published)
        rewrite = docker(
            "exec", name, "psql", "-U", "roamshift", "-d", "roamshift",
            "-c",
            "UPDATE capability_release SET schema_digest = '%s' WHERE release_id = '%s'"
            % ("b" * 64, release_id),
        )
        if rewrite.returncode == 0:
            raise RuntimeError("published release was rewritten")
        executor_ids = []
        for env_name in ("desktop", "linux"):
            start_id = uuid.uuid4().hex
            worker = subprocess.Popen(
                [sys.executable, "-c", "import time; time.sleep(30)"],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )
            workers.append(worker)
            status, registered = http("POST", f"{base}/v1/executors/register", token_a, {
                "protocol": "v1",
                "start_id": start_id,
                "capability_versions": ["file.measure@1"],
                "environment": env_name,
                "capacity": 1,
                "proof_ref": f"device-proof:{start_id}",
            })
            if status != 200:
                raise RuntimeError(registered)
            executor_ids.append(registered["executor_id"])
            status, again = http("POST", f"{base}/v1/executors/register", token_a, {
                "protocol": "v1",
                "start_id": start_id,
                "capability_versions": ["file.measure@1"],
                "environment": env_name,
                "capacity": 1,
                "proof_ref": f"device-proof:{start_id}",
            })
            if again.get("executor_id") != registered["executor_id"]:
                raise RuntimeError("register was not idempotent for the same start_id")
        status, listed = http("GET", f"{base}/v1/executors", token_a)
        if status != 200 or len(listed["executors"]) != 2:
            raise RuntimeError(listed)
        status, foreign = http("GET", f"{base}/v1/executors", token_b)
        if status != 200 or foreign["executors"]:
            raise RuntimeError(f"foreign tenant saw executors: {foreign}")
        status, drained = http("POST", f"{base}/v1/executors/{executor_ids[0]}/drain", token_a, {})
        if status != 200 or not drained.get("draining"):
            raise RuntimeError(drained)
        print(json.dumps({
            "event": "registry_passed",
            "release_id": release_id,
            "executors": executor_ids,
            "independent_linux": "BLOCKED",
        }))
        return 0
    finally:
        for worker in workers:
            worker.send_signal(signal.SIGTERM)
            worker.wait(timeout=5)
        if control and control.poll() is None:
            control.send_signal(signal.SIGTERM)
            control.wait(timeout=5)
        docker("rm", "-f", name)


if __name__ == "__main__":
    sys.exit(main())
