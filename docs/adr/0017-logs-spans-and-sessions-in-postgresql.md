# 0017. Logs, spans and sessions in PostgreSQL

- Status: Accepted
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

## Measurement

Logs, #19, 2026-12-15. `scripts/loadgen/loadgen.py --logs 100`: envelopes shaped like the browser SDK's, 100 logs of one trace each, 7 attributes per log. One release build of the backend with default settings (`RATE_LIMIT_IP` and `RATE_LIMIT_SENTRY` raised for the load generator), PostgreSQL 18 and Valkey 9 in containers, all on one Apple M4 Max laptop (16 cores, 128 GB), 60 s per step:

| Offered | Stored | Answered `429` |
|---|---|---|
| 1 000 logs/s | 1 000 logs/s | 0 |
| 5 000 logs/s | 5 000 logs/s | 0 |
| 10 000 logs/s | 10 000 logs/s | 0 |
| unthrottled, about 128 000 logs/s | about 47 000 logs/s | the rest: queue full, the SDK backs off |

- Storage: about 420 bytes per log with indexes (3.8 million logs: 1.24 GB table, 0.36 GB indexes). 1 000 logs/s for 14 days are about 1.2 billion logs, about 500 GB.
- Queries on 3.8 million logs of one project, 1 h and 24 h ranges: list, histogram from the rollup, level and attribute filters and pick lists 2–6 ms. A message search that matches nothing reads every log in the range: 0.9 s for the list, 1.5 s for the histogram, growing with the number of logs in the range.
- Ceiling: ingest is not the limit at the expected 1 000 logs/s. The limits are disk (about 500 GB per 1 000 logs/s at 14 days) and message search over long ranges. The numbers come from a laptop with the database on local SSD; a server with network storage will be slower, so measure again on the target hardware.
- Follow-up: a trigram index (`pg_trgm`) for message search when searches over days get slow.
