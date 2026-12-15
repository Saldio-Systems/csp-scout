# 0020. Support PostgreSQL 18 or newer  only

- Status: Accepted
- Date: 2026-12-14

## Context

[0001](0001-postgresql-and-pgrust-compatible-database-layer.md) kept the code and schema compatible with PostgreSQL 18 or newer and pgrust (v0.4-beta, AGPL-3.0). That has a running cost:

- CI runs every integration test twice (`backend-db` matrix, one job per engine).
- Code works around pgrust gaps: the retention job deleted `events` in two steps because pgrust refused `DELETE … WHERE id IN (SELECT … LIMIT)` on that table.
- Compose, `.env.example`, the README and the load test carried a second engine (`DB_IMAGE`, `DB_VOLUME`, `-Engines`).

No deployment is known to run on pgrust.

## Decision

We will support PostgreSQL 18 or newer only, in the Compose container or as an external server through `PGHOST`. pgrust leaves CI, Compose, the docs and the load test, and code no longer works around it.

- Compose pins the `postgres:18-alpine` or newer image; `DB_IMAGE` is gone. `DB_VOLUME` stays so existing volumes keep their name.
- PostgreSQL-only features (partitioning, extensions beyond `pg_trgm`) may be used when a change needs them, each in its own ADR or change. `LISTEN/NOTIFY` stays out because [0002](0002-valkey-for-pubsub-rate-limits-and-cache.md) uses Valkey for it.
- Existing migrations stay byte for byte unchanged, including comments that still mention pgrust: their checksums are stored in running databases ([0007](0007-forward-only-embedded-sql-migrations.md)).

## Consequences

- Positive: one CI database job instead of two; simpler retention code; partitioning `reports` and `events` by day for cheap retention becomes possible.
- Negative: an installation on pgrust has to move its data to PostgreSQL 18 or nrewer (dump and restore) before it upgrades. Going back to pgrust later means checking every query again.
- Follow-ups: [0017](0017-logs-spans-and-sessions-in-postgresql.md) (Proposed) assumed 0001; revisit it with partitioning allowed.

## Alternatives considered

- **Keep both engines (0001)** – costs a second CI job and workarounds in code for an engine no known deployment uses.
- **Keep pgrust as an untested option** – a compatibility claim CI does not check is a promise we cannot keep.
