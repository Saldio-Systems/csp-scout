# Task runner: https://just.systems  (Windows: winget install Casey.Just)
# Override the compose command, e.g.: just compose="podman compose" up
compose := "docker compose"
set windows-shell := ["powershell.exe", "-NoLogo", "-NoProfile", "-Command"]
set dotenv-load

default:
    @just --list

# Build and start the whole stack (http://localhost:8080)
up:
    {{compose}} up -d --build

down:
    {{compose}} down

logs *svc:
    {{compose}} logs -f {{svc}}

# Start only DB, Valkey and Mailpit for local development
dev-deps:
    {{compose}} -f compose.yaml -f compose.dev.yaml up -d db valkey mailpit

# Backend locally against the dev-deps containers (credentials from .env); login root / root
[working-directory: 'backend']
dev-backend $PGHOST="127.0.0.1" $PGUSER=env("POSTGRES_USER", "cspscout") $PGPASSWORD=env("POSTGRES_PASSWORD", "") $PGDATABASE=env("POSTGRES_DB", "cspscout") $PGSSLMODE="disable" $VALKEY_URL="redis://127.0.0.1:6379" $SMTP_HOST="127.0.0.1" $SMTP_PORT="1025" $SMTP_TLS="none" $SMTP_FROM="CSP Scout <cspscout@example.org>" $DEV_ROOT_LOGIN="true" $BIND_ADDR="127.0.0.1:8080":
    cargo run

[working-directory: 'frontend']
dev-frontend:
    npm run dev

# Demo page that breaks its policies, next to the app (http://localhost:5181), see scripts/policy-demo
[working-directory: 'scripts/policy-demo']
demo:
    npm install
    npm run build
    npm run upload
    npm run preview

test: test-backend test-frontend

# Unit tests; integration tests are in test-db
[working-directory: 'backend']
test-backend:
    cargo test

# Integration tests against the dev-deps containers (PostgreSQL and Valkey)
[working-directory: 'backend']
test-db $PGHOST="127.0.0.1" $PGUSER=env("POSTGRES_USER", "cspscout") $PGPASSWORD=env("POSTGRES_PASSWORD", "") $PGDATABASE=env("POSTGRES_DB", "cspscout") $PGSSLMODE="disable" $VALKEY_URL="redis://127.0.0.1:6379":
    cargo test -- --include-ignored

[working-directory: 'frontend']
test-frontend:
    npm run typecheck
    npm test

# Coverage report as on CI (needs cargo-llvm-cov; DB tests need `just dev-deps`, see test-db)
coverage:
    cd backend && cargo llvm-cov --summary-only
    cd frontend && npm run coverage

lint: lint-backend

[working-directory: 'backend']
lint-backend:
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings

# Load test against PostgreSQL (5 min) with Prometheus/Grafana, see README
[windows]
loadtest *args:
    ./scripts/loadtest/run.ps1 {{args}}

# Same on Linux/macOS (bash); accepts the same parameters, e.g. just loadtest -Duration 1m
[unix]
loadtest *args:
    ./scripts/loadtest/run.sh {{args}}
