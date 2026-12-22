-- Sentry phase 4 (#21): spans from transactions and span v2 items (ADR 0017). Hot columns plus
-- attributes; Web Vitals as measurements. Plain SQL for PostgreSQL 18.

CREATE TABLE spans (
    id             bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id     bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    received_at    timestamptz NOT NULL,
    trace_id       text NOT NULL,                           -- 32 hex
    span_id        text NOT NULL,                           -- 16 hex
    parent_span_id text,
    segment_id     text,                                    -- span_id of its transaction / segment
    is_segment     boolean NOT NULL DEFAULT false,
    op             text NOT NULL DEFAULT '',
    name           text NOT NULL DEFAULT '',
    description    text NOT NULL DEFAULT '',                -- name without values: SQL and URLs scrubbed
    status         text NOT NULL DEFAULT 'ok',
    start_at       timestamptz NOT NULL,
    duration_ms    double precision NOT NULL,
    release        text NOT NULL DEFAULT '',
    environment    text NOT NULL DEFAULT '',
    -- Web Vitals: {"lcp": ms, "fcp": ms, "ttfb": ms, "inp": ms, "cls": score}; NULL without any.
    measurements   jsonb,
    -- Key -> value as text, privacy level applied at ingest (as for logs).
    attributes     jsonb NOT NULL DEFAULT '{}'
);
CREATE INDEX spans_project_time ON spans (project_id, start_at DESC);
CREATE INDEX spans_trace ON spans (trace_id, span_id);
CREATE INDEX spans_vitals ON spans (project_id, start_at) WHERE measurements IS NOT NULL;
CREATE INDEX spans_attributes ON spans USING gin (attributes jsonb_path_ops);
-- Retention. Rows arrive in received_at order, so a BRIN index is enough and nearly free to keep.
CREATE INDEX spans_received ON spans USING brin (received_at);

-- The trace page lists the errors of a trace.
CREATE INDEX events_trace ON events (trace_id) WHERE trace_id IS NOT NULL;
