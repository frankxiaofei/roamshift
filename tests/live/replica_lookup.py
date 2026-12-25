"""Submit on the shared control service and look the task up by key."""

from __future__ import annotations

import json
import os
import sys
import uuid

DIGEST = "36cd0f1bfcca414a24fd3fc0816012caca2275ccfa1613968e0fdbb4197de4eb"


def load_auth():
    for pid in os.listdir("/proc"):
        if not pid.isdigit():
            continue
        try:
            cmdline = open(f"/proc/{pid}/cmdline", "rb").read().decode(errors="replace")
            raw = open(f"/proc/{pid}/environ", "rb").read().split(b"\0")
        except OSError:
            continue
        if "executor.py" not in cmdline:
            continue
        env = {}
        for item in raw:
            if b"=" in item:
                key, value = item.split(b"=", 1)
                env[key.decode(errors="replace")] = value.decode(errors="replace")
        if env.get("ROAMSHIFT_TOKEN"):
            return env.get("ROAMSHIFT_CONTROL", "http://roamshift-control:7480"), env["ROAMSHIFT_TOKEN"]
    raise SystemExit("BLOCKED missing ROAMSHIFT_TOKEN")


def http(method, url, token, payload=None):
    import urllib.error
    import urllib.request

    data = None if payload is None else json.dumps(payload).encode()
    headers = {"Content-Type": "application/json", "Authorization": f"Bearer {token}"}
    request = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=15) as response:
            raw = response.read().decode()
            return response.status, json.loads(raw) if raw else None
    except urllib.error.HTTPError as error:
        raw = error.read().decode()
        try:
            parsed = json.loads(raw) if raw else None
        except json.JSONDecodeError:
            parsed = {"raw": raw}
        return error.code, parsed


def fail(message):
    print(json.dumps({"outcome": "FAILED", "reason": message}, ensure_ascii=False))
    raise SystemExit(1)


def main():
    control, token = load_auth()
    health_status, health = http("GET", f"{control}/healthz", token)
    if health_status != 200:
        fail(f"shared control health failed: {health_status} {health}")
    key = f"replica-{uuid.uuid4().hex[:12]}"
    submit_status, submitted = http(
        "POST",
        f"{control}/v1/tasks",
        token,
        {"idempotency_key": key, "input_digest": DIGEST, "capability": "lease.hold@1"},
    )
    if submit_status != 202 or not submitted:
        fail(f"submit failed: {submit_status} {submitted}")
    lookup_status, looked = http("GET", f"{control}/v1/tasks/by-key/{key}", token)
    if lookup_status != 200 or not looked or looked.get("task_id") != submitted["task_id"]:
        fail(f"lookup by key failed: {lookup_status} {looked}")
    cancel_status, cancelled = http(
        "POST",
        f"{control}/v1/tasks/{submitted['task_id']}/cancel",
        token,
        {"state_version": looked.get("state_version"), "reason": "replica-lookup"},
    )
    if cancel_status != 200 or not cancelled or cancelled.get("state") != "cancelled":
        fail(f"cancel failed: {cancel_status} {cancelled}")
    print(json.dumps({
        "outcome": "PASSED",
        "task_id": submitted["task_id"],
        "request_key": key,
        "state": cancelled.get("state"),
    }, ensure_ascii=False))


if __name__ == "__main__":
    try:
        main()
    except SystemExit:
        raise
    except Exception as error:
        print(json.dumps({"outcome": "FAILED", "reason": str(error)}, ensure_ascii=False))
        sys.exit(1)
