-- #14: risk of an issue with its reasons, and the sensitive pages of a project (ADR 0029).
-- Only additions with defaults: existing rows, rules and API clients keep working.

-- NULL: not scored. Existing issues are scored with their next report.
ALTER TABLE issues ADD COLUMN risk_level text CHECK (risk_level IN ('high', 'medium', 'low'));
ALTER TABLE issues ADD COLUMN risk_reasons text[] NOT NULL DEFAULT '{}';  -- 'signal' or 'signal:value'

-- Words in page paths; existing projects get the defaults too. Empty: signal off.
ALTER TABLE projects ADD COLUMN sensitive_paths text[] NOT NULL
    DEFAULT '{checkout,payment,login,account,kasse,zahlung,anmelden,konto}';

ALTER TABLE alert_rules DROP CONSTRAINT alert_rules_trigger_check;
ALTER TABLE alert_rules ADD CONSTRAINT alert_rules_trigger_check
    CHECK (trigger IN ('issue.new', 'issue.regressed', 'issue.high_risk', 'host.new', 'threshold', 'anomaly'));
ALTER TABLE alert_events DROP CONSTRAINT alert_events_kind_check;
ALTER TABLE alert_events ADD CONSTRAINT alert_events_kind_check
    CHECK (kind IN ('issue.new', 'issue.regressed', 'issue.high_risk', 'host.new'));
