# 0002. Use Valkey for pub/sub, rate limits and caches

- Status: Accepted
- Date: 2026-12-12

## Context

The UI shows new reports and issues within seconds, also when several backend instances run behind Envoy. Ingest needs rate limits per visitor and per ingest key, login needs lockouts per user and IP, and dashboard queries benefit from a short cache. PostgreSQL's `LISTEN/NOTIFY` would cover the live feed, but its support in pgrust is unclear ([0001](0001-postgresql-and-pgrust-compatible-database-layer.md)).

## Decision

We run Valkey next to the database and use it for:

- Pub/sub: every ingest writer `PUBLISH`es a batch summary on `cspscout:ingest`; each backend instance subscribes and forwards to its SSE clients (`/api/stream`), filtered per project.
- Rate limits and login lockouts (fixed minute windows with `INCR`).
- A query cache with a TTL of 5–10 s (bypassed in live mode), and HyperLogLog estimates for visitor and issue counts.

Valkey holds no data that must survive: the database stays the only source of truth.

## Consequences

- Positive: live updates and limits work across instances; the database sees fewer repeated dashboard queries.
- Negative: one more service to run. If Valkey is down, ingest still accepts reports (rate limits fail open), live updates and caching stop, and HLL estimates miss that period.
- Follow-ups: none. Valkey needs no backup (README, "Backup and restore").

## Alternatives considered

- **PostgreSQL `LISTEN/NOTIFY`** – no extra service, but unclear in pgrust.
- **In-process state** – no extra service, but live feed and limits break as soon as there is more than one backend instance.
