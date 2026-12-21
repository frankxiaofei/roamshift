# The 24-hour test

The first milestone is one full day with the submitting laptop offline. Run the same test independently for Hermes, Pi and dsh. Publish each run with UTC timestamps, expected occurrences, actual receipts, misses, duplicates and the reason for every deferred task.

## What exists

- A Rust placement decision with per-executor reasons.
- A one-shot timer for a fixed, read-only Docker job. The same container can recover its receipt after a restart. Deleting the container loses that receipt.
- Local Hermes CLI analysis of verified counts. Pi and dsh have no verified adapters yet.

## What comes next

1. **Own the schedule in the cloud.** Persist a schedule and a unique occurrence ID before acknowledging submission. Lease work to a worker and reconcile an uncertain result before retrying. Keep the local client as a possible executor.
2. **Describe what may travel.** Pin a skill version and approved input digests. A local file needed at execution time stays device-bound. Resolve short-lived connector access on the worker and check revocation before use. Never bundle a home directory or a login session.
3. **Run each real agent.** Record its capabilities, model readiness and delivery receipt. Start with Hermes on a separate host, then Pi and dsh. Keep write operations disabled until each integration handles ambiguous outcomes.
4. **Test recovery.** Restart a worker during a run, interrupt the scheduler and reconnect the laptop. Reconcile each occurrence by ID and verify its output independently.

## Acceptance criteria per agent

| Scenario | Evidence needed |
| --- | --- |
| 24 hourly occurrences on approved snapshots while the laptop is offline | 24 verified results within their deadlines, zero missed and zero duplicate deliveries |
| Request the latest device-only file | Visible waiting reason and no cloud copy. Resume on the authorized device if still within deadline |
| Revoke connector access before execution | Access denied, with no new data read |
| Reconnect after a lost acknowledgement | One consistent history, no blind replay of an uncertain write |

The current experiment covers one restartable read-only workload. Its local directory lock cannot guarantee exactly-once effects across machines.
