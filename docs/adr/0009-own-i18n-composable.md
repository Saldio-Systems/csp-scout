# 0009. Own small i18n helper instead of @nuxtjs/i18n

- Status: Accepted
- Date: 2026-12-13

## Context

The UI was hardcoded in German ([#3](https://github.com/Saldio-Systems/csp-scout/issues/3)). It must be available in English and German, chosen per browser, English by default with the browser language as fallback. The frontend is a static SPA (`ssr: false`, [ADR 0004](0004-static-spa-behind-envoy-and-nginx.md)) of about 45 pages and components, served with a strict CSP: `script-src 'self'` plus hashes, no `'unsafe-eval'`. vue-i18n's runtime message compiler needs `eval`/`new Function` unless messages are precompiled at build time. The UI has two languages and almost no plural forms; the few counts read fine with one form (`{n} selected`).

## Decision

We will translate the UI with a small helper in `frontend/app/utils/i18n.ts` and one message object per language in `frontend/app/locales/`.

- `en.ts` is the source of truth. `de.ts` is typed `typeof en`, so `npm run typecheck` (in CI) fails on a missing or extra key.
- `t('area.key', { name })` looks up a dotted key and replaces `{name}`. A missing key shows the key itself.
- The language is resolved once at page load: `localStorage.locale`, else `de` if the browser prefers German, else `en`. Changing it in the user menu stores the choice and reloads the page. Module constants (status labels, time ranges, table columns) may therefore call `t()` directly.
- Numbers and dates use `intl` (`de-CH` or `en`) from the same module. Nuxt UI gets its matching locale in `app.vue`.
- The backend's error messages are English. Errors the UI shows to users carry a specific `error` code (e.g. `password_too_weak`, `last_admin`); the frontend shows `apiError.<code>` when it has a translation, otherwise the backend message.

## Consequences

- Positive: no new dependency, nothing to configure, no `eval` under the strict CSP. Adding a language is one more file typed `typeof en` and one entry in `MESSAGES`.
- Negative: no plural rules, ICU syntax or lazy loading; both languages ship in the bundle. Switching the language reloads the page. Translations of backend error codes repeat backend values such as the 12-character password minimum. The backend sends English field labels from `/api/fields` and names the overflow series `other`; the frontend translates both (`field.<name>`, `timeseries.other`), so new fields need a translation too.
- Follow-ups: switch to `@nuxtjs/i18n` with precompiled messages with a new ADR if we need plurals, many languages or a switch without reload.

## Alternatives considered

- **`@nuxtjs/i18n` (vue-i18n)** – the standard, with plurals and lazy loading, but a dependency with configuration and route-prefix features we do not use in an SPA; CSP-safe only with build-time message compilation. That is more than two languages without plurals need.
