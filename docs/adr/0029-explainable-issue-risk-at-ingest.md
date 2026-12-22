# 0029. Rule-based, explainable issue risk, scored at ingest

- Status: Accepted
- Date: 2026-12-22

## Context

Every new issue looks the same: a card skimmer on `/checkout` and a forgotten analytics host get the same weight (#14). `issues.priority` ([0013](0013-unified-issue-model-and-lifecycle.md)) does not help, because it is `medium` for every CSP issue until someone changes it.

- Ingest keys are public, so anyone can send forged reports, including forged page URLs and policies.
- Browsers cut `script-sample` to 40 characters.
- Operators upgrade with "new image, restart" ([0007](0007-forward-only-embedded-sql-migrations.md)); nothing may need an admin.
- No external calls: hosts must not leave the system ([0006](0006-privacy-by-default-for-report-data.md)).

## Decision

We will derive a **risk** (`high`, `medium`, `low`) for every `csp` and `integrity` issue from named signals, in the ingest transaction, and store it with its reasons on the issue. Risk is separate from priority and cannot be set by hand.

- **Strong signals:** lookalike host; a sample that sends data out (`fetch('//`, `new Image().src`). One gives `high`.
- **Weak signals:** blocked host first seen in the project less than 24 h ago; sensitive page; suspicious TLD (fixed list); suspicious code in the sample. Three give `high`, two `medium`, otherwise `low`.
- **Signs of a misconfiguration:** the host is the site's own, or the policy allows it in another directive. They give `low`, but never against a strong signal, and count only in the first scored batch. "Allowed in another directive" is dropped again as soon as one report does not confirm it: its policy does not allow the host, or it has no policy.
- **The level never goes down.** Signals accumulate, one reason per signal. A merge keeps the highest level and all reasons, but a sign of a misconfiguration only when every merged issue has it. The team closes a case with its status.
- **Comparison data** is the project's `allowed_hosts` and the page host and policy of the report itself, not other reports of the project. A forged report cannot change how other issues are judged.
- **Lookalikes** compare registrable domains (Public Suffix List, crate `psl`, compiled in): punycode and confusable characters, small edit distance, and names built around the site's own brand (`example-cdn.com`). Generic words (`cdn`, `api`, …) never count. The same name under another TLD counts only under a suspicious TLD, since it usually has the same owner.
- **Sensitive pages** are whole words in the path, per project in `projects.sensitive_paths`, with defaults that also apply to existing projects.
- **Alerts:** new trigger `issue.high_risk` ([0010](0010-alerting-integrations-rules-and-outbox.md)), once per issue when it reaches `high`; not for archived issues.
- **Upgrade:** migration `0012` only adds columns with defaults and widens two CHECK constraints. Existing issues have no risk until their next report.

## Consequences

- Positive: the issue list can be sorted by what looks like an attack, and every level can be explained.
- Negative: two more statements per ingest batch (read the projects, update issues whose risk changed), and a new dependency whose domain list ages until it is updated.
- Negative: it is a heuristic. A forged policy can hold weak signals down until the first real report arrives, and forged reports can raise a level.
- Negative: a changed list of sensitive pages does not rescore existing issues.
- Follow-ups: the signal "starts on many pages at once with a new release" from #14 is left out (#78). It needs state across batches, and a compromised release looks the same.

## Alternatives considered

- **Weighted points** – finer, but the numbers cannot be explained to a user and invite endless tuning.
- **Reuse `priority`** – would mix an automatic guess with a decision of the team.
- **Score in a background job or on read** – no cost at ingest, but alerts would need a second path, and reading would scan raw reports that retention deletes.
- **Compare with all hosts and policies of the project** – finds more lookalikes, but costs queries per batch and lets forged reports register "own" hosts.
- **Let the level fall again** – an attacker could send reports with a policy that allows their host and hide the issue.
