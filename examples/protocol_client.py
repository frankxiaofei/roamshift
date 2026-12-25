"""Real caller-side protocol checks against the roamshift-protocol validator."""

from datetime import datetime, timedelta, timezone
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import uuid

ROOT = Path(__file__).resolve().parents[1]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
BIN = TARGET / "debug/roamshift-protocol"


def rfc3339(delta_hours=1):
    return (datetime.now(timezone.utc) + timedelta(hours=delta_hours)).isoformat()


def digest_of(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def validate(kind, payload, expect_ok=True):
    raw = json.dumps(payload).encode()
    result = subprocess.run(
        [BIN, "validate", kind],
        input=raw,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if expect_ok:
        if result.returncode != 0:
            raise RuntimeError(result.stderr.decode() or "validator rejected a caller payload")
        echoed = json.loads(result.stdout)
        if echoed["protocol"] != "v1":
            raise RuntimeError("validator changed protocol version")
        return echoed
    if result.returncode == 0:
        raise RuntimeError("validator accepted an illegal payload")
    error = json.loads(result.stderr)
    if "code" not in error or "public_reason" not in error:
        raise RuntimeError("validator error is missing public fields")
    return error


def main():
    lock = (ROOT / "Cargo.lock").read_bytes()
    digest = digest_of(lock)
    start_id = uuid.uuid4().hex
    register = {
        "protocol": "v1",
        "start_id": start_id,
        "capability_versions": ["file.measure@1"],
        "environment": "desktop",
        "capacity": 1,
        "proof_ref": f"device-proof:{start_id}",
    }
    validate("register", register)

    resolve = {
        "protocol": "v1",
        "capability_id": "file.measure",
        "capability_version": "1",
        "resources": [
            {
                "ref_id": "cargo.lock",
                "version": "worktree",
                "digest": digest,
                "scope": "approved_snapshot",
                "expires_at": rfc3339(),
            }
        ],
        "version_semantics": "approved_snapshot",
        "deadline": rfc3339(2),
        "budget_units": None,
    }
    validate("resolve", resolve)

    illegal = dict(resolve)
    illegal["version_semantics"] = "latest_local"
    validate("resolve", illegal, expect_ok=False)

    heartbeat = {
        "protocol": "v1",
        "session_epoch": 1,
        "seq": 1,
        "free_slots": 1,
        "binary_digest": digest,
        "capability_digest": digest_of(b"file.measure@1"),
        "grant_admin": True,
    }
    validate("heartbeat", heartbeat, expect_ok=False)

    print(json.dumps({"event": "protocol_client_passed", "digest": digest}, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
