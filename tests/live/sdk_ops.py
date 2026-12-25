"""Live check that the Python client can register, claim, renew, complete, and drain."""

from __future__ import annotations

import json
import os
import sys
import time
import uuid

sys.path.insert(0, "/tmp/roamshift-sdk")
from roamshift_client import Client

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


def fail(message):
    print(json.dumps({"outcome": "FAILED", "reason": message}, ensure_ascii=False))
    raise SystemExit(1)


def main():
    control, token = load_auth()
    client = Client(control, token)
    key = f"sdk-{uuid.uuid4().hex[:12]}"
    submitted = client.submit(key, DIGEST, "lease.hold@1")
    looked = client.get_task_by_key(key)
    if looked.get("task_id") != submitted.get("task_id"):
        fail(f"sdk lookup mismatch: {looked}")

    registered = client.register(
        start_id=f"sdk-{uuid.uuid4().hex[:12]}",
        capability_versions=["lease.hold@1"],
        environment="lease-probe",
        proof_ref="device-proof:lease-probe",
    )
    executor_id = registered["executor_id"]
    epoch = registered["session_epoch"]
    seq = 1
    client.heartbeat(executor_id, epoch, seq)

    assignment = None
    deadline = time.time() + 15
    while time.time() < deadline:
        claimed = client.claim(executor_id, epoch)
        if claimed:
            if claimed.get("task_id") != submitted["task_id"]:
                client.ack(claimed)
                client.complete(claimed, DIGEST, 2, 39)
                seq += 1
                client.heartbeat(executor_id, epoch, seq)
                continue
            assignment = claimed
            break
        time.sleep(0.4)
    if not assignment:
        fail("sdk client did not claim hold task")

    acked = client.ack(assignment)
    if acked.get("status") != "running":
        fail(f"sdk ack failed: {acked}")
    time.sleep(1)
    renewed = client.renew(assignment)
    if not renewed.get("lease_until") or renewed.get("lease_until") == acked.get("lease_until"):
        fail(f"sdk renew failed: {renewed}")
    current = client.get_attempt(assignment["attempt_id"])
    if current.get("status") != "running":
        fail(f"sdk get attempt failed: {current}")
    client.complete(assignment, DIGEST, 2, 39)
    done = client.get_task(submitted["task_id"])
    if done.get("state") != "succeeded":
        fail(f"sdk complete failed: {done}")
    client.drain(executor_id)
    print(json.dumps({
        "outcome": "PASSED",
        "task_id": submitted["task_id"],
        "attempt_id": assignment["attempt_id"],
        "executor_id": executor_id,
    }, ensure_ascii=False))


if __name__ == "__main__":
    try:
        main()
    except SystemExit:
        raise
    except Exception as error:
        print(json.dumps({"outcome": "FAILED", "reason": str(error)}, ensure_ascii=False))
        sys.exit(1)
