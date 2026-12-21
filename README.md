<h1 align="center">Roamshift</h1>

<p align="center"><strong>One agent. More than one machine.</strong></p>

<p align="center">
  Roamshift is a Rust library and CLI that helps agents choose where to run each task.<br>
  Keep work close to its data, use a remote worker when it qualifies, and explain when neither can run it.
</p>

<p align="center">
  <a href="#quickstart"><b>Quickstart</b></a> ·
  <a href="docs/placement.md">Routing contract</a> ·
  <a href="docs/roadmap.md">24-hour test plan</a> ·
  <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <a href="https://github.com/frankxiaofei/roamshift/actions/workflows/live.yml"><img src="https://github.com/frankxiaofei/roamshift/actions/workflows/live.yml/badge.svg?branch=main" alt="Live execution on Linux"></a>
</p>

## What happens when you close your laptop?

“Have the report ready at 9 AM.” One detail changes where the agent can do the work.

- **Use tonight's export.** An approved snapshot can go to an always-on worker before the laptop goes offline.
- **Use the spreadsheet as it looks at 9 AM.** If only the laptop can read the live workbook, last night's export would give the wrong answer. The agent should explain what it needs and wait, if the deadline allows.

The user knows which data matters. The runtime knows which machines can access it. **Roamshift turns those constraints into a placement decision** that different agents can share.

> **Prototype.** The Rust selector, a one-shot Docker worker and a local Hermes example run today. The report above illustrates the goal. A persistent cloud scheduler, unattended agent runs, and Pi and dsh integrations are [on the roadmap](docs/roadmap.md).

## Why a shared execution layer?

A scheduler decides **when** work is due. An agent decides **what** to do. Device availability and permissions can change between runs. **Which machine is allowed and able to do it now?**

| What changes between runs | What Roamshift gives the runtime |
| --- | --- |
| A tool is available on only one machine | Require that capability or bind the task to a specific device. A preferred worker can never override either constraint. |
| A device goes offline or its model access expires | In live mode, exclude workers without a successful check from the last 60 seconds. Return a reason for each exclusion. |
| Several workers qualify | Prefer the one that needs the fewest input bytes transferred. If the file is already local, it can stay there. |
| No worker qualifies | Return `selected: null`. The caller can wait, ask for access or report a missed deadline without silently relaxing a requirement. |

Suppose you have connected a Linux worker to Hermes and want Pi to use it too. Once the Pi adapter describes its tasks and supplies the same worker information, it can reuse the placement rules. You can change the ranking or health check policy in one place. Each agent keeps its own planning loop, memory and tools.

The selector only needs metadata. The runtime can choose a worker **before sending the file or starting a model call**.

## One file, three decisions

The [live demo](tests/live.py) probes a host and a network-disabled Linux container. It changes the required capabilities while keeping the input file fixed.

![A plain wc stays on the desktop. Requiring isolated Linux selects the container. Requiring local and isolated together selects neither.](docs/assets/placement.svg)

The `wc` command counts newlines and bytes. The adapter assigns `local` to the host and `isolated` to the container. Neither offers both. The third decision is as useful as the first two. It tells the agent that both workers lack a required capability.

## Quickstart

Use macOS or Linux with Git, Rust 1.85+, Python 3.10+ and a running Docker daemon on a Unix socket. The default run needs no model credentials.

```sh
git clone https://github.com/frankxiaofei/roamshift.git
cd roamshift
cargo build --locked
docker pull alpine:3.20
python3 tests/live.py --context "$(docker context show)"
```

After the three decisions, the test submits a 15-second timer. The submitter exits. The test kills the waiting container, restarts it before the deadline, then starts it again after completion to check the saved result. It removes the container at the end.

| What to look for | [Observed on GitHub-hosted Linux](https://github.com/frankxiaofei/roamshift/actions/runs/50723651073) |
| --- | --- |
| Host and container count the same `Cargo.lock` | Both reported 114 newlines and 2,870 bytes |
| Two processes compete for the job | One `claimed`, one `skipped`, one `completed` |
| The same container starts again | `recovered` returned the original timestamp and counts |

This shows a worker outliving its submitter. A local Docker daemon can still sleep with the laptop. Deleting the container loses the receipt, and the claim only coordinates processes in that container.

### Add Hermes

With a configured local Hermes CLI, run the same experiment and ask Hermes to calculate bytes per line. This makes a potentially billable model call. Use a dedicated profile with tools disabled.

```sh
python3 tests/live.py --context "$(docker context show)" --hermes
```

The [Hermes adapter](examples/hermes_report.py) passes the two verified counts and a question to the local CLI. The file stays out of the prompt, and the worker receives no agent credentials. In a macOS arm64 run with Hermes CLI 0.16.0, Hermes returned **25.18 bytes per line**, matching the independent decimal calculation. CI skips this model call.

<details>
<summary><b>Try a separate host over SSH</b></summary>

Use a trusted Docker context over SSH with Alpine 3.20 already present. Set `SSH_CONTEXT` to its name. The [example](examples/scheduled.py) sends the lockfile, checksum and fixed worker script. It mounts no project directory. The timer runs on the worker's clock.

```sh
python3 examples/scheduled.py submit --remote --context "$SSH_CONTEXT" --delay 300
```

Save the `job` value from the submitted event as `JOB`. After the timer fires, inspect the logs and remove the completed container.

```sh
python3 examples/scheduled.py status --remote --context "$SSH_CONTEXT" --job "$JOB"
python3 examples/scheduled.py remove --remote --context "$SSH_CONTEXT" --job "$JOB"
```

Docker access is privileged. Use a host and image you trust. The SSH path still needs independent validation. The Linux CI run uses a local Docker socket.

</details>

## Connect an agent runtime

Use [`Query::decide`](src/router.rs) in Rust or call the CLI from any language. The [Python adapter](examples/placement.py) shows the full loop.

1. **Describe the task.** A trusted adapter supplies the account, permitted workers, required tools and any device binding or deadline. It probes each worker and estimates input transfer and runtime.
2. **Select a worker.** Send JSON over stdin to `roamshift decide` for a fresh probe or `roamshift decide-live` with timestamped health checks. The selector returns JSON on stdout.
3. **Act on the decision.** The adapter dispatches to the selected worker or handles the refusal. Authentication, access enforcement, retries and result delivery stay with the caller.

In the isolated Linux run, the decision shows why the desktop was excluded.

```json
{
  "selected": "container",
  "assessments": [
    { "id": "desktop", "reason": "missing_capability" },
    { "id": "container", "reason": "eligible" }
  ]
}
```

See the [request fields, rejection reasons and ranking rules](docs/placement.md). Only trusted callers should supply permissions and health evidence.

## The 24-hour test

Our target for Hermes, Pi and dsh is a full day with the laptop offline. Schedule 24 hourly tasks on approved snapshots and verify **24 on-time results, no misses and no duplicate deliveries**. A separate task requiring a live desktop file must stay device-bound and explain why it is waiting.

Getting there requires cloud-owned schedules, pinned skill versions, revocable connector access and receipts that survive worker replacement. We will [verify each agent separately](docs/roadmap.md).

[What would you leave running overnight?](https://github.com/frankxiaofei/roamshift/issues) Tell us which inputs can travel and which must stay on your machine.
