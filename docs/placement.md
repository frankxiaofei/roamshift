# Placement contract

A trusted adapter supplies a JSON request on stdin. The Rust CLI writes one decision to stdout. To capture a real request's inputs and the resulting assessments, run the [live example](../tests/live.py) and inspect its `route` events.

| Command | Input | Use |
| --- | --- | --- |
| `roamshift decide` | [Query](../src/router.rs) | An adapter has just probed the target |
| `roamshift decide-live` | [Request](../src/directory.rs) containing a query and checks keyed by executor ID | An adapter has cached health evidence |

A query specifies `account`, required tools in `requires`, a `permitted` executor list and `candidates`. Each candidate supplies `id`, `account`, `online`, `tools`, `transfer_bytes` and `estimated_ms`. Optional fields are `bound` (hard device constraint), `prefer` (tie breaker) and `remaining_ms` (time budget).

Filter by account, permission, device binding, connectivity, capabilities and time budget. In live mode each survivor needs a check with `status` equal to `ready` and a `checked_at_ms` Unix timestamp less than 60 seconds old. Missing, future and expired evidence fails closed. Other statuses are `offline`, `auth_denied` and `model_unavailable`.

Rank survivors by least transfer, then preference, estimated time and finally executor ID. The output includes `selected` and one reason per candidate in `assessments`. A null selection is a valid refusal to place work. A malformed request fails the command.

The caller owns authentication, authorization, probing and execution. Never expose this CLI directly as an authorization service. A caller can supply its own candidate claims. The example treats the explicitly selected Docker context as trusted. The checksum detects accidental changes and does not authenticate the sender.
