---
name: "cookie-security"
description: "Configure the most secure attributes and name prefixes (__Host-Http-, __Host-, __Secure-, Secure, HttpOnly, Domain, Path) for every cookie an application sets, and add tests that enforce them in CI. Use when building or changing login, authentication, sessions, remember-me, OAuth/OIDC flows, CSRF protection, or anything that sets cookies (Set-Cookie headers, res.cookie, session configuration, cookie middleware), and when reviewing or hardening an existing web application or API that uses cookies."
---

# Cookie security

Every cookie gets the strictest name prefix and attributes its use allows. Start from the strictest option and step down only for a reason you can state. Write that reason next to the cookie.

## 1. Find every cookie

Search for every place a cookie is created, changed or deleted: `Set-Cookie`, `res.cookie`, `setCookie`, `cookies().set`, `document.cookie`, session and CSRF middleware configuration, auth libraries, framework properties (`*.cookie.*`), reverse proxy and load balancer configuration. Framework defaults count: a session cookie nobody configured is still a cookie the application sets.

## 2. Pick the strictest prefix that works

| Use this when | Name prefix | The browser then enforces |
|---|---|---|
| Default. Only the server reads the cookie. | `__Host-Http-` | `Secure`, `HttpOnly`, `Path=/`, no `Domain`, set by an HTTP response |
| JavaScript must read the cookie. | `__Host-` | `Secure`, `Path=/`, no `Domain` |
| The cookie must be shared across subdomains or scoped to a sub-path, and only the server reads it. | `__Http-` | `Secure`, `HttpOnly`, set by an HTTP response |
| Shared across subdomains or sub-path, and JavaScript must read it. | `__Secure-` | `Secure` |

A prefix is a promise the browser checks: it rejects a prefixed cookie whose attributes do not match. So the prefix alone is not enough. Always send the attributes too.

Session identifiers, refresh tokens, remember-me tokens, OAuth/OIDC `state`, `nonce` and PKCE verifier cookies, and server-side CSRF secrets are server-only: they take `__Host-Http-`. The usual legitimate `__Host-` case is a double-submit CSRF token that client code copies into a request header.

Browsers that do not know `__Http-` and `__Host-Http-` treat the name as an ordinary name. The attributes still apply, so nothing gets weaker.

## 3. Set every attribute on purpose

- **`Secure`**: always. There is no production exception.
- **`HttpOnly`**: always, unless client-side JavaScript must read the value. A token is never made readable "for convenience".
- **`Domain`**: omit it. Without `Domain` the cookie goes only to the exact host that set it. With `Domain` every subdomain can read and overwrite it, including a forgotten or taken-over one. If sharing is a real requirement, use the narrowest domain that works.
- **`Path`**: `/`. A path is not a security boundary, because other pages on the same origin can still reach the cookie. Never rely on it for isolation.
- **`SameSite`**: set it explicitly. `Lax` is the baseline. Use `Strict` for cookies that are never needed when the user arrives from another site. Use `None` only when cross-site sending is the requirement (embedded use, an OIDC `form_post` callback). `SameSite` does not replace CSRF protection: sibling subdomains are same-site.
- **Lifetime**: no `Expires` or `Max-Age` unless persistence is the feature (remember-me). Then set an explicit `Max-Age` and enforce the same expiry on the server.

## 4. Rules that are easy to get wrong

- Use the framework's cookie configuration. Do not build `Set-Cookie` strings by hand.
- **Deleting a cookie** needs the same name, `Path` and `Domain`, and still needs `Secure`. The prefix rules apply to the deleting header too. If they are not met the browser ignores it and logout fails without an error.
- **Renaming an existing cookie** logs out every current session. Either accept that and say so, or read the old name during a transition while setting only the new one.
- **No switch that weakens cookies in production.** Chrome and Firefox accept `Secure` cookies on `http://localhost`; Safari does not, so use HTTPS locally when needed. If a development-only relaxation cannot be avoided, it is opt-in and the default is the secure setting.
- **Behind a TLS-terminating proxy**, tell the application it is served over HTTPS (trusted proxy / forwarded headers). Do not turn off `Secure` to make it work.

## 5. Enforce it in CI

1. **One policy helper.** It parses every `Set-Cookie` header of a response and fails unless:
   - the name starts with `__Host-Http-`, or the name is on an explicit allowlist that maps it to its documented weaker policy;
   - `Secure` is present;
   - `HttpOnly` is present, unless the allowlist says JavaScript reads the cookie;
   - for `__Host-` names: `Path=/` and no `Domain`;
   - `SameSite` is present and is not `None`, unless the allowlist says so.
2. **Run it on every response.** Hook the helper into the HTTP test client (interceptor or after-each hook), so a cookie added later is caught without a new test.
3. **Cover each flow that sets cookies** with an integration test against the real application: login, logout (the deleting header also passes the helper and the cookie is really gone), remember-me, OAuth/OIDC start and callback, CSRF token issue, session renewal.
4. **Test the production cookie settings.** A test profile that switches `Secure` off tests nothing. Assert on the raw `Set-Cookie` headers. If the test client's cookie jar drops `Secure` cookies over plain HTTP, run the tests over HTTPS or pass the cookies on by hand.
5. **Test the helper itself**: a cookie without `Secure`, one with `Domain`, and one with an unlisted name must each fail.

## When reviewing or hardening an existing application

Report one line per cookie: name, where it is set, current prefix and attributes, target prefix and attributes, and what breaks when it changes (logged-out sessions, subdomain sharing, client code that reads it). Then make the changes and add the tests from section 5.

## Done when

- Every cookie the application sets is listed, and each one has the strictest prefix from section 2 or a written reason for a weaker one.
- The CI tests from section 5 exist, pass, and fail when a cookie is weakened.
