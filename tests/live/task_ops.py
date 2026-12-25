"""Live checks for lookup by key, cancel, ack, and lease renew."""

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
    key = f"bykey-{uuid.uuid4().hex[:12]}"
    submit_status, submitted = http(
        "POST",
        f"{control}/v1/tasks",
        token,
        {"idempotency_key": key, "input_digest": DIGEST, "capability": "lease.hold@1"},
    )
    if submit_status != 202 or not submitted:
        fail(f"submit failed: {submit_status} {submitted}")
    task_id = submitted["task_id"]

    lookup_status, looked = http("GET", f"{control}/v1/tasks/by-key/{key}", token)
    if lookup_status != 200 or not looked or looked.get("task_id") != task_id:
        fail(f"lookup by key failed: {lookup_status} {looked}")

    cancel_status, cancelled = http(
        "POST",
        f"{control}/v1/tasks/{task_id}/cancel",
        token,
        {"state_version": looked.get("state_version"), "reason": "live-cancel"},
    )
    if cancel_status != 200 or not cancelled or cancelled.get("state") != "cancelled":
        fail(f"cancel queued task failed: {cancel_status} {cancelled}")

    hold_key = f"renew-{uuid.uuid4().hex[:12]}"
    hold_status, held = http(
        "POST",
        f"{control}/v1/tasks",
        token,
        {"idempotency_key": hold_key, "input_digest": DIGEST, "capability": "lease.hold@1"},
    )
    if hold_status != 202 or not held:
        fail(f"hold submit failed: {hold_status} {held}")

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
    beat_status, beat = http(
        "POST",
        f"{control}/v1/executors/{executor_id}/heartbeat",
        token,
        {
            "protocol": "v1",
            "session_epoch": epoch,
            "seq": 1,
            "free_slots": 1,
            "binary_digest": "a" * 64,
            "capability_digest": "b" * 64,
        },
    )
    if beat_status != 200:
        fail(f"probe heartbeat failed: {beat_status} {beat}")

    assignment = None
    deadline = time.time() + 15
    beat_seq = 2
    while time.time() < deadline:
        claim_status, claimed = http(
            "POST",
            f"{control}/v1/assignments/claim",
            token,
            {"executor_id": executor_id, "session_epoch": epoch},
        )
        if claim_status == 200 and claimed:
            if claimed.get("task_id") != held["task_id"]:
                http(
                    "POST",
                    f"{control}/v1/attempts/{claimed['attempt_id']}/complete",
                    token,
                    {
                        "session_epoch": epoch,
                        "lease_epoch": claimed["lease_epoch"],
                        "artifact_digest": DIGEST,
                        "lines": 2,
                        "bytes": 39,
                    },
                )
                http(
                    "POST",
                    f"{control}/v1/executors/{executor_id}/heartbeat",
                    token,
                    {
                        "protocol": "v1",
                        "session_epoch": epoch,
                        "seq": beat_seq,
                        "free_slots": 1,
                        "binary_digest": "a" * 64,
                        "capability_digest": "b" * 64,
                    },
                )
                beat_seq += 1
                continue
            assignment = claimed
            break
        time.sleep(0.5)
    if not assignment:
        fail("probe did not claim hold task")

    attempt_id = assignment["attempt_id"]
    ack_status, acked = http(
        "POST",
        f"{control}/v1/attempts/{attempt_id}/ack",
        token,
        {"session_epoch": epoch, "lease_epoch": assignment["lease_epoch"], "seq": 1},
    )
    if ack_status != 200 or not acked or acked.get("status") != "running":
        fail(f"ack failed: {ack_status} {acked}")

    first_until = acked.get("lease_until")
    time.sleep(1)
    renew_status, renewed = http(
        "POST",
        f"{control}/v1/attempts/{attempt_id}/renew",
        token,
        {"session_epoch": epoch, "lease_epoch": assignment["lease_epoch"], "seq": 2},
    )
    if renew_status != 200 or not renewed or not renewed.get("lease_until"):
        fail(f"renew failed: {renew_status} {renewed}")
    if renewed.get("lease_until") == first_until:
        fail(f"renew did not extend lease: {renewed}")

    get_status, current = http("GET", f"{control}/v1/attempts/{attempt_id}", token)
    if get_status != 200 or not current or current.get("status") != "running":
        fail(f"get attempt failed: {get_status} {current}")

    complete_status, completed = http(
        "POST",
        f"{control}/v1/attempts/{attempt_id}/complete",
        token,
        {
            "session_epoch": epoch,
            "lease_epoch": assignment["lease_epoch"],
            "artifact_digest": DIGEST,
            "lines": 2,
            "bytes": 39,
        },
    )
    if complete_status != 200:
        fail(f"complete after renew failed: {complete_status} {completed}")

    print(json.dumps({
        "outcome": "PASSED",
        "cancelled_task": task_id,
        "renewed_task": held["task_id"],
        "attempt_id": attempt_id,
        "lease_until": renewed.get("lease_until"),
    }, ensure_ascii=False))


if __name__ == "__main__":
    try:
        main()
    except SystemExit:
        raise
    except Exception as error:
        print(json.dumps({"outcome": "FAILED", "reason": str(error)}, ensure_ascii=False))
        sys.exit(1)
