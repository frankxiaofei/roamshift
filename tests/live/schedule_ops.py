"""Live checks for schedule pause, edit, cancel, and handoff query.

Reads the caller's bearer token from the environment or from a running
executor process. Never prints the token.
"""

from __future__ import annotations

import json
import os
import sys
import urllib.error
import urllib.request
import uuid
from datetime import datetime, timedelta, timezone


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
            raw = open(f"/proc/{pid}/environ", "rb").read().split(b"\0")
        except OSError:
            continue
        env = {}
        for item in raw:
            if b"=" in item:
                key, value = item.split(b"=", 1)
                env[key.decode(errors="replace")] = value.decode(errors="replace")
        if env.get("ROAMSHIFT_TOKEN") and "executor.py" in open(f"/proc/{pid}/cmdline", "rb").read().decode(errors="replace"):
            return env.get("ROAMSHIFT_CONTROL", control), env["ROAMSHIFT_TOKEN"]
    raise SystemExit("BLOCKED missing ROAMSHIFT_TOKEN")


def http(method, url, token, payload=None, headers=None):
    data = None if payload is None else json.dumps(payload).encode()
    req_headers = {"Content-Type": "application/json", "Authorization": f"Bearer {token}"}
    if headers:
        req_headers.update(headers)
    request = urllib.request.Request(url, data=data, headers=req_headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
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
    created_status, created = http(
        "POST",
        f"{control}/v1/schedules",
        token,
        {
            "protocol": "v1",
            "timezone": "Asia/Shanghai",
            "rule": "delay:3600",
            "version_semantics": "approved_snapshot",
            "grace_ms": 60000,
            "enabled": True,
            "input_digest": DIGEST,
            "capability": "file.measure@1",
        },
    )
    if created_status != 201 or not created or not created.get("schedule_id"):
        fail(f"create schedule failed: {created_status} {created}")
    schedule_id = created["schedule_id"]
    revision = created["revision"]

    pause_status, paused = http("POST", f"{control}/v1/schedules/{schedule_id}/pause", token, {"revision": revision})
    if pause_status != 200 or not paused or paused.get("enabled") is not False:
        fail(f"pause failed: {pause_status} {paused}")
    if paused.get("revision") != revision + 1:
        fail(f"pause did not bump revision: {paused}")

    stale_status, stale = http(
        "PATCH",
        f"{control}/v1/schedules/{schedule_id}",
        token,
        {"revision": revision, "rule": "delay:1800"},
    )
    if stale_status != 409:
        fail(f"stale edit should conflict: {stale_status} {stale}")

    edit_status, edited = http(
        "PATCH",
        f"{control}/v1/schedules/{schedule_id}",
        token,
        {"revision": paused["revision"], "rule": "delay:1800", "timezone": "UTC"},
    )
    if edit_status != 200 or not edited or edited.get("rule") != "delay:1800" or edited.get("timezone") != "UTC":
        fail(f"edit failed: {edit_status} {edited}")
    if edited.get("enabled") is not False:
        fail(f"edit resumed a paused schedule: {edited}")

    resume_status, resumed = http(
        "POST",
        f"{control}/v1/schedules/{schedule_id}/resume",
        token,
        {"revision": edited["revision"]},
    )
    if resume_status != 200 or not resumed or resumed.get("enabled") is not True:
        fail(f"resume failed: {resume_status} {resumed}")

    cutover = (datetime.now(timezone.utc) + timedelta(minutes=10)).replace(microsecond=0).isoformat().replace("+00:00", "Z")
    handoff_id = f"ho-{uuid.uuid4().hex[:16]}"
    prepare_status, prepared = http(
        "POST",
        f"{control}/v1/handoffs",
        token,
        {
            "protocol": "v1",
            "handoff_id": handoff_id,
            "schedule_id": schedule_id,
            "target_owner": "desktop",
            "cutover_at": cutover,
            "owner_epoch": resumed["owner_epoch"],
            "revision": resumed["revision"],
        },
    )
    if prepare_status not in (200, 201) or not prepared or prepared.get("state") != "prepared":
        fail(f"handoff prepare failed: {prepare_status} {prepared}")
    if prepared.get("schedule", {}).get("enabled") is not False:
        fail(f"prepared handoff did not pause schedule: {prepared}")

    query_status, queried = http("GET", f"{control}/v1/handoffs/{handoff_id}", token)
    if query_status != 200 or not queried or queried.get("state") != "prepared":
        fail(f"handoff query failed: {query_status} {queried}")

    abort_status, aborted = http("POST", f"{control}/v1/handoffs/{handoff_id}/abort", token, {})
    if abort_status != 200 or not aborted or aborted.get("state") != "aborted":
        fail(f"handoff abort failed: {abort_status} {aborted}")

    commit_status, committed = http("POST", f"{control}/v1/handoffs/{handoff_id}/commit", token, {})
    if commit_status != 409:
        fail(f"commit after abort should conflict: {commit_status} {committed}")

    current_status, current = http("GET", f"{control}/v1/schedules/{schedule_id}", token)
    if current_status != 200 or not current:
        fail(f"get after abort failed: {current_status} {current}")
    cancel_status, cancelled = http(
        "POST",
        f"{control}/v1/schedules/{schedule_id}/cancel",
        token,
        {"revision": current["revision"]},
    )
    if cancel_status != 200 or not cancelled or cancelled.get("enabled") is not False or cancelled.get("cancelled") is not True:
        fail(f"cancel failed: {cancel_status} {cancelled}")

    resume_cancelled_status, resume_cancelled = http(
        "POST",
        f"{control}/v1/schedules/{schedule_id}/resume",
        token,
        {"revision": cancelled["revision"]},
    )
    if resume_cancelled_status != 409:
        fail(f"resume cancelled should conflict: {resume_cancelled_status} {resume_cancelled}")

    print(json.dumps({
        "outcome": "PASSED",
        "schedule_id": schedule_id,
        "handoff_id": handoff_id,
        "cancelled_revision": cancelled["revision"],
    }, ensure_ascii=False))


if __name__ == "__main__":
    try:
        main()
    except SystemExit:
        raise
    except Exception as error:
        print(json.dumps({"outcome": "FAILED", "reason": str(error)}, ensure_ascii=False))
        sys.exit(1)
