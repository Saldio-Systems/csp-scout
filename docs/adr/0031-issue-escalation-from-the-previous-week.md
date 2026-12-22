# 0031. Issues escalate against a simple limit from their previous week

- Status: Accepted
- Date: 2026-12-22

## Context

An issue can be archived for good, until a time or until N more events ([0013](0013-unified-issue-model-and-lifecycle.md)). None of these says "tell me when it gets worse", and an open issue that suddenly gets much louder looks the same as before. #31 asks for Sentry's escalating issues: a forecast per issue from the previous week, "archive until escalating", and a higher priority on escalation.

- There are no counters per issue and hour. `reports` and `events` have an index on issue and time. Events are kept 90 days, reports 30 days by default and at least one.
- Ingest must stay fast, and several instances run at once ([0003](0003-rust-axum-backend-with-batched-ingest.md)).
- Automatic levels must be explainable to the user, as for the risk ([0029](0029-explainable-issue-risk-at-ingest.md)).

## Decision

We will compare the last 60 minutes of each issue with a limit derived from its previous 7 days, in a background job, and escalate the issue when it is above.

- **Limit:** twice the busiest hour of the previous 7 days, at least 10 events. The issue shows both numbers.
- **Check:** every 15 minutes, per project 1, 3, 5, 10, 15, 30 or 60, set by an admin or through the configuration API ([0030](0030-service-accounts-and-configuration-api.md)). The window is always the last 60 minutes, not the clock hour, so no peak falls between two checks. One instance checks, under an advisory lock.
- **Archived until it escalates:** the issue comes back with the new status `escalating`. Issues archived in another way and resolved issues do not escalate.
- **Open issues** at least 24 hours old keep their status and are marked for 24 hours or until someone sets a status. Younger ones have no history to compare with.
- **All types** except feedback, where every feedback is its own issue.
- **Priority** becomes `high`, unless someone set it by hand. It does not fall again on its own.
- **Alerts:** new trigger `issue.escalating` through the outbox ([0010](0010-alerting-integrations-rules-and-outbox.md)). An issue escalates at most once in 24 hours.

## Consequences

- Positive: noisy issues can be archived without missing that they get worse, for CSP and errors alike.
- Positive: nothing is added to the ingest path, and there is no new table to keep in step.
- Negative: an escalation is noticed up to one interval late, 15 minutes by default.
- Negative: each check counts raw rows; the cost grows with the busiest issues of a project.
- Negative: the factor 2 and the minimum of 10 are starting values, not measured. A regular weekly peak just outside the 7 days can escalate.
- Negative: ingest keys are public, so forged reports can make an issue escalate, as they can create issues.
- Negative: with a raw retention below 7 days, the limit of CSP issues uses only the days that are left.
- Follow-ups: ownership rules and suspect commits of #31 get their own ADRs. A counter table per issue and hour, if the check gets too slow.

## Alternatives considered

- **Sentry's forecast algorithm** – adapts better to bursts, but its numbers are hard to explain and to test.
- **Count per issue at ingest** – escalates at once, but adds a write per issue and batch to the busiest path.
- **Status `escalating` for open issues too** – one rule for all, but it would overwrite `investigating` and lose the state of the work.
- **The `anomaly` alert rule** – exists already, but judges the volume of a filter, not of one issue, and does not change issues.
