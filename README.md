# CSPScout

Empfängt, speichert und analysiert Content-Security-Policy-Reports. Plan und Stand: [PLAN.md](PLAN.md).

| Teil | Technik | Ordner |
|---|---|---|
| Backend | Rust (axum) | `backend/` |
| Frontend | Nuxt 4 (SPA), ausgeliefert von nginx | `frontend/` |
| Edge-Proxy | Envoy: `/api/`, `/r/` → Backend, Rest → Frontend | `deploy/envoy/` |
| Datenbank | PostgreSQL 18 (Default) oder pgrust | – |
| Cache/Realtime | Valkey | – |

## Quickstart (alles in Containern)

```sh
cp .env.example .env        # POSTGRES_PASSWORD setzen
docker compose up -d --build   # oder: podman compose up -d --build
```

UI: http://localhost:8080 (Login siehe unten) · Health: http://localhost:8080/api/health · Bereit (DB + Valkey): http://localhost:8080/api/ready

Das Backend wartet beim Start selbst auf DB und Valkey (Retry mit Backoff, Ursache steht im Log) und spielt danach die Migrationen ein.

Mit [just](https://just.systems): `just up`, `just logs backend`, `just down`.
Für Podman: `just compose="podman compose" up`.

## CSP-Reports einsenden

Beim ersten Start legt das Backend das Projekt `default` mit einem Ingest-Key an und schreibt den Pfad einmal ins Log:

```sh
docker compose logs backend | grep report_uri     # "/r/<key>"
```

Diesen Pfad in der eigenen Website eintragen (beide Varianten, damit alte und neue Browser melden):

```
Reporting-Endpoints: csp="https://cspscout.example.org/r/<key>"
Content-Security-Policy-Report-Only: default-src 'self'; report-uri https://cspscout.example.org/r/<key>; report-to csp
```

Angenommen werden `application/csp-report` (report-uri), `application/reports+json` (Reporting API) und `application/json`, bis 256 KB und 100 Reports pro Request. Antwort `204`, auch für Reports, die wegen `allowed_hosts` verworfen werden.

Datenschutz: Query-Strings, Zugangsdaten und Fragmente werden aus allen gespeicherten URLs entfernt (`KEEP_QUERY_STRINGS=true` behält Query-Strings). IP-Adressen werden nie gespeichert, nur `HMAC(geheimer Schlüssel, Tag, IP)`: Derselbe Besucher ist innerhalb eines UTC-Tages zählbar, über Tage hinweg nicht.

## Lokale Entwicklung

```sh
just dev-deps       # DB + Valkey in Containern, auf 127.0.0.1
just dev-backend    # cargo run, Port 8080, Zugangsdaten aus .env
just dev-frontend   # nuxt dev, Port 3000, leitet /api an :8080 weiter
just test-db        # Integrationstests gegen die dev-deps-DB (PostgreSQL oder pgrust)
```

Migrationen liegen in `backend/migrations/` (reines SQL, läuft auf PostgreSQL und pgrust) und werden ins Binary eingebettet. Neue Migration = neue Datei mit höherer Nummer, bestehende nie ändern.

## Datenbank wählen

In `.env`:

```sh
# pgrust (Beta, AGPL-3.0, PG18-kompatibel) – eigenes Volume pro Engine
DB_IMAGE=docker.io/malisper/pgrust:v0.4-beta
DB_VOLUME=cspscout-db-pgrust

# Externe PostgreSQL
PGHOST=db.example.org
PGSSLMODE=require
```

Mit externer DB ohne lokalen DB-Container starten: `docker compose up -d --scale db=0`.
Der DB-Benutzer braucht das Recht, in seiner Datenbank Tabellen und die Extension `pg_trgm` anzulegen (oder ein Admin legt `pg_trgm` vorab an).

## Login und Rollen

Beim ersten Start legt das Backend den Benutzer `root` (Admin) an. Passwort: `ROOT_PASSWORD` aus `.env`, sonst einmalig zufällig erzeugt und im Log ausgegeben:

```sh
docker compose logs backend | grep -i password
```

Beim ersten Login muss es geändert werden. Weitere Benutzer legt ein Admin unter *Einstellungen → Benutzer* an; sie erhalten ein einmaliges Startpasswort.

| Rolle | Darf |
|---|---|
| Betrachter | Dashboard, Explorer, Issues lesen, exportieren |
| Analyst | zusätzlich: Issue-Status, Kommentare, Views speichern und teilen |
| Admin | zusätzlich: Benutzer, Projekte, Ingest-Keys, Einstellungen, Audit-Log |

Sicherheit: Passwörter mit Argon2id (64 MiB, 3 Iterationen), mindestens 12 Zeichen und zxcvbn-Score ≥ 3. Sitzungs-Cookie `HttpOnly`, `SameSite=Strict`, `Secure` (`__Host-`-Präfix), 8 h Leerlauf, höchstens 7 Tage. Schreibende Requests müssen vom selben Origin kommen. Nach 5 Fehlversuchen pro Benutzer (20 pro IP) wird der Login exponentiell gesperrt, höchstens 15 Minuten.

`COOKIE_SECURE=false` nur, wenn die UI über reines HTTP auf einem anderen Host als `localhost` erreicht wird (Test-VM). Produktion läuft über HTTPS.

## Bedienung

- **Dashboard:** KPIs mit Vergleich zur Vorperiode, Verlauf nach Directive mit Anomalie-Markern (Stunden weit über dem 7-Tage-Mittel), blockierte Hosts, „Neu gesehen“ (erstmals auftauchende Hosts und Skripte: häufigster Hinweis auf eingeschleusten Code), Art des Verstosses, betroffene Seiten und Quelldateien, Browser, Gerät, Umgebung, Wochenmuster. Klick auf einen Wert filtert, Ziehen im Verlauf wählt den Zeitraum.
- **Filter:** Feld → Operator → Werte aus einer Auswahlliste mit Anzahl (keine Freitext-Strings nötig). Filter stehen in der URL, sind also teilbar. Rauschen (Browser-Erweiterungen, eingetragene Noise-Hosts) ist standardmässig ausgeblendet.
- **Explorer:** alle Reports mit Live-Einfügen, Detailansicht (Script-Sample, Policy, Roh-JSON), Export CSV/JSON, gespeicherte Views (privat oder geteilt, Favoriten in der Seitenleiste).
- **Issues:** gleiche Verstösse gruppiert, Triage-Status, Regressionserkennung (gelöst und wieder aufgetreten), Kommentare, Massenaktionen.
- **Live:** neue Reports erscheinen innerhalb von 1–3 s; neue Issues und Regressionen melden sich als Hinweis.
- **Suche:** `Ctrl+K` / `⌘K` öffnet die Befehlspalette (Seiten, Views, offene Issues).

## Sender-Metadaten

Neben dem CSP-Report speichert CSPScout, was der Browser mitschickt: User-Agent (Browser mit Version, Betriebssystem, Gerätetyp), `Accept-Language` und bei der Reporting API die Verzögerung (`age`). Eigene Merkmale hängt die Website als Query an die Report-URL:

```
report-uri https://cspscout.example.org/r/<key>?env=prod&release=1.4.2&team=shop
```

`env` und `release` sind eigene Felder, alle anderen (bis 10, Schlüssel `a–z0–9_.-`) landen als Tags im Filter („Tag team“).

## Die eigene UI überwacht sich selbst

Die UI wird mit einer strikten CSP ausgeliefert (`script-src 'self'` plus Hashes der wenigen Inline-Skripte, beim Build berechnet). Verstösse meldet sie an das eingebaute Projekt **CSPScout UI** (Key `cspscout-ui-reports`). Abschalten: diesen Key unter *Einstellungen → Projekte* widerrufen.

## Produktion

```sh
mkdir -p deploy/certs   # fullchain.pem + privkey.pem, z. B. von certbot
docker compose -f compose.yaml -f deploy/compose.prod.yaml up -d --build
```

Envoy terminiert TLS (TLS 1.2+, HTTP/2), leitet Port 80 auf HTTPS um und setzt HSTS. Neue Zertifikate werden ohne Neustart übernommen. Alle Container laufen ohne Root und mit schreibgeschütztem Dateisystem. Images für amd64 und arm64 baut der Release-Workflow (`.github/workflows/release.yml`) bei einem Tag `v*` nach GHCR.

Monitoring: `GET /metrics` (Prometheus-Format) am Backend, Port 8080, nur im Container-Netz erreichbar (Envoy leitet es nicht weiter). Wichtige Werte: `cspscout_queue_depth`, `cspscout_reports_dropped_total`, `cspscout_write_errors_total`.

### Aufbewahrung

Einstellbar unter *Einstellungen → Allgemein*: Rohdaten 30 Tage, Stunden-Rollups 13 Monate (Default). Minuten-Rollups 8 Tage. Gelöscht wird stündlich in kleinen Schritten, mit Advisory-Lock (mehrere Backend-Instanzen sind möglich).

### Backup und Restore

```sh
# Backup (läuft im laufenden Betrieb, konsistent)
docker compose exec -T db pg_dump -U cspscout -Fc cspscout > cspscout-$(date +%F).dump

# Restore in eine leere Datenbank
docker compose stop backend
docker compose exec -T db pg_restore -U cspscout -d cspscout --clean --if-exists < cspscout-2026-12-11.dump
docker compose start backend
```

Valkey enthält nur Login-Sperren, Rate-Limits und Caches: kein Backup nötig. Sitzungen liegen in der Datenbank.

### Upgrade

Neue Images ziehen bzw. bauen und neu starten. Migrationen laufen beim Start automatisch und sind vorwärts gerichtet. Vorher ein Backup ziehen.

## Last- und Demodaten

```sh
python scripts/loadgen/loadgen.py --url http://localhost:8080 --key <ingest key> --rate 20 --duration 300 --skimmer --spike 20
```

Realistische Mischung: Analytics- und Font-Hosts, Inline-Code, eval, Erweiterungen (Rauschen), Report-Only und Enforce, Legacy- und Reporting-API-Format, mehrere Browser und Geräte, gelegentlich neue Origins. `--skimmer` simuliert einen Kartenskimmer auf Checkout-Seiten, `--spike` einen Burst pro Minute. Nur Python-Standardbibliothek.

### Lasttest PostgreSQL vs. pgrust

```powershell
./scripts/loadtest/run.ps1                     # je 5 min, 2000 Ingest-req/s + 10 Dashboard-Queries/s
./scripts/loadtest/run.ps1 -IngestRate 5000 -Duration 2m -Engines pgrust
```

Startet Prometheus, Grafana und den Podman-Exporter. Danach läuft für jede Engine nacheinander derselbe k6-Test (`scripts/loadtest/k6.js`) auf einer frischen DB. Gemessen wird so:

- **RED:** Envoy, je Endpoint
- **Ingest-Pipeline:** `/metrics` am Backend
- **CPU, RAM, Disk und Netz je Container:** Podman-Exporter

Jede Serie trägt das Label `engine`. Die Ergebnisse:

- Grafana (http://127.0.0.1:3000, Dashboard „CSPScout Load Test“): einen Zeitraum über beide Läufe wählen, die Tabelle „Engine-Vergleich“ stellt sie gegenüber
- `scripts/loadtest/results/compare.md`: Vergleichstabelle
- `scripts/loadtest/results/<engine>-k6.json`: Sicht des Clients

Das Monitoring bleibt nach dem Lauf aktiv und wird gestoppt mit `podman compose -f compose.yaml -f scripts/loadtest/compose.loadtest.yaml down`.
