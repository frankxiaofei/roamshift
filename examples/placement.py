"""Trusted adapter for local processes and explicitly approved Docker contexts."""

from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time

ROOT = Path(__file__).resolve().parents[1]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
ACCOUNT = str(os.getuid())


def log(event, **fields):
    print(
        json.dumps(
            dict(at=datetime.now(timezone.utc).isoformat(), event=event, **fields),
            ensure_ascii=False,
        ),
        flush=True,
    )


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def command(args, data=b"", timeout=30, **kwargs):
    return (
        subprocess.run(
            args,
            input=data,
            stdout=subprocess.PIPE,
            timeout=timeout,
            check=True,
            **kwargs,
        )
        .stdout.decode()
        .strip()
    )


def candidate(name, tools, elapsed, size=0, online=True):
    return dict(
        id=name,
        account=ACCOUNT,
        online=online,
        tools=tools,
        transfer_bytes=size,
        estimated_ms=round(elapsed * 1000),
    )


def route(candidates, requires, prefer=None, checks=None):
    query = dict(
        account=ACCOUNT,
        permitted=[c["id"] for c in candidates],
        requires=requires,
        prefer=prefer,
        candidates=candidates,
    )
    mode = "decide" if checks is None else "decide-live"
    request = query if checks is None else dict(query=query, checks=checks)
    start = time.monotonic()
    decision = json.loads(
        command(
            [TARGET / "debug/roamshift", mode], json.dumps(request).encode()
        )
    )
    log(
        "route",
        requires=requires,
        candidates=candidates,
        checks=checks,
        decision=decision,
        route_ms=round((time.monotonic() - start) * 1000, 2),
    )
    return decision["selected"]


def measure(context, image):
    data = (ROOT / "Cargo.lock").read_bytes()
    log("input", file="Cargo.lock", sha256=hashlib.sha256(data).hexdigest())
    docker = ["docker", "--context", context]
    endpoint = command(
        [
            "docker",
            "context",
            "inspect",
            context,
            "--format",
            "{{.Endpoints.docker.Host}}",
        ]
    )
    require(
        endpoint.startswith("unix://"), "Use a local Docker socket for the file check"
    )
    digest = command([*docker, "image", "inspect", image, "--format", "{{.Id}}"])
    log("image", image=image, digest=digest)
    container = [
        *docker,
        "run",
        "--pull=never",
        "--rm",
        "-i",
        "--network",
        "none",
        "--read-only",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--user",
        "65534:65534",
        digest,
    ]
    runners = {"desktop": [], "container": container}
    nodes = []
    for name, prefix in runners.items():
        start = time.monotonic()
        system = command([*prefix, "uname", "-sm"])
        command([*prefix, "wc", "-lc"])
        log("probe", node=name, system=system)
        nodes.append(
            candidate(
                name,
                ["wc", system.split()[0], "isolated" if prefix else "local"],
                time.monotonic() - start,
                len(data) if prefix else 0,
            )
        )
        nodes[-1]["checked_at_ms"] = time.time_ns() // 1_000_000
    checks = {
        c["id"]: dict(checked_at_ms=c.pop("checked_at_ms"), status="ready")
        for c in nodes
    }
    expected = [data.count(b"\n"), len(data)]
    for requires, target in [(["wc"], "desktop"), (["wc", "Linux", "isolated"], "container")]:
        selected = route(nodes, requires, checks=checks)
        require(selected == target, f"Unexpected executor {selected}")
        counts = list(
            map(int, command([*runners[selected], "wc", "-lc"], data).split())
        )
        log("wc", executor=selected, counts=counts, expected=expected)
        require(counts == expected, "File measurement mismatch")
    require(
        route(nodes, ["local", "isolated"], checks=checks) is None,
        "An impossible combination of capabilities must have no destination",
    )
    return expected
