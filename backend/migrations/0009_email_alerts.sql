-- #11: email as an integration kind, and digest deliveries that collect alerts (ADR 0026).
-- Plain SQL for PostgreSQL 18.

ALTER TABLE integrations DROP CONSTRAINT integrations_kind_check;
ALTER TABLE integrations ADD CONSTRAINT integrations_kind_check
    CHECK (kind IN ('ntfy', 'webhook', 'email'));

-- digest: one email for every alert of an integration within its digest window; rule_id is null.
ALTER TABLE alert_deliveries DROP CONSTRAINT alert_deliveries_kind_check;
ALTER TABLE alert_deliveries ADD CONSTRAINT alert_deliveries_kind_check
    CHECK (kind IN ('event', 'firing', 'resolved', 'throttled', 'digest'));
