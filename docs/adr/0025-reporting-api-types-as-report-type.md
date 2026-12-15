# 0025. Integrity, COEP, COOP and Permissions-Policy reports as report types next to CSP

- Status: Proposed
- Date: 2026-12-15

## Context

`/r/<key>` takes Reporting API batches, but `backend/src/ingest/parse.rs` kept only `type: "csp-violation"` and dropped everything else. Issue #13 asks for four more types that matter for security:

| Reporting API `type` | Header | Body fields |
|---|---|---|
| `integrity-violation` | `Integrity-Policy(-Report-Only)` | `documentURL`, `blockedURL`, `destination`, `reportOnly` |
| `coep` | `Cross-Origin-Embedder-Policy(-Report-Only)` | `type`, `blockedURL`, `destination`, `disposition` |
| `coop` | `Cross-Origin-Opener-Policy(-Report-Only)` | `type`, `disposition`, `effectivePolicy`, one of `previousResponseURL`, `nextResponseURL`, `openerURL`, `openeeURL`, `otherDocumentURL`, `initialPopupURL`, sometimes `sourceFile`/`lineNumber`/`columnNumber` |
| `permissions-policy-violation` | `Permissions-Policy` | `featureId`, `sourceFile`, `lineNumber`, `columnNumber`, `disposition` |

[ADR 0013](0013-unified-issue-model-and-lifecycle.md) already added `issues.report_type` with the values `csp` and `error` and said that #13 extends the list; [ADR 0024](0024-release-health-and-user-feedback.md) added `feedback`. Code read "not `csp`" as "a Sentry issue" (events instead of reports) in `api/issues.rs` and the issue pages. The issue text proposes `csp-violation` as the default value, but every stored issue already says `csp`.

`reports` is the largest table. The rollups (`rollup_minute`, `rollup_hour`) have an 11-column primary key; adding a dimension means rebuilding it. Anomaly rules may only filter on rollup fields, and an existing test (`event_rules_only_filter_on_issue_fields`) expects `report_type` to be refused there.

## Decision

We will accept the four types at `/r/<key>` (and through the Sentry `/security/` endpoint, which uses the same parser) and store them in `reports` and `issues`, told apart by `report_type` with the values `csp`, `integrity`, `coep`, `coop` and `permissions-policy`: the Reporting API type without `-violation`, and `csp` unchanged.

- Each type maps onto the existing columns. `directive` holds what was violated: the CSP directive, the integrity `destination`, the COEP/COOP `type` (spaces become `-`), the Permissions-Policy `featureId`. `blocked_uri` holds `blockedURL`, or for COOP the URL of the other document. Integrity's `reportOnly: true` and COEP/COOP's `reporting` become disposition `report`. Everything else stays in `raw`, cleaned like CSP reports.
- The issue fingerprint adds the report type for every type except `csp`, so existing CSP issues keep their fingerprint and a CSP and an integrity issue for the same host stay apart.
- `reports.report_type` is `NOT NULL DEFAULT 'csp'` with a CHECK added `NOT VALID`, so the migration neither rewrites nor scans existing reports. The `issues` CHECK lists all seven types. "Sentry issue" now means `report_type IN ('error', 'feedback')`.
- `report_type` is a report field: filter, facet, pick list (`dim_values`), explorer column, CSV export and alert rules on issues. It is not a rollup dimension.
- Issue titles say what happened per type: `script without integrity: cdn.example.net`, `COEP corp: img.partner.example`, `COOP navigation-to-response: login.idp.example`, `camera not allowed`. CSP titles are unchanged.
- Same trust boundary as CSP: body limit, rate limit, NUL rejection, URL cleaning, IP only as HMAC.
- `deprecation`, `intervention`, `crash` and Network Error Logging stay ignored.

## Consequences

- Positive: one ingest path, one issue lifecycle, the same privacy rules and alerts for all report types; integrity violations (PCI DSS 6.4.3) show up next to CSP without new tables.
- Negative: a filter on `report_type` reads raw reports instead of rollups, like `release` or `format` today: slower dashboards for long ranges, and anomaly rules cannot filter by type.
- Negative: the column names are CSP words (`directive`, `blocked_*`); the UI labels the `directive` value per type, but filters and exports keep the CSP names.
- Follow-ups: make `report_type` a rollup dimension if type filters on dashboards turn out slow (that changes the expectation in `event_rules_only_filter_on_issue_fields` and needs a maintainer's approval, [ADR 0023](0023-existing-tests-change-only-with-approval.md)); an alert trigger for integrity violations on a page (#10, #11); dashboard panels per type.

## Alternatives considered

- **`csp-violation` etc. as stored values, as the issue text suggests** – needs an update of every existing issue and differs from the values ADR 0013 and 0024 already use.
- **A second column (report family vs. Reporting API type)** – two columns for one concept; every filter and alert rule would have to know which one to use.
- **Own tables per type** – duplicates the writer, rollups, API and UI that ADR 0013 merged.
- **`report_type` as a rollup dimension now** – rebuilds the rollup primary keys and changes what anomaly rules accept, before anyone has measured a need.
