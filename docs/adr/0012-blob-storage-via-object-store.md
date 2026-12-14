# 0012. Store large binaries through `object_store`, on a local directory or S3

- Status: Accepted
- Date: 2026-12-14

## Context

Sentry support ([0011](0011-sentry-envelope-ingest-in-the-same-binary.md)) brings binary data that does not fit relational rows:

- Replay recording segments: compressed rrweb JSON, Relay allows up to 10 MiB per segment; the size per replay minute is not documented by Sentry and will be measured in phase 5.
- Source-map artifact bundles (zip) uploaded by sentry-cli and the bundler plugins.
- Native debug files (dSYM, ELF, PDB), often hundreds of MB, plus minidumps and other attachments.

PostgreSQL is the only store today ([0001](0001-postgresql-and-pgrust-compatible-database-layer.md)). Large `bytea` values would bloat backups, and pgrust's behaviour with them is untested. Several backend instances may run behind Envoy, so a plain local directory is not shared between them.

## Decision

We will store large binaries through the `object_store` crate (Apache-2.0). By default the store is a local directory (a volume); an S3-compatible bucket is configured by environment variables for deployments with more than one instance. PostgreSQL keeps the metadata and the index (key, size, project, debug ID, last use).

- One key layout per kind: `replays/<project>/<replay_id>/<segment>`, `artifacts/<project>/<debug_id>/<kind>` (`source_map`, `minified_source`; one blob per file of an uploaded bundle, so symbolication reads only the map it needs), `difs/…`, `attachments/…`. Upload chunks wait under `chunks/<token>/<sha1>` until the bundle is assembled.
- Configuration: `BLOB_DIR` (default volume `/data/blobs`); `S3_BUCKET` switches to S3, with credentials, region and endpoint from the usual `AWS_*` variables. Empty values count as unset. The S3 client uses `ring`, like the rest of the binary, not `aws-lc-rs`.
- Blobs are written before the referencing row is committed; retention deletes the row first, then the blob. The hourly retention job removes blobs without a row and chunks never assembled, once they are 24 hours old.
- Retention: replays 30 days, artifact bundles and debug files 90 days since last use.

## Consequences

- Positive: no new mandatory service; small installs keep one volume, larger ones use any S3-compatible store (Garage, MinIO, AWS).
- Positive: database backups stay small.
- Negative: backups now have two parts (database and blob store), which the README must explain; a restore can leave orphan blobs or rows without a blob.
- Negative: a second instance without S3 cannot read blobs written by the first.
- Follow-ups: a compose example with a local S3 store; the orphan-cleanup job.

## Alternatives considered

- **PostgreSQL `bytea`** – no new storage, but large debug files are impractical and backups grow with every replay.
- **S3 as a required service** – one path for all deployments, but one more service for every small install.
