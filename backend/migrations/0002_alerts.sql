-- Alerting (ADR 0010): integrations, alert rules, outbox events and deliveries.

-- A target for alerts. Secrets are AES-256-GCM sealed with SECRETS_KEY, never in config.
CREATE TABLE integrations (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name            text NOT NULL UNIQUE CHECK (length(name) BETWEEN 1 AND 120),
    kind            text NOT NULL CHECK (kind IN ('ntfy', 'webhook')),
    config          jsonb NOT NULL,                          -- non-secret settings per kind
    secret          bytea,                                   -- version || nonce || ciphertext
    project_ids     bigint[] NOT NULL DEFAULT '{}',          -- empty: all projects
    enabled         boolean NOT NULL DEFAULT true,
    last_success_at timestamptz,
    last_error_at   timestamptz,
    last_error      text,
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE alert_rules (
    id               bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id       bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    name             text NOT NULL CHECK (length(name) BETWEEN 1 AND 120),
    enabled          boolean NOT NULL DEFAULT true,
    trigger          text NOT NULL
                     CHECK (trigger IN ('issue.new', 'issue.regressed', 'host.new', 'threshold', 'anomaly')),
    filter           jsonb NOT NULL DEFAULT '{"and":[]}',    -- filter AST, as in saved views
    threshold        bigint,                                 -- threshold: more than this many reports ...
    window_minutes   integer,                                -- ... in this many minutes
    severity         text NOT NULL DEFAULT 'warning' CHECK (severity IN ('info', 'warning', 'critical')),
    notify_resolved  boolean NOT NULL DEFAULT true,
    state            text NOT NULL DEFAULT 'ok' CHECK (state IN ('ok', 'firing')),
    state_changed_at timestamptz,
    last_evaluated_at timestamptz,
    created_by       bigint REFERENCES users (id) ON DELETE SET NULL,
    created_at       timestamptz NOT NULL DEFAULT now(),
    updated_at       timestamptz NOT NULL DEFAULT now(),
    CHECK (trigger <> 'threshold' OR (threshold >= 1 AND window_minutes BETWEEN 5 AND 1440))
);
CREATE INDEX alert_rules_project ON alert_rules (project_id);

CREATE TABLE alert_rule_targets (
    rule_id        bigint NOT NULL REFERENCES alert_rules (id) ON DELETE CASCADE,
    integration_id bigint NOT NULL REFERENCES integrations (id) ON DELETE CASCADE,
    PRIMARY KEY (rule_id, integration_id)
);
CREATE INDEX alert_rule_targets_integration ON alert_rule_targets (integration_id);

-- Outbox: written in the ingest transaction, deleted by the dispatcher once matched.
CREATE TABLE alert_events (
    id         bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    project_id bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    kind       text NOT NULL CHECK (kind IN ('issue.new', 'issue.regressed', 'host.new')),
    issue_id   bigint,                                       -- issue events
    value      text                                          -- host.new: the blocked host
);

CREATE TABLE alert_deliveries (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    rule_id         bigint REFERENCES alert_rules (id) ON DELETE CASCADE,
    integration_id  bigint NOT NULL REFERENCES integrations (id) ON DELETE CASCADE,
    created_at      timestamptz NOT NULL DEFAULT now(),
    kind            text NOT NULL CHECK (kind IN ('event', 'firing', 'resolved', 'throttled')),
    message         jsonb NOT NULL,                          -- rendered message, channel-neutral
    status          text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'sent', 'failed')),
    attempts        integer NOT NULL DEFAULT 0,
    next_attempt_at timestamptz NOT NULL DEFAULT now(),
    sent_at         timestamptz,
    http_status     integer,
    error           text
);
CREATE INDEX alert_deliveries_due ON alert_deliveries (status, next_attempt_at);
CREATE INDEX alert_deliveries_rule ON alert_deliveries (rule_id, created_at DESC);
CREATE INDEX alert_deliveries_integration ON alert_deliveries (integration_id, created_at DESC);
CREATE INDEX alert_deliveries_created ON alert_deliveries (created_at);  -- retention
