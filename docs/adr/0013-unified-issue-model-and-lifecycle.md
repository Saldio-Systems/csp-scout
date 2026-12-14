# 0013. One issue model for CSP and Sentry, error events in their own table

- Status: Proposed
- Date: 2026-12-14

## Context

`issues` and `reports` are built for CSP: the issue fingerprint, the columns (`directive`, `blocked_host`, …), the rollups and the API (`api/issues.rs`), the alerts (`alerts/mod.rs`, `alerts/dispatch.rs`) and the live stream all read CSP columns. The lifecycle has five states: new, investigating, resolved, ignored, regressed.

Sentry error events have different data (exception chain, stack frames, breadcrumbs, contexts, release) and need workflow features that CSP Scout lacks: "resolved in next release", archiving with conditions, priority, assignment and merging of issues. Issue #13 already plans a `report_type` column on `reports` and `issues` for more Reporting API types.

## Decision

We will keep one `issues` table for every issue type, told apart by `report_type`, and store Sentry error and feedback events in a new `events` table.

- `issues` gets `report_type` (shared with #13), generic `title`, `culprit`, `level`, `platform`, and lifecycle columns: `priority`, `assignee_id`, archive conditions (until a time / until N more events), `resolved_in_release`, `grouping_version`. CSP columns stay and are empty for other types.
- `issue_hashes(project_id, hash, issue_id)` maps grouping hashes to issues, so a merge points several hashes at one issue.
- `events` holds hot columns (time, level, release, environment, browser, OS, trace ID, replay ID, user hash) and the normalized event as `jsonb`.
- The lifecycle applies to all issue types: resolve, resolve in next release, archive, priority (derived from the level, then manual), assign, merge. "Ignored" becomes "archived".
- Alerts, the stream and the UI use `title`/`culprit`, so every issue type can be shown the same way.

## Consequences

- Positive: one issue list with a type filter, one lifecycle, one set of comments and alert rules for all types; #13 and Sentry share the work.
- Negative: wide `issues` rows with many empty columns; every place that reads CSP columns must be changed once.
- Negative: changing the status CHECK constraint in a migration must work on pgrust (CI).
- Follow-ups: escalating forecast, ownership rules and suspect commits are deferred to #31.

## Alternatives considered

- **Separate tables and pages for errors** – leaves the CSP code alone, but duplicates lifecycle, comments, alerts and UI.
- **Error events in `reports`** – one event table, but its columns and CHECK constraints are CSP-specific, and its flattening of `raw` would drop stack frames.
