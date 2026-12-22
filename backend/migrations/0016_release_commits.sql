-- #31: commits of a release, sent by sentry-cli, name the suspect commits of an error (ADR 0033).
-- Existing tokens keep exactly the scope they have.
ALTER TABLE api_tokens ADD COLUMN scopes text[] NOT NULL DEFAULT ARRAY['uploads:write']
    CHECK (cardinality(scopes) > 0 AND scopes <@ ARRAY['uploads:write', 'releases:write']);

CREATE TABLE release_commits (
    project_id   bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    release      text NOT NULL,
    sha          text NOT NULL,
    position     integer NOT NULL,                       -- 0 = newest commit of its upload
    author       text NOT NULL DEFAULT '',               -- the name, never the e-mail address
    message      text NOT NULL DEFAULT '',               -- first line only
    committed_at timestamptz NOT NULL,
    files        text[] NOT NULL DEFAULT '{}',           -- changed paths from the repository root
    created_at   timestamptz NOT NULL DEFAULT now(),     -- retention: 90 days after this
    PRIMARY KEY (project_id, release, sha)
);
CREATE INDEX release_commits_sha ON release_commits (project_id, sha);
