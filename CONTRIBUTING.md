# Contributing to CSP Scout

Thank you for helping. This page explains how a change gets from an idea into `main`.

## 1. Start with an issue

Every change starts as an [issue](https://github.com/Saldio-Systems/csp-scout/issues/new/choose): a bug you found or a feature you would like. Search the open issues first, and add to an existing one if it fits.

**Security problems are not issues.** Report them privately under *Security → Report a vulnerability*, never in a public issue.

## 2. Claim the issue

If you want to work on an issue, write a comment such as "I'd like to work on this". A maintainer assigns it to you. Then nobody else does the same work. If you have to stop, say so in the issue, so someone else can take it over.

You may fix something you found yourself: open the issue and the pull request together.

## 3. Create a branch from the issue

On the issue page, choose *Development → Create a branch* in the right-hand sidebar, or use the GitHub CLI:

```sh
gh issue develop 123 --checkout   # creates and checks out 123-short-title
```

Contributors without write access fork the repository first and create the branch in their fork with the same name (`<issue>-short-title`).

## 4. Make the change

The conventions in [AGENTS.md](AGENTS.md) apply to people as well:

- English everywhere in the repository: code, comments, commit messages, issues and pull requests.
- New UI strings go into `frontend/app/locales/en.ts` and `de.ts` and are used with `t('key')`.
- A change that makes or changes an architecture decision gets an ADR in [docs/adr/](docs/adr/).
- Changes to cookies, sessions or authentication follow `.agents/skills/cookie-security/SKILL.md`.

[Local development](README.md#local-development) in the README describes how to run the stack.

## 5. Tests and coverage

Add tests for what you change. Before you open the pull request, run:

```sh
just lint        # cargo fmt --check, cargo clippy
just test        # backend unit tests, frontend typecheck and tests
just test-db     # backend integration tests (start them with `just dev-deps`)
just coverage    # coverage report as on CI (needs `cargo install cargo-llvm-cov`)
```

Frontend tests live in `frontend/test/` (Vitest with `@nuxt/test-utils`). Components and pages are mounted with `mountInApp` from `frontend/test/mount.ts`, and the API is faked with `stubApi`; `test/filterbar.test.ts` and `test/issue-*.test.ts` show the pattern.

CI measures coverage for the backend and the frontend and sends it to [Codecov](https://codecov.io/gh/Saldio-Systems/csp-scout). Codecov comments on the pull request, and these checks must pass before it can be merged:

| Check | Rule |
|---|---|
| `codecov/project/backend` | Backend coverage must not decrease (0.5 % tolerance). |
| `codecov/project/frontend` | Frontend coverage must not decrease (0.5 % tolerance). |
| `codecov/patch/backend` | At least 80 % of the backend lines you add or change are covered. |

`codecov/patch/frontend` (80 %) is shown for information only, because most Vue pages have no component tests yet. The reasons for these rules are in [ADR 0022](docs/adr/0022-test-coverage-with-codecov.md).

**Test coverage must not decrease.** If a check fails, add tests until it passes.

**Existing tests are fixed.** If your change makes an existing test fail, fix the code, not the test. Changing, deleting or skipping an existing test needs a good reason and a maintainer's approval ([ADR 0023](docs/adr/0023-existing-tests-change-only-with-approval.md)):

1. In the pull request, fill in the section *Changes to existing tests*: which test, the reason, and a concrete example. Valid reasons are a deliberate behaviour change (link the issue or ADR), a test that is itself wrong (for example it depends on the clock), or a renamed function where only the call changes, not the assertion.
2. A maintainer reads it and sets the label `test-change-approved`.

Example: *"The `views` test expects 403 when a viewer opens someone else's private view. Issue #61 decided to answer 404 so the API does not reveal that the view exists. Input: `GET /api/views/7` as viewer; old expectation 403, new 404."* Not a reason: "the test fails after my change" or "the assertion was too strict".

The CI check `Test guard / existing-tests` enforces this. Adding new tests never needs approval.

## 6. Open the pull request

- Target `main`, and write `Closes #123` in the description so the issue closes on merge.
- Keep it small and about one thing. Fill in the checklist of the template.
- CI must be green. A maintainer reviews it; answer the comments by pushing further commits to the same branch.

## Add yourself to the contributors

The [contributors list in the README](README.md#contributors) shows everyone's avatar and is generated from [`.all-contributorsrc`](.all-contributorsrc). Add yourself in your first pull request:

```sh
npx @all-contributors/cli add <your-github-login> code
```

This adds your entry to `.all-contributorsrc` and updates the README; commit both. Use a comma-separated list for several kinds of contribution, for example `code,doc,test` ([all kinds](https://allcontributors.org/docs/en/emoji-key)). Contributions without code (bug reports, ideas, reviews, translations) count too: a maintainer can add you with a comment on the issue or pull request:

```text
@all-contributors please add @<login> for bug, ideas
```

## License

CSP Scout is licensed under [Apache-2.0](LICENSE). By submitting a pull request you agree that your contribution is licensed under the same terms (section 5 of the license). There is no CLA.
