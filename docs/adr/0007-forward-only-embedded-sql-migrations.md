# 0007. Forward-only SQL migrations embedded in the binary

- Status: Accepted
- Date: 2026-12-12

## Context

CSP Scout is self-hosted: operators upgrade by pulling a new image and restarting, often without a DBA. Several backend instances may start at the same time. The schema must stay valid on PostgreSQL and pgrust ([0001](0001-postgresql-and-pgrust-compatible-database-layer.md)).

## Decision

Migrations are plain SQL files in `backend/migrations/`, embedded at compile time with `sqlx::migrate!()` and applied automatically on startup. They only move forward:

- A schema change is a new file with a higher number. An existing migration is never edited (sqlx checks the checksum of applied migrations).
- There are no down migrations. Rolling back means restoring a backup.

## Consequences

- Positive: an upgrade is "new image, restart"; the binary and its schema can never drift apart.
- Negative: a mistake in a released migration is fixed by another migration, not by editing it. Downgrading needs a backup, so the upgrade guide asks for one first.
- Follow-ups: none.

## Alternatives considered

- **Separate migration step (CLI or init container)** – more control for operators, but one more step to forget on every upgrade.
- **Reversible up/down migrations** – down migrations are rarely tested and cannot restore deleted data anyway.
