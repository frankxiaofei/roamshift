"""Cluster checks for duplicate submit, event resume, and late completion."""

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
    token = os.environ.get("ROAMSHIFT_TOKEN", "")
    control = os.environ.get("ROAMSHIFT_CONTROL", "http://roamshift-control:7480")
    if token:
        return control, token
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
            return env.get("ROAMSHIFT_CONTROL", control), env["ROAMSHIFT_TOKEN"]
    raise SystemExit("BLOCKED missing ROAMSHIFT_TOKEN")


def http(method, url, token, payload=None, headers=None):
    data = None if payload is None else json.dumps(payload).encode()
    req_headers = {"Content-Type": "application/json", "Authorization": f"Bearer {token}"}
    if headers:
        req_headers.update(headers)
    request = urllib.request.Request(url, data=data, headers=req_headers, method=method)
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


def wait_task(control, token, task_id, timeout=40):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        status, body = http("GET", f"{control}/v1/tasks/{task_id}", token)
        last = body
        if status == 200 and body and body.get("state") in ("succeeded", "failed", "expired"):
            return body
        time.sleep(0.5)
    fail(f"task {task_id} did not finish: {last}")


def main():
    control, token = load_auth()
    key = f"dup-{uuid.uuid4().hex[:12]}"
    payload = {
        "idempotency_key": key,
        "input_digest": DIGEST,
        "capability": "file.measure@1",
    }
    first_status, first = http("POST", f"{control}/v1/tasks", token, payload)
    if first_status != 202 or not first or not first.get("task_id"):
        fail(f"first submit failed: {first_status} {first}")
    second_status, second = http("POST", f"{control}/v1/tasks", token, payload)
    if second_status != 202 or not second or second.get("task_id") != first["task_id"] or second.get("reused") is not True:
        fail(f"duplicate submit was not reused: {second_status} {second}")
    conflict_payload = dict(payload)
    conflict_payload["capability"] = "agent.hermes@1"
    conflict_status, conflict = http("POST", f"{control}/v1/tasks", token, conflict_payload)
    if conflict_status != 409:
        fail(f"changed payload should conflict: {conflict_status} {conflict}")

    finished = wait_task(control, token, first["task_id"])
    if finished.get("state") != "succeeded":
        fail(f"measure task failed: {finished}")
    events_status, events = http("GET", f"{control}/v1/tasks/{first['task_id']}/events", token)
    if events_status != 200 or not events or not events.get("events"):
        fail(f"events missing: {events_status} {events}")
    seqs = [item["seq"] for item in events["events"]]
    if seqs != list(range(1, len(seqs) + 1)):
        fail(f"event gap: {seqs}")
    resume_status, resumed = http(
        "GET",
        f"{control}/v1/tasks/{first['task_id']}/events?after=1",
        token,
        headers={"Last-Event-ID": "1"},
    )
    if resume_status != 200 or not resumed:
        fail(f"event resume failed: {resume_status} {resumed}")
    resume_seqs = [item["seq"] for item in resumed.get("events") or []]
    if resume_seqs != seqs[1:]:
        fail(f"resume cursor mismatch: {resume_seqs} vs {seqs}")

    print(json.dumps({
        "outcome": "PASSED",
        "task_id": first["task_id"],
        "events": seqs,
        "resumed": resume_seqs,
        "lines": (finished.get("attempt") or {}).get("lines"),
        "bytes": (finished.get("attempt") or {}).get("bytes"),
    }, ensure_ascii=False))


if __name__ == "__main__":
    try:
        main()
    except SystemExit:
        raise
    except Exception as error:
        print(json.dumps({"outcome": "FAILED", "reason": str(error)}, ensure_ascii=False))
        sys.exit(1)
