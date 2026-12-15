-- Sentry phase 3 (#20): release health and user feedback (ADR 0024). Plain SQL for PostgreSQL 18.

-- One issue per user feedback; its event goes into `events` like an error event.
ALTER TABLE issues DROP CONSTRAINT issues_report_type_check;
ALTER TABLE issues ADD CONSTRAINT issues_report_type_check
    CHECK (report_type IN ('csp', 'error', 'feedback'));

-- A feedback names the error it belongs to by event_id; screenshots are found the same way.
CREATE INDEX events_event_id ON events (project_id, event_id);

-- Session counters per hour of the session's start. Sessions are never stored one by one (ADR 0017).
-- started: sessions begun; crashed, unhandled, abnormal: sessions that ended so (one per session).
CREATE TABLE session_rollup_hour (
    project_id  bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    bucket      timestamptz NOT NULL,
    release     text NOT NULL,
    environment text NOT NULL,
    status      text NOT NULL CHECK (status IN ('started', 'crashed', 'unhandled', 'abnormal')),
    sessions    bigint NOT NULL,
    PRIMARY KEY (project_id, bucket, release, environment, status)
);
CREATE INDEX session_rollup_hour_bucket ON session_rollup_hour (bucket);  -- retention
