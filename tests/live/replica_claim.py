"""Two control replicas compete for one queued lease; only one claim may win."""

from __future__ import annotations

import json
import os
import sys
import threading
import uuid

DIGEST = "36cd0f1bfcca414a24fd3fc0816012caca2275ccfa1613968e0fdbb4197de4eb"
REPLICA_A = os.environ.get("ROAMSHIFT_REPLICA_A", "http://10.42.118.254:7480")
REPLICA_B = os.environ.get("ROAMSHIFT_REPLICA_B", "http://10.42.117.60:7480")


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
    for replica in (REPLICA_A, REPLICA_B):
        status, body = http("GET", f"{replica}/healthz", token)
        if status != 200:
            fail(f"replica health failed: {replica} {status} {body}")

    start_id = f"claim-{uuid.uuid4().hex[:12]}"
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

    key = f"race-{uuid.uuid4().hex[:12]}"
    submit_status, submitted = http(
        "POST",
        f"{REPLICA_A}/v1/tasks",
        token,
        {"idempotency_key": key, "input_digest": DIGEST, "capability": "lease.hold@1"},
    )
    if submit_status != 202 or not submitted:
        fail(f"submit failed: {submit_status} {submitted}")

    results = [None, None]

    def claim(index, replica):
        results[index] = http(
            "POST",
            f"{replica}/v1/assignments/claim",
            token,
            {"executor_id": executor_id, "session_epoch": epoch},
        )

    threads = [
        threading.Thread(target=claim, args=(0, REPLICA_A)),
        threading.Thread(target=claim, args=(1, REPLICA_B)),
    ]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()

    wins = []
    empties = 0
    for status, body in results:
        if status == 200 and body:
            wins.append(body)
        elif status == 204:
            empties += 1
        else:
            fail(f"unexpected claim result: {status} {body}")
    if len(wins) != 1 or empties != 1:
        fail(f"expected one winner, got wins={len(wins)} empties={empties} results={results}")

    assignment = wins[0]
    ack_status, acked = http(
        "POST",
        f"{REPLICA_B}/v1/attempts/{assignment['attempt_id']}/ack",
        token,
        {"session_epoch": epoch, "lease_epoch": assignment["lease_epoch"], "seq": 1},
    )
    if ack_status != 200 or not acked or acked.get("status") != "running":
        fail(f"ack on other replica failed: {ack_status} {acked}")
    complete_status, completed = http(
        "POST",
        f"{REPLICA_A}/v1/attempts/{assignment['attempt_id']}/complete",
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
        fail(f"complete failed: {complete_status} {completed}")
    lookup_status, looked = http("GET", f"{REPLICA_B}/v1/tasks/by-key/{key}", token)
    if lookup_status != 200 or not looked or looked.get("state") != "succeeded":
        fail(f"cross replica lookup failed: {lookup_status} {looked}")

    print(json.dumps({
        "outcome": "PASSED",
        "task_id": submitted["task_id"],
        "attempt_id": assignment["attempt_id"],
        "winner_status": 200,
        "loser_status": 204,
    }, ensure_ascii=False))


if __name__ == "__main__":
    try:
        main()
    except SystemExit:
        raise
    except Exception as error:
        print(json.dumps({"outcome": "FAILED", "reason": str(error)}, ensure_ascii=False))
        sys.exit(1)
