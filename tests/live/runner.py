"""Real dependency checks, log capture, and blocked-vs-failed accounting.

Missing external conditions return BLOCKED. This runner never substitutes
services, clocks, heartbeats, or recorded responses.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import uuid
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PASSED = "PASSED"
FAILED = "FAILED"
BLOCKED = "BLOCKED"
NOT_RUN = "NOT_RUN"


def utc_now() -> str:
    return datetime.now(timezone.utc).isoformat()


def log_event(handle, event: str, **fields) -> None:
    record = {"at": utc_now(), "event": event, **fields}
    line = json.dumps(record, ensure_ascii=False)
    handle.write(line + "\n")
    handle.flush()
    print(line, flush=True)


def run_logged(command: list[str], log_path: Path, timeout: int | None = None) -> int:
    with log_path.open("w", encoding="utf-8") as handle:
        completed = subprocess.run(
            command,
            cwd=ROOT,
            stdout=handle,
            stderr=subprocess.STDOUT,
            timeout=timeout,
            check=False,
        )
    return completed.returncode


def inspect_context(context: str) -> tuple[str | None, str | None]:
    try:
        endpoint = subprocess.run(
            [
                "docker",
                "context",
                "inspect",
                context,
                "--format",
                "{{.Endpoints.docker.Host}}",
            ],
            cwd=ROOT,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            check=False,
        )
    except FileNotFoundError:
        return None, "docker CLI is missing"
    if endpoint.returncode != 0:
        return None, endpoint.stderr.strip() or "docker context inspect failed"
    host = endpoint.stdout.strip()
    if not host.startswith("unix://"):
        return host, "Docker context is not a local Unix socket"
    return host, None


def image_present(context: str, image: str) -> tuple[str | None, str | None]:
    inspect = subprocess.run(
        ["docker", "--context", context, "image", "inspect", image, "--format", "{{.Id}}"],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        check=False,
    )
    if inspect.returncode != 0:
        return None, inspect.stderr.strip() or f"{image} is missing"
    return inspect.stdout.strip(), None


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--context", default="kiri")
    parser.add_argument("--image", default="alpine:3.20")
    parser.add_argument("--hermes", action="store_true")
    args = parser.parse_args()

    run_id = uuid.uuid4().hex
    started = utc_now()
    os.environ.setdefault("CARGO_TARGET_DIR", str(ROOT / "target"))
    log_root = Path(os.environ.get("ROAMSHIFT_LOG_DIR", ROOT / ".roamshift-logs"))
    log_dir = log_root / f"runner-{run_id}"
    log_dir.mkdir(parents=True, exist_ok=False)
    summary_path = log_dir / "summary.json"
    events_path = log_dir / "events.jsonl"

    cases: list[dict] = []

    def record(case_id: str, status: str, **fields) -> None:
        cases.append({"case_id": case_id, "status": status, **fields})

    with events_path.open("w", encoding="utf-8") as events:
        log_event(
            events,
            "start",
            run_id=run_id,
            started=started,
            context=args.context,
            image=args.image,
            log_dir=str(log_dir),
        )

        missing_tools = [name for name in ("cargo", "python3", "docker") if shutil.which(name) is None]
        if missing_tools:
            record("deps.tools", BLOCKED, missing=missing_tools)
            log_event(events, "blocked", case_id="deps.tools", missing=missing_tools)
        else:
            record("deps.tools", PASSED)

        fmt_code = run_logged(["cargo", "fmt", "--check"], log_dir / "fmt.log")
        record("rust.fmt", PASSED if fmt_code == 0 else FAILED, exit_code=fmt_code)

        clippy_code = run_logged(
            ["cargo", "clippy", "--locked", "--workspace", "--all-targets", "--", "-D", "warnings"],
            log_dir / "clippy.log",
        )
        record("rust.clippy", PASSED if clippy_code == 0 else FAILED, exit_code=clippy_code)

        test_code = run_logged(["cargo", "test", "--locked", "--workspace"], log_dir / "test.log")
        record("rust.test", PASSED if test_code == 0 else FAILED, exit_code=test_code)

        build_code = run_logged(["cargo", "build", "--locked", "--workspace"], log_dir / "build.log")
        record("rust.build", PASSED if build_code == 0 else FAILED, exit_code=build_code)

        endpoint, context_error = inspect_context(args.context)
        if context_error:
            record(
                "live.placement",
                BLOCKED,
                reason=context_error,
                endpoint=endpoint,
            )
            log_event(events, "blocked", case_id="live.placement", reason=context_error)
        else:
            image_id, image_error = image_present(args.context, args.image)
            if image_error:
                record("live.placement", BLOCKED, reason=image_error, endpoint=endpoint)
                log_event(events, "blocked", case_id="live.placement", reason=image_error)
            elif build_code != 0:
                record("live.placement", NOT_RUN, reason="workspace build failed")
            else:
                live_cmd = [
                    sys.executable,
                    str(ROOT / "tests/live.py"),
                    "--context",
                    args.context,
                    "--image",
                    args.image,
                ]
                if args.hermes:
                    live_cmd.append("--hermes")
                live_code = run_logged(live_cmd, log_dir / "live.log", timeout=180)
                record(
                    "live.placement",
                    PASSED if live_code == 0 else FAILED,
                    exit_code=live_code,
                    endpoint=endpoint,
                    image_id=image_id,
                    remote=False,
                )

        if args.hermes and shutil.which("hermes") is None:
            record("live.hermes", BLOCKED, reason="hermes CLI is missing")
        elif not args.hermes:
            record("live.hermes", NOT_RUN, reason="--hermes was not requested")

        record(
            "env.independent_linux",
            BLOCKED,
            reason="no authorized independent Linux host was provided",
        )
        record(
            "env.postgres",
            BLOCKED,
            reason="no local PostgreSQL listener or approved database DSN was provided",
        )

        leftover = subprocess.run(
            ["docker", "--context", args.context, "ps", "-aq", "--filter", "label=roamshift.job"],
            cwd=ROOT,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            check=False,
        )
        leftover_ids = [line for line in leftover.stdout.splitlines() if line.strip()]
        if leftover.returncode != 0:
            record("cleanup.containers", BLOCKED, reason=leftover.stderr.strip())
        elif leftover_ids:
            record("cleanup.containers", FAILED, leftover=leftover_ids)
        else:
            record("cleanup.containers", PASSED, leftover=[])

        finished = utc_now()
        summary = {
            "run_id": run_id,
            "started": started,
            "finished": finished,
            "head": subprocess.run(
                ["git", "rev-parse", "HEAD"],
                cwd=ROOT,
                stdout=subprocess.PIPE,
                text=True,
                check=True,
            ).stdout.strip(),
            "cases": cases,
            "counts": {
                status: sum(1 for case in cases if case["status"] == status)
                for status in (PASSED, FAILED, BLOCKED, NOT_RUN)
            },
        }
        summary_path.write_text(json.dumps(summary, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        log_event(events, "finished", **summary["counts"], summary=str(summary_path))

    if any(case["status"] == FAILED for case in cases):
        return 1
    if any(case["status"] == BLOCKED for case in cases):
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
