"""Real dual-tenant auth, device binding, and two local control replicas."""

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
BIN = TARGET / "debug/roamshift-control"
CONTEXT = os.environ.get("ROAMSHIFT_DOCKER_CONTEXT", "kiri")


def docker(*args, timeout=60):
    return subprocess.run(
        ["docker", "--context", CONTEXT, *args],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        timeout=timeout,
        check=False,
    )


def free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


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


def digest(token):
    return hashlib.sha256(token.encode()).hexdigest()


def http(url, token=None):
    headers = {}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    request = urllib.request.Request(url, headers=headers)
    try:
        with urllib.request.urlopen(request, timeout=3) as response:
            return response.status, json.loads(response.read().decode())
    except urllib.error.HTTPError as error:
        body = error.read().decode()
        try:
            parsed = json.loads(body)
        except json.JSONDecodeError:
            parsed = {"raw": body}
        return error.code, parsed


def start_control(url, port):
    env = os.environ.copy()
    env["DATABASE_URL"] = url
    env["ROAMSHIFT_MIGRATIONS"] = str(ROOT / "migrations")
    env["ROAMSHIFT_BIND"] = f"127.0.0.1:{port}"
    proc = subprocess.Popen(
        [BIN], cwd=ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True
    )
    deadline = time.time() + 8
    while time.time() < deadline:
        line = proc.stdout.readline()
        if line and json.loads(line).get("event") == "listening":
            return proc
        if proc.poll() is not None:
            raise RuntimeError(proc.stderr.read())
    proc.kill()
    raise RuntimeError("replica did not listen")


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
    replicas = []
    try:
        wait_pg(name)
        env = os.environ.copy()
        env["DATABASE_URL"] = url
        env["ROAMSHIFT_MIGRATIONS"] = str(ROOT / "migrations")
        migrated = subprocess.run([BIN, "migrate", "up"], cwd=ROOT, env=env, capture_output=True, text=True)
        if migrated.returncode != 0:
            raise RuntimeError(migrated.stderr)
        token_a = secrets.token_hex(24)
        token_b = secrets.token_hex(24)
        token_svc = secrets.token_hex(24)
        psql(name, "INSERT INTO tenant (tenant_id) VALUES ('tenant-a'), ('tenant-b')")
        psql(
            name,
            "INSERT INTO principal (tenant_id, subject_id, kind, token_digest) VALUES "
            f"('tenant-a','user-a','user','{digest(token_a)}'),"
            f"('tenant-b','user-b','user','{digest(token_b)}'),"
            f"('tenant-a','svc-a','service','{digest(token_svc)}')",
        )
        psql(name, "INSERT INTO device_binding (tenant_id, device_id, subject_id) VALUES ('tenant-a','device-a','user-a')")
        psql(name, "INSERT INTO private_object (tenant_id, object_id, subject_id) VALUES ('tenant-a','obj-a','user-a')")
        port1, port2 = free_port(), free_port()
        replicas = [start_control(url, port1), start_control(url, port2)]
        status, body = http(f"http://127.0.0.1:{port1}/v1/objects/obj-a", token_a)
        if status != 200 or body.get("object_id") != "obj-a":
            raise RuntimeError(f"owner read failed: {status} {body}")
        status, body = http(f"http://127.0.0.1:{port2}/v1/objects/obj-a", token_b)
        if status != 404:
            raise RuntimeError(f"cross-tenant read was not hidden: {status} {body}")
        status, _ = http(f"http://127.0.0.1:{port1}/v1/objects/obj-a")
        if status != 401:
            raise RuntimeError("missing token was not rejected")
        status, body = http(f"http://127.0.0.1:{port1}/v1/devices/device-a", token_a)
        if status != 200:
            raise RuntimeError(f"device bind lookup failed: {status} {body}")
        status, _ = http(f"http://127.0.0.1:{port2}/v1/devices/device-a", token_b)
        if status != 404:
            raise RuntimeError("foreign device binding leaked")
        replicas[0].send_signal(signal.SIGTERM)
        replicas[0].wait(timeout=5)
        status, body = http(f"http://127.0.0.1:{port2}/readyz")
        if status != 200 or body.get("status") != "ready":
            raise RuntimeError(f"surviving replica not ready: {status} {body}")
        status, body = http(f"http://127.0.0.1:{port2}/v1/objects/obj-a", token_a)
        if status != 200:
            raise RuntimeError("surviving replica lost tenant data")
        denied = psql(name, "SELECT count(*) FROM auth_audit WHERE outcome='denied'")
        if int(denied) < 1:
            raise RuntimeError("cross-tenant denial was not audited")
        print(json.dumps({
            "event": "auth_isolation_passed",
            "replicas": [port1, port2],
            "denied_audits": int(denied),
            "cluster": "local_two_process",
            "independent_cluster": "BLOCKED",
        }))
        return 0
    finally:
        for proc in replicas:
            if proc.poll() is None:
                proc.send_signal(signal.SIGTERM)
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
        docker("rm", "-f", name)


if __name__ == "__main__":
    sys.exit(main())
