# 0023. Existing tests change only with a stated reason and a maintainer's approval

- Status: Proposed
- Date: 2026-12-15

## Context

Tests are the specification the code is checked against. When new code fails an existing test, the quick way out is to change the test: loosen an assertion, change an expected value, skip the test or delete it. The test then passes and the wrong behaviour ships. This happens to human contributors under time pressure and even more easily to coding agents, which are told to "make the tests pass".

The coverage gate ([ADR 0022](0022-test-coverage-with-codecov.md)) does not catch this: a weakened test still covers the same lines. Code review can catch it, but a one-character change to an expected value is easy to miss in a large diff.

The tests sit in places a tool can find: the frontend in `frontend/test/`, the backend in one `#[cfg(test)]` module at the end of each Rust file (21 files, December 2026), with fixtures in `backend/tests/`.

## Decision

We will treat existing tests as fixed: a pull request may add tests freely, but it changes, deletes or skips an existing test only with a stated reason, a concrete example and a maintainer's approval. The rules:

- **A failing test is fixed in the code.** When new code fails an existing test, the code is wrong until shown otherwise.
- **What counts as a change:** a changed or removed line in a test file or test module, a deleted or renamed test file, and a skip marker added to it (`it.skip`, `it.todo`, `describe.skip`, `xit`, …). Test helpers and fixtures count too. New test files and new test cases do not.
- **The request.** The pull request description has a section *Changes to existing tests* naming each changed test and giving:
  1. the reason, which is one of: the required behaviour changed on purpose (linked issue or ADR); the test is wrong (it asserts something the specification never required, or depends on time, order or randomness); or the code under test was moved or renamed and the test changes only how it calls it, not what it asserts;
  2. a concrete example: the input, what the old test expects, what is correct now, and why. For example: *"`views` test expects 403 when a viewer opens someone else's private view. Issue #61 decided to answer 404 so the API does not reveal that the view exists. Input: `GET /api/views/7` as viewer; old expectation 403, new 404."*
  
  Not a reason: "the test fails after my change", "the assertion was too strict", "simplified the test", a longer timeout without a found cause.
- **Approval:** a maintainer sets the label `test-change-approved` on the pull request after reading the section. Only people with triage rights can set labels, so a contributor cannot approve their own change.
- **Enforcement:** the CI job `Test guard` (`.github/workflows/test-guard.yml`, `scripts/test-guard.py`) fails when a pull request changes existing tests and the label is missing. It runs on `pull_request_target`: workflow and guard come from the base branch, so a pull request cannot switch them off, and the pull request is only read as git data, never run. A change to the guard itself counts as a test change too.
- **Agents** follow the same rule (AGENTS.md): they never change an existing test to make new code pass and never set the label; when they believe a test is wrong, they stop and give the user the reason and the example.

## Consequences

- Positive: a test cannot be bent to fit wrong code without someone saying why and someone else agreeing. Reviewers see test changes listed by the guard instead of finding them in the diff.
- Negative: legitimate changes (a planned behaviour change, a reformatted test module after `cargo fmt`, a renamed function) need a label and a short explanation. That is the price of the rule.
- Negative: the label stays when more commits are pushed after the approval; a maintainer has to remove it if later commits change tests again. The guard cannot remove it: workflows from forks have no write rights.
- Negative: a test can still be weakened by pure additions (an early `return`, an extra mock) without a skip marker. The guard does not see that; review has to.
- Negative: the guard relies on each Rust file keeping its one test module at the end. Code placed after `#[cfg(test)]` would count as test code.
- Negative: because the workflow comes from the base branch, a change to the guard takes effect only after it is merged, and the pull request that adds the guard is not checked by it.
- Follow-ups: create the label `test-change-approved` in the repository and add `Test guard / existing-tests` to the required checks in branch protection.

## Alternatives considered

- **Rule in CONTRIBUTING.md and review only:** no tooling, but it depends on every reviewer spotting a changed expected value in a large diff, and agents in a loop do not wait for a review.
- **CODEOWNERS for test paths:** requires an owner's review for any change to `frontend/test/`, but cannot cover the test modules inside the Rust source files, and it also blocks pure additions of new tests.
- **Mutation testing** (e.g. `cargo mutants`, Stryker): measures whether tests catch wrong code, which is the real goal, but is slow, noisy for a project this size, and does not stop a test from being changed.
