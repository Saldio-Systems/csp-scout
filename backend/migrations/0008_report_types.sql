-- #13: Integrity-Policy, COEP, COOP and Permissions-Policy reports next to CSP (ADR 0025).
-- Plain SQL for PostgreSQL 18.

-- Report types of the Reporting API, plus the Sentry types from ADR 0013 and 0024.
ALTER TABLE issues DROP CONSTRAINT issues_report_type_check;
ALTER TABLE issues ADD CONSTRAINT issues_report_type_check
    CHECK (report_type IN ('csp', 'integrity', 'coep', 'coop', 'permissions-policy', 'error', 'feedback'));

-- Every stored report so far is a CSP report. A constant default needs no table rewrite, and
-- NOT VALID skips the scan of existing rows (all 'csp'); new rows are checked.
ALTER TABLE reports ADD COLUMN report_type text NOT NULL DEFAULT 'csp';
ALTER TABLE reports ADD CONSTRAINT reports_report_type_check
    CHECK (report_type IN ('csp', 'integrity', 'coep', 'coop', 'permissions-policy')) NOT VALID;
