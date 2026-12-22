-- #31: issues that get much louder than in their previous week (ADR 0031).
-- Only additions with defaults: existing rows, rules and API clients keep working.

ALTER TABLE issues ADD COLUMN archived_until_escalating boolean NOT NULL DEFAULT false;
ALTER TABLE issues ADD COLUMN escalated_at timestamptz;     -- last escalation; at most one per 24 h
-- Events in the hour that escalated and the expected maximum then. NULL once someone set a status.
ALTER TABLE issues ADD COLUMN escalated_count bigint;
ALTER TABLE issues ADD COLUMN escalated_limit bigint;

ALTER TABLE issues DROP CONSTRAINT issues_status_check;
ALTER TABLE issues ADD CONSTRAINT issues_status_check
    CHECK (status IN ('new', 'investigating', 'resolved', 'archived', 'regressed', 'escalating'));

ALTER TABLE projects ADD COLUMN escalation_interval_minutes integer NOT NULL DEFAULT 15
    CHECK (escalation_interval_minutes IN (1, 3, 5, 10, 15, 30, 60));
ALTER TABLE projects ADD COLUMN escalation_checked_at timestamptz;

ALTER TABLE alert_rules DROP CONSTRAINT alert_rules_trigger_check;
ALTER TABLE alert_rules ADD CONSTRAINT alert_rules_trigger_check
    CHECK (trigger IN ('issue.new', 'issue.regressed', 'issue.high_risk', 'issue.escalating', 'host.new', 'threshold', 'anomaly'));
ALTER TABLE alert_events DROP CONSTRAINT alert_events_kind_check;
ALTER TABLE alert_events ADD CONSTRAINT alert_events_kind_check
    CHECK (kind IN ('issue.new', 'issue.regressed', 'issue.high_risk', 'issue.escalating', 'host.new'));
