# 0022. Test coverage on Codecov, gated so it never decreases

- Status: Accepted
- Date: 2026-12-15

## Context

The project is public and opens to outside contributors (CONTRIBUTING.md). Without a measure, tests can quietly fall behind the code. Before this decision:

- The backend had 89 unit tests and 10 DB tests (`#[ignore]`, run by the `backend-db` CI job with `--include-ignored`), but no coverage figure. Unit tests alone cover 33 % of lines (`cargo llvm-cov`, December 2026).
- The frontend had no tests. CI ran only `typecheck` and `build`. With Vitest and the first tests for `app/utils/`, 7.5 % of the lines in `app/**/*.{ts,vue}` are covered.

The repository is public, so hosted coverage services are free. Branch protection on `main` had no required checks.

## Decision

We will measure coverage in CI (`cargo llvm-cov` for the backend, Vitest with `@vitest/coverage-v8` and `@nuxt/test-utils` for the frontend), upload it to Codecov with the flags `backend` and `frontend`, and make Codecov's status checks required in branch protection. Rules, in `codecov.yml`:

- `codecov/project/<flag>`: coverage must not decrease against the base commit; 0.5 % tolerance for rounding noise.
- `codecov/patch/backend`: 80 % of the backend lines a pull request adds or changes are covered.
- `codecov/patch/frontend`: 80 %, informational only, until the Vue pages have component tests.
- No absolute minimum for the whole project.
- CI runs on every pull request (no `paths` filter), so the required statuses are always reported.

## Consequences

- Positive: coverage is visible as README badges per part, every pull request shows its coverage diff in a Codecov comment, and a drop blocks the merge.
- Negative: CI depends on an external service: if Codecov is down, the required checks stay pending and pull requests cannot be merged. The instrumented `backend-db` build is slower than a plain `cargo test`. Docs-only pull requests now run the full CI.
- Negative: 7.5 % frontend coverage is honest but low; new Vue pages without tests lower it, so the project gate pushes contributors towards component tests.
- Follow-ups: install the Codecov GitHub App, set the `CODECOV_TOKEN` secret, and add the three blocking checks to branch protection after their first run. Make `codecov/patch/frontend` blocking once component tests exist.

## Alternatives considered

- **Own badges and gate, no service** (percentages as shields.io JSON on a `badges` branch, compared in a workflow): no third party, but about 100 lines of workflow and script to maintain, and no per-line diff on pull requests.
- **Global minimum of 80 %**: the frontend starts at 7.5 %, so every pull request would fail until a large test backlog is written. A ratchet (no decrease) plus a patch target gets there gradually.
- **"Request changes" review by a bot when coverage drops**: duplicates the failing check, the review has to be dismissed by hand after a fix, and on fork pull requests it needs a `workflow_run` job with write rights.
