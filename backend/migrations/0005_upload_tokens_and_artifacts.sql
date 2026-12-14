-- Sentry phase 1 (#18): upload tokens for sentry-cli (ADR 0014) and source-map artifacts
-- (ADR 0012, the files themselves are in the blob store). Plain SQL for PostgreSQL 18 and pgrust.

-- Project-scoped tokens with the single scope `uploads:write`. Only the SHA-256 is stored.
CREATE TABLE api_tokens (
    id           bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name         text NOT NULL,
    token_hash   bytea NOT NULL UNIQUE,
    created_by   bigint REFERENCES users (id) ON DELETE SET NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz,
    revoked_at   timestamptz
);

CREATE TABLE api_token_projects (
    token_id   bigint NOT NULL REFERENCES api_tokens (id) ON DELETE CASCADE,
    project_id bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    PRIMARY KEY (token_id, project_id)
);

-- One row per file of an uploaded artifact bundle, found by the debug ID the event names.
CREATE TABLE artifacts (
    project_id   bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    debug_id     text NOT NULL,                              -- lowercase UUID
    kind         text NOT NULL CHECK (kind IN ('source_map', 'minified_source')),
    blob_key     text NOT NULL,
    size         bigint NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz NOT NULL DEFAULT now(),         -- retention: 90 days after this
    PRIMARY KEY (project_id, debug_id, kind)
);
CREATE INDEX artifacts_last_used ON artifacts (last_used_at);
