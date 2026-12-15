//! Email alerts (ADR 0026): plain text over the one SMTP server set in the environment.
//! The SMTP password stays in the transport: it is never logged or put in an error text.

use super::Message;
use super::send::Outcome;
use lettre::message::Mailbox;
use lettre::message::header::ContentType;
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use serde_json::Value;
use std::time::Duration;

pub const MAX_RECIPIENTS: usize = 20;

pub struct Smtp {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

impl Smtp {
    /// None without `SMTP_HOST`. Stops the start on an invalid value, like the other alert settings.
    pub fn from_env(var: impl Fn(&str) -> Option<String>) -> Option<Smtp> {
        let host = var("SMTP_HOST")?;
        let port = var("SMTP_PORT").map(|p| p.parse().expect("SMTP_PORT: a port number"));
        let from = var("SMTP_FROM")
            .expect("SMTP_FROM: required with SMTP_HOST")
            .parse()
            .unwrap_or_else(|e| panic!("SMTP_FROM: {e}"));
        let credentials = match (var("SMTP_USERNAME"), var("SMTP_PASSWORD")) {
            (Some(user), Some(password)) => Some(Credentials::new(user, password)),
            (None, None) => None,
            _ => panic!("SMTP_USERNAME and SMTP_PASSWORD: set both or neither"),
        };
        let tls = var("SMTP_TLS").unwrap_or_else(|| "starttls".into());
        Some(
            Smtp::new(&host, &tls, port, credentials, from)
                .unwrap_or_else(|e| panic!("SMTP_TLS: {e}")),
        )
    }

    /// `tls`: `starttls` (port 587), `tls` (implicit TLS, 465) or `none` (25, local relays only).
    pub fn new(
        host: &str,
        tls: &str,
        port: Option<u16>,
        credentials: Option<Credentials>,
        from: Mailbox,
    ) -> Result<Smtp, String> {
        let params = || TlsParameters::new(host.into()).map_err(|e| e.to_string());
        let (tls, default_port) = match tls {
            "starttls" => (Tls::Required(params()?), 587),
            "tls" => (Tls::Wrapper(params()?), 465),
            "none" => (Tls::None, 25),
            _ => return Err("starttls, tls or none".into()),
        };
        let mut b = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host)
            .port(port.unwrap_or(default_port))
            .tls(tls)
            .timeout(Some(Duration::from_secs(10)));
        if let Some(c) = credentials {
            b = b.credentials(c);
        }
        Ok(Smtp {
            transport: b.build(),
            from,
        })
    }
}

pub async fn deliver(smtp: Option<&Smtp>, config: &Value, msg: &Message) -> Outcome {
    let Some(smtp) = smtp else {
        return Outcome::Failed(None, "SMTP is not configured (SMTP_HOST)".into());
    };
    let mail = match build(&smtp.from, config, msg) {
        Ok(m) => m,
        Err(e) => return Outcome::Failed(None, e),
    };
    match smtp.transport.send(mail).await {
        Ok(r) => Outcome::Sent(r.code().into()),
        // 5xx will not get better; 4xx, timeouts and connection errors may.
        Err(e) if e.is_permanent() => Outcome::Failed(e.status().map(u16::from), e.to_string()),
        Err(e) => Outcome::Retry(e.status().map(u16::from), e.to_string()),
    }
}

pub fn recipients(config: &Value) -> impl Iterator<Item = &str> {
    config
        .get("to")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// All recipients in `To`: they are one team list an admin set up, and each sees who else gets it.
fn build(from: &Mailbox, config: &Value, msg: &Message) -> Result<lettre::Message, String> {
    let mut b = lettre::Message::builder()
        .from(from.clone())
        .subject(one_line(&msg.title));
    for to in recipients(config) {
        b = b.to(to.parse().map_err(|_| "invalid recipient address")?);
    }
    b.header(ContentType::TEXT_PLAIN)
        .body(text(msg))
        .map_err(|e| e.to_string())
}

fn one_line(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// The mail body: the message (or each message of a digest) with its link, then how to opt out.
pub fn text(msg: &Message) -> String {
    let section = |m: &Message| match &m.url {
        Some(url) => format!("{}\n\n{url}", m.body),
        None => m.body.clone(),
    };
    let mut out = if msg.parts.is_empty() {
        section(msg)
    } else {
        let mut parts: Vec<String> = msg
            .parts
            .iter()
            .map(|p| format!("{}\n{}", p.title, section(p)))
            .collect();
        let more = msg.total - msg.parts.len() as i64;
        if more > 0 {
            parts.push(format!("… and {more} more alerts; see the delivery log."));
        }
        parts.join("\n\n----\n\n")
    };
    out.push_str(
        "\n\n-- \nSent by CSP Scout. To stop these emails, ask a CSP Scout administrator to remove \
         your address from the email integration.\n",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn msg(title: &str, body: &str, url: Option<&str>) -> Message {
        Message {
            title: title.into(),
            body: body.into(),
            url: url.map(Into::into),
            ..Message::default()
        }
    }

    #[test]
    fn single_message_with_link_and_opt_out() {
        let t = text(&msg(
            "[Shop] New issue",
            "• a\nRule: r",
            Some("https://s.example/issues/1?p=3"),
        ));
        assert!(
            t.starts_with("• a\nRule: r\n\nhttps://s.example/issues/1?p=3\n\n-- \n"),
            "{t}"
        );
        assert!(t.contains("remove your address"), "{t}");
    }

    #[test]
    fn digest_lists_each_part_and_counts_the_rest() {
        let mut d = Message::default();
        for i in 0..3 {
            super::super::add_to_digest(&mut d, msg(&format!("alert {i}"), "body", None));
        }
        d.parts.truncate(2);
        let t = text(&d);
        assert!(
            t.starts_with("alert 0\nbody\n\n----\n\nalert 1\nbody"),
            "{t}"
        );
        assert!(t.contains("… and 1 more alerts"), "{t}");
    }

    #[test]
    fn mail_has_recipients_subject_and_plain_text() {
        let from: Mailbox = "CSP Scout <scout@example.org>".parse().unwrap();
        let cfg = json!({ "to": ["a@example.org", "b@example.org"] });
        let m = build(
            &from,
            &cfg,
            &msg("[Shop] New\r\nBcc: x@evil.example", "body", None),
        )
        .unwrap();
        let raw = String::from_utf8(m.formatted()).unwrap();
        assert!(raw.contains("To: a@example.org, b@example.org"), "{raw}");
        assert!(
            raw.contains(r#"From: "CSP Scout" <scout@example.org>"#),
            "{raw}"
        );
        assert!(raw.contains("Content-Type: text/plain"), "{raw}");
        assert!(!raw.contains("\r\nBcc:"), "no header injection: {raw}");
        assert!(build(&from, &json!({ "to": ["nope"] }), &msg("t", "b", None)).is_err());
    }

    #[tokio::test]
    async fn no_smtp_server_is_a_config_error() {
        let out = deliver(
            None,
            &json!({ "to": ["a@example.org"] }),
            &Message::default(),
        )
        .await;
        assert!(matches!(out, Outcome::Failed(None, _)), "{out:?}");
    }

    #[test]
    fn tls_modes() {
        let from: Mailbox = "scout@example.org".parse().unwrap();
        for mode in ["starttls", "tls", "none"] {
            assert!(
                Smtp::new("mail.example.org", mode, None, None, from.clone()).is_ok(),
                "{mode}"
            );
        }
        assert!(Smtp::new("mail.example.org", "ssl", None, None, from).is_err());
    }
}
