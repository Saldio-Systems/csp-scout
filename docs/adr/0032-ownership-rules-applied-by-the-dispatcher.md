# 0032. Ownership rules assign issues to one user, applied by the alert dispatcher

- Status: Accepted
- Date: 2026-12-22

## Context

Issues are assigned by hand ([0013](0013-unified-issue-model-and-lifecycle.md)). #31 asks for Sentry's ownership rules (`path:`, `module:`, `url:`, `tags.X:`), a CODEOWNERS import and automatic assignment.

- An issue has one assignee, a user. There are no teams, and users have a name but no e-mail address, so names such as `@org/web` or `a@b.ch` match nobody by themselves.
- CSP Scout has no access to repositories and does not know which part of a stack frame's file name is the repository root.
- Ingest must stay fast ([0003](0003-rust-axum-backend-with-batched-ingest.md)), and ingest keys are public, so anyone can send many new issues with long stack traces.
- The alert dispatcher ([0010](0010-alerting-integrations-rules-and-outbox.md)) already reads every new, regressed and escalating issue ([0031](0031-issue-escalation-from-the-previous-week.md)) from the outbox, on one instance.

## Decision

We will let each project have ownership rules as text, and apply them in the alert dispatcher to the events it already handles.

- **When:** an issue is new, came back or escalated, and has no assignee. An assignee is never changed, and rules do not act on existing issues.
- **What is matched:** the latest event of the issue, or its latest 20 reports, because one violation occurs on many pages: the application's own stack frames (`in_app`) or the source file, the modules, the page URL, the tags with browser, OS, release and environment. Reports do not keep the scheme of the page, so their URL starts with `https://`.
- **Who:** the last matching rule decides, as in CODEOWNERS. Its first active user becomes the assignee. If it has none, nobody is assigned; no earlier rule steps in.
- **Own rules** come after the CODEOWNERS file and so win over it. They name users, and saving fails on an unknown one.
- **CODEOWNERS** is pasted. Each name in it is matched to a user once, by hand. Names without a user are shown and assign nobody. Lines GitHub does not support (`!`, sections) are listed and skipped.
- **Paths match from any folder on**, so `/docs/` also matches `packages/docs/`.
- **Limits:** 2000 rules and 200 kB per text. The matcher is our own; a match costs at most pattern times text. Each project has 5 seconds per run of the dispatcher, because alerts of all projects wait for it. Issues not reached in that time stay unassigned, with a warning in the log.
- **Access:** analysts and admins edit, everyone reads, changes are audited. The rules are not part of the configuration API ([0030](0030-service-accounts-and-configuration-api.md)), whose contract could then only grow.

## Consequences

- Positive: nothing is added to the ingest path, and all three occasions use one place.
- Positive: no new service, dependency or access to repositories.
- Negative: an issue is assigned up to about 10 seconds after it appears.
- Negative: a pasted CODEOWNERS file gets old until someone pastes it again.
- Negative: without the repository root, a rule for one folder can match a folder of the same name elsewhere.
- Negative: forged reports can create issues that are assigned to someone.
- Follow-ups: the issue does not show which rule assigned it; teams, if someone needs them.

## Alternatives considered

- **Match at ingest** – assigns at once, but costs time in the busiest path, most of all when someone sends many forged issues.
- **Teams as owners** – closer to CODEOWNERS, but a feature of its own with effects on roles and on the assignee.
- **Match names to users automatically** – less work, but a login on GitHub can belong to someone else than the user of the same name.
- **Load CODEOWNERS from the repository** – stays up to date, but needs credentials for every Git host.
- **The `regex` crate** – less code, but a large dependency for two simple pattern languages.
