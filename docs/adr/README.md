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
| [0001](0001-postgresql-and-pgrust-compatible-database-layer.md) | Keep the database layer compatible with PostgreSQL 18 and pgrust | Superseded by [0020](0020-postgresql-18-only.md) |
| [0002](0002-valkey-for-pubsub-rate-limits-and-cache.md) | Use Valkey for pub/sub, rate limits and caches | Accepted |
| [0003](0003-rust-axum-backend-with-batched-ingest.md) | Rust/axum backend in one crate with batched ingest | Accepted |
| [0004](0004-static-spa-behind-envoy-and-nginx.md) | Static Nuxt SPA served by nginx behind Envoy | Accepted |
| [0005](0005-server-side-sessions-no-jwt.md) | Server-side sessions with a `__Host-Http-` cookie, no JWT | Accepted |
| [0006](0006-privacy-by-default-for-report-data.md) | Privacy by default: no raw IPs, stripped URLs | Accepted |
| [0007](0007-forward-only-embedded-sql-migrations.md) | Forward-only SQL migrations embedded in the binary | Accepted |
| [0008](0008-hand-written-frontend-api-types.md) | Hand-written frontend API types instead of a generated client | Accepted |
| [0009](0009-own-i18n-composable.md) | Own small i18n helper instead of @nuxtjs/i18n | Accepted |
| [0010](0010-alerting-integrations-rules-and-outbox.md) | Alerting: integrations, alert rules and a transactional outbox | Accepted |
| [0011](0011-sentry-envelope-ingest-in-the-same-binary.md) | Sentry envelope ingest in the same binary, with per-family queues | Accepted |
| [0012](0012-blob-storage-via-object-store.md) | Store large binaries through `object_store`, on a local directory or S3 | Accepted |
| [0013](0013-unified-issue-model-and-lifecycle.md) | One issue model for CSP and Sentry, error events in their own table | Accepted |
| [0014](0014-project-scoped-upload-tokens.md) | Project-scoped API tokens for sentry-cli uploads | Accepted |
| [0015](0015-per-project-privacy-levels.md) | Per-project privacy levels for Sentry data | Accepted |
| [0016](0016-error-grouping-v1.md) | Error grouping v1 after Sentry's stack-trace rules, versioned per issue | Accepted |
| [0017](0017-logs-spans-and-sessions-in-postgresql.md) | Logs, spans and sessions in PostgreSQL | Accepted |
| [0018](0018-stable-user-id-hmac-for-sentry-events.md) | Stable HMAC for Sentry `user.id`, with its own secret | Accepted |
| [0019](0019-release-pipeline-and-supply-chain.md) | Draft releases from a release branch, static binaries and attested images on GHCR | Accepted |
| [0020](0020-postgresql-18-only.md) | Support PostgreSQL 18 only | Accepted |
| [0021](0021-kubernetes-and-openshift-via-kustomize.md) | Kubernetes and OpenShift via Kustomize, no Helm chart for now | Accepted |
| [0022](0022-test-coverage-with-codecov.md) | Test coverage on Codecov, gated so it never decreases | Accepted |
| [0023](0023-existing-tests-change-only-with-approval.md) | Existing tests change only with a stated reason and a maintainer's approval | Accepted |
| [0024](0024-release-health-and-user-feedback.md) | Release health from session counters, user feedback as issues | Accepted |
| [0025](0025-reporting-api-types-as-report-type.md) | Integrity, COEP, COOP and Permissions-Policy reports as report types next to CSP | Accepted |
| [0026](0026-email-alerts-via-smtp-from-the-environment.md) | Email alerts as an integration kind, one SMTP server from the environment, digests | Accepted |
| [0027](0027-nonce-masked-policies-with-raw-retention.md) | Store policies with masked nonces, delete them with their reports | Proposed |
| [0028](0028-keep-utm-values-of-page-urls.md) | Keep the UTM values of page URLs, drop the rest of the query | Proposed |
| [0029](0029-explainable-issue-risk-at-ingest.md) | Rule-based, explainable issue risk, scored at ingest | Accepted |
| [0030](0030-service-accounts-and-configuration-api.md) | Service accounts with scoped tokens, and a supported configuration API | Accepted |
| [0031](0031-issue-escalation-from-the-previous-week.md) | Issues escalate against a simple limit from their previous week | Accepted |
| [0032](0032-ownership-rules-applied-by-the-dispatcher.md) | Ownership rules assign issues to one user, applied by the alert dispatcher | Accepted |
| [0033](0033-suspect-commits-from-sentry-cli.md) | Suspect commits from the commits sentry-cli sends, no repository access | Accepted |
