-- Sentry phase 2 (#19): logs (ADR 0017). Hot columns plus attributes, and a rollup per minute and
-- level for the charts. Plain SQL for PostgreSQL 18.

CREATE TABLE logs (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id      bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    received_at     timestamptz NOT NULL,
    occurred_at     timestamptz NOT NULL,                    -- the log's own timestamp
    trace_id        text,                                    -- 32 hex
    span_id         text,                                    -- 16 hex
    level           text NOT NULL CHECK (level IN ('trace', 'debug', 'info', 'warn', 'error', 'fatal')),
    severity_number smallint,
    body            text NOT NULL,
    template        text,                                    -- sentry.message.template
    release         text NOT NULL DEFAULT '',
    environment     text NOT NULL DEFAULT '',
    -- Key -> value as text (the SDK's types are not kept), privacy level applied at ingest.
    attributes      jsonb NOT NULL DEFAULT '{}'
);
CREATE INDEX logs_project_time ON logs (project_id, occurred_at DESC, id DESC);
CREATE INDEX logs_trace ON logs (trace_id);
CREATE INDEX logs_attributes ON logs USING gin (attributes jsonb_path_ops);
-- Retention. Rows arrive in received_at order, so a BRIN index is enough and nearly free to keep.
CREATE INDEX logs_received ON logs USING brin (received_at);

CREATE TABLE log_rollup_minute (
    project_id bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    bucket     timestamptz NOT NULL,
    level      text NOT NULL,
    log_count  bigint NOT NULL,
    PRIMARY KEY (project_id, bucket, level)
);
CREATE INDEX log_rollup_minute_bucket ON log_rollup_minute (bucket);  -- retention
