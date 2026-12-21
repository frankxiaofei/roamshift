"""Migrate a real PostgreSQL database up, write a tenant row, then roll back."""

import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import time
import uuid

ROOT = Path(__file__).resolve().parents[2]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
BIN = TARGET / "debug/roamshift-control"
CONTEXT = os.environ.get("ROAMSHIFT_DOCKER_CONTEXT", "kiri")


def docker(*args, timeout=60):
    return subprocess.run(
        ["docker", "--context", CONTEXT, *args],
        cwd=ROOT,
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


def wait_ready(name):
    for _ in range(40):
        result = docker("exec", name, "pg_isready", "-U", "roamshift", "-d", "roamshift")
        if result.returncode == 0:
            return
        time.sleep(0.5)
    raise RuntimeError("postgres did not become ready")


def psql(name, sql):
    result = docker(
        "exec",
        name,
        "psql",
        "-U",
        "roamshift",
        "-d",
        "roamshift",
        "-v",
        "ON_ERROR_STOP=1",
        "-tA",
        "-c",
        sql,
    )
    if result.returncode != 0:
        raise RuntimeError(result.stderr or result.stdout)
    return result.stdout.strip()


def migrate(url, direction):
    env = os.environ.copy()
    env["DATABASE_URL"] = url
    env["ROAMSHIFT_MIGRATIONS"] = str(ROOT / "migrations")
    result = subprocess.run(
        [BIN, "migrate", direction],
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        raise RuntimeError(result.stderr or result.stdout)
    return json.loads(result.stdout.splitlines()[-1])


def main():
    image = docker("image", "inspect", "postgres:16-alpine", "--format", "{{.Id}}")
    if image.returncode != 0:
        print(json.dumps({"status": "BLOCKED", "reason": "postgres:16-alpine is missing"}))
        return 2
    password = secrets.token_hex(16)
    port = free_port()
    name = f"roamshift-pg-{uuid.uuid4().hex[:12]}"
    started = docker(
        "run",
        "-d",
        "--name",
        name,
        "--label",
        "roamshift.test=postgres",
        "-e",
        "POSTGRES_USER=roamshift",
        "-e",
        f"POSTGRES_PASSWORD={password}",
        "-e",
        "POSTGRES_DB=roamshift",
        "-p",
        f"127.0.0.1:{port}:5432",
        image.stdout.strip(),
    )
    if started.returncode != 0:
        raise RuntimeError(started.stderr)
    url = f"postgres://roamshift:{password}@127.0.0.1:{port}/roamshift"
    try:
        wait_ready(name)
        up = migrate(url, "up")
        if "001_base" not in up["versions"] and psql(name, "SELECT version FROM schema_migrations") != "001_base":
            # First apply should record 001_base. Re-running up is also valid if already applied.
            applied = psql(name, "SELECT version FROM schema_migrations WHERE version='001_base'")
            if applied != "001_base":
                raise RuntimeError(f"upgrade failed: {up}")
        tenant = f"tenant-{uuid.uuid4().hex[:8]}"
        psql(name, f"INSERT INTO tenant (tenant_id) VALUES ('{tenant}')")
        clock = psql(name, "SELECT now() > '2020-01-01'")
        if clock != "t":
            raise RuntimeError(f"database clock looks wrong: {clock}")
        down = migrate(url, "down")
        missing = docker(
            "exec",
            name,
            "psql",
            "-U",
            "roamshift",
            "-d",
            "roamshift",
            "-tA",
            "-c",
            "SELECT to_regclass('tenant')",
        )
        if missing.stdout.strip() not in ("",):
            raise RuntimeError(f"rollback left tenant table: {missing.stdout}")
        up_again = migrate(url, "up")
        restored = psql(name, "SELECT to_regclass('tenant')")
        if restored != "tenant":
            raise RuntimeError("second upgrade did not restore tenant")
        print(json.dumps({
            "event": "postgres_migrate_passed",
            "container": name,
            "image": image.stdout.strip(),
            "up": up,
            "down": down,
            "up_again": up_again,
            "tenant_probe": tenant,
        }))
        return 0
    finally:
        docker("rm", "-f", name)


if __name__ == "__main__":
    sys.exit(main())
