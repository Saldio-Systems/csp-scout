# 0003. Rust/axum backend in one crate with batched ingest

- Status: Accepted
- Date: 2026-12-12

## Context

Browsers send CSP reports unsolicited and in bursts: a single policy mistake after a deploy produces a report from every visitor. The target is at least 5 000 reports/s on one instance, while dashboard queries stay fast. A report endpoint must answer immediately and must not lose data silently. The database layer must work with PostgreSQL and pgrust ([0001](0001-postgresql-and-pgrust-compatible-database-layer.md)).

## Decision

The backend is one Rust crate (modules, no workspace) on tokio, axum and sqlx, with `tower-http`.

Ingest is decoupled from storage: the handler validates, normalizes and enriches a report, puts it on a bounded queue and answers `204`. `INGEST_WRITERS` writers (default 4, one connection each) drain the queue and flush every 250 ms or 1 000 rows in one transaction: multi-row insert into `reports`, upserts into rollups, `issues` and `dim_values`. Each writer owns a share of the issues, and rows are pre-aggregated and sorted per key, so writers never deadlock. A full queue answers `503` and counts it. Dashboard queries use their own pool with a 30 s `statement_timeout`.

## Consequences

- Positive: high throughput with few connections (local test: about 12 000 reports/s on both engines); a slow dashboard query cannot stall intake; one binary, distroless image.
- Negative: a report is visible only after the next flush (up to 250 ms). Reports still in the queue are lost if the process is killed hard (a graceful shutdown writes them).
- Follow-ups: dashboard latency at 50 million reports is not measured yet (task T11.2).

## Alternatives considered

- **Write each report in its own transaction** – simple, but one round trip and row lock per report.
- **External queue (Kafka, NATS)** – durable, but one more service for a load the in-process queue handles.
- **Other languages** – not evaluated in depth. Rust was chosen for speed, async I/O and sqlx, which speaks the PostgreSQL wire protocol and so runs unchanged on both engines.
