# 0017. Logs, spans and sessions in PostgreSQL

- Status: Proposed
- Date: 2026-12-14

## Context

Logs and spans arrive in much larger numbers than errors: the SDKs batch up to 100 logs per envelope and up to 1 000 spans per span item. Sentry stores them in a columnar store. CSP Scout stores everything in PostgreSQL or pgrust ([0001](0001-postgresql-and-pgrust-compatible-database-layer.md)), without partitioning and with batched retention deletes. The expected load per instance is small to medium: up to about 100 errors/s, 1 000 logs/s and a few hundred replays a day.

## Decision

We will store logs, spans and session aggregates in PostgreSQL and keep [0001](0001-postgresql-and-pgrust-compatible-database-layer.md).

- `logs` and `spans`: hot columns (time, trace and span IDs, level or op, name, status, duration, release, environment) plus attributes as `jsonb` with a GIN index.
- Rollups per minute or hour feed the charts, as for CSP reports; percentiles come from the raw rows over the chosen range.
- Sessions are never stored one by one: they go into an hourly rollup (release × environment × status) plus a HyperLogLog of users.
- Retention: logs and spans 14 days, session rollups 13 months; batched deletes as today.
- The ceiling is measured with `scripts/loadgen` and written into this ADR. Above it (for example more than 1 000 logs/s sustained per instance) a columnar store is evaluated in a new ADR.

## Consequences

- Positive: no new database; queries, filters, backups and both engines work as today.
- Negative: large `logs` and `spans` tables without partitioning; retention deletes and percentile queries get slower as they grow.
- Follow-ups: the measured ceiling; check partitioning support on both engines again.

## Alternatives considered

- **ClickHouse for logs and spans** – built for this load, but one more service and a second query language for an expected load PostgreSQL can carry.
- **Logs and spans in the blob store** – cheap storage, but no filtering or search.
