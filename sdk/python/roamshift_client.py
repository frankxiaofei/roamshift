"""Minimal Roamshift HTTP client for register, heartbeat, claim, renew, complete, and drain."""

from __future__ import annotations

import json
import urllib.error
import urllib.request


class RoamshiftError(RuntimeError):
    def __init__(self, status, body):
        super().__init__(f"roamshift http {status}: {body}")
        self.status = status
        self.body = body


class Client:
    def __init__(self, control, token, timeout=15):
        self.control = control.rstrip("/")
        self.token = token
        self.timeout = timeout

    def request(self, method, path, payload=None):
        data = None if payload is None else json.dumps(payload).encode()
        headers = {
            "Content-Type": "application/json",
            "Authorization": f"Bearer {self.token}",
        }
        request = urllib.request.Request(
            f"{self.control}{path}",
            data=data,
            headers=headers,
            method=method,
        )
        try:
            with urllib.request.urlopen(request, timeout=self.timeout) as response:
                raw = response.read().decode()
                body = json.loads(raw) if raw else None
                return response.status, body
        except urllib.error.HTTPError as error:
            raw = error.read().decode()
            try:
                body = json.loads(raw) if raw else None
            except json.JSONDecodeError:
                body = {"raw": raw}
            return error.code, body

    def require(self, method, path, payload=None, expected=(200,)):
        status, body = self.request(method, path, payload)
        if status not in expected:
            raise RoamshiftError(status, body)
        return body

    def register(
        self,
        start_id,
        capability_versions,
        environment,
        capacity=1,
        proof_ref=None,
    ):
        return self.require(
            "POST",
            "/v1/executors/register",
            {
                "protocol": "v1",
                "start_id": start_id,
                "capability_versions": capability_versions,
                "environment": environment,
                "capacity": capacity,
                "proof_ref": proof_ref or f"device-proof:{environment}",
            },
        )

    def heartbeat(
        self,
        executor_id,
        session_epoch,
        seq,
        free_slots=1,
        binary_digest="a" * 64,
        capability_digest="b" * 64,
    ):
        return self.require(
            "POST",
            f"/v1/executors/{executor_id}/heartbeat",
            {
                "protocol": "v1",
                "session_epoch": session_epoch,
                "seq": seq,
                "free_slots": free_slots,
                "binary_digest": binary_digest,
                "capability_digest": capability_digest,
            },
        )

    def claim(self, executor_id, session_epoch):
        status, body = self.request(
            "POST",
            "/v1/assignments/claim",
            {"executor_id": executor_id, "session_epoch": session_epoch},
        )
        if status == 204:
            return None
        if status != 200:
            raise RoamshiftError(status, body)
        return body

    def ack(self, assignment, seq=1):
        return self.require(
            "POST",
            f"/v1/attempts/{assignment['attempt_id']}/ack",
            {
                "session_epoch": assignment["session_epoch"],
                "lease_epoch": assignment["lease_epoch"],
                "seq": seq,
            },
        )

    def renew(self, assignment, seq=2):
        return self.require(
            "POST",
            f"/v1/attempts/{assignment['attempt_id']}/renew",
            {
                "session_epoch": assignment["session_epoch"],
                "lease_epoch": assignment["lease_epoch"],
                "seq": seq,
            },
        )

    def fail(self, assignment, reason="execute_failed"):
        return self.require(
            "POST",
            f"/v1/attempts/{assignment['attempt_id']}/fail",
            {
                "session_epoch": assignment["session_epoch"],
                "lease_epoch": assignment["lease_epoch"],
                "reason": reason,
            },
        )

    def complete(self, assignment, artifact_digest, lines, bytes_, answer=None):
        payload = {
            "session_epoch": assignment["session_epoch"],
            "lease_epoch": assignment["lease_epoch"],
            "artifact_digest": artifact_digest,
            "lines": lines,
            "bytes": bytes_,
        }
        if answer is not None:
            payload["answer"] = answer
        return self.require(
            "POST",
            f"/v1/attempts/{assignment['attempt_id']}/complete",
            payload,
        )

    def drain(self, executor_id):
        return self.require("POST", f"/v1/executors/{executor_id}/drain", {})

    def submit(self, idempotency_key, input_digest, capability, payload=None):
        body = {
            "idempotency_key": idempotency_key,
            "input_digest": input_digest,
            "capability": capability,
        }
        if payload is not None:
            body["payload"] = payload
        return self.require("POST", "/v1/tasks", body, expected=(202,))

    def get_task(self, task_id):
        return self.require("GET", f"/v1/tasks/{task_id}")

    def get_task_by_key(self, request_key):
        return self.require("GET", f"/v1/tasks/by-key/{request_key}")

    def cancel(self, task_id, state_version, reason="cancelled"):
        return self.require(
            "POST",
            f"/v1/tasks/{task_id}/cancel",
            {"state_version": state_version, "reason": reason},
        )

    def get_attempt(self, attempt_id):
        return self.require("GET", f"/v1/attempts/{attempt_id}")
