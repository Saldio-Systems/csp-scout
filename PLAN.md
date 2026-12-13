# CSPScout – Umsetzungsplan

Ein Tool, das Content-Security-Policy-Reports (CSP) empfängt, normalisiert, speichert und für Security-Analysten nahezu in Echtzeit auswertet.

Stand: 2026-12-11 · Status: Phasen 0–12 umgesetzt (Abweichungen bei den Tasks vermerkt)

---

## 1. Architektur-Entscheide (kurz begründet)

Ausführliche Begründungen, Alternativen und Folgen: ADRs in [docs/adr/](docs/adr/README.md).

| Bereich | Entscheid | Warum |
|---|---|---|
| Backend | Rust, **axum** + **tokio** + **sqlx** (Postgres-Treiber), `tower-http` | Schnell, async, sqlx spricht das Postgres-Wire-Protokoll, also laufen PostgreSQL und pgrust mit demselben Code |
| DB | **PostgreSQL 18** als Default, **pgrust** per Umschalter | pgrust ist laut eigener Angabe wire- und SQL-kompatibel zu PG 18, aber **v0.4-beta** (Produktionsreife erst Q1 2027 angekündigt, Lizenz AGPL-3.0). Darum: Standard-SQL, keine C-Extensions, kein TimescaleDB, kein `LISTEN/NOTIFY`, keine Partitionierung als Pflicht |
| Cache/Realtime | **Valkey** | Pub/Sub für den Live-Feed (auch bei mehreren Backend-Instanzen), Rate-Limits, kurzer Query-Cache. Ersetzt `LISTEN/NOTIFY`, dessen Unterstützung in pgrust unklar ist |
| Frontend | **Nuxt 4** (SPA-Modus, statisch gebaut), **Nuxt UI v4** (Tailwind v4), **Apache ECharts** via `vue-echarts` | Nuxt UI bringt Tabellen, Command-Palette, Datepicker und Formulare mit. ECharts rendert auf Canvas und kommt mit Heatmaps, Zeitreihen mit Zoom und grossen Datenmengen zurecht |
| Edge | **Envoy** (Proxy) + **nginx** (statische Dateien) | Envoy leitet `/api/` und `/r/` ans Backend, alles andere an nginx, das die statisch gebaute Nuxt-SPA ausliefert. TLS terminiert Envoy (Zertifikate per Volume) |
| Auth | Intern, **Argon2id**, Session-Cookies (`__Host-Http-`, HttpOnly, Secure, SameSite=Strict) | Kein JWT im Browser, Sessions serverseitig widerrufbar |
| Container | Ein `compose.yaml`, lauffähig mit `docker compose` und `podman compose` | Vollqualifizierte Image-Namen (`docker.io/...`) für Podman |

### DB-Umschaltung (ohne Code-Änderung)

```
DB_IMAGE=docker.io/library/postgres:18-alpine   # Default
DB_IMAGE=docker.io/malisper/pgrust:v0.4-beta    # pgrust
DB_VOLUME=cspscout-db-pgrust                     # eigenes Volume pro Engine
PGHOST=db.example.org                           # externe DB, starten mit: up -d --scale db=0
```

Beide Images nutzen dieselben Variablen (`POSTGRES_USER`, `POSTGRES_PASSWORD`, `POSTGRES_DB`). Das Backend liest die Standard-Variablen `PGHOST`, `PGUSER`, `PGPASSWORD`, `PGDATABASE` (sqlx unterstützt sie direkt) und wartet selbst, bis DB und Valkey erreichbar sind. Deshalb gibt es kein `depends_on` auf die DB. In der CI laufen die Integrationstests gegen beide.

### Datenfluss

```
Browser ──CSP-Report──▶ Envoy ──▶ /r/{ingest_key} (Backend)
                                   │ validieren, normalisieren, anreichern, Fingerprint
                                   ├─▶ mpsc-Kanal ─▶ Batch-Writer (alle 250 ms / 1000 Rows)
                                   │                  ├─ reports (Rohdaten)
                                   │                  ├─ rollup_minute / rollup_hour (UPSERT)
                                   │                  ├─ issues (Gruppierung)
                                   │                  └─ dim_values (Autocomplete)
                                   └─▶ Valkey PUBLISH ─▶ SSE /api/stream ─▶ UI live
UI ──▶ /api/query/* ──▶ Valkey-Cache (5–10 s) ──▶ Rollups (schnell) / reports (Drilldown)
```

---

## 2. Ordnerstruktur

```
saldio-cspscout/
├─ backend/                 Rust-Crate (eine Crate, Module statt Workspace)
│  ├─ src/
│  │  ├─ main.rs
│  │  ├─ config.rs          ENV-Konfiguration
│  │  ├─ db.rs              Pool, Migrationen
│  │  ├─ ingest/            Parser (report-uri + Reporting API), Normalisierung, Batch-Writer
│  │  ├─ enrich/            User-Agent, Blocked-Kategorie, Noise-Erkennung, Fingerprint
│  │  ├─ auth/              Passwort-Hashing, Sessions, Bootstrap des Root-Users, Rollen
│  │  ├─ api/               Handler: users, projects, query, facets, issues, views, stream
│  │  ├─ filter.rs          Filter-AST → parametrisiertes SQL (Whitelist)
│  │  └─ jobs.rs            Retention, Rollup-Kompaktierung
│  ├─ migrations/           sqlx-Migrationen (reines Standard-SQL)
│  ├─ tests/                Integrationstests (PG + pgrust)
│  └─ Dockerfile
├─ frontend/                Nuxt 4
│  ├─ app/
│  │  ├─ pages/             login, dashboard, explorer, issues, reports/[id], settings/*
│  │  ├─ components/        charts/, filters/, layout/, tables/
│  │  ├─ composables/       useApi, useFilters (URL-synchron), useLiveStream, useTimeRange
│  │  └─ assets/css/        Design-Tokens
│  ├─ nuxt.config.ts
│  ├─ nginx.conf            SPA-Fallback, Caching, Security-Header
│  └─ Dockerfile            `nuxt generate` → statische Dateien im nginx-Image (unprivileged)
├─ deploy/
│  ├─ envoy/envoy.yaml      Routing /api/, /r/ → Backend, / → nginx
│  └─ compose.prod.yaml     Override: Domain, TLS, Ressourcenlimits
├─ scripts/
│  └─ loadgen/              Generator für realistische CSP-Reports (Seed + Lasttest)
├─ docs/                    Betrieb, Integration (CSP-Header-Beispiele), Architektur
├─ compose.yaml
├─ compose.dev.yaml         DB + Valkey auf localhost für lokale Entwicklung
├─ .env.example
├─ justfile                 up, dev, test, seed, loadtest, fmt, lint
└─ PLAN.md
```

---

## 3. Auswertungen aus Sicht eines Security-Analysten

Die Fragen, die das Tool beantworten muss, nach Wert sortiert:

1. **Was ist neu?** Blockierte Origins, Directives oder Skript-Quellen, die in den letzten 24 h / 7 d **zum ersten Mal** auftauchen. Das ist das stärkste Signal für XSS, Supply-Chain-Angriffe oder Magecart-Skimmer.
2. **Exfiltrations-Kanäle:** Verstösse in `connect-src`, `form-action`, `img-src` und `frame-src` gegen unbekannte Hosts. Skimmer schicken Daten genau über diese Wege.
3. **Inline- und Eval-Verstösse** (`'inline'`, `'eval'`, `script-src-elem`, `script-src-attr`) mit `script-sample`, Quelldatei und Zeile. Direktes XSS-Indiz.
4. **Spikes und Anomalien:** Volumen gegenüber dem Baseline-Wert (gleiche Stunde, Median der letzten 7 Tage, z-Score). Markiert im Chart.
5. **Verbreitung:** Wie viele *unterschiedliche* Reporter (gehashte IP) stehen hinter einem Verstoss? Viele Reporter nach einem Deploy bedeuten meist einen Policy-Fehler. Ein einzelner Reporter mit vielen Reports deutet auf eine Extension, einen Bot oder einen gezielten Angriff.
6. **Signal vs. Rauschen:** Automatische Klassifizierung von Browser-Extensions (`chrome-extension://`, `moz-extension://`, `safari-web-extension://`), `about:`, bekannten injizierten Ad/Malware-Hosts. Standardmässig ausgeblendet, aber zählbar.
7. **Policy-Änderungen:** Hash der `original-policy` als Version. Zeigt, welche Verstösse nach einem Policy-Wechsel neu entstanden sind.
8. **Bereitschaft für den Enforce-Modus:** Report-Only- und Enforce-Verstösse getrennt. Beantwortet die Frage: Was würde kaputtgehen, wenn wir die Policy jetzt erzwingen?
9. **Betroffene Seiten:** Top-Dokument-URLs und -Hosts. Wo besteht Handlungsbedarf?
10. **Browser/OS-Verteilung pro Verstoss:** Ein Verstoss, der nur in einem Browser auftritt, ist meist ein Browser-Bug oder eine Extension.
11. **Mixed Content und Trusted Types:** Eigene Kategorien (`http:` auf `https:`-Seiten, `require-trusted-types-for`).
12. **Zeitmuster:** Heatmap Wochentag × Stunde. Gezielte Angriffe sehen oft anders aus als normaler Traffic.
13. **Issue-Lebenszyklus:** Gruppierte Verstösse (Fingerprint) mit Status *neu / in Prüfung / gelöst / ignoriert*. **Regression**, wenn ein gelöstes Issue wieder auftritt.

### Dashboard-Aufbau

- **KPI-Leiste:** Reports, eindeutige Verstösse, neue Origins (24 h), betroffene Seiten, Anteil Rauschen. Jeweils mit Delta zur Vorperiode und Sparkline.
- **Zeitreihe** gestapelt nach Directive, mit Anomalie-Markern, Brush-Zoom und Live-Modus.
- **„Neu gesehen"-Liste** (Punkt 1) prominent oben rechts.
- **Top-N-Balken:** blockierte Hosts, Directives, Dokument-Seiten, Quelldateien. Jeder Balken lässt sich anklicken und wird dann als Filter übernommen.
- **Heatmap** Wochentag × Stunde.
- **Verteilung** nach Browser/OS und Report-Only vs. Enforce.
- Jedes Element führt per Klick in den Explorer und übernimmt den Filter (Drilldown bis zum Roh-Report).

---

## 4. Tasks

Jede Phase endet in einem lauffähigen Zustand. **MVP = Phasen 0–8.**

### Phase 0 – Fundament
- [x] **T0.1** Ordnerstruktur, `.gitignore`, `.editorconfig`, `git init`
- [x] **T0.2** `compose.yaml`: `db` (Image per `DB_IMAGE`), `valkey`, `backend`, `frontend` (nginx), `envoy`. Healthchecks, Volumes, Read-only-Container, `compose.dev.yaml`
- [x] **T0.3** `.env.example` mit allen Variablen und Kommentaren. Container einzeln mit Podman geprüft (Routing, SPA, PG 18 und pgrust). **Offen:** `compose.yaml` selbst mit `docker compose` / `podman compose` laufen lassen (lokal kein Compose-Provider installiert)
- [x] **T0.4** `justfile`: `up`, `down`, `logs`, `dev-deps`/`dev-backend`/`dev-frontend`, `test`, `lint` (`seed` folgt mit T11.1)
- [x] **T0.5** CI (GitHub Actions): fmt, clippy, Tests, Frontend-Typecheck/Build, `compose config` + Image-Build. DB-Matrix (PG **und** pgrust) kommt mit den ersten DB-Tests in Phase 1

### Phase 1 – Backend-Grundgerüst
- [x] **T1.1** axum-App, Konfiguration aus ENV, strukturiertes Logging (`tracing`, JSON in Prod), Graceful Shutdown
- [x] **T1.2** sqlx-Pool aus `PG*`-Variablen, Verbindungsaufbau mit Retry/Backoff (DB und Valkey), Migrationen beim Start. CI-Matrix PG + pgrust. Endpunkte `/api/health` (lebt) und `/api/ready` (DB + Valkey erreichbar). Lokal gegen PG 18 und pgrust v0.4-beta getestet, auch als Container (read-only); die CI-Matrix selbst lief noch nicht
- [x] **T1.3** Schema v1: `users`, `sessions`, `projects`, `ingest_keys`, `reports`, `issues`, `rollup_minute`, `rollup_hour`, `dim_values`, `saved_views`, `audit_log`, `settings`
- [x] **T1.4** Indizes: `reports(project_id, received_at DESC)`, `reports(issue_id, received_at DESC)`, Rollups mit PK auf (Projekt, Bucket, Dimensionen), `dim_values` mit `pg_trgm`-GIN für Autocomplete (pg_trgm ist in beiden DBs vorhanden, geprüft)
  - Rollup-Dimensionen: Directive, Blocked-Kategorie, Blocked-Host, Dokument-Host, Disposition, Browser, OS, Rauschen. Eindeutige Reporter lassen sich nicht aufsummieren und kommen aus `reports`
  - Issue-Kommentare und View-Favoriten pro Benutzer folgen in Phase 4 als eigene Migration
- [x] **T1.5** Multi-Stage-Dockerfile (Dependency-Layer-Caching, distroless, Non-Root-User)

### Phase 2 – Ingest-Pipeline
- [x] **T2.1** `POST /r/{ingest_key}` akzeptiert `application/csp-report` (report-uri, CSP Level 2), `application/reports+json` (Reporting API, `report-to`, Arrays) und `application/json`. Antwort immer sofort `204`. CORS offen, `OPTIONS` beantworten. Umgesetzt mit OPTIONS-Preflight und `Access-Control-Allow-Origin: *`. Antwortcodes: 204 ok, 400 kaputter Body, 404 unbekannter Key, 413 zu gross, 429 Rate-Limit, 503 Queue voll
- [x] **T2.2** Schutz an der Vertrauensgrenze: Body-Limit 64 KB, Feldlängen kappen, Ingest-Key prüfen, Rate-Limit pro IP und Key (Valkey, Token-Bucket). Optional: nur erlaubte `document-uri`-Hosts pro Projekt annehmen. Umgesetzt mit Abweichungen: Body-Limit **256 KB** statt 64 KB (Reporting-API-Batches mit langen Policies werden sonst abgewiesen), max. 100 Reports pro Request, Reports mit `\u0000` werden abgelehnt (PostgreSQL speichert kein NUL). Rate-Limit als festes Minutenfenster (`INCR`) statt Token-Bucket, Default 600/min pro Besucher und 300 000/min pro Key, bei Valkey-Ausfall wird angenommen. Key-Lookup 60 s im Speicher gecacht: Ein widerrufener Key wirkt also erst nach bis zu 60 s. `allowed_hosts` (`host` oder `*.domain`) ist eingebaut
- [x] **T2.3** Normalisierung: Directive (`effective-directive` vereinheitlichen), Blocked-URI in Kategorie (`inline`, `eval`, `data`, `blob`, `host`, `extension`, `wasm-eval`, `trusted-types-*`) und Host zerlegen, Dokument in Host und Pfad, Quelldatei/Zeile/Spalte, Disposition, Status-Code, Policy-Hash. Umgesetzt. Zusätzlich Kategorie `mixed-content` (http/ws auf https-Seite). Die Policy steckt nicht in jedem Report, sondern einmal pro Projekt in der neuen Tabelle `policies` (Migration 0002), Reports verweisen per Hash
- [x] **T2.4** Datenschutz: Query-Strings aus URLs standardmässig entfernen (konfigurierbar), IP nur als `HMAC(IP, Tages-Salt)` speichern, Roh-IP nie persistieren. Umgesetzt. Zusätzlich werden Zugangsdaten (`user:pw@`) und Fragmente immer entfernt, auch im gespeicherten Roh-JSON. Schlüssel für das HMAC liegt in `settings` und wird beim ersten Start erzeugt
- [x] **T2.5** Anreicherung: Browser- und OS-Familie aus dem User-Agent, Noise-Erkennung, Fingerprint = Hash(Projekt, Directive, Blocked-Kategorie+Host, Dokument-Host, Quelldatei). Umgesetzt ohne Fremd-Bibliothek (Familien: Chrome, Edge, Firefox, Safari, Opera, Samsung, Bot). Query-Strings im Fingerprint werden immer ignoriert, damit `app.js?v=9` und `?v=10` dasselbe Issue bleiben
- [x] **T2.6** Batch-Writer: mpsc-Kanal, Flush alle 250 ms oder 1000 Rows. Multi-Row-INSERT in `reports`, UPSERT (`ON CONFLICT DO UPDATE`) in Rollups, `issues` (first_seen, last_seen, count) und `dim_values`. Bei vollem Kanal: Backpressure mit Metrik, kein stilles Verwerfen. Umgesetzt: eine Transaktion pro Batch, Zeilen vorher pro Schlüssel summiert und sortiert (keine Deadlocks zwischen Instanzen). DB weg: Batch wird mit Backoff wiederholt. Nur von der DB abgelehnte Daten (SQLSTATE 22/23) werden verworfen und geloggt. Queue 20 000 Reports, voll → 503 und Zähler im Log. Beim Herunterfahren wird die Queue noch geschrieben. Gelöste Issues, die wieder auftreten, werden `regressed`
- [x] **T2.7** Bei jedem Flush `PUBLISH` nach Valkey (kompakte Zusammenfassung + neue Issues). Umgesetzt: Kanal `cspscout:ingest`, JSON mit Reports pro Projekt und neuen Issues
- [x] **T2.8** Tests: Parser-Fixtures echter Reports aus Chrome, Firefox und Safari (beide Formate), Noise-Fälle, Fingerprint-Stabilität. Umgesetzt: 21 Unit-Tests mit Fixtures (`backend/tests/fixtures/`), dazu ein End-to-End-Test (HTTP → DB → Valkey), grün auf PG 18 und pgrust. Lokaler Lasttest: ca. 12 000 Reports/s ohne Verluste auf beiden DBs (Client war der Engpass)

### Phase 3 – Auth & Benutzer
- [x] **T3.1** Passwort-Hashing mit Argon2id (Crate `argon2`, PHC-String, m=64 MiB, t=3, p=1), Mindestlänge 12, Stärkeprüfung (zxcvbn)
- [x] **T3.2** Bootstrap: Gibt es keinen User, wird `root` angelegt. Passwort aus `ROOT_PASSWORD`, sonst 24 zufällige Zeichen, einmalig gut sichtbar im Log ausgegeben. Flag `must_change_password` erzwingt den Wechsel beim ersten Login
- [x] **T3.3** Sessions: 256-Bit-Zufallstoken, in der DB nur als SHA-256-Hash. Cookie `__Host-Http-session` (HttpOnly, Secure, SameSite=Strict). Idle-Timeout 8 h, absolut 7 d, Token-Rotation beim Login, Logout widerruft
- [x] **T3.4** CSRF: SameSite=Strict + `Origin`-Prüfung bei allen schreibenden Requests
- [x] **T3.5** Brute-Force-Schutz: Rate-Limit pro IP und pro Benutzer, exponentielles Backoff, einheitliche Fehlermeldung, konstante Antwortzeit auch bei unbekanntem User → Sperre ab 5 Fehlversuchen pro Benutzer, ab 20 pro IP (ein Büro hinter NAT sperrt sich nicht selbst aus)
- [x] **T3.6** Rollen `admin` (Benutzer, Projekte, Einstellungen), `analyst` (Triage, Views), `viewer` (nur lesen). Middleware-Guards
- [x] **T3.7** User-API: anlegen, Rolle ändern, deaktivieren, Passwort zurücksetzen (erzwingt Wechsel), eigenes Passwort ändern. Alle Admin-Aktionen landen im `audit_log`
- [x] **T3.8** Tests: Login, Lockout, Session-Ablauf, Rollenrechte, Bootstrap

### Phase 4 – Analytics-API
- [x] **T4.1** Filter-AST (JSON): `{field, op, value}` mit `and`/`or`. Felder aus einer Whitelist, Operatoren `eq, neq, in, not_in, contains, starts_with, exists`. Wird per `sqlx::QueryBuilder` **nur parametrisiert** zu SQL. Kein String-Zusammenbau
- [x] **T4.2** Query-Planer: Filter nur auf Rollup-Dimensionen → Rollup-Tabelle (Minute für ≤ 48 h, sonst Stunde). Sonst → `reports` mit Zeitgrenze
- [x] **T4.3** Endpunkte `POST /api/query/{timeseries,topn,heatmap,kpis,breakdown}` mit Zeitbereich, Bucket-Grösse und Filter. KPIs mit Vorperioden-Delta → umgesetzt: `kpis`, `timeseries`, `topn`, `new`. Heatmap und Breakdown rechnet das UI aus `timeseries` bzw. `topn`, eigene Endpunkte waren nicht nötig
- [x] **T4.4** `GET /api/facets/{field}?q=&filter=` liefert die vorhandenen Werte **mit Anzahl** im aktuellen Zeitraum und Filter (aus `dim_values`/Rollups). Grundlage für die Auswahllisten im UI
- [x] **T4.5** „Neu gesehen": Werte, deren `first_seen` im Zeitraum liegt (Origins, Directives, Quelldateien)
- [x] **T4.6** Anomalien: Baseline (Median und MAD derselben Stunde der letzten 7 Tage), Punkte über dem Schwellwert markieren
- [x] **T4.7** Reports-Liste mit Keyset-Pagination (`received_at, id`), Detail-Endpunkt mit dem Roh-JSON
- [x] **T4.8** Issues: Liste, Detail (Zeitreihe, betroffene Seiten, Browser, Beispiel-Reports), Status setzen, Kommentar. Regression erkennen (gelöst → tritt wieder auf → `regressed`)
- [x] **T4.9** Gespeicherte Views: Filter + Zeitraum + Chart-Auswahl, privat oder für das Team geteilt, als Favorit markierbar
- [x] **T4.10** Valkey-Cache für Query-Antworten (Key = Hash von Projekt, Query und Filter, TTL 5–10 s, im Live-Modus kein Cache)
- [ ] **T4.11** OpenAPI-Spezifikation (`utoipa`) → typisierter Client fürs Frontend → **nicht umgesetzt:** Typen im Frontend von Hand (`app/utils/types.ts`), die Integrationstests prüfen die Formen

### Phase 5 – Realtime
- [x] **T5.1** `GET /api/stream` (Server-Sent Events, mit Session-Auth). Envoy-Route mit `timeout: 0s` und Idle-Timeout für Streams. Abonniert Valkey und filtert pro Client nach Projekt. Heartbeat, `Last-Event-ID` → ohne `Last-Event-ID`: nach einem Reconnect lädt das UI die Panels neu, verpasste Events sind damit abgedeckt
- [x] **T5.2** Events: `tick` (Zähler pro Sekunde), `report` (gedrosselte Stichprobe), `issue.new`, `issue.regressed` → Events `batch` (Anzahl pro Writer-Batch, ~4/s), `issue.new`, `issue.regressed`. Keine Report-Stichprobe: der Explorer lädt neue Zeilen nach

### Phase 6 – Frontend-Fundament
- [x] **T6.1** Nuxt 4 + Nuxt UI v4 + TypeScript strict, ESLint, `ssr: false`, Dev-Proxy auf das Backend → ohne ESLint; `nuxi typecheck` (vue-tsc, strict) ist der Check
- [x] **T6.2** Design-System: Tokens (Farben, Abstände, Radius, Typo: Inter + JetBrains Mono für URLs/Code), Dark Mode als Default und Light Mode, Severity-Farbskala, kontrastgeprüft (WCAG AA)
- [x] **T6.3** App-Shell: einklappbare Sidebar, Projekt-Umschalter, globaler Zeitraum-Picker (Presets + frei), Live-Toggle, Command-Palette (`⌘K` / `Ctrl+K`) für Navigation, Views und Issues
- [x] **T6.4** Login-Seite (ruhig, zentriert, Fehlerzustände, Passwort sichtbar machen, Caps-Lock-Hinweis), erzwungener Passwortwechsel, Route-Guard
- [x] **T6.5** API-Client aus OpenAPI generiert, zentrale Fehlerbehandlung (401 → Login, Toasts) → kein generierter Client (siehe T4.11); zentrale Fehlerbehandlung in `useApi.ts`
- [x] **T6.6** Zustände für jede Ansicht: Laden (Skeletons), leer (mit Anleitung zur CSP-Integration), Fehler
- [x] **T6.7** Strikte CSP für die eigene UI, die ihre Reports an CSPScout selbst schickt

### Phase 7 – Dashboard & Charts
- [x] **T7.1** Chart-Basis-Komponente (ECharts, Theme aus den Design-Tokens, responsiv, Tooltips, Klick auf ein Element setzt einen Filter)
- [x] **T7.2** KPI-Karten mit Delta und Sparkline
- [x] **T7.3** Zeitreihe gestapelt nach Directive mit Anomalie-Markern, Brush-Zoom setzt den Zeitraum, Live-Modus hängt Punkte per SSE an → Live: Panels laden bei neuen Batches neu (höchstens alle 3 s, ohne Cache)
- [x] **T7.4** „Neu gesehen"-Panel, Top-N-Balken (Hosts, Directives, Seiten, Quelldateien), Heatmap, Browser/OS- und Disposition-Verteilung
- [ ] **T7.5** Die Seite rendert in < 300 ms mit gecachten Daten und lädt Panels parallel

### Phase 8 – Explorer & Filter-Builder
- [x] **T8.1** Filter-Leiste aus Chips: Feld wählen → Operator → **Wert aus der Auswahlliste** (Facet-API, mit Anzahl, Suche, Mehrfachauswahl). Freitext nur dort, wo es sinnvoll ist (`contains`)
- [x] **T8.2** Filter sind URL-synchron, also teilbar und mit Browser-Zurück nutzbar. „Rauschen ausblenden" ist standardmässig aktiv
- [x] **T8.3** Reports-Tabelle mit virtuellem Scrolling, konfigurierbaren Spalten, Keyset-Nachladen, Live-Einfügen neuer Zeilen (pausierbar) → statt virtuellem Scrolling höchstens 2 000 Zeilen im DOM, mehr per Export
- [x] **T8.4** Report-Detail als Drawer: normalisierte Felder, Roh-JSON, `script-sample` als escapter Code, Links „ähnliche Reports" und „zum Issue"
- [x] **T8.5** Views speichern, laden, teilen, Favoriten in der Sidebar
- [x] **T8.6** CSV/JSON-Export der aktuellen Filterung

### Phase 9 – Issues & Triage
- [x] **T9.1** Issue-Liste (sortierbar nach neu, Volumen, Reporter-Anzahl), Status-Filter, Badge für Regressionen
- [x] **T9.2** Issue-Detail: Verlauf, Verbreitung, betroffene Seiten und Browser, Beispiel-Reports, Status und Kommentar, Massenaktionen (z. B. alle Extension-Issues ignorieren)

### Phase 10 – Administration
- [x] **T10.1** Benutzerverwaltung (Liste, anlegen, Rolle, deaktivieren, Reset)
- [x] **T10.2** Projekte: anlegen, Ingest-Keys erzeugen/rotieren/widerrufen, erlaubte Hosts, **Snippet-Generator** für `Content-Security-Policy-Report-Only` mit `report-uri` + `report-to` / `Reporting-Endpoints`
- [x] **T10.3** Einstellungen: Aufbewahrung (Rohdaten Default 30 d, Stunden-Rollups 13 Monate), Query-String-Entfernung, Noise-Listen pflegen
- [x] **T10.4** Audit-Log-Ansicht
- [x] **T10.5** Retention-Job (periodisch, in Batches löschen, damit die DB nicht blockiert)

### Phase 11 – Härtung & Performance
- [x] **T11.1** Lastgenerator (`scripts/loadgen`): realistische Report-Mischung mit Rauschen, Spikes und neuen Origins. Gleichzeitig Seed-Daten für die Entwicklung
- [ ] **T11.2** Ziele messen: Ingest ≥ 5 000 Reports/s auf einer Instanz, p95 Dashboard-Query < 300 ms bei 50 Mio. Reports, Live-Latenz Ingest → UI < 2 s → Ingest gemessen (Phase 2: ~6 000 req/s); Dashboard bei 50 Mio. Reports nicht gemessen
- [ ] **T11.3** `EXPLAIN ANALYZE` der wichtigsten Queries auf PG **und** pgrust, Indizes nachschärfen, Unterschiede dokumentieren → offen
- [ ] **T11.4** Security-Review: Fuzzing des Report-Parsers (`cargo-fuzz`), `cargo audit`/`cargo deny`, `npm audit`, Security-Header (HSTS, CSP, `X-Content-Type-Options`, `Referrer-Policy`), Container ohne Root und mit Read-only-Dateisystem → Header, CSP, Container ohne Root/read-only umgesetzt; Fuzzing und `cargo audit` offen; `npm audit`: 10 Meldungen (tar, minimatch) nur in der Build-Kette, kein Fix innerhalb der Versionsgrenzen, nicht im ausgelieferten Image
- [x] **T11.5** Prometheus-Endpunkt `/metrics` (Ingest-Rate, Queue-Tiefe, Flush-Dauer, verworfene Reports)

### Phase 12 – Deployment & Doku
- [x] **T12.1** `deploy/compose.prod.yaml`: Envoy mit TLS-Listener (Zertifikate per Volume, z. B. aus certbot/ACME-Client), HTTP→HTTPS-Redirect, HSTS, Ressourcenlimits
- [x] **T12.2** Multi-Arch-Images (amd64/arm64) in eine Registry (z. B. GHCR), versioniert
- [x] **T12.3** Backup/Restore-Anleitung (`pg_dump`), Upgrade-Pfad (Migrationen laufen automatisch)
- [x] **T12.4** README: Quickstart lokal (ein Befehl), Deploy, DB-Wahl inkl. Hinweisen zu pgrust (Beta, AGPL), CSP-Integration mit Beispielen für nginx, Envoy, Apache und Express

### Später / optional (bewusst nicht im MVP)
- Alerts (Webhook, Slack, Teams, E-Mail) bei neuen Origins, Regressionen und Spikes
- **Policy-Builder:** aus Report-Only-Verstössen eine Allowlist-Empfehlung ableiten
- 2. Faktor (TOTP) und Passkeys (WebAuthn), OIDC/SSO
- GeoIP (braucht eine lizenzierte Datenbank)
- Weitere Reporting-API-Typen (COEP/COOP, Deprecation, Integrity-Policy)

---

## 4a. End-to-End-Test (2026-12-11)

Stack mit Podman wie in `compose.yaml` (PostgreSQL 18, Valkey, Backend, nginx, Envoy), Browser über Envoy, Lastgenerator 10 Min mit 15 Req/s (11'373 Reports, Skimmer, Spike, neue Origins).

Geprüft und in Ordnung:
- Erstanmeldung root → Passwortwechsel erzwungen, schwaches Passwort abgelehnt.
- Dashboard mit allen Panels, Filter mit Auswahlliste und Anzahl, URL-Sync, Explorer mit Live-Einfügen, Report-Detail mit Sender-Metadaten (UA, Sprache, env/release, Tags).
- Issues: Suche, Massenaktion, Status gelöst → Regression live erkannt.
- Rollen: Analyst darf kommentieren und Views teilen, aber keine Projekte, Benutzer, Einstellungen oder das Audit-Log. Keys sind für Analysten verborgen. Ein Cross-Origin-POST wird mit 403 abgewiesen.
- Audit-Log, Light-Mode, Logout, Deep Link → Login mit `next`.
- UI-CSP: Ein eingeschleustes Inline-Skript wird blockiert und landet als Report im Projekt „CSPScout UI“.
- Query-Strings werden entfernt. Rate-Limit pro IP greift (2'748 × 429, weil der Lastgenerator aus einer IP sendet). Keine Fehler im Backend-Log.

Im Test gefundene und behobene Fehler:
- Ohne `?p=` wurde kein Projekt gewählt.
- „(leer)“ stand in der Liste der blockierten Hosts und Quelldateien.
- Das Layout bei 1024 px war zu eng.
- In „Neu gesehen“ wurden Werte abgeschnitten.
- Die ECharts-Toolbox war sichtbar.
- Einige Komponenten zeigten noch englische Texte (Nuxt-UI-Locale).
- In den Einstellungen ging der Projekt-Parameter verloren.
- Projekte standen in instabiler Reihenfolge.
- Benutzeraktionen sind jetzt in einem Menü.
- Projektweite KPIs sind gekennzeichnet, wenn ein Filter aktiv ist.

Hinweis: Alle Testanfragen kamen über eine IP. Darum zeigen „Besucher“ und „Reporter“ den Wert 1, und der Selbst-Report der UI wurde während der Last zunächst mit 429 abgewiesen.

## 5. Offene Entscheide

1. **pgrust-Partitionierung:** In der Doku nicht erwähnt. Plan geht ohne Partitionierung aus (Retention per Batch-DELETE). Falls beide DBs sie unterstützen, wäre `reports` nach Tag partitioniert schneller beim Löschen. In T11.3 prüfen.
2. **Mandantenfähigkeit:** Mehrere Projekte ja. Getrennte Organisationen/Mandanten nicht vorgesehen. Bitte bestätigen.
3. **Aufbewahrungsfristen und Datenschutz:** Defaults oben. Je nach DSGVO-Vorgaben im Unternehmen anpassen.
4. **Lizenz des eigenen Projekts:** Mit pgrust als separatem Container ist der eigene Code nicht von der AGPL betroffen. Bei Auslieferung eines Bundles trotzdem prüfen.
