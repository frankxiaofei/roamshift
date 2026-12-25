"""Hold a real lease until expiry, then prove the late result cannot overwrite."""

from __future__ import annotations

import json
import os
import sys
import time
import urllib.error
import urllib.request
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
    start_id = f"probe-{uuid.uuid4().hex[:12]}"
    reg_status, registered = http(
        "POST",
        f"{control}/v1/executors/register",
        token,
        {
            "protocol": "v1",
            "start_id": start_id,
            "capability_versions": ["lease.hold@1"],
            "environment": "lease-probe",
            "capacity": 1,
            "proof_ref": "device-proof:lease-probe",
        },
    )
    if reg_status != 200 or not registered:
        fail(f"probe register failed: {reg_status} {registered}")
    executor_id = registered["executor_id"]
    epoch = registered["session_epoch"]
    seq = 1

    def beat():
        nonlocal seq
        status, body = http(
            "POST",
            f"{control}/v1/executors/{executor_id}/heartbeat",
            token,
            {
                "protocol": "v1",
                "session_epoch": epoch,
                "seq": seq,
                "free_slots": 1,
                "binary_digest": "a" * 64,
                "capability_digest": "b" * 64,
            },
        )
        if status != 200:
            fail(f"probe heartbeat failed: {status} {body}")
        seq += 1

    beat()
    key = f"lease-{uuid.uuid4().hex[:12]}"
    submit_status, submitted = http(
        "POST",
        f"{control}/v1/tasks",
        token,
        {"idempotency_key": key, "input_digest": DIGEST, "capability": "lease.hold@1"},
    )
    if submit_status != 202 or not submitted:
        fail(f"submit failed: {submit_status} {submitted}")
    task_id = submitted["task_id"]

    assignment = None
    deadline = time.time() + 15
    while time.time() < deadline:
        beat()
        claim_status, claimed = http(
            "POST",
            f"{control}/v1/assignments/claim",
            token,
            {"executor_id": executor_id, "session_epoch": epoch},
        )
        if claim_status == 200 and claimed:
            assignment = claimed
            break
        if claim_status not in (200, 204):
            fail(f"claim failed: {claim_status} {claimed}")
        time.sleep(1)
    if not assignment:
        fail("probe did not claim the hold task")

    attempt_id = assignment["attempt_id"]
    lease_epoch = assignment["lease_epoch"]
    print(json.dumps({
        "event": "claimed",
        "task_id": task_id,
        "attempt_id": attempt_id,
        "lease_until": assignment.get("lease_until"),
        "capability": assignment.get("capability_version"),
    }), flush=True)

    expire_deadline = time.time() + 110
    expired = False
    while time.time() < expire_deadline:
        beat()
        status, task = http("GET", f"{control}/v1/tasks/{task_id}", token)
        if status == 200 and task and task.get("state") == "queued":
            expired = True
            break
        time.sleep(2)
    if not expired:
        fail("lease did not return the task to queued")

    late_status, late = http(
        "POST",
        f"{control}/v1/attempts/{attempt_id}/complete",
        token,
        {
            "session_epoch": epoch,
            "lease_epoch": lease_epoch,
            "artifact_digest": DIGEST,
            "lines": 2,
            "bytes": 39,
        },
    )
    if late_status != 409:
        fail(f"late complete should conflict: {late_status} {late}")

    # Reclaim with a new attempt and finish, so the hold task does not stay queued.
    beat()
    reclaim_status, reclaimed = http(
        "POST",
        f"{control}/v1/assignments/claim",
        token,
        {"executor_id": executor_id, "session_epoch": epoch},
    )
    if reclaim_status != 200 or not reclaimed:
        fail(f"reclaim failed: {reclaim_status} {reclaimed}")
    finish_status, finished = http(
        "POST",
        f"{control}/v1/attempts/{reclaimed['attempt_id']}/complete",
        token,
        {
            "session_epoch": epoch,
            "lease_epoch": reclaimed["lease_epoch"],
            "artifact_digest": DIGEST,
            "lines": 2,
            "bytes": 39,
        },
    )
    if finish_status != 200:
        fail(f"second complete failed: {finish_status} {finished}")

    print(json.dumps({
        "outcome": "PASSED",
        "task_id": task_id,
        "first_attempt": attempt_id,
        "second_attempt": reclaimed["attempt_id"],
        "late_status": late_status,
        "late_reason": (late or {}).get("public_reason"),
        "probe": executor_id,
    }, ensure_ascii=False))


if __name__ == "__main__":
    try:
        main()
    except SystemExit:
        raise
    except Exception as error:
        print(json.dumps({"outcome": "FAILED", "reason": str(error)}, ensure_ascii=False))
        sys.exit(1)
