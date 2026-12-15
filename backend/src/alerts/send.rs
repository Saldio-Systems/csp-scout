//! One call per delivery: ntfy JSON publish, a webhook signed per Standard Webhooks, or an
//! email (`email.rs`). Error texts never contain a secret or the target URL.

use super::{Config, Message, Secrets};
use base64::Engine;
use hmac::{Hmac, KeyInit, Mac};
use reqwest::header::CONTENT_TYPE;
use serde_json::{Value, json};
use sha2::Sha256;

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Sent(u16),
    /// Worth another try: 429, 5xx, timeouts, connection errors.
    Retry(Option<u16>, String),
    /// Will not get better by retrying: other 4xx, broken configuration.
    Failed(Option<u16>, String),
}

pub async fn deliver(
    cfg: &Config,
    kind: &str,
    config: &Value,
    secrets: &Secrets,
    msg: &Message,
    msg_id: &str,
) -> Outcome {
    let http = &cfg.http;
    let req = match kind {
        "email" => return super::email::deliver(cfg.smtp.as_ref(), config, msg).await,
        "ntfy" => ntfy(http, config, secrets, msg),
        "webhook" => webhook(
            http,
            config,
            secrets,
            msg,
            msg_id,
            chrono::Utc::now().timestamp(),
        ),
        _ => Err(format!("unknown integration kind {kind}")),
    };
    let req = match req {
        Ok(r) => r,
        Err(e) => return Outcome::Failed(None, e),
    };
    match req.send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            if resp.status().is_success() {
                return Outcome::Sent(status);
            }
            let error = format!("HTTP {status}: {}", snippet(resp).await);
            classify(status, error)
        }
        Err(e) if e.is_builder() => Outcome::Failed(None, e.without_url().to_string()),
        Err(e) => Outcome::Retry(None, e.without_url().to_string()),
    }
}

fn classify(status: u16, error: String) -> Outcome {
    match status {
        200..=299 => Outcome::Sent(status),
        429 | 500..=599 => Outcome::Retry(Some(status), error),
        _ => Outcome::Failed(Some(status), error),
    }
}

/// The start of an error answer, for the delivery log. Reads at most 64 KiB.
async fn snippet(mut resp: reqwest::Response) -> String {
    let mut buf = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        buf.extend_from_slice(&chunk);
        if buf.len() >= 64 * 1024 {
            break;
        }
    }
    crate::enrich::truncate(String::from_utf8_lossy(&buf).trim(), 200)
}

fn text<'a>(config: &'a Value, key: &str) -> Option<&'a str> {
    config
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

pub fn ntfy_priority(severity: &str) -> u8 {
    match severity {
        "critical" => 5,
        "warning" => 4,
        _ => 3,
    }
}

fn ntfy(
    http: &reqwest::Client,
    config: &Value,
    secrets: &Secrets,
    msg: &Message,
) -> Result<reqwest::RequestBuilder, String> {
    let server = text(config, "server").ok_or("ntfy server missing")?;
    let topic = text(config, "topic").ok_or("ntfy topic missing")?;
    let mut tags: Vec<&str> = vec![match msg.severity.as_str() {
        "critical" => "rotating_light",
        "warning" => "warning",
        _ => "information_source",
    }];
    tags.extend(
        config
            .get("tags")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str),
    );
    let mut body = json!({
        "topic": topic,
        "title": msg.title,
        "message": msg.body,
        "priority": ntfy_priority(&msg.severity),
        "tags": tags,
    });
    if let Some(url) = &msg.url {
        body["click"] = url.as_str().into();
    }
    // JSON publishing goes to the server root; the topic is in the body.
    let req = http
        .post(server)
        .header(CONTENT_TYPE, "application/json")
        .body(body.to_string());
    Ok(match text(config, "auth").unwrap_or("none") {
        "token" => req.bearer_auth(secrets.token.as_deref().ok_or("ntfy token missing")?),
        "basic" => req.basic_auth(
            text(config, "username").ok_or("ntfy username missing")?,
            Some(secrets.password.as_deref().ok_or("ntfy password missing")?),
        ),
        _ => req,
    })
}

/// `v1,<base64 HMAC-SHA256(key, "{id}.{timestamp}.{body}")>`, key = base64 after `whsec_`.
pub fn sign(secret: &str, msg_id: &str, timestamp: i64, body: &str) -> Result<String, String> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let key = b64
        .decode(secret.strip_prefix("whsec_").unwrap_or(secret))
        .map_err(|_| "signing secret is not base64")?;
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).expect("HMAC takes any key");
    mac.update(format!("{msg_id}.{timestamp}.{body}").as_bytes());
    Ok(format!("v1,{}", b64.encode(mac.finalize().into_bytes())))
}

pub fn webhook_body(msg: &Message) -> String {
    let mut v = serde_json::to_value(msg).expect("message serialises");
    v["version"] = 1.into();
    v.to_string()
}

fn webhook(
    http: &reqwest::Client,
    config: &Value,
    secrets: &Secrets,
    msg: &Message,
    msg_id: &str,
    timestamp: i64,
) -> Result<reqwest::RequestBuilder, String> {
    let url = text(config, "url").ok_or("webhook url missing")?;
    let body = webhook_body(msg);
    let mut req = http
        .post(url)
        .header(CONTENT_TYPE, "application/json")
        .header("webhook-id", msg_id)
        .header("webhook-timestamp", timestamp.to_string());
    if let Some(secret) = &secrets.signing_secret {
        req = req.header("webhook-signature", sign(secret, msg_id, timestamp, &body)?);
    }
    if let (Some(name), Some(value)) = (text(config, "auth_header"), &secrets.header_value) {
        req = req.header(name, value);
    }
    Ok(req.body(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_webhooks_test_vector() {
        // From the Standard Webhooks specification.
        let sig = sign(
            "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw",
            "msg_p5jXN8AQM9LWM0D4loKWxJek",
            1614265330,
            r#"{"test": 2432232314}"#,
        )
        .unwrap();
        assert_eq!(sig, "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE=");
    }

    #[test]
    fn status_classification() {
        assert_eq!(classify(204, String::new()), Outcome::Sent(204));
        assert!(matches!(
            classify(429, String::new()),
            Outcome::Retry(Some(429), _)
        ));
        assert!(matches!(
            classify(503, String::new()),
            Outcome::Retry(Some(503), _)
        ));
        assert!(matches!(
            classify(400, String::new()),
            Outcome::Failed(Some(400), _)
        ));
        assert!(matches!(
            classify(301, String::new()),
            Outcome::Failed(Some(301), _)
        ));
    }

    #[test]
    fn webhook_body_is_versioned() {
        let body: Value = serde_json::from_str(&webhook_body(&Message {
            trigger: "issue.new".into(),
            ..Message::default()
        }))
        .unwrap();
        assert_eq!(body["version"], 1);
        assert_eq!(body["trigger"], "issue.new");
    }

    #[test]
    fn missing_secret_is_a_config_error() {
        let http = super::super::client();
        let cfg = json!({ "server": "https://ntfy.example", "topic": "t", "auth": "token" });
        let err = ntfy(&http, &cfg, &Secrets::default(), &Message::default()).unwrap_err();
        assert_eq!(err, "ntfy token missing");
    }
}
