# 0008. Hand-written frontend API types instead of a generated client

- Status: Accepted
- Date: 2026-12-12

## Context

The plan was to describe the API with OpenAPI (`utoipa`) and generate a typed client for the frontend (tasks T4.11, T6.5). The API is used only by our own frontend, is built in the same repository and changes together with it. It has a few dozen endpoints.

## Decision

We do not generate an OpenAPI spec or client. The frontend's response types are written by hand in `frontend/app/utils/types.ts`, and all requests go through `useApi.ts` with central error handling (401 → login, toasts). The backend's integration tests check the response shapes.

## Consequences

- Positive: no extra derive annotations on every handler, no code generation step in the build.
- Negative: a backend change can silently break a frontend type; only the integration tests and a manual check catch it. There is no published API description for third parties.
- Follow-ups: revisit with a new ADR if the API gets external consumers or the drift causes real bugs.

## Alternatives considered

- **`utoipa` + generated TypeScript client** – types are guaranteed to match, but the annotations and the generator cost more than the drift risk for one in-repo consumer.
- **Types generated from Rust (`ts-rs`)** – smaller than OpenAPI, but still a build step for the same small benefit.
