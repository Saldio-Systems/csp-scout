# 0016. Error grouping v1 after Sentry's stack-trace rules, versioned per issue

- Status: Proposed
- Date: 2026-12-14

## Context

The value of error tracking depends on grouping: one bug should be one issue, two bugs two issues. Sentry groups by its "newstyle" strategy (source and rules in [docs/sentry/README.md](../sentry/README.md)). Its grouping code lives in the Sentry server (FSL-1.1); we can follow its documented rules but not copy its code. SDKs can send their own `fingerprint`, with `{{ default }}` standing for the default hash.

## Decision

We will compute a grouping hash with our own v1 algorithm that follows Sentry's documented rules, and store the algorithm version with each issue.

- Input, in order: SDK `fingerprint` (with `{{ default }}` expanded); else the in-app frames of the exception chain, each as module or file name, function and context line (never line or column numbers); else exception type plus the parameterized value; else the parameterized first message line.
- Normalization: base file names, the last part of JS function names, anonymous and native frames dropped, repeated frames collapsed, numbers, UUIDs, hex IDs, e-mails, IPs and similar values in messages replaced by placeholders.
- The hash goes through `issue_hashes` ([0013](0013-unified-issue-model-and-lifecycle.md)), so manual merges keep working.
- A new algorithm version is added next to the old one: a new event is matched against the current and the previous version, so issues do not split after an upgrade.

## Consequences

- Positive: grouping close to what users know from Sentry; stable across deploys because line numbers do not count.
- Negative: our grouping will differ from Sentry's in edge cases; there are no server-side rules yet to correct it (#32).
- Follow-ups: grouping table tests with real fixtures from each SDK; server-side fingerprint and stack-trace rules in #32.

## Alternatives considered

- **Exception type plus top frame** – simple, but splits and merges many issues wrongly.
- **Server-side rules in v1** – more control, but more parser and UI work before the basic feature exists.
