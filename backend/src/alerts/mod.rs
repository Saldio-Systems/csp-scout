//! Alerting (ADR 0010, 0026): integrations (ntfy, webhook, email) as targets, alert rules per project,
//! an outbox filled by the ingest writer and one dispatcher that matches, bundles and sends.
//!
//! Messages carry only project, trigger, directive, blocked kind, hosts and counts (ADR 0006):
//! never paths, URLs, samples or query strings.

pub mod crypto;
pub mod dispatch;
pub mod email;
pub mod send;

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

/// Items listed in one message; the rest is counted.
pub const MAX_ITEMS: usize = 10;
/// Messages listed in one digest; later ones are only counted.
pub const MAX_PARTS: usize = 50;

pub const TRIGGERS: &[&str] = &[
    "issue.new",
    "issue.regressed",
    "issue.high_risk",
    "issue.escalating",
    "host.new",
    "threshold",
    "anomaly",
];
pub const SEVERITIES: &[&str] = &["info", "warning", "critical"];

pub struct Config {
    /// `SECRETS_KEY`; without it, integrations with a secret cannot be created or used.
    pub key: Option<[u8; 32]>,
    /// `PUBLIC_URL` without trailing slash; without it, messages carry no link.
    pub public_url: Option<String>,
    pub http: reqwest::Client,
    /// Sent messages per integration and hour (`ALERT_MAX_PER_HOUR`).
    pub max_per_hour: i64,
    /// `SMTP_*`; without it, email integrations cannot be created or used.
    pub smtp: Option<email::Smtp>,
}

impl Config {
    /// Stops the start on an invalid value: a typo must not silently disable alerting.
    pub fn from_env() -> Config {
        let var = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let key = var("SECRETS_KEY")
            .map(|v| parse_key(&v).unwrap_or_else(|e| panic!("SECRETS_KEY: {e}")));
        let public_url = var("PUBLIC_URL").map(|v| {
            parse_public_url(&v).unwrap_or_else(|| panic!("PUBLIC_URL: not an http(s) URL"))
        });
        let max_per_hour = var("ALERT_MAX_PER_HOUR")
            .map(|v| {
                v.parse::<i64>()
                    .ok()
                    .filter(|n| (1..=10_000).contains(n))
                    .expect("ALERT_MAX_PER_HOUR: 1 to 10000")
            })
            .unwrap_or(30);
        if key.is_none() {
            tracing::warn!(
                "SECRETS_KEY not set: integrations with a token or signing secret are disabled"
            );
        }
        let mut cfg = Config::new(key, public_url, max_per_hour);
        cfg.smtp = email::Smtp::from_env(var);
        cfg
    }

    pub fn new(key: Option<[u8; 32]>, public_url: Option<String>, max_per_hour: i64) -> Config {
        Config {
            key,
            public_url,
            http: client(),
            max_per_hour,
            smtp: None,
        }
    }

    pub fn seal(&self, s: &Secrets) -> Result<Option<Vec<u8>>, &'static str> {
        if s.is_empty() {
            return Ok(None);
        }
        let key = self.key.as_ref().ok_or("SECRETS_KEY is not configured")?;
        let json = serde_json::to_vec(s).expect("secrets serialise");
        Ok(Some(crypto::seal(key, &json)))
    }

    pub fn open(&self, blob: Option<&[u8]>) -> Result<Secrets, &'static str> {
        let Some(blob) = blob else {
            return Ok(Secrets::default());
        };
        let key = self.key.as_ref().ok_or("SECRETS_KEY is not configured")?;
        crypto::open(key, blob)
            .and_then(|plain| serde_json::from_slice(&plain).ok())
            .ok_or("secret cannot be decrypted: SECRETS_KEY changed?")
    }
}

fn parse_key(v: &str) -> Result<[u8; 32], &'static str> {
    base64::engine::general_purpose::STANDARD
        .decode(v)
        .ok()
        .and_then(|k| <[u8; 32]>::try_from(k).ok())
        .ok_or("must be 32 bytes, base64 (openssl rand -base64 32)")
}

fn parse_public_url(v: &str) -> Option<String> {
    let u = url::Url::parse(v).ok()?;
    matches!(u.scheme(), "http" | "https").then(|| v.trim_end_matches('/').to_owned())
}

/// No redirects (a target answers itself), short timeouts so a dead target cannot stall the dispatcher.
fn client() -> reqwest::Client {
    // reqwest is built without its own crypto provider; use ring, as sqlx does (no C toolchain for
    // aws-lc). rustls deprecates ring for lacking post-quantum key exchange. Fails only if already set.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("cspscout/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("HTTP client")
}

/// Secret fields of an integration, stored sealed. Never serialised into an API answer.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
pub struct Secrets {
    /// ntfy access token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// ntfy basic auth password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// Webhook signing secret, `whsec_<base64>` (Standard Webhooks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_secret: Option<String>,
    /// Webhook: value of the configured auth header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_value: Option<String>,
}

impl Secrets {
    pub fn is_empty(&self) -> bool {
        self.token.is_none()
            && self.password.is_none()
            && self.signing_secret.is_none()
            && self.header_value.is_none()
    }
}

pub fn new_signing_secret() -> String {
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).expect("OS random number generator");
    format!(
        "whsec_{}",
        base64::engine::general_purpose::STANDARD.encode(raw)
    )
}

// --- Messages ------------------------------------------------------------------------

/// One message, independent of the channel. Stored in `alert_deliveries.message`;
/// the webhook body is this object plus `"version": 1`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Message {
    /// issue.new, issue.regressed, issue.high_risk, issue.escalating, host.new, threshold, anomaly, test or throttled.
    pub trigger: String,
    /// event, firing, resolved, throttled or test.
    pub state: String,
    pub severity: String,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<RuleRef>,
    #[serde(default)]
    pub items: Vec<Item>,
    /// Matching items, including those not listed; in a digest, the alerts collected.
    #[serde(default)]
    pub total: i64,
    /// Digest only (email): the collected messages, at most `MAX_PARTS`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Message>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ProjectRef {
    pub id: i64,
    pub slug: String,
    pub name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct RuleRef {
    pub id: i64,
    pub name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, sqlx::FromRow)]
pub struct Item {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue_id: Option<i64>,
    #[serde(default)]
    pub directive: String,
    #[serde(default)]
    pub blocked_kind: String,
    #[serde(default)]
    pub blocked_host: String,
    #[serde(default)]
    pub document_host: String,
    /// Every issue type (ADR 0013, 0025): `csp`, `integrity`, …, `error`, its title and where it happened.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub report_type: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub culprit: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub level: String,
}

pub struct Ctx<'a> {
    pub project: ProjectRef,
    pub rule: RuleRef,
    pub severity: &'a str,
    pub public_url: Option<&'a str>,
}

impl Ctx<'_> {
    fn link(&self, path: &str, query: &[(&str, &str)]) -> Option<String> {
        let mut q = url::form_urlencoded::Serializer::new(String::new());
        q.append_pair("p", &self.project.id.to_string());
        for (k, v) in query {
            q.append_pair(k, v);
        }
        self.public_url
            .map(|base| format!("{base}{path}?{}", q.finish()))
    }
}

fn describe(trigger: &str, i: &Item) -> String {
    if trigger == "host.new" {
        return i.blocked_host.clone();
    }
    // Error titles hold no raw values: they are parameterised at ingest (ADR 0016). Feedback
    // titles are the first line of the message, kept in both privacy levels (ADR 0024).
    // Integrity, COEP, COOP and Permissions-Policy titles are built from report fields (ADR 0025).
    if i.report_type != "csp" {
        return match i.culprit.as_str() {
            "" => i.title.clone(),
            c => format!("{} in {c}", i.title),
        };
    }
    let what = if i.blocked_host.is_empty() {
        &i.blocked_kind
    } else {
        &i.blocked_host
    };
    if i.document_host.is_empty() {
        format!("{} blocked {what}", i.directive)
    } else {
        format!("{} blocked {what} on {}", i.directive, i.document_host)
    }
}

/// Bundles the events of one rule and tick into one message.
pub fn event_message(ctx: &Ctx, trigger: &str, mut items: Vec<Item>) -> Message {
    let total = items.len() as i64;
    let (one, many) = match trigger {
        "issue.new" => ("New issue", "new issues"),
        "issue.regressed" => ("Regressed issue", "regressed issues"),
        "issue.high_risk" => ("High-risk issue", "high-risk issues"),
        "issue.escalating" => ("Escalating issue", "escalating issues"),
        _ => ("New blocked host", "new blocked hosts"),
    };
    let title = match items.as_slice() {
        [single] => format!(
            "[{}] {one}: {}",
            ctx.project.name,
            describe(trigger, single)
        ),
        _ => format!("[{}] {total} {many}", ctx.project.name),
    };
    let mut lines: Vec<String> = items
        .iter()
        .take(MAX_ITEMS)
        .map(|i| format!("• {}", describe(trigger, i)))
        .collect();
    if items.len() > MAX_ITEMS {
        lines.push(format!("… and {} more", items.len() - MAX_ITEMS));
    }
    lines.push(format!("Rule: {}", ctx.rule.name));
    let url = match (trigger, items.as_slice()) {
        ("host.new", _) => {
            let hosts: Vec<&str> = items
                .iter()
                .take(MAX_ITEMS)
                .map(|i| i.blocked_host.as_str())
                .collect();
            let f = serde_json::json!([{ "field": "blocked_host", "op": "in", "value": hosts }]);
            ctx.link("/explorer", &[("f", &f.to_string())])
        }
        (
            _,
            [
                Item {
                    issue_id: Some(id), ..
                },
            ],
        ) => ctx.link(&format!("/issues/{id}"), &[]),
        _ => ctx.link("/issues", &[]),
    };
    items.truncate(MAX_ITEMS);
    Message {
        trigger: trigger.into(),
        state: "event".into(),
        severity: ctx.severity.into(),
        title,
        body: lines.join("\n"),
        url,
        project: Some(ctx.project.clone()),
        rule: Some(ctx.rule.clone()),
        items,
        total,
        parts: vec![],
    }
}

/// Threshold and anomaly rules: sent when the state changes.
pub fn state_message(
    ctx: &Ctx,
    trigger: &str,
    firing: bool,
    detail: String,
    filter: &Value,
) -> Message {
    let word = if firing { "Firing" } else { "Resolved" };
    // The explorer takes a flat list of conditions; other filter shapes link without one.
    let conds = filter
        .get("and")
        .and_then(Value::as_array)
        .filter(|c| !c.is_empty() && c.iter().all(|c| c.get("field").is_some()));
    let url = match conds {
        Some(c) => ctx.link("/explorer", &[("f", &Value::Array(c.clone()).to_string())]),
        None => ctx.link("/explorer", &[]),
    };
    Message {
        trigger: trigger.into(),
        state: if firing { "firing" } else { "resolved" }.into(),
        severity: if firing { ctx.severity } else { "info" }.into(),
        title: format!("[{}] {word}: {}", ctx.project.name, ctx.rule.name),
        body: detail,
        url,
        project: Some(ctx.project.clone()),
        rule: Some(ctx.rule.clone()),
        items: vec![],
        total: 0,
        parts: vec![],
    }
}

/// Adds a message to an email digest. The digest takes the highest severity of its parts.
pub fn add_to_digest(digest: &mut Message, part: Message) {
    let rank = |s: &str| SEVERITIES.iter().position(|x| *x == s);
    if rank(&part.severity) > rank(&digest.severity) {
        digest.severity = part.severity.clone();
    }
    digest.trigger = "digest".into();
    digest.state = "digest".into();
    digest.total += 1;
    digest.title = if digest.total == 1 {
        part.title.clone()
    } else {
        format!("CSP Scout: {} alerts", digest.total)
    };
    if digest.parts.len() < MAX_PARTS {
        digest.parts.push(part);
    }
}

pub fn test_message(integration: &str, public_url: Option<&str>) -> Message {
    Message {
        trigger: "test".into(),
        state: "test".into(),
        severity: "info".into(),
        title: "CSP Scout test notification".into(),
        body: format!("Integration \"{integration}\" is set up correctly."),
        url: public_url.map(|u| format!("{u}/settings/integrations")),
        ..Message::default()
    }
}

pub fn throttled_message(max: i64, public_url: Option<&str>) -> Message {
    Message {
        trigger: "throttled".into(),
        state: "throttled".into(),
        severity: "warning".into(),
        title: "CSP Scout alerts throttled".into(),
        body: format!(
            "More than {max} alerts in the last hour for this integration. Further alerts in this hour are dropped; see the delivery log."
        ),
        url: public_url.map(|u| format!("{u}/settings/integrations")),
        ..Message::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(public_url: Option<&str>) -> Ctx<'_> {
        Ctx {
            project: ProjectRef {
                id: 3,
                slug: "shop".into(),
                name: "Shop".into(),
            },
            rule: RuleRef {
                id: 9,
                name: "New issues".into(),
            },
            severity: "critical",
            public_url,
        }
    }

    fn issue(id: i64, host: &str) -> Item {
        Item {
            issue_id: Some(id),
            directive: "script-src-elem".into(),
            blocked_kind: "host".into(),
            blocked_host: host.into(),
            document_host: "shop.example.com".into(),
            report_type: "csp".into(),
            ..Item::default()
        }
    }

    #[test]
    fn single_issue_links_to_the_issue() {
        let m = event_message(
            &ctx(Some("https://scout.example")),
            "issue.new",
            vec![issue(42, "evil.example")],
        );
        assert_eq!(
            m.title,
            "[Shop] New issue: script-src-elem blocked evil.example on shop.example.com"
        );
        assert_eq!(
            m.url.as_deref(),
            Some("https://scout.example/issues/42?p=3")
        );
        assert_eq!(m.total, 1);
        assert_eq!(m.severity, "critical");
    }

    #[test]
    fn many_items_are_bundled_and_counted() {
        let items: Vec<Item> = (0..15)
            .map(|i| issue(i, &format!("h{i}.example")))
            .collect();
        let m = event_message(&ctx(None), "issue.regressed", items);
        assert_eq!(m.title, "[Shop] 15 regressed issues");
        assert_eq!(m.items.len(), MAX_ITEMS);
        assert_eq!(m.total, 15);
        assert!(m.body.contains("… and 5 more"), "{}", m.body);
        assert_eq!(m.url, None, "no PUBLIC_URL, no link");
    }

    #[test]
    fn new_host_links_to_the_explorer_with_a_filter() {
        let m = event_message(
            &ctx(Some("https://s.example")),
            "host.new",
            vec![Item {
                blocked_host: "cdn-stats.xyz".into(),
                ..Item::default()
            }],
        );
        assert_eq!(m.title, "[Shop] New blocked host: cdn-stats.xyz");
        let url = m.url.unwrap();
        assert!(
            url.starts_with("https://s.example/explorer?p=3&f="),
            "{url}"
        );
        assert!(url.contains("cdn-stats.xyz"), "{url}");
    }

    #[test]
    fn state_messages() {
        let filter =
            serde_json::json!({ "and": [{ "field": "env", "op": "eq", "value": "prod" }] });
        let m = state_message(
            &ctx(Some("https://s.example")),
            "threshold",
            true,
            "120 reports".into(),
            &filter,
        );
        assert_eq!(m.title, "[Shop] Firing: New issues");
        assert_eq!(m.state, "firing");
        assert!(m.url.unwrap().contains("&f="));
        let r = state_message(&ctx(None), "threshold", false, "ok".into(), &filter);
        assert_eq!(r.state, "resolved");
        assert_eq!(r.severity, "info");
    }

    #[test]
    fn error_issues_use_title_and_culprit() {
        let item = Item {
            issue_id: Some(7),
            report_type: "error".into(),
            title: "TypeError: x of <int>".into(),
            culprit: "app/cart.js in addItem".into(),
            level: "error".into(),
            ..Item::default()
        };
        let m = event_message(&ctx(None), "issue.new", vec![item]);
        assert_eq!(
            m.title,
            "[Shop] New issue: TypeError: x of <int> in app/cart.js in addItem"
        );
    }

    #[test]
    fn integrity_issues_use_title_and_page() {
        let item = Item {
            issue_id: Some(8),
            report_type: "integrity".into(),
            directive: "script".into(),
            blocked_kind: "host".into(),
            blocked_host: "cdn.example.net".into(),
            document_host: "shop.example.com".into(),
            title: "script without integrity: cdn.example.net".into(),
            culprit: "shop.example.com".into(),
            level: "warning".into(),
        };
        let m = event_message(&ctx(None), "issue.new", vec![item]);
        assert_eq!(
            m.title,
            "[Shop] New issue: script without integrity: cdn.example.net in shop.example.com"
        );
    }

    #[test]
    fn messages_hold_no_paths_or_urls_of_reports() {
        // Item has no field for paths, URLs or samples; the serialised form proves it.
        let m = event_message(&ctx(None), "issue.new", vec![issue(1, "a.example")]);
        let json = serde_json::to_string(&m).unwrap();
        for forbidden in [
            "document_path",
            "blocked_uri",
            "sample",
            "referrer",
            "source_file",
        ] {
            assert!(!json.contains(forbidden), "{forbidden} in {json}");
        }
    }

    #[test]
    fn digest_collects_counts_and_keeps_the_highest_severity() {
        let mut d = Message::default();
        let part = |sev: &str| Message {
            title: format!("[Shop] {sev}"),
            severity: sev.into(),
            ..Message::default()
        };
        add_to_digest(&mut d, part("warning"));
        assert_eq!(d.title, "[Shop] warning", "one alert keeps its own title");
        add_to_digest(&mut d, part("critical"));
        add_to_digest(&mut d, part("info"));
        assert_eq!(d.title, "CSP Scout: 3 alerts");
        assert_eq!((d.trigger.as_str(), d.state.as_str()), ("digest", "digest"));
        assert_eq!(d.severity, "critical");
        for _ in 0..MAX_PARTS {
            add_to_digest(&mut d, part("info"));
        }
        assert_eq!(d.parts.len(), MAX_PARTS);
        assert_eq!(d.total, 3 + MAX_PARTS as i64);
    }

    #[test]
    fn config_parsing() {
        assert!(parse_key("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=").is_ok());
        assert!(parse_key("short").is_err());
        assert_eq!(
            parse_public_url("https://scout.example/").as_deref(),
            Some("https://scout.example")
        );
        assert!(parse_public_url("javascript:alert(1)").is_none());
    }

    #[test]
    fn secrets_round_trip_needs_the_key() {
        let with = Config::new(Some([1; 32]), None, 30);
        let without = Config::new(None, None, 30);
        let s = Secrets {
            token: Some("tk_1".into()),
            ..Secrets::default()
        };
        let blob = with.seal(&s).unwrap().unwrap();
        assert_eq!(with.open(Some(&blob)).unwrap(), s);
        assert!(without.seal(&s).is_err());
        assert!(without.open(Some(&blob)).is_err());
        assert_eq!(without.seal(&Secrets::default()), Ok(None));
    }
}
