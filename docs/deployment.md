# Deploying CSP Scout

CSP Scout has five parts: the backend (one Rust binary), the frontend (static files behind nginx), Envoy as the edge proxy, PostgreSQL (18 or newer) and Valkey. Envoy sends `/api/` and `/r/` to the backend and everything else to the frontend. Pick one way to run them:

| Way | For | Section |
|---|---|---|
| Compose on your machine | trying it out, development | [Quickstart in the README](../README.md#quickstart-everything-in-containers) |
| Compose on a server | one VM with TLS, the recommended production setup | [Compose on a server](#compose-on-a-server) |
| Without containers | a server without Docker or Podman | [Without containers](#without-containers) |
| Kubernetes and OpenShift | an existing cluster | [Kubernetes and OpenShift](#kubernetes-and-openshift) |

The settings are the same everywhere: the environment variables in [`.env.example`](../.env.example).

## Images and releases

Every release publishes images for amd64 and arm64 on GHCR, tagged `X.Y.Z`, `X.Y` and `latest`. Pin `X.Y.Z` or the digest:

- `ghcr.io/saldio-systems/csp-scout-backend`
- `ghcr.io/saldio-systems/csp-scout-frontend`

The [GitHub Release](https://github.com/Saldio-Systems/csp-scout/releases) also has static Linux binaries (`cspscout-vX.Y.Z-{x86_64,aarch64}-unknown-linux-musl.tar.gz`, no dependencies) and the built UI (`cspscout-frontend-vX.Y.Z.tar.gz`, with its nginx config). Each file has an SPDX SBOM next to it. To verify a download and an image:

```sh
sha256sum -c SHA256SUMS --ignore-missing
gh attestation verify cspscout-v0.5.2-x86_64-unknown-linux-musl.tar.gz -R Saldio-Systems/csp-scout
gh attestation verify oci://ghcr.io/saldio-systems/csp-scout-backend:0.5.2 -R Saldio-Systems/csp-scout
docker buildx imagetools inspect ghcr.io/saldio-systems/csp-scout-backend:0.5.2 --format '{{ json .SBOM }}'
```

How releases are made: [releasing.md](releasing.md).

## Compose on a server

Docker Compose or Podman Compose on one VM. Envoy terminates TLS (TLS 1.2+, HTTP/2), redirects port 80 to HTTPS and sets HSTS. All containers run as non-root with a read-only file system.

1. Copy the repository (or at least `compose.yaml`, `deploy/` and `.env.example`) to the server, then `cp .env.example .env`. Set `POSTGRES_PASSWORD`, `SECRETS_KEY` and `PUBLIC_URL` (see the comments in the file).
2. Put the certificate into `deploy/certs/` as `fullchain.pem` and `privkey.pem`, for example from certbot or another ACME client. Envoy reloads renewed files without a restart.
3. Start a release:

   ```sh
   export IMAGE_PREFIX=ghcr.io/saldio-systems/csp-scout IMAGE_TAG=0.3.0
   docker compose -f compose.yaml -f deploy/compose.prod.yaml pull
   docker compose -f compose.yaml -f deploy/compose.prod.yaml up -d --no-build
   ```

   To build the images on the server instead: `docker compose -f compose.yaml -f deploy/compose.prod.yaml up -d --build`.
4. Read the initial `root` password (unless `ROOT_PASSWORD` is set) and the report path of the `default` project from the log:

   ```sh
   docker compose logs backend | grep -iE 'password|report_uri'
   ```

`deploy/compose.prod.yaml` also sets resource limits for every container. For an external database add `PGHOST` (and `PGSSLMODE=require`) to `.env` and start with `--scale db=0` (see [External database](../README.md#external-database)). With Docker's service enabled, `restart: unless-stopped` brings the containers back after a reboot.

## Without containers

The release binary and the UI tarball run on any Linux server. You provide PostgreSQL, Valkey and a reverse proxy that does Envoy's job. The steps below are an example for Debian or Ubuntu with nginx; adapt the paths for other systems.

**Database and Valkey.** Install PostgreSQL 18 or newer (your distribution's package or the [PGDG repository](https://www.postgresql.org/download/linux/)) with its contrib modules, and Valkey (`valkey-server` on Debian 13). Create the user and database:

```sh
sudo -u postgres createuser --pwprompt cspscout
sudo -u postgres createdb -O cspscout cspscout
sudo -u postgres psql -d cspscout -c 'CREATE EXTENSION IF NOT EXISTS pg_trgm'
```

**Backend.** Unpack the binary to `/usr/local/bin/cspscout`. Put the settings into `/etc/cspscout/cspscout.env` (owner root, mode `600`), with the variable names from `.env.example`:

```sh
PGHOST=127.0.0.1
PGUSER=cspscout
PGPASSWORD=...
PGDATABASE=cspscout
VALKEY_URL=redis://127.0.0.1:6379
SECRETS_KEY=...          # openssl rand -base64 32
PUBLIC_URL=https://cspscout.example.org
# Optional, for email alerts:
# SMTP_HOST=smtp.example.org
# SMTP_USERNAME=cspscout
# SMTP_PASSWORD=...
# SMTP_FROM=CSP Scout <cspscout@example.org>
```

`/etc/systemd/system/cspscout.service`:

```ini
[Unit]
Description=CSP Scout backend
Wants=network-online.target
After=network-online.target postgresql.service valkey-server.service

[Service]
ExecStart=/usr/local/bin/cspscout
EnvironmentFile=/etc/cspscout/cspscout.env
# Only the reverse proxy may reach it: it trusts the last X-Forwarded-For entry.
Environment=BIND_ADDR=127.0.0.1:8081 LOG_FORMAT=json BLOB_DIR=/var/lib/cspscout/blobs
DynamicUser=yes
StateDirectory=cspscout
Restart=on-failure
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
CapabilityBoundingSet=
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
SystemCallFilter=@system-service

[Install]
WantedBy=multi-user.target
```

```sh
sudo systemctl daemon-reload && sudo systemctl enable --now cspscout
journalctl -u cspscout | grep -iE 'password|report_uri'
```

The backend waits for the database and Valkey by itself and applies the migrations on start.

**Frontend and reverse proxy.** Unpack `cspscout-frontend-vX.Y.Z.tar.gz`. Copy `public/` to `/usr/share/nginx/html`, `headers.conf` and `csp.conf` to `/etc/nginx/snippets/`, and `nginx.conf` to `/etc/nginx/conf.d/cspscout-ui.conf`. In that file change `listen 8080;` to `listen 127.0.0.1:8080;`. Then add the public server in front of it, which routes like Envoy:

```nginx
server {
  listen 443 ssl;
  http2 on;
  server_name cspscout.example.org;
  ssl_certificate     /etc/letsencrypt/live/cspscout.example.org/fullchain.pem;
  ssl_certificate_key /etc/letsencrypt/live/cspscout.example.org/privkey.pem;
  server_tokens off;
  add_header Strict-Transport-Security "max-age=63072000; includeSubDomains" always;
  # Sentry envelopes up to 10 MiB, source map uploads up to 32 MiB per request.
  client_max_body_size 40m;

  location /api/ { proxy_pass http://127.0.0.1:8081; include /etc/nginx/snippets/cspscout-proxy.conf; }
  location /r/   { proxy_pass http://127.0.0.1:8081; include /etc/nginx/snippets/cspscout-proxy.conf; }
  # Live stream (SSE): no buffering; the backend sends a keep-alive every 15 s.
  location = /api/stream {
    proxy_pass http://127.0.0.1:8081;
    include /etc/nginx/snippets/cspscout-proxy.conf;
    proxy_buffering off;
    proxy_read_timeout 60s;
  }
  location / { proxy_pass http://127.0.0.1:8080; proxy_set_header Host $host; }
}

server {
  listen 80;
  server_name cspscout.example.org;
  return 301 https://$host$request_uri;
}
```

`/etc/nginx/snippets/cspscout-proxy.conf`:

```nginx
proxy_http_version 1.1;
proxy_set_header Host $host;
# Replace, never append: the backend takes the last entry as the visitor's address.
proxy_set_header X-Forwarded-For $remote_addr;
```

Upgrade by replacing the binary and the UI files, then `systemctl restart cspscout`.

## Kubernetes and OpenShift

Kustomize manifests live in [`deploy/k8s/`](../deploy/k8s/). Why they look this way: [ADR 0021](adr/0021-kubernetes-and-openshift-via-kustomize.md).

| Path | Content |
|---|---|
| `base/` | backend, frontend and Envoy (Deployments and Services), the settings ConfigMap, the Envoy config, a NetworkPolicy for the backend, a 5 GiB volume for source maps |
| `components/in-cluster-db/` | optional PostgreSQL and Valkey as StatefulSets with volumes, reachable only from the backend (NetworkPolicies) |
| `overlays/kubernetes/` | base + database + an Ingress |
| `overlays/openshift/` | base + database + a Route, for the default `restricted-v2` SCC |

Every container runs as non-root with a read-only root file system, no capabilities and the `RuntimeDefault` seccomp profile. On OpenShift every pod runs with the arbitrary UID the project assigns. Each container has resource requests and limits taken from `deploy/compose.prod.yaml`.

### Install

1. Set the host name (`cspscout.example.org`) in `ingress.yaml` or `route.yaml`, and `PUBLIC_URL` in the overlay's `kustomization.yaml`. Pin the image version under `images:` in `deploy/k8s/base/kustomization.yaml` (or in your overlay).
2. Create the namespace and the Secret. It stays out of Git, so you can create it with Sealed Secrets or External Secrets instead:

   ```sh
   kubectl create namespace cspscout       # OpenShift: oc new-project cspscout
   kubectl -n cspscout create secret generic cspscout \
     --from-literal=PGPASSWORD="$(openssl rand -base64 32)" \
     --from-literal=SECRETS_KEY="$(openssl rand -base64 32)" \
     --from-literal=ROOT_PASSWORD='choose-one-or-leave-out'
   ```

   Optional keys in the same Secret: `S3_BUCKET` and `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_DEFAULT_REGION`, `AWS_ENDPOINT`, and `SMTP_PASSWORD` for email alerts (the other `SMTP_*` settings go into your overlay, see below).
3. Apply:

   ```sh
   kubectl apply -n cspscout -k deploy/k8s/overlays/kubernetes
   oc apply -k deploy/k8s/overlays/openshift      # OpenShift
   ```

4. Read the initial password and the report path: `kubectl -n cspscout logs deploy/backend | grep -iE 'password|report_uri'`.

**Ingress.** TLS ends at the Ingress controller: put the certificate into the Secret `cspscout-tls`, or let cert-manager create it (annotation in `ingress.yaml`). The Ingress raises the request size limit of ingress-nginx to 40 MiB for Sentry envelopes and source map uploads; other controllers need their own setting. On OpenShift the Route uses edge TLS with the router's certificate and redirects HTTP.

**Your own settings.** Do not edit the base. Change settings in your overlay with a `configMapGenerator` and `behavior: merge`, as the overlays do for `PUBLIC_URL`. The names are the ones from `.env.example`.

### External PostgreSQL and Valkey

Remove `../../components/in-cluster-db` from the overlay and set the addresses:

```yaml
configMapGenerator:
  - name: cspscout-config
    behavior: merge
    literals:
      - PGHOST=db.example.org
      - PGSSLMODE=require
      - VALKEY_URL=redis://valkey.example.org:6379
```

The backend retries both until they answer, so start order does not matter. The database user needs to create tables and the `pg_trgm` extension.

### Visitor address

Rate limits (`RATE_LIMIT_IP`) and visitor counts use the visitor's IP address. The backend takes it from the last `X-Forwarded-For` entry. That entry is set by the Ingress controller or the OpenShift router, and Envoy passes it on unchanged (`deploy/k8s/base/envoy-config.yaml`). Because of that:

- Expose Envoy only through the Ingress or Route, never as a `LoadBalancer` or `NodePort` Service. Otherwise clients could set the header themselves.
- NetworkPolicies let only the Ingress controller or router reach Envoy, and only Envoy reach the backend. Your CNI must enforce NetworkPolicies.
- In `overlays/kubernetes/networkpolicy.yaml`, set the namespace of your Ingress controller (default `ingress-nginx`). A wrong namespace makes the site unreachable. OpenShift uses the router's standard namespace label, so nothing needs changing there.
- If a cloud load balancer sits in front of the Ingress controller, configure the controller to see the real client (for example `externalTrafficPolicy: Local` or the PROXY protocol). Otherwise every visitor has the load balancer's address.

### Scaling

The backend runs with one replica. Migrations, the first-start setup, retention and alert delivery are safe with several replicas (advisory locks in PostgreSQL). The source map volume is `ReadWriteOnce`, so it is not. For more replicas, set `S3_BUCKET` and the `AWS_*` keys in the Secret, remove the `blob-data` volume from the backend, and raise `replicas`. Frontend and Envoy scale freely.

### Monitoring

The backend pod has `prometheus.io/scrape`, `port` and `path` annotations for `/metrics`. The NetworkPolicy blocks every pod except Envoy, so add your Prometheus namespace to `deploy/k8s/base/networkpolicy.yaml` (an example is in the file). With the Prometheus Operator, write a `PodMonitor` for the label `app.kubernetes.io/name: backend`.

### Helm

CSP Scout does not ship a Helm chart for now. Kustomize is built into `kubectl` and `oc` and needs no template language for this small set of manifests (see the ADR).

## Monitoring and throughput

`GET /metrics` (Prometheus format) on the backend, port 8080. Envoy does not forward it, so it is only reachable inside the container network or cluster. Key metrics: `cspscout_queue_depth`, `cspscout_reports_dropped_total`, `cspscout_write_errors_total`.

Reports are written by `INGEST_WRITERS` parallel writers (default 4, one database connection each). Each writer owns a share of the issues, so they never wait on each other's rows. Raise it if `cspscout_queue_depth` stays high while the database still has CPU to spare. Dashboard queries run in their own pool with a 30 s `statement_timeout` (answered with 503), so they can never stall intake. Visitor and issue counts are HyperLogLog estimates in Valkey (about 1 % error); filtered views count them on the raw reports.

## Retention

Configurable under *Settings → General*. Defaults: raw data 30 days, hourly rollups 13 months. Minute rollups are kept for 8 days. A stored CSP policy goes with the raw data once no report has carried it for the raw retention, so the policy history reaches back that far ([ADR 0027](adr/0027-nonce-masked-policies-with-raw-retention.md)). Deletion runs hourly in small steps under an advisory lock, so several backend instances are fine.

## Backup and restore

```sh
# Backup (runs while the system is live, consistent)
docker compose exec -T db pg_dump -U cspscout -Fc cspscout > cspscout-$(date +%F).dump

# Restore into an empty database
docker compose stop backend
docker compose exec -T db pg_restore -U cspscout -d cspscout --clean --if-exists < cspscout-2026-12-11.dump
docker compose start backend
```

In Kubernetes, the same with the in-cluster database:

```sh
kubectl -n cspscout exec postgres-0 -- pg_dump -U cspscout -Fc cspscout > cspscout-$(date +%F).dump
kubectl -n cspscout scale deploy/backend --replicas=0
kubectl -n cspscout exec -i postgres-0 -- pg_restore -U cspscout -d cspscout --clean --if-exists < cspscout-2026-12-11.dump
kubectl -n cspscout scale deploy/backend --replicas=1
```

Valkey holds only login locks, rate limits and caches, so it needs no backup. Sessions live in the database. Uploaded source maps live in the blob store (the `blob-data` volume or S3): back it up with the database, or upload the maps again after a restore. Keep `SECRETS_KEY` with your backups; without it, stored integration secrets must be entered again.

## Upgrade

Take a backup first. Then pull or build the new images (or set the new tag in Kustomize) and restart. Migrations run automatically on startup and only move forward.

### Suspect commits (migration `0016_release_commits.sql`)

Nothing to do. The migration runs on start; it adds the table `release_commits` and the column `api_tokens.scopes`. There are no new environment variables. Existing upload tokens keep only the right to upload source maps. To send commits, create a new token with the right `releases:write` under *Settings → Upload tokens*.

### Ownership rules (migration `0015_ownership_rules.sql`)

Nothing to do. The migration runs on start and only adds the table `ownership`. Nobody is assigned automatically until someone adds rules under *Settings → Ownership*, and existing issues are not assigned afterwards.

### Escalating issues (migration `0014_issue_escalation.sql`)

Nothing to do. The migration runs on start and only adds to the schema. There are no new environment variables, and existing alert rules, webhooks and API clients keep working.

- Open issues that get much louder than in their previous week are marked from now on and get the priority *high*, unless someone set their priority. Archived issues stay archived, unless someone archives them with *Until it escalates*.
- Issues can have the new status `escalating`. The issue API is internal, but a script that reads it should know the value.
- Every project is checked every 15 minutes. An admin can change this under *Settings → Projects*.
- Nobody gets new alerts unless they add a rule with the trigger *Escalating issue*.
- To go back to an older version, restore the backup you took before the upgrade.

### Issue risk (migration `0012_issue_risk.sql`)

Nothing to do. The migration runs on start and only adds to the schema: `risk_level` and `risk_reasons` on `issues`, `sensitive_paths` on `projects`, and the alert trigger `issue.high_risk`. There are no new environment variables, and existing alert rules, webhooks and API clients keep working.

- Existing issues show no risk until their next report arrives.
- Every project starts with the sensitive page words `checkout`, `payment`, `login`, `account`, `kasse`, `zahlung`, `anmelden` and `konto`. An admin can change them under *Settings → Projects*.
- Nobody gets new alerts unless they add a rule with the trigger *High-risk issue*.
- To go back to an older version, restore the backup you took before the upgrade.

### PostgreSQL 18 to 19 (CSP Scout 0.5.1)

Compose and the in-cluster database now run `postgres:19-alpine`. PostgreSQL 19 does not start on a data directory written by 18; it stops with `database files are incompatible with server`. Move the data with a dump before you upgrade. An external PostgreSQL 18 server keeps working; nothing to do there.

With Compose, run the first step with the old version still running. A new volume keeps the old one as a fallback:

```sh
docker compose exec -T db pg_dump -U cspscout -Fc cspscout > cspscout-pg18.dump
docker compose down
echo 'DB_VOLUME=cspscout-db-postgres19' >> .env     # new, empty volume
# pull the new release (git pull, or the new compose.yaml)
docker compose up -d db
docker compose exec -T db pg_restore -U cspscout -d cspscout --no-owner < cspscout-pg18.dump
docker compose up -d
```

Once CSP Scout runs on 19, you can delete the old volume (`docker volume rm cspscout-db-postgres`).

In Kubernetes with the in-cluster database, the data volume is replaced:

```sh
kubectl -n cspscout exec postgres-0 -- pg_dump -U cspscout -Fc cspscout > cspscout-pg18.dump
kubectl -n cspscout scale deploy/backend --replicas=0
kubectl -n cspscout delete statefulset postgres
kubectl -n cspscout delete pvc data-postgres-0     # only after you checked the dump
kubectl apply -n cspscout -k deploy/k8s/overlays/kubernetes
kubectl -n cspscout rollout status statefulset/postgres
kubectl -n cspscout exec -i postgres-0 -- pg_restore -U cspscout -d cspscout --no-owner < cspscout-pg18.dump
kubectl -n cspscout scale deploy/backend --replicas=1
```
