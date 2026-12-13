## Language

- English for everything in the repository and on GitHub: code, identifiers,
  comments, commit messages, docs, issues, pull requests and review comments.
- Replies to the user in the terminal/chat are in German.
- The app UI is in English and German. New UI strings go into
  `frontend/app/locales/en.ts` and `de.ts` and are used with `t('key')`
  (see [ADR 0009](docs/adr/0009-own-i18n-composable.md)).

## Security skills

- Any change that creates or modifies cookies, sessions or authentication
  (login, logout, remember-me, OAuth/OIDC, CSRF tokens, Set-Cookie headers,
  session configuration, cookie middleware) MUST follow
  `.agents/skills/cookie-security/SKILL.md`. Read it before writing the code.

## Architecture decisions

- Decisions are recorded as ADRs in `docs/adr/` (index in
  `docs/adr/README.md`). Any change that makes, changes or contradicts an
  architecture decision (new service or dependency, storage, data model,
  security or privacy model, API contract, deployment, deviation from
  `PLAN.md`) MUST follow `.agents/skills/adr/SKILL.md`. Read it before
  writing the code.
