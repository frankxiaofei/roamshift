"""Real cluster executor for Roamshift. Uses the process environment and live HTTP."""

from __future__ import annotations

import hashlib
import json
import os
import subprocess
import threading
import time
import urllib.error
import urllib.request
import uuid


def env(name, default=None):
    value = os.environ.get(name, default)
    if value is None or value == "":
        raise RuntimeError(f"{name} is required")
    return value


def log(event, **data):
    print(json.dumps({"event": event, **data}, ensure_ascii=False), flush=True)


def http(method, url, token=None, payload=None, timeout=30, headers=None):
    body = None if payload is None else json.dumps(payload).encode()
    req_headers = {"Content-Type": "application/json"}
    if token:
        req_headers["Authorization"] = f"Bearer {token}"
    if headers:
        req_headers.update(headers)
    request = urllib.request.Request(url, data=body, headers=req_headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            raw = response.read()
            parsed = json.loads(raw.decode()) if raw else None
            return response.status, parsed, raw
    except urllib.error.HTTPError as error:
        raw = error.read()
        try:
            parsed = json.loads(raw.decode()) if raw else None
        except json.JSONDecodeError:
            parsed = {"raw": raw.decode(errors="replace")}
        return error.code, parsed, raw
    except urllib.error.URLError as error:
        return 599, {"error": str(error.reason)}, b""


def probe_measure():
    subprocess.run(["wc", "-c"], input=b"", check=True, stdout=subprocess.PIPE)
    subprocess.run(["uname", "-s"], check=True, stdout=subprocess.PIPE)


def probe_hermes(wrapper):
    status, body, _ = http("GET", f"{wrapper}/api/v1/health", timeout=8)
    if status != 200:
        raise RuntimeError(f"hermes health failed: {status} {body}")
    log("hermes_health", body=body)


def execute_measure(assignment):
    path = env("ROAMSHIFT_INPUT")
    data = open(path, "rb").read()
    digest = hashlib.sha256(data).hexdigest()
    if digest != assignment["input_digest"]:
        raise RuntimeError("local input digest does not match assignment")
    output = subprocess.check_output(["wc", "-lc", path], text=True).split()
    return {
        "lines": int(output[0]),
        "bytes": int(output[1]),
        "artifact_digest": digest,
    }


def execute_hermes(wrapper, assignment):
    payload = assignment.get("payload") or {}
    prompt = payload.get("prompt") or (payload.get("input") or {}).get("text")
    if not prompt:
        raise RuntimeError("hermes prompt missing")
    session_id = assignment["attempt_id"]
    status, body, _ = http(
        "POST",
        f"{wrapper}/api/v1/runs",
        payload={
            "session_id": session_id,
            "agent_type": "general",
            "input": {"kind": "text", "text": prompt},
            "instructions": "Answer with a short factual result. Use no tools.",
            "context": {"skills": [], "uploads": [], "upload_relations": []},
        },
        headers={"X-Trace-Id": session_id},
        timeout=30,
    )
    if status not in (200, 202):
        raise RuntimeError(f"hermes submit failed: {status} {body}")
    run_id = body["runtime_run_id"]
    request = urllib.request.Request(
        f"{wrapper}/api/v1/runs/{run_id}/events",
        headers={"Accept": "text/event-stream"},
        method="GET",
    )
    answer = []
    completed = False
    with urllib.request.urlopen(request, timeout=180) as response:
        buffer = ""
        while True:
            chunk = response.read(256)
            if not chunk:
                break
            buffer += chunk.decode(errors="replace")
            while "\n\n" in buffer:
                block, buffer = buffer.split("\n\n", 1)
                event_type = ""
                data_line = ""
                for line in block.splitlines():
                    if line.startswith("event:"):
                        event_type = line.split(":", 1)[1].strip()
                    elif line.startswith("data:"):
                        data_line = line.split(":", 1)[1].strip()
                if not data_line:
                    continue
                try:
                    envelope = json.loads(data_line)
                except json.JSONDecodeError:
                    envelope = {}
                if not event_type:
                    event_type = envelope.get("event_type") or envelope.get("type") or ""
                payload = envelope.get("payload") if isinstance(envelope.get("payload"), dict) else envelope
                if event_type == "message.delta":
                    delta = payload.get("delta") or payload.get("text") or ""
                    if delta:
                        answer.append(delta)
                if event_type == "run.completed":
                    completed = True
                    if not answer:
                        text = (
                            payload.get("final_output")
                            or ((payload.get("output") or {}).get("text"))
                            or payload.get("text")
                            or envelope.get("final_output")
                            or ""
                        )
                        if text:
                            answer.append(text)
                if event_type == "run.failed":
                    raise RuntimeError(f"hermes run failed: {envelope}")
            if completed:
                break
    text = "".join(answer)
    if not completed:
        raise RuntimeError("hermes run did not complete")
    digest = hashlib.sha256(text.encode()).hexdigest()
    return {
        "lines": 1,
        "bytes": len(text.encode()),
        "artifact_digest": digest,
        "answer": text,
        "runtime_run_id": run_id,
    }


def main():
    control = env("ROAMSHIFT_CONTROL")
    token = env("ROAMSHIFT_TOKEN")
    environment = os.environ.get("ROAMSHIFT_ENVIRONMENT", "linux")
    capabilities = [
        item.strip()
        for item in os.environ.get("ROAMSHIFT_CAPABILITIES", "file.measure@1").split(",")
        if item.strip()
    ]
    wrapper = os.environ.get("ROAMSHIFT_HERMES_WRAPPER", "http://127.0.0.1:10086")
    if any(item.startswith("file.measure") for item in capabilities):
        probe_measure()
    if "agent.hermes@1" in capabilities:
        probe_hermes(wrapper)
    start_id = os.environ.get("ROAMSHIFT_START_ID") or uuid.uuid4().hex
    binary = hashlib.sha256(open(__file__, "rb").read()).hexdigest()
    capability = hashlib.sha256(",".join(capabilities).encode()).hexdigest()

    def register(current_start_id):
        while True:
            status, registered, _ = http(
                "POST",
                f"{control}/v1/executors/register",
                token,
                {
                    "protocol": "v1",
                    "start_id": current_start_id,
                    "capability_versions": capabilities,
                    "environment": environment,
                    "capacity": 1,
                    "proof_ref": f"workload-proof:{environment}",
                },
            )
            if status == 200:
                log("registered", body=registered)
                return registered["executor_id"], registered["session_epoch"]
            log("register_retry", status=status, body=registered)
            time.sleep(2)

    executor_id, epoch = register(start_id)
    seq_box = {"seq": 1}
    seq_lock = threading.Lock()

    def next_seq():
        with seq_lock:
            current = seq_box["seq"]
            seq_box["seq"] += 1
            return current

    def heartbeat():
        current = next_seq()
        status, beat, _ = http(
            "POST",
            f"{control}/v1/executors/{executor_id}/heartbeat",
            token,
            {
                "protocol": "v1",
                "session_epoch": epoch,
                "seq": current,
                "free_slots": 1,
                "binary_digest": binary,
                "capability_digest": capability,
            },
        )
        return status, beat, current

    def lease_write(assignment, action):
        return http(
            "POST",
            f"{control}/v1/attempts/{assignment['attempt_id']}/{action}",
            token,
            {
                "session_epoch": assignment["session_epoch"],
                "lease_epoch": assignment["lease_epoch"],
            },
        )

    def keep_lease(assignment, stop):
        while not stop.wait(15):
            status, beat, current = heartbeat()
            if status != 200:
                log("heartbeat_retry", status=status, body=beat)
            else:
                log("heartbeat", seq=current)
            renew_status, renewed, _ = lease_write(assignment, "renew")
            if renew_status != 200:
                log("renew_failed", status=renew_status, body=renewed)
            else:
                log("renewed", attempt_id=assignment["attempt_id"], lease_until=(renewed or {}).get("lease_until"))

    while True:
        status, beat, current = heartbeat()
        if status != 200:
            log("heartbeat_retry", status=status, body=beat)
            start_id = uuid.uuid4().hex
            executor_id, epoch = register(start_id)
            seq_box["seq"] = 1
            time.sleep(1)
            continue
        log("heartbeat", seq=current)
        status, assignment, _ = http(
            "POST",
            f"{control}/v1/assignments/claim",
            token,
            {"executor_id": executor_id, "session_epoch": epoch},
        )
        if status == 200:
            ack_status, acked, _ = lease_write(assignment, "ack")
            if ack_status != 200:
                log("ack_failed", status=ack_status, body=acked)
                time.sleep(1)
                continue
            stop = threading.Event()
            keeper = threading.Thread(target=keep_lease, args=(assignment, stop), daemon=True)
            keeper.start()
            try:
                capability_version = assignment.get("capability_version")
                if capability_version == "agent.hermes@1":
                    result = execute_hermes(wrapper, assignment)
                else:
                    result = execute_measure(assignment)
                status, completed, _ = http(
                    "POST",
                    f"{control}/v1/attempts/{assignment['attempt_id']}/complete",
                    token,
                    {
                        "session_epoch": assignment["session_epoch"],
                        "lease_epoch": assignment["lease_epoch"],
                        "artifact_digest": result["artifact_digest"],
                        "lines": result["lines"],
                        "bytes": result["bytes"],
                        "answer": result.get("answer"),
                    },
                )
                if status != 200:
                    raise RuntimeError(f"complete failed: {status} {completed}")
                log("completed", result=result, receipt=completed)
            except Exception as error:
                fail_status, failed, _ = lease_write(assignment, "fail")
                log(
                    "execute_failed",
                    error=str(error),
                    attempt_id=assignment.get("attempt_id"),
                    fail_status=fail_status,
                    fail_body=failed,
                )
            finally:
                stop.set()
                keeper.join(timeout=2)
        elif status not in (204, 599):
            log("claim_retry", status=status, body=assignment)
        time.sleep(1)


if __name__ == "__main__":
    main()
