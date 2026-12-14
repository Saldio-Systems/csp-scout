-- Per-project privacy level for Sentry data (ADR 0015). Admins change it; every change is audited.
ALTER TABLE projects ADD COLUMN privacy_level text NOT NULL DEFAULT 'strict'
    CHECK (privacy_level IN ('strict', 'identified'));
