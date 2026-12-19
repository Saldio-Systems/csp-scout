# 0028. Keep the UTM values of page URLs, drop the rest of the query

- Status: Proposed
- Date: 2026-12-18

## Context

[ADR 0006](0006-privacy-by-default-for-report-data.md) removes query strings from every stored URL by default, because they can carry session ids, tokens or e-mail addresses. That also removes the `utm_*` parameters, so CSP Scout cannot answer which campaigns, sources and media lead to pages with violations, for example an ad landing page with an injected script (#2).

UTM parameters are set by the site's marketing links, not by the visitor, and five of them are standard: `utm_source`, `utm_medium`, `utm_campaign`, `utm_term` and `utm_content`.

## Decision

We will read the five `utm_*` values from the page URL (`document-uri`) before its query is removed, and store them apart from the URL; the stored URLs and the raw JSON still have no query.

- Each value is URL-decoded and cut to 128 bytes; the first of a repeated key wins; empty values are not stored.
- `utm_source`, `utm_medium` and `utm_campaign` are columns of `reports` (migration `0010`), filter fields and pick-list values. They are not rollup dimensions: a campaign filter reads raw reports, like `document_path`.
- `utm_term` and `utm_content` go into `reports.tags` as `utm_term` and `utm_content` (filter `tag.utm_term`). They replace a sender tag of the same name from the report-uri.
- The Campaigns page reads them through `POST /api/query/campaigns` (KPIs for the range and the previous range, one row per campaign, source and medium).
- The values never change the issue fingerprint.
- The same applies with `KEEP_QUERY_STRINGS=true`, and to every report type that has a page URL.

## Consequences

- Positive: campaign analytics (Campaigns page, dashboard panel, filters, report drawer) without keeping any other query parameter.
- Negative: UTM values are free text chosen by whoever built the link. A link that puts personal data into a UTM value (an e-mail address in `utm_content`, say) gets it stored for the report retention. There is no switch to turn this off.
- Negative: campaign queries over long ranges read raw reports and are slower than rollup queries.
- Follow-ups: a per-project switch to drop UTM values, if an operator needs it; rollup columns if campaign panels become slow.

## Alternatives considered

- **Keep the whole query string for page URLs** – keeps session ids and tokens too, which ADR 0006 exists to prevent.
- **All five values as columns** – `utm_term` and `utm_content` are rarely filtered on; tags already hold free key-value pairs and are filterable.
- **Rollup dimensions** – would multiply the rows of `rollup_minute` and `rollup_hour` by the number of campaigns for a panel that raw reports serve well enough today.
