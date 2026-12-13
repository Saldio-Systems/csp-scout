# 0006. Privacy by default: no raw IPs, stripped URLs

- Status: Accepted
- Date: 2026-12-12

## Context

CSP reports come from the browsers of a website's visitors. They carry the visitor's IP address and URLs that can contain personal data: session IDs or e-mail addresses in query strings, credentials (`user:pw@`) and fragments. Analysts still need to know how many *different* visitors are behind a violation, to tell a policy error (many visitors) from an extension or attacker (one visitor).

## Decision

- The raw IP is never stored. A visitor is identified as `HMAC(secret key, UTC day, IP)`, truncated to 16 bytes. The key is generated on first start and kept in `settings`.
- Query strings are removed from all stored URLs by default (`KEEP_QUERY_STRINGS=true` keeps them). Credentials and fragments are always removed, also from the stored raw JSON.
- The issue fingerprint always ignores query strings, so `app.js?v=9` and `app.js?v=10` stay one issue.

## Consequences

- Positive: little personal data is stored, which helps with GDPR; the same visitor is countable within a day.
- Negative: visitors cannot be followed across days, and a query string that matters for analysis is lost unless the operator opts in.
- Follow-ups: retention defaults (raw data 30 days, hourly rollups 13 months) are still to be confirmed against the operator's GDPR requirements (PLAN.md §5.3).

## Alternatives considered

- **Plain hash of the IP** – the IPv4 space is small enough to reverse it by brute force.
- **One fixed key for all days** – would allow tracking a visitor across days.
- **Store no visitor identifier** – loses the "how many visitors" signal that separates policy errors from attacks.
