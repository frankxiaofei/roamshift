"""Dispatch one real read-only scheduled job to an explicitly selected Docker host."""

import argparse
import hashlib
import io
import json
from pathlib import Path
import re
import select
import subprocess
import sys
import tarfile
import uuid

from placement import ROOT, candidate, command, log, require, route

LABEL = "roamshift.job"


def package(raw):
    checksum = hashlib.sha256(raw).hexdigest()
    files = {
        "input": raw,
        "checksum": f"{checksum}  input\n".encode(),
        "worker": (ROOT / "examples/timed-worker.sh").read_bytes(),
    }
    stream = io.BytesIO()
    with tarfile.open(mode="w", fileobj=stream) as archive:
        for name, data in files.items():
            entry = tarfile.TarInfo(name)
            entry.size = len(data)
            entry.mode = 0o444
            archive.addfile(entry, io.BytesIO(data))
    return stream.getvalue()


def engine(args):
    endpoint = command(
        [
            "docker",
            "context",
            "inspect",
            args.context,
            "--format",
            "{{.Endpoints.docker.Host}}",
        ]
    )
    require(
        endpoint.startswith("ssh://" if args.remote else "unix://"),
        "Remote runs require an approved SSH Docker context and --remote",
    )
    return ["docker", "--context", args.context]


def submit(args):
    docker = engine(args)
    image = command([*docker, "image", "inspect", args.image, "--format", "{{.Id}}"])
    limits = [
        "--entrypoint",
        "sh",
        "--network",
        "none",
        "--user",
        "65534:65534",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--memory",
        "64m",
        "--pids-limit",
        "32",
        "--pull=never",
    ]
    raw = (ROOT / "Cargo.lock").read_bytes()
    probe = command(
        [
            *docker,
            "run",
            "--rm",
            *limits,
            "--read-only",
            image,
            "-ec",
            "command -v wc sha256sum mkdir >/dev/null && uname -s && date +%s",
        ]
    )
    system, clock = probe.splitlines()
    node = candidate(args.context, ["wc", system, "sha256sum"], 0, len(raw))
    require(
        route([node], ["wc", "Linux", "sha256sum"]) == args.context,
        "No compatible executor",
    )
    due = int(clock) + args.delay
    job = uuid.uuid4().hex
    cid = command(
        [
            *docker,
            "create",
            *limits,
            "--label",
            f"{LABEL}={job}",
            "--name",
            f"roamshift-{job}",
            "--env",
            f"DUE={due}",
            image,
            "/tmp/worker",
        ]
    )
    try:
        command([*docker, "cp", "-", f"{cid}:/tmp"], package(raw))
        command([*docker, "start", cid])
        log(
            "submitted",
            job=job,
            container=cid,
            due=due,
            context=args.context,
            remote=args.remote,
            image=image,
            digest=hashlib.sha256(raw).hexdigest(),
        )
    except BaseException:
        command([*docker, "rm", "-f", cid])
        raise


def owned(docker, job):
    require(re.fullmatch("[0-9a-f]{32}", job), "Invalid job ID")
    info = json.loads(
        command([*docker, "inspect", "--type", "container", f"roamshift-{job}"])
    )[0]
    require(info["Config"]["Labels"].get(LABEL) == job, "Job ownership mismatch")
    return info["Id"]


def wait_for_result(docker, cid, timeout):
    code = command([*docker, "wait", cid], timeout=timeout)
    lines = command([*docker, "logs", cid]).splitlines()
    log("worker_log", code=code, lines=lines)
    require(code == "0", "Worker failed")
    return lines


def verify(lines, submitted):
    raw = (ROOT / "Cargo.lock").read_bytes()
    require(
        hashlib.sha256(raw).hexdigest() == submitted["digest"], "Local input changed"
    )
    for key in ("claimed", "skipped", "completed", "recovered"):
        require(
            sum(line.startswith(key + " ") for line in lines) == 1,
            f"Expected one {key}",
        )
    receipt = next(line.split()[1:] for line in lines if line.startswith("completed "))
    start, count, size = map(int, receipt)
    delay = start - submitted["due"]
    require(0 <= delay <= 2, f"Timing error {delay}s")
    require((count, size) == (raw.count(b"\n"), len(raw)), "Result mismatch")
    require("recovered " + " ".join(receipt) in lines, "Receipt mismatch")
    log(
        "verified",
        job=submitted["job"],
        due=submitted["due"],
        started=start,
        delay_seconds=delay,
        lines=count,
        bytes=size,
    )
    return count, size


def wait_until_armed(docker, cid, due):
    with subprocess.Popen(
        [*docker, "logs", "--follow", cid],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    ) as stream:
        try:
            ready, _, _ = select.select([stream.stdout], [], [], 6)
            require(ready, "No worker startup event")
            line = stream.stdout.readline().strip()
            log("worker_start", line=line)
            require(line.startswith(f"waiting {due} "), "Worker failed to arm timer")
        finally:
            stream.terminate()


def exercise(args):
    docker = engine(args)
    child = [
        sys.executable,
        str(Path(__file__).resolve()),
        "submit",
        "--context",
        args.context,
        "--image",
        args.image,
        "--delay",
        str(args.delay),
    ]
    if args.remote:
        child.append("--remote")
    result = command(child, timeout=100)
    print(result, flush=True)
    submitted = json.loads(result.splitlines()[-1])
    cid = owned(docker, submitted["job"])
    try:
        require(cid == submitted["container"], "Container identity mismatch")
        log("submitter_exited", job=submitted["job"])
        wait_until_armed(docker, cid, submitted["due"])
        command([*docker, "kill", cid])
        command([*docker, "start", cid])
        lines = wait_for_result(docker, cid, args.delay + 40)
        require(
            sum(line.startswith("waiting ") for line in lines) == 2, "Missing restart"
        )
        command([*docker, "start", cid])
        return verify(wait_for_result(docker, cid, 30), submitted)
    finally:
        command([*docker, "rm", "-f", cid])
        log("removed", job=submitted["job"])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=["submit", "exercise", "status", "remove"])
    parser.add_argument("--context", required=True)
    parser.add_argument("--remote", action="store_true")
    parser.add_argument("--delay", type=int, default=15)
    parser.add_argument("--image", default="alpine:3.20")
    parser.add_argument("--job")
    parser.add_argument("--hermes", action="store_true", help="Ask local Hermes to analyze verified counts (uses model credits)")
    args = parser.parse_args()
    require(not args.hermes or args.action == "exercise", "Use --hermes with exercise")
    if args.action in ("submit", "exercise"):
        require(10 <= args.delay <= 86400, "Delay must be 10 to 86400 seconds")
        if args.action == "submit":
            submit(args)
            return
        counts = exercise(args)
        if args.hermes:
            from hermes_report import report
            report(*counts)
        return
    require(args.job, "Missing --job")
    docker = engine(args)
    cid = owned(docker, args.job)
    if args.action == "status":
        print(command([*docker, "logs", cid]))
    else:
        print(command([*docker, "rm", cid]))


if __name__ == "__main__":
    main()
