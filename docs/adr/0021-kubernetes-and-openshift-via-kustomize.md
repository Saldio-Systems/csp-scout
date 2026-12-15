# 0021. Kubernetes and OpenShift via Kustomize, no Helm chart for now

- Status: Accepted
- Date: 2026-12-15

## Context

CSP Scout ran only with Compose (`compose.yaml`, `deploy/compose.prod.yaml`). Issue #7 asks for manifests that run on Kubernetes and on OpenShift under the default `restricted-v2` SCC. That SCC assigns each pod an arbitrary UID and fsGroup from the project's range and rejects fixed ones.

What the code already allows: the backend retries PostgreSQL and Valkey until they answer, so no init ordering is needed. Migrations run under sqlx's advisory lock ([0007](0007-forward-only-embedded-sql-migrations.md)), and the first-start setup uses `ON CONFLICT`. Retention and alert delivery take advisory locks too. Uploaded source maps go to a local directory or S3 ([0012](0012-blob-storage-via-object-store.md)). Envoy routes `/api/` and `/r/` to the backend ([0004](0004-static-spa-behind-envoy-and-nginx.md)). The backend takes the visitor's IP from the last `X-Forwarded-For` entry and trusts it because only Envoy can reach it ([0006](0006-privacy-by-default-for-report-data.md) hashes that IP).

In a cluster an Ingress controller or the OpenShift router sits in front of Envoy. With the Compose config (`use_remote_address: true`), Envoy appends the router pod's address, so every visitor would get the same IP for rate limits and visitor counts. Any pod in the cluster could also reach the backend and set the header itself. The backend image declared `USER nonroot`, which the kubelet cannot check against `runAsNonRoot`. The PostgreSQL and Valkey images start as root.

## Decision

We will ship plain Kustomize manifests in `deploy/k8s/`: a base with backend, frontend and Envoy, an optional component with PostgreSQL and Valkey as StatefulSets, and one overlay each for Kubernetes (Ingress) and OpenShift (Route).

- **No fixed UIDs for our images.** Every container runs as non-root, with a read-only root file system, no capabilities and `RuntimeDefault` seccomp. The backend image declares the numeric user `65532`. On plain Kubernetes the base sets `fsGroup` for the backend volume, and the image user's `runAsUser`/`fsGroup` for PostgreSQL (70) and Valkey (999/1000). The OpenShift overlay removes all of them.
- **Visitor address:** the cluster's Envoy config trusts one hop (`xff_num_trusted_hops: 1`) and does not append (`skip_xff_append: true`), so the last entry remains the one the Ingress or router set. Envoy's Service is `ClusterIP` only. NetworkPolicies let only the Ingress controller (its namespace, set per cluster) or the OpenShift router reach Envoy, only Envoy reach the backend, and the in-cluster PostgreSQL and Valkey accept only the backend (Valkey has no password, as in Compose). Because Kustomize cannot load files outside its root, this config is a copy of `deploy/envoy/envoy.yaml` with these changes and the HSTS header.
- **Secrets stay out of Git:** the manifests reference a Secret `cspscout` that the operator creates (by hand, with Sealed Secrets or External Secrets).
- **One backend replica by default,** because the source map volume is `ReadWriteOnce`. More replicas need S3.
- **Probes:** backend liveness `/api/health`, readiness `/api/ready`; frontend HTTP on its port; Envoy TCP on its port, so it stays up while the frontend restarts.

## Consequences

- Positive: CSP Scout runs on Kubernetes and OpenShift with `kubectl apply -k`, with no extra tool. All five images start under an arbitrary UID with a read-only root file system (checked with Podman), and the Kubernetes overlay runs end to end on kind. Visitor addresses stay correct behind an Ingress.
- Negative: `deploy/k8s/base/envoy-config.yaml` must follow changes to `deploy/envoy/envoy.yaml` by hand. The backend NetworkPolicy also blocks Prometheus until the operator adds it. On Kubernetes the operator must set the Ingress controller's namespace in the Envoy NetworkPolicy, or the site is unreachable. NetworkPolicies only work if the CNI enforces them. Kustomize offers no parameters: users with different needs write their own overlay or patch.
- Follow-ups: no OpenShift cluster has run the overlay yet; the Podman runs with an arbitrary UID stand in for it. The in-cluster PostgreSQL has no backup job. A Helm chart can be added later on top of these manifests, in its own ADR.

## Alternatives considered

- **Helm chart** – the usual way to package for Kubernetes, but it needs a template language and a values schema to maintain for a small set of manifests. Kustomize is built into `kubectl` and `oc`. The maintainer decided in #7 not to ship a chart for now.
- **Operator** – too much code to maintain for one stateless backend and two optional dependencies.
- **Routing in the Ingress instead of Envoy** – one hop fewer, but the routes, the SSE timeouts, the request-path hardening and the response headers would have to be rebuilt for each Ingress controller and the Route. With Envoy in the cluster they stay the same as in Compose.
- **Fixed UIDs everywhere** – simpler manifests, but `restricted-v2` rejects them, and OpenShift would need a custom SCC.
