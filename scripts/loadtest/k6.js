// Load test: CSP report intake (/r/<key>) plus a dashboard user querying live data (cache bypassed),
// so both write and read paths hit the database. Started by run.ps1 / run.sh inside the compose network.
// Env: BASE (http://envoy:8080), ROOT_PASSWORD, INGEST_RATE (req/s), QUERY_RATE (req/s), DURATION (5m).
import http from "k6/http";
import { check } from "k6";
import exec from "k6/execution";

const BASE = __ENV.BASE || "http://envoy:8080";
const DURATION = __ENV.DURATION || "5m";
const INGEST_RATE = Number(__ENV.INGEST_RATE || 2000);
const QUERY_RATE = Number(__ENV.QUERY_RATE || 10);

export const options = {
  discardResponseBodies: true,
  scenarios: {
    ingest: { executor: "constant-arrival-rate", exec: "ingest", rate: INGEST_RATE, timeUnit: "1s", duration: DURATION,
              preAllocatedVUs: 50, maxVUs: 1000 },
    query: { executor: "constant-arrival-rate", exec: "query", rate: QUERY_RATE, timeUnit: "1s", duration: DURATION,
             preAllocatedVUs: 5, maxVUs: 200 },
  },
  summaryTrendStats: ["avg", "med", "p(95)", "p(99)", "max"],
};

// Same mix as scripts/loadgen/loadgen.py, trimmed: [directive, blocked, source, weight, sample]
const VIOLATIONS = [
  ["script-src-elem", "https://www.googletagmanager.com/gtag/js?id=G-XYZ", "", 18, ""],
  ["script-src-elem", "https://connect.facebook.net/en_US/fbevents.js", "", 8, ""],
  ["img-src", "https://www.google-analytics.com/collect", "", 10, ""],
  ["connect-src", "https://api.segment.io/v1/t", "https://cdn.segment.com/analytics.js", 6, ""],
  ["style-src-elem", "https://fonts.googleapis.com/css2?family=Roboto", "", 9, ""],
  ["font-src", "https://fonts.gstatic.com/s/roboto/v30/x.woff2", "", 7, ""],
  ["script-src-elem", "inline", "/static/app.js", 9, "window.dataLayer=window.dataLayer||[];func"],
  ["script-src", "eval", "/static/vendor/legacy-widget.js", 4, ""],
  ["frame-src", "https://www.youtube.com/embed/abc", "", 3, ""],
  ["script-src-elem", "chrome-extension://aapbdbdomjkkjkaonfhkkikfgjllcleb/content.js", "", 7, ""],
];
const TOTAL = VIOLATIONS.reduce((s, v) => s + v[3], 0);
const SITES = [["shop.example.com", ["/", "/cart", "/checkout", "/product/42"]],
               ["www.example.com", ["/", "/about", "/blog/csp-rollout"]],
               ["app.example.com", ["/login", "/dashboard", "/reports"]]];
const UAS = ["Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
             "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:133.0) Gecko/20100101 Firefox/133.0",
             "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1"];
const any = (a) => a[Math.floor(Math.random() * a.length)];

function violation() {
  let r = Math.random() * TOTAL;
  for (const v of VIOLATIONS) if ((r -= v[3]) < 0) return v;
  return VIOLATIONS[0];
}

export function setup() {
  const login = (password) => http.post(`${BASE}/api/auth/login`, JSON.stringify({ username: "root", password }),
    { headers: { "Content-Type": "application/json" }, responseType: "text" });
  let res = login(__ENV.ROOT_PASSWORD);
  if (res.status !== 200) exec.test.abort(`login failed: ${res.status} ${res.body}`);
  const session = Object.values(res.cookies).flat()[0];
  const headers = { "Content-Type": "application/json", Cookie: `${session.name}=${session.value}` };
  if (JSON.parse(res.body).must_change_password) {
    const pw = http.post(`${BASE}/api/auth/password`,
      JSON.stringify({ current: __ENV.ROOT_PASSWORD, new: `${__ENV.ROOT_PASSWORD}-Lasttest!` }), { headers });
    if (pw.status >= 300) exec.test.abort(`password change failed: ${pw.status}`);
  }
  res = http.get(`${BASE}/api/projects`, { headers, responseType: "text" });
  const { projects, keys } = JSON.parse(res.body);
  const project = projects.find((p) => p.slug === "default");
  const key = keys.find((k) => k.project_id === project.id && !k.revoked_at);
  if (!key) exec.test.abort("no ingest key for project 'default'");
  return { key: key.key, project: project.id, headers };
}

export function ingest(d) {
  const [host, paths] = any(SITES);
  const [directive, blocked, source, , sample] = violation();
  const doc = `https://${host}${any(paths)}?session=s${Math.floor(Math.random() * 9999)}`;
  const ua = any(UAS);
  const url = `${BASE}/r/${d.key}?env=prod&release=${any(["1.4.2", "1.5.0"])}&team=web`;
  let body, ctype;
  if (Math.random() < 0.35) {
    // Reporting API: 1–3 reports per request
    body = Array.from({ length: 1 + Math.floor(Math.random() * 3) }, () => ({
      type: "csp-violation", age: 10, url: doc, user_agent: ua,
      body: { documentURL: doc, effectiveDirective: directive, blockedURL: blocked, disposition: "enforce",
              statusCode: 200, originalPolicy: "default-src 'self'; report-uri /r/x", sourceFile: source || null,
              lineNumber: source ? 12 : null, sample },
    }));
    ctype = "application/reports+json";
  } else {
    body = { "csp-report": { "document-uri": doc, referrer: "", "violated-directive": directive,
      "effective-directive": directive, "original-policy": "default-src 'self'; report-uri /r/x",
      disposition: host === "app.example.com" ? "report" : "enforce", "blocked-uri": blocked, "status-code": 200,
      ...(source ? { "source-file": source, "line-number": 12 } : {}), ...(sample ? { "script-sample": sample } : {}) } };
    ctype = "application/csp-report";
  }
  const res = http.post(url, JSON.stringify(body), { headers: { "Content-Type": ctype, "User-Agent": ua }, tags: { ep: "ingest" } });
  check(res, { "ingest 2xx": (r) => r.status >= 200 && r.status < 300 });
}

// A dashboard refresh: the same four calls the UI makes, `live` skips the Valkey cache.
const QUERIES = [
  ["kpis", "/api/query/kpis", {}],
  ["timeseries", "/api/query/timeseries", {}],
  ["topn", "/api/query/topn", { field: "blocked_host" }],
  ["reports", "/api/reports", { limit: 100 }],
];

export function query(d) {
  const [name, path, extra] = any(QUERIES);
  const to = new Date();
  const from = new Date(to.getTime() - 3600 * 1000);
  const body = { project: d.project, from: from.toISOString(), to: to.toISOString(), live: true, ...extra };
  const res = http.post(`${BASE}${path}`, JSON.stringify(body), { headers: d.headers, tags: { ep: name } });
  check(res, { "query 2xx": (r) => r.status === 200 });
}
