# 0024. Release health from session counters, user feedback as Accepted

- Status: Proposed
- Date: 2026-12-15

## Context

Issue #20 (phase 3 of #1) adds release health and user feedback. [0017](0017-logs-spans-and-sessions-in-postgresql.md) already decides that sessions go into an hourly rollup (release × environment × status) plus a HyperLogLog of users, kept 13 months; [0013](0013-unified-issue-model-and-lifecycle.md) puts feedback events into `events`. Open were the counting rules, the privacy of feedback and where screenshots live.

What the SDKs send (captured with `@sentry/browser` 11.27, `scripts/sentry-demo/capture-health.mjs`):

- Browser (application mode): one `session` item per update. `init: true` once; an update when the first error arrives (`errors: 1`); an unhandled error sets status `unhandled` (SDK 11 and later; `crashed` before). A session that is no longer `ok` is sent **again** when the next session starts or the user changes, sometimes with a different `did`.
- Server (request mode): a `sessions` item with per-minute counts `exited`, `errored`, `crashed` (and `abnormal`, `unhandled`).
- `did` is `user.id`, else the e-mail or user name.
- Sentry defines a crash as an unhandled error or a hard crash; "crash free" is the share of sessions (users) without one. Source: <https://docs.sentry.io/product/releases/health/>.
- Feedback: an event of `type: "feedback"` with `contexts.feedback` (`message`, `name`, `contact_email`, `url`, `source`, `associated_event_id`); the widget's screenshot is an `attachment` item (`screenshot.png`, sent as `application/png`) in the same envelope. The deprecated `user_report` carries `event_id`, `name`, `email`, `comments`.

## Decision

We will count sessions as Sentry's own ingest does, by status counters per hour, with the session's `started` time as the bucket, and store each feedback as an issue of type `feedback` with its screenshot in the blob store.

- Rollup `session_rollup_hour(project, bucket, release, environment, status, sessions)`. `started`: `init: true`, or the sum of all counts of an aggregate. `crashed`, `unhandled`, `abnormal`: the first update of a session with that status, deduplicated per `sid` through Valkey (`SET NX`, 5 days); without Valkey an update counts (fails open). `exited` and `errored` are not stored.
- Crash = `crashed` or `unhandled`. Crash-free sessions = 1 − crashes / started. Without a release a session is dropped, as Relay does.
- Users: the `did` of every update goes, as the [0018](0018-stable-user-id-hmac-for-sentry-events.md) HMAC, into a HyperLogLog per (release, environment) in Valkey (`spread`); the `did` of the update that counted a crash also goes into a "crashed users" sketch. Crash-free users = 1 − crashed users / users. The raw `did` and `sid` are never stored.
- Adoption = a release's share of the started sessions in the same range and environment filter.
- Feedback: one issue per feedback (`report_type = 'feedback'`, fingerprint from its `event_id`), its event in `events` through the error writer. `user_report` is mapped to the same shape; its `event_id` names the error it belongs to.
- Privacy ([0015](0015-per-project-privacy-levels.md)): the message is kept in both levels (free text, as log bodies); `strict` drops `name` and `contact_email`; the page URL loses its query string.
- Screenshot: the first attachment of the envelope that starts with PNG, JPEG or WebP magic bytes, at most 5 MiB, at `attachments/<project>/<event_id>/screenshot`, kept in both levels like replays. It is written create-only: the `event_id` comes from the client and the DSN key is public, so a resend with the same `event_id` keeps the first screenshot. It is served only to signed-in users, with its sniffed type, `nosniff` and `Content-Security-Policy: sandbox`. It goes with its event: once the event is deleted (90 days), the orphan sweep of [0012](0012-blob-storage-via-object-store.md) removes it.

## Consequences

- Positive: crash-free rates match Sentry's definition for old (`crashed`) and new (`unhandled`) browser SDKs, and a resent session does not count twice.
- Positive: no new table for attachments; the key names project and event, so the sweep can check the `events` row.
- Negative: user counts and the crash dedupe depend on Valkey. Users are estimates (HyperLogLog, about 0.8 % error) and are lost with Valkey's data; a Valkey outage can count a resent crash twice.
- Negative: "errored sessions" (handled errors) are not available; adding them needs a per-session dedupe like the crash one.
- Negative: a screenshot can show personal data on the page, also under `strict`.
- Follow-ups: errored sessions and user adoption if asked for; feedback list on the error issue it belongs to; attachments of error events (#24).

## Alternatives considered

- **Count every update's status** – simplest, but the browser SDK's resends would count a crash twice.
- **Store sessions one by one and aggregate on read** – exact, but 0017 rules it out for volume.
- **Drop the screenshot under `strict`** – safer, but the widget's main feature would not work in the default level; the user attaches it on purpose.
- **An attachments table** – one more table and retention step for one file per feedback.
