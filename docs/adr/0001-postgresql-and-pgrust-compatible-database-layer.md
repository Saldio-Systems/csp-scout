# 0001. Keep the database layer compatible with PostgreSQL 18 and pgrust

- Status: Superseded by [0020](0020-postgresql-18-only.md)
- Date: 2026-12-12

## Context

CSP Scout stores raw reports, rollups and issues in a relational database. PostgreSQL 18 is the proven choice. pgrust claims wire and SQL compatibility with PostgreSQL 18 and is of interest as an alternative engine, but it is v0.4-beta (production readiness announced for Q1 2027) and licensed AGPL-3.0. Support for many PostgreSQL features in pgrust is undocumented or unclear: `LISTEN/NOTIFY`, partitioning, most C extensions.

## Decision

The backend talks to both engines with the same code and schema. PostgreSQL 18 is the default; the engine is chosen only by `DB_IMAGE` (and `DB_VOLUME`), or by pointing `PGHOST` at an external database. To keep this possible:

- Plain standard SQL in queries and migrations. The only extension is `pg_trgm`, verified in both engines.
- No `LISTEN/NOTIFY` (see [0002](0002-valkey-for-pubsub-rate-limits-and-cache.md)), no TimescaleDB, no partitioning as a requirement. Retention deletes in batches.
- Features that may be missing are optional at runtime: for example `statement_timeout` is set if supported, otherwise logged.
- CI runs the integration tests against both engines (`backend-db` matrix in `.github/workflows/ci.yml`).

## Consequences

- Positive: switching engines needs no code change; a pgrust incompatibility shows up in CI, not in production.
- Negative: we give up PostgreSQL-only features that would help at scale, such as partitioning `reports` by day for cheap retention, and time-series extensions.
- Follow-ups: check whether both engines support partitioning (PLAN.md §5.1) and compare query plans on both (task T11.3). pgrust stays a separate container, so its AGPL does not reach our code; re-check if we ever ship a bundle (PLAN.md §5.4).

## Alternatives considered

- **PostgreSQL only** – simpler and allows partitioning and extensions, but closes the door on pgrust.
- **TimescaleDB** – built for time series and rollups, but a C extension that pgrust cannot load.
