# 0011. Sentry envelope ingest in the same binary, with per-family queues

- Status: Proposed
- Date: 2026-12-14

## Context

Issue #1 asks CSP Scout to accept everything the official Sentry SDKs send to a DSN: errors, logs, spans, sessions, feedback, replays and, later, native crashes. The SDKs post envelopes to `/api/<project_id>/envelope/` (protocol summary and sources in [docs/sentry/README.md](../sentry/README.md)).

What is in place ([0003](0003-rust-axum-backend-with-batched-ingest.md)):

- One crate, one binary. `/r/<key>` validates a CSP report, puts it on a bounded queue and answers `204`; writers flush every 250 ms or 1 000 rows in one transaction.
- The queue carries one item type (`Violation`), the body limit is 256 KB, there is no request decompression, and CORS allows only `content-type`.

The Sentry traffic is different:

- An envelope holds several items of different types, sizes and volumes (a log batch, a 10 MB replay segment, a 1 MB event).
- Error events need symbolication (source maps, later native debug files) before grouping, which costs CPU and blob reads.
- The SDKs compress bodies (`gzip`, `deflate`, `br`, `zstd`), read rate-limit headers and never retry.
- Sentry's own ingest service, Relay, and its crates are licensed FSL-1.1, which forbids a competing use. `sentry-types` (MIT) rejects every envelope that contains an item type it does not know (replay, span, feedback, profile).

## Decision

We will accept Sentry envelopes in the existing binary through a staged pipeline: handler → one bounded queue per data family → a processing pool → batched writers per family.

- Routes: `/api/{project_id}/envelope/`, `/store/`, `/security/` and `/csp-report/` (the last two use the existing CSP parser), later `/minidump/`.
- Auth from `X-Sentry-Auth`, `Authorization: Sentry`, `Authorization: Basic`, the `sentry_key` query parameter or the envelope header `dsn`; more than one is rejected. The public key is an `ingest_keys.key`.
- Bodies are decompressed with `tower-http`; size limits apply after decompression, per item type, and stay below Relay's (event 1 MiB, replay 10 MiB compressed).
- Own envelope splitter. Unknown or disabled item types are accepted and dropped with `200`, so SDKs keep working.
- A full queue answers `429` with `Retry-After` and `X-Sentry-Rate-Limits` for that data category; CORS exposes those headers.
- The processing pool runs on `spawn_blocking` and does symbolication, privacy filtering ([0015](0015-per-project-privacy-levels.md)) and grouping ([0016](0016-error-grouping-v1.md)).
- No Relay, Symbolicator or sentry-cli code is used or copied. Allowed: `sentry-types` (MIT), `sourcemap` (BSD-3), `symbolic` (MIT), `js-source-scopes` (Apache-2.0).
- New dependencies: `tower-http`, `sourcemap`, `zip`, later `symbolic`.

## Consequences

- Positive: one image and one deployment, as today; the CSP path stays untouched; a slow family (replays, symbolication) cannot block another.
- Positive: existing SDK setups work by changing only the DSN.
- Negative: the binary grows and its memory now depends on the source-map cache and the replay segment size.
- Negative: items still in a queue are lost on a hard kill, as for CSP reports; the SDKs do not resend them.
- Follow-ups: measure per-family throughput with `scripts/loadgen`; decide whether symbolication needs its own instance role if CPU becomes the bottleneck.

## Alternatives considered

- **Separate ingest service (workspace, second binary)** – scales on its own, but contradicts the one-crate decision and doubles deployment work for a load one instance handles.
- **Run Sentry Relay in front** – full protocol coverage, but FSL-1.1 and one more service; its output format is internal to Sentry.
- **`sentry-types::Envelope::from_slice`** – no own parser, but it fails on whole envelopes that carry replay, span, feedback or profile items.
