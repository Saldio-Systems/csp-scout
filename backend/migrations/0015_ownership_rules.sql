-- #31: ownership rules that assign issues (ADR 0032). One row per project that has rules.
CREATE TABLE ownership (
    project_id bigint PRIMARY KEY REFERENCES projects (id) ON DELETE CASCADE,
    rules      text NOT NULL DEFAULT '',                 -- path:, module:, url:, tags.X:
    codeowners text NOT NULL DEFAULT '',                 -- a pasted CODEOWNERS file
    owners     jsonb NOT NULL DEFAULT '{}',              -- name in the CODEOWNERS file -> users.id
    updated_at timestamptz NOT NULL DEFAULT now()
);
