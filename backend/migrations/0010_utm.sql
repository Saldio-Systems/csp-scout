-- #2: campaign values from the page URL, read before its query is stripped (ADR 0028).
-- utm_term and utm_content go into reports.tags. Constant defaults need no table rewrite.
ALTER TABLE reports
    ADD COLUMN utm_source   text NOT NULL DEFAULT '',
    ADD COLUMN utm_medium   text NOT NULL DEFAULT '',
    ADD COLUMN utm_campaign text NOT NULL DEFAULT '';
