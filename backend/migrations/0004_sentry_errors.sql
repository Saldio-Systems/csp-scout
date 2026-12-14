-- Sentry phase 1 (#18): one issue model for every report type (ADR 0013), error events,
-- merged grouping hashes and releases. Plain SQL for PostgreSQL 18 and pgrust.

-- Issues: generic columns every type fills, and the lifecycle for all types.
ALTER TABLE issues ALTER COLUMN directive SET DEFAULT '';
ALTER TABLE issues ALTER COLUMN blocked_kind SET DEFAULT '';
ALTER TABLE issues ADD COLUMN report_type text NOT NULL DEFAULT 'csp'
    CHECK (report_type IN ('csp', 'error'));
ALTER TABLE issues ADD COLUMN title text NOT NULL DEFAULT '';
ALTER TABLE issues ADD COLUMN culprit text NOT NULL DEFAULT '';
ALTER TABLE issues ADD COLUMN level text NOT NULL DEFAULT 'warning'
    CHECK (level IN ('fatal', 'error', 'warning', 'info', 'debug'));
ALTER TABLE issues ADD COLUMN platform text NOT NULL DEFAULT '';
ALTER TABLE issues ADD COLUMN priority text NOT NULL DEFAULT 'medium'
    CHECK (priority IN ('high', 'medium', 'low'));
ALTER TABLE issues ADD COLUMN priority_manual boolean NOT NULL DEFAULT false;  -- events no longer change it
ALTER TABLE issues ADD COLUMN assignee_id bigint REFERENCES users (id) ON DELETE SET NULL;
ALTER TABLE issues ADD COLUMN archived_at timestamptz;
ALTER TABLE issues ADD COLUMN archived_until timestamptz;                      -- comes back after this time
ALTER TABLE issues ADD COLUMN archived_until_count bigint;                     -- ... or at this report_count
ALTER TABLE issues ADD COLUMN resolved_next_release boolean NOT NULL DEFAULT false;
ALTER TABLE issues ADD COLUMN resolved_in_release text;                        -- latest release when resolved
ALTER TABLE issues ADD COLUMN grouping_version integer;                        -- error grouping (ADR 0016)
ALTER TABLE issues ADD COLUMN first_release text NOT NULL DEFAULT '';
ALTER TABLE issues ADD COLUMN last_release text NOT NULL DEFAULT '';

ALTER TABLE issues DROP CONSTRAINT issues_status_check;
UPDATE issues SET
    title = directive || ' blocked ' || CASE WHEN blocked_host = '' THEN blocked_kind ELSE blocked_host END,
    culprit = document_host,
    status = CASE WHEN status = 'ignored' THEN 'archived' ELSE status END;
ALTER TABLE issues ADD CONSTRAINT issues_status_check
    CHECK (status IN ('new', 'investigating', 'resolved', 'archived', 'regressed'));

-- Hashes of issues merged into another one. An issue's own hash stays in issues.fingerprint.
CREATE TABLE issue_hashes (
    project_id bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    hash       bytea NOT NULL,
    issue_id   bigint NOT NULL REFERENCES issues (id) ON DELETE CASCADE,
    PRIMARY KEY (project_id, hash)
);
CREATE INDEX issue_hashes_issue ON issue_hashes (issue_id);

-- Sentry error events: hot columns plus the normalised event (privacy level applied).
CREATE TABLE events (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id  bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    issue_id    bigint NOT NULL REFERENCES issues (id) ON DELETE CASCADE,
    event_id    text NOT NULL,                               -- 32 hex from the SDK
    received_at timestamptz NOT NULL,
    occurred_at timestamptz NOT NULL,                        -- the event's own timestamp
    level       text NOT NULL,
    release     text NOT NULL DEFAULT '',
    environment text NOT NULL DEFAULT '',
    platform    text NOT NULL DEFAULT '',
    browser     text NOT NULL DEFAULT '',
    os          text NOT NULL DEFAULT '',
    trace_id    text,
    replay_id   text,
    user_hash   bytea,                                       -- HMAC of user.id, for "users affected"
    data        jsonb NOT NULL
);
CREATE INDEX events_issue_time ON events (issue_id, received_at DESC);
CREATE INDEX events_received ON events (received_at);    -- retention

-- When a release was first seen, for "resolved in next release". Outlives event retention.
CREATE TABLE releases (
    project_id bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    version    text NOT NULL,
    first_seen timestamptz NOT NULL,
    last_seen  timestamptz NOT NULL,
    PRIMARY KEY (project_id, version)
);
