-- CSPScout schema v1. Plain SQL that runs on PostgreSQL 18 and pgrust:
-- no partitioning, no enum types (CHECK constraints instead), only pg_trgm as extension.

CREATE EXTENSION IF NOT EXISTS pg_trgm;

-- Auth ----------------------------------------------------------------------

CREATE TABLE users (
    id                   bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    username             text NOT NULL UNIQUE
                         CHECK (username = lower(username) AND username ~ '^[a-z0-9._-]{1,64}$'),
    password_hash        text NOT NULL,                      -- Argon2id PHC string
    role                 text NOT NULL CHECK (role IN ('admin', 'analyst', 'viewer')),
    must_change_password boolean NOT NULL DEFAULT false,
    disabled_at          timestamptz,
    created_at           timestamptz NOT NULL DEFAULT now(),
    last_login_at        timestamptz
);

CREATE TABLE sessions (
    token_hash   bytea PRIMARY KEY,                          -- SHA-256 of the cookie token, never the token
    user_id      bigint NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at   timestamptz NOT NULL DEFAULT now(),
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz NOT NULL,                       -- absolute limit; idle limit uses last_seen_at
    user_agent   text
);
CREATE INDEX sessions_user ON sessions (user_id);
CREATE INDEX sessions_expires ON sessions (expires_at);

-- Projects ------------------------------------------------------------------

CREATE TABLE projects (
    id            bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    slug          text NOT NULL UNIQUE CHECK (slug ~ '^[a-z0-9][a-z0-9-]{0,62}$'),
    name          text NOT NULL,
    allowed_hosts text[] NOT NULL DEFAULT '{}',              -- empty: accept every document host
    created_at    timestamptz NOT NULL DEFAULT now(),
    archived_at   timestamptz
);

-- The key is part of the public report-uri, so it is an identifier, not a secret.
CREATE TABLE ingest_keys (
    id         bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    key        text NOT NULL UNIQUE,
    label      text,
    created_at timestamptz NOT NULL DEFAULT now(),
    revoked_at timestamptz
);
CREATE INDEX ingest_keys_project ON ingest_keys (project_id);

-- Violations ----------------------------------------------------------------

-- One issue per fingerprint = hash(project, directive, blocked kind + host, document host, source file).
CREATE TABLE issues (
    id            bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id    bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    fingerprint   bytea NOT NULL,
    directive     text NOT NULL,
    blocked_kind  text NOT NULL,
    blocked_host  text NOT NULL DEFAULT '',
    document_host text NOT NULL DEFAULT '',
    source_file   text NOT NULL DEFAULT '',
    status        text NOT NULL DEFAULT 'new'
                  CHECK (status IN ('new', 'investigating', 'resolved', 'ignored', 'regressed')),
    first_seen    timestamptz NOT NULL,
    last_seen     timestamptz NOT NULL,
    report_count  bigint NOT NULL DEFAULT 0,
    resolved_at   timestamptz,
    regressed_at  timestamptz,                               -- set when a resolved issue fires again
    UNIQUE (project_id, fingerprint)
);
CREATE INDEX issues_project_last_seen ON issues (project_id, last_seen DESC);
CREATE INDEX issues_project_first_seen ON issues (project_id, first_seen DESC);

CREATE TABLE issue_comments (
    id         bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    issue_id   bigint NOT NULL REFERENCES issues (id) ON DELETE CASCADE,
    user_id    bigint REFERENCES users (id) ON DELETE SET NULL,
    body       text NOT NULL CHECK (length(body) BETWEEN 1 AND 4000),
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX issue_comments_issue ON issue_comments (issue_id, created_at);

-- Each distinct original-policy once per project instead of in every report.
CREATE TABLE policies (
    project_id   bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    hash         bytea NOT NULL,
    policy       text NOT NULL,
    first_seen   timestamptz NOT NULL,
    last_seen    timestamptz NOT NULL,
    report_count bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (project_id, hash)
);

-- Normalised raw reports. Raw IPs are never stored: reporter = HMAC(secret, day, IP).
CREATE TABLE reports (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id      bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    issue_id        bigint REFERENCES issues (id) ON DELETE SET NULL,
    received_at     timestamptz NOT NULL DEFAULT now(),
    format          text NOT NULL CHECK (format IN ('csp-report', 'reports-api')),
    disposition     text NOT NULL CHECK (disposition IN ('enforce', 'report')),
    directive       text NOT NULL,                           -- effective directive, normalised
    blocked_kind    text NOT NULL,                           -- inline, eval, data, blob, host, extension, ...
    blocked_host    text NOT NULL DEFAULT '',
    blocked_uri     text NOT NULL DEFAULT '',
    document_host   text NOT NULL DEFAULT '',
    document_path   text NOT NULL DEFAULT '',
    referrer        text,
    source_file     text NOT NULL DEFAULT '',
    line_no         integer,
    column_no       integer,
    sample          text,                                    -- script-sample
    status_code     integer,
    policy_hash     bytea,                                   -- -> policies.hash
    -- Sender metadata: from the browser request ...
    user_agent      text NOT NULL DEFAULT '',
    browser         text NOT NULL DEFAULT '',
    browser_version text NOT NULL DEFAULT '',
    os              text NOT NULL DEFAULT '',
    device          text NOT NULL DEFAULT '',                -- desktop, mobile, tablet, bot, unknown
    language        text NOT NULL DEFAULT '',                -- first Accept-Language tag
    age_ms          bigint,                                  -- Reporting API: delay between violation and upload
    reporter        bytea,
    -- ... and from the site, via the report-uri query: /r/<key>?env=prod&release=1.4.2&team=shop
    env             text NOT NULL DEFAULT '',
    release         text NOT NULL DEFAULT '',
    tags            jsonb NOT NULL DEFAULT '{}',
    is_noise        boolean NOT NULL DEFAULT false,
    raw             jsonb NOT NULL
);
CREATE INDEX reports_project_time ON reports (project_id, received_at DESC, id DESC);
CREATE INDEX reports_issue_time ON reports (issue_id, received_at DESC);
CREATE INDEX reports_received ON reports (received_at);  -- retention

-- Rollups: counters per bucket and dimension combination, written by UPSERT.
-- Dashboards read these; only filters outside these dimensions fall back to reports.
CREATE TABLE rollup_minute (
    project_id    bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    bucket        timestamptz NOT NULL,
    directive     text NOT NULL,
    blocked_kind  text NOT NULL,
    blocked_host  text NOT NULL,
    document_host text NOT NULL,
    disposition   text NOT NULL,
    browser       text NOT NULL,
    os            text NOT NULL,
    device        text NOT NULL,
    env           text NOT NULL,
    is_noise      boolean NOT NULL,
    report_count  bigint NOT NULL,
    PRIMARY KEY (project_id, bucket, directive, blocked_kind, blocked_host, document_host,
                 disposition, browser, os, device, env, is_noise)
);

CREATE TABLE rollup_hour (
    project_id    bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    bucket        timestamptz NOT NULL,
    directive     text NOT NULL,
    blocked_kind  text NOT NULL,
    blocked_host  text NOT NULL,
    document_host text NOT NULL,
    disposition   text NOT NULL,
    browser       text NOT NULL,
    os            text NOT NULL,
    device        text NOT NULL,
    env           text NOT NULL,
    is_noise      boolean NOT NULL,
    report_count  bigint NOT NULL,
    PRIMARY KEY (project_id, bucket, directive, blocked_kind, blocked_host, document_host,
                 disposition, browser, os, device, env, is_noise)
);
CREATE INDEX rollup_minute_bucket ON rollup_minute (bucket);  -- retention
CREATE INDEX rollup_hour_bucket ON rollup_hour (bucket);

-- Every value seen per field, for pick lists, autocomplete and "new since".
CREATE TABLE dim_values (
    project_id   bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    field        text NOT NULL,                              -- directive, blocked_host, document_host, ...
    value        text NOT NULL,
    first_seen   timestamptz NOT NULL,
    last_seen    timestamptz NOT NULL,
    report_count bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (project_id, field, value)
);
CREATE INDEX dim_values_value_trgm ON dim_values USING gin (value gin_trgm_ops);
CREATE INDEX dim_values_first_seen ON dim_values (project_id, field, first_seen DESC);

-- Analyst workspace -----------------------------------------------------------

CREATE TABLE saved_views (
    id         bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    owner_id   bigint NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    project_id bigint REFERENCES projects (id) ON DELETE CASCADE, -- NULL: all projects
    name       text NOT NULL CHECK (length(name) BETWEEN 1 AND 120),
    definition jsonb NOT NULL,                               -- filter AST, time range, page
    shared     boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX saved_views_owner ON saved_views (owner_id);

CREATE TABLE view_favorites (
    user_id bigint NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    view_id bigint NOT NULL REFERENCES saved_views (id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, view_id)
);

CREATE TABLE audit_log (
    id       bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    at       timestamptz NOT NULL DEFAULT now(),
    actor_id bigint REFERENCES users (id) ON DELETE SET NULL,
    action   text NOT NULL,                                  -- e.g. user.create, key.revoke
    target   text,
    details  jsonb NOT NULL DEFAULT '{}'
);
CREATE INDEX audit_log_at ON audit_log (at DESC);

CREATE TABLE settings (
    key        text PRIMARY KEY,
    value      jsonb NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);
