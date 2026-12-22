-- #80: service accounts and their tokens for the configuration API (ADR 0030).
-- Only additions: existing rows and API clients keep working.

-- An identity for machines, not a user. Never deleted, so the audit log keeps its actor.
CREATE TABLE service_accounts (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name        text NOT NULL UNIQUE CHECK (length(name) BETWEEN 1 AND 120),
    description text NOT NULL DEFAULT '' CHECK (length(description) <= 500),
    created_by  bigint REFERENCES users (id) ON DELETE SET NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    disabled_at timestamptz                                  -- set: none of its tokens work
);

-- Apart from api_tokens (upload tokens), so neither kind can pass for the other.
CREATE TABLE service_account_tokens (
    id                 bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    service_account_id bigint NOT NULL REFERENCES service_accounts (id),
    name               text NOT NULL CHECK (length(name) BETWEEN 1 AND 120),
    token_hash         bytea NOT NULL UNIQUE,                -- SHA-256, never the token
    scopes             text[] NOT NULL
                       CHECK (cardinality(scopes) > 0 AND scopes <@ ARRAY['projects:create', 'config:write']),
    created_by         bigint REFERENCES users (id) ON DELETE SET NULL,
    created_at         timestamptz NOT NULL DEFAULT now(),
    expires_at         timestamptz,                          -- NULL: never
    last_used_at       timestamptz,
    revoked_at         timestamptz
);
CREATE INDEX service_account_tokens_account ON service_account_tokens (service_account_id);

-- The actor is a user (actor_id) or a service account with the token it used.
ALTER TABLE audit_log ADD COLUMN service_account_id bigint REFERENCES service_accounts (id);
ALTER TABLE audit_log ADD COLUMN service_account_token_id bigint REFERENCES service_account_tokens (id);

ALTER TABLE alert_rules ADD COLUMN created_by_service_account bigint REFERENCES service_accounts (id);
