## Language

- English for everything in the repository and on GitHub: code, identifiers,
  comments, commit messages, docs, issues, pull requests and review comments.
- Replies to the user in the terminal/chat are in German.
- The app UI is in English and German. New UI strings go into
  `frontend/app/locales/en.ts` and `de.ts` and are used with `t('key')`
  (see [ADR 0009](docs/adr/0009-own-i18n-composable.md)).

## Finding code and docs

- Code (where is X, how does X work, who calls X, before editing X): use
  CodeGraph first, the `codegraph_explore` MCP tool or
  `codegraph explore "<names or question>"`. Its output is the file's source;
  do not Read or grep it again.
- Docs, ADRs, architecture and "why" questions: use the graphify graph in
  `graphify-out/` (`graphify query "<question>"`, `graphify explain "<node>"`,
  `graphify path "A" "B"`, overview in `graphify-out/GRAPH_REPORT.md`).
- Grep/Read only for exact strings, configs, files neither graph covers, or
  lines you are about to change.
- Put the same rule in the prompt of any subagent that searches the repo.
- Both tools are optional. If `.codegraph/` or `graphify-out/graph.json` is
  missing, search the normal way.
- graphify setup, once per clone: `/graphify .` builds the graph and
  `graphify hook install` rebuilds the code part on commit and checkout. The
  project hooks in `.claude/` refresh code after each turn and say when
  changed docs need `/graphify . --update`.

## Security skills

- Any change that creates or modifies cookies, sessions or authentication
  (login, logout, remember-me, OAuth/OIDC, CSRF tokens, Set-Cookie headers,
  session configuration, cookie middleware) MUST follow
  `.agents/skills/cookie-security/SKILL.md`. Read it before writing the code.

## Existing tests

- Never change, delete or skip an existing test to make new code pass
  ([ADR 0023](docs/adr/0023-existing-tests-change-only-with-approval.md)).
  A failing test is fixed in the code. Adding new tests is always fine.
- If you believe an existing test is wrong, stop and tell the user: which
  test, the reason, and a concrete example (input, old expectation, correct
  result, why). Change it only after the user agrees, and list it in the pull
  request under "Changes to existing tests".
- Never set the label `test-change-approved`; only a maintainer does.

## Architecture decisions

- Decisions are recorded as ADRs in `docs/adr/` (index in
  `docs/adr/README.md`). Any change that makes, changes or contradicts an
  architecture decision (new service or dependency, storage, data model,
  security or privacy model, API contract, deployment, deviation from
  `PLAN.md`) MUST follow `.agents/skills/adr/SKILL.md`. Read it before
  writing the code.
