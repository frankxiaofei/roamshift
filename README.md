# Roamshift

**Which parts of an agent's job can keep running when you close your laptop?**

[中文](README.zh-CN.md) · [Live runs](https://github.com/frankxiaofei/roamshift/actions/workflows/live.yml) · [Routing contract](docs/placement.md) · [24-hour test plan](docs/roadmap.md)

Say you ask an agent to prepare a report at 9 AM. If tonight's snapshot is enough, an authorized worker can take it now. If the report needs tomorrow's edits in a desktop app, the agent should wait for that device. The two requests sound almost identical. They need different execution plans.

Roamshift is an early Rust project for making that decision across local and remote workers. The goal is to keep agents like Hermes, Pi and dsh useful around the clock, without copying an entire desktop session.

## Try a real handoff

Use macOS or Linux with Rust 1.85+, Python 3.10+ and a running Docker daemon accessible through a Unix socket. The demo uses this repository's `Cargo.lock` as its only input file.

```sh
cargo build --locked
docker pull alpine:3.20
python3 tests/live.py --context "$(docker context show)"
```

1. Probe the host and a network-disabled Linux container. For an ordinary count, Rust picks the host to avoid moving bytes. Require isolated Linux and the container wins. Require both local-only and isolated capabilities and neither qualifies.
2. Submit a 15-second timer and let the submitter exit. Kill and restart the waiting container. Two processes race to claim the job when it becomes due.
3. Check the SHA-256 digest and count newlines and bytes. Restart the container after completion and verify that it reads the saved receipt. The test removes the container.

To have an installed, configured **Hermes** CLI analyze the receipt, append `--hermes`. This makes a real, potentially billable model call through your local Hermes profile. Use a dedicated profile with tools disabled. The prompt contains two counts. The container receives no agent credentials.

```sh
python3 tests/live.py --context "$(docker context show)" --hermes
```

One run on macOS arm64 with Linux arm64 and Hermes CLI 0.16.0 produced the following results.

| Observation | Result |
| --- | --- |
| Host and container | Both counted 114 newlines and 2,870 bytes |
| Two contenders | One claim, one skip, one completion |
| Restart after completion | The same timestamp and counts were recovered |
| Hermes answer and independent decimal calculation | Both returned 25.18 bytes per line |

The [first GitHub-hosted Linux run](https://github.com/frankxiaofei/roamshift/actions/runs/50723512432) also recovered one receipt after two restarts. CI runs without Hermes or model credentials.

A local Docker daemon can sleep with your laptop. This experiment proves the worker can outlive the submitting process. A separate always-on host is needed for offline execution.

## Try a separate host

Use an existing, trusted Docker context over SSH with Alpine 3.20 already present. This example sends the lockfile, checksum and fixed worker script to that host. It never mounts the project. The remote timer uses the worker's clock. Record the `job` value from the submitted event.

```sh
python3 examples/scheduled.py submit --remote --context "$SSH_CONTEXT" --delay 300
# Later, set JOB to the returned job ID.
python3 examples/scheduled.py status --remote --context "$SSH_CONTEXT" --job "$JOB"
python3 examples/scheduled.py remove --remote --context "$SSH_CONTEXT" --job "$JOB"
```

The job and receipt live in the container until you remove it. Use a trusted host and image. Access to the Docker daemon is privileged. This path needs independent verification on your host.

## Where it stands

The Rust library and CLI decide placement. The example adapters probe real tools and execute one bounded, read-only workload. The optional Hermes step runs on the submitting machine after verification. A durable cloud scheduler, unattended agent execution, portable skills, scoped connector grants, and Pi and dsh integrations are [planned](docs/roadmap.md).

What task would you trust to run while your laptop is offline? [Describe the input it needs and what must stay on your machine.](https://github.com/frankxiaofei/roamshift/issues)
