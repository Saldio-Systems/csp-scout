# 0033. Suspect commits from the commits sentry-cli sends, no repository access

- Status: Accepted
- Date: 2026-12-22

## Context

#31 asks for suspect commits: an error issue names the commits that probably caused it. Sentry connects to the Git host and uses `git blame`, or takes the commits that `sentry-cli releases set-commits` sends.

- CSP Scout has no access to repositories and stores no credentials for Git hosts.
- Upload tokens ([0014](0014-project-scoped-upload-tokens.md)) have one scope, `uploads:write`, and can read nothing. A further use of tokens was left to a new decision.
- Recorded from sentry-cli 2.58.6 and 4.9.0 ([protocol notes](../sentry/README.md)): the request with the commits names no project, carries the author's e-mail address, and version 4 with `--local` always sends the last 20 commits, also those of earlier releases.
- Privacy by default ([0006](0006-privacy-by-default-for-report-data.md)): personal data is stored only when a feature needs it.

## Decision

We will accept the commits of a release from sentry-cli and compute the suspect commits when an issue is opened.

- **Scope:** upload tokens can have the scope `releases:write` next to or instead of `uploads:write`. It is chosen when the token is created; existing tokens get no new rights. This extends [0014](0014-project-scoped-upload-tokens.md), whose other rules stay: bound to projects, own extractor, no session cookie, no other endpoint.
- **What a token can read:** the version and last commit hash of the previous release of its projects, which the CLI needs to find where to start. Nothing else.
- **Projects:** commits count for every project of the token.
- **Stored:** hash, author name, first line of the message, time and changed files, for 90 days after the upload. Never the e-mail address; a name that contains `@` is dropped.
- **Suspect** is a commit of the release the error first appeared in that no earlier release of the project had and that changed a file of the latest event's own stack frames (`in_app`).
- **Files match from their end**, because neither side knows the other's root folder: one path must be the end of the other, with at least one folder, or both are the same.
- **Shown:** at most three, newest first. Display only: nobody is assigned and no alert is sent.
- **Limits:** the newest 100 commits per request, 500 files per commit.

## Consequences

- Positive: works with every Git host and in closed networks, with a tool many builds already use.
- Positive: nothing is added to the ingest path, and commits sent after the first error still count.
- Negative: the author names of commits are personal data that CSP Scout did not store before.
- Negative: a suspect commit is a guess. The cause can be in a file that is not in the stack trace.
- Negative: for the first release with commits, older commits cannot be told from new ones.
- Negative: if the same commits are sent under two release names, for example for staging and then for production, only the first name has suspect commits.
- Negative: minified frames without a source map, and frames that name only a file without its folder (Java), do not match.
- Follow-ups: a link from the hash to the Git host, if someone needs it.

## Alternatives considered

- **Connect to GitHub or GitLab** – no step in CI and exact lines through `git blame`, but credentials for every Git host and outgoing connections.
- **Add the right to existing tokens** – no new token needed, but tokens in CI would silently get more rights.
- **A separate kind of token** – cleaner in theory, but sentry-cli uses one token for all its commands.
- **Compute suspects at ingest** – could feed alerts, but costs time in the busiest path and misses commits that arrive after the error.
- **Assign the author** – users have no e-mail address to match, and a guess should not give people work.
