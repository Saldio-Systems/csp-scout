# Architecture Decision Records

An ADR records one architecture decision: the context that forced it, what we decided, and what follows from it. ADRs explain *why* the code looks the way it does; the code shows *what* it does.

## Rules

- One decision per file: `NNNN-kebab-case-title.md`, numbered in order, four digits. Start from [template.md](template.md).
- Status is one of `Proposed`, `Accepted`, `Deprecated`, `Superseded by [NNNN](NNNN-title.md)` (a link to the new ADR).
- An accepted ADR is not rewritten. To change a decision, write a new ADR that supersedes it, and change only the old one's status line. Typos and broken links may be fixed.
- Every ADR has a row in the index below.

## Index

| No. | Decision | Status |
|---|---|---|
| [0000](0000-record-architecture-decisions.md) | Record architecture decisions | Accepted |
| [0001](0001-postgresql-and-pgrust-compatible-database-layer.md) | Keep the database layer compatible with PostgreSQL 18 and pgrust | Accepted |
| [0002](0002-valkey-for-pubsub-rate-limits-and-cache.md) | Use Valkey for pub/sub, rate limits and caches | Accepted |
| [0003](0003-rust-axum-backend-with-batched-ingest.md) | Rust/axum backend in one crate with batched ingest | Accepted |
| [0004](0004-static-spa-behind-envoy-and-nginx.md) | Static Nuxt SPA served by nginx behind Envoy | Accepted |
| [0005](0005-server-side-sessions-no-jwt.md) | Server-side sessions with a `__Host-Http-` cookie, no JWT | Accepted |
| [0006](0006-privacy-by-default-for-report-data.md) | Privacy by default: no raw IPs, stripped URLs | Accepted |
| [0007](0007-forward-only-embedded-sql-migrations.md) | Forward-only SQL migrations embedded in the binary | Accepted |
| [0008](0008-hand-written-frontend-api-types.md) | Hand-written frontend API types instead of a generated client | Accepted |
| [0009](0009-own-i18n-composable.md) | Own small i18n helper instead of @nuxtjs/i18n | Accepted |
| [0010](0010-alerting-integrations-rules-and-outbox.md) | Alerting: integrations, alert rules and a transactional outbox | Proposed |
