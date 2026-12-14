//! Splits a Sentry envelope into its header and items without knowing the item types
//! (`sentry-types` rejects the whole envelope on an unknown type, ADR 0011).
//!
//! ```text
//! {"event_id":"…","dsn":"…"}\n
//! {"type":"event","length":12}\n
//! <12 bytes>\n
//! {"type":"session"}\n
//! <payload up to the next \n>
//! ```

use serde_json::{Map, Value};

pub struct Envelope<'a> {
    pub header: Map<String, Value>,
    pub items: Vec<Item<'a>>,
}

pub struct Item<'a> {
    pub ty: String,
    pub payload: &'a [u8],
}

pub fn parse(body: &[u8]) -> Result<Envelope<'_>, &'static str> {
    let (line, mut rest) = split_line(body);
    let header = match serde_json::from_slice(line) {
        Ok(Value::Object(h)) => h,
        _ => return Err("invalid envelope header"),
    };
    let mut items = Vec::new();
    while !rest.is_empty() {
        let (line, after) = split_line(rest);
        rest = after;
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Ok(Value::Object(h)) = serde_json::from_slice(line) else {
            return Err("invalid item header");
        };
        let Some(ty) = h.get("type").and_then(Value::as_str) else {
            return Err("item header without type");
        };
        let payload = match h.get("length") {
            Some(len) => {
                let len = len
                    .as_u64()
                    .and_then(|l| usize::try_from(l).ok())
                    .ok_or("invalid item length")?;
                let payload = rest.get(..len).ok_or("item length past the end")?;
                let after = &rest[len..];
                rest = after
                    .strip_prefix(b"\r\n")
                    .or_else(|| after.strip_prefix(b"\n"))
                    .unwrap_or(after);
                payload
            }
            None => {
                let (payload, after) = split_line(rest);
                rest = after;
                payload
            }
        };
        items.push(Item {
            ty: ty.to_owned(),
            payload,
        });
    }
    Ok(Envelope { header, items })
}

/// Up to the next `\n` (without it and without a trailing `\r`), and what follows.
fn split_line(b: &[u8]) -> (&[u8], &[u8]) {
    let (line, rest) = match b.iter().position(|&c| c == b'\n') {
        Some(i) => (&b[..i], &b[i + 1..]),
        None => (b, &b[b.len()..]),
    };
    (line.strip_suffix(b"\r").unwrap_or(line), rest)
}

/// Sentry's data category for rate limits and outcomes.
pub fn category(ty: &str) -> &'static str {
    match ty {
        "event" => "error",
        "transaction" => "transaction",
        "span" => "span",
        "log" => "log_item",
        "session" | "sessions" => "session",
        "attachment" => "attachment",
        "replay_event" | "replay_recording" | "replay_video" => "replay",
        "feedback" | "user_report" => "feedback",
        "check_in" => "monitor",
        "profile" => "profile",
        "profile_chunk" => "profile_chunk",
        "trace_metric" => "trace_metric",
        "client_report" => "internal",
        _ => "default",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! fixture {
        ($name:literal) => {
            include_bytes!(concat!("../../tests/fixtures/", $name))
        };
    }

    fn types<'a>(e: &'a Envelope) -> Vec<&'a str> {
        e.items.iter().map(|i| i.ty.as_str()).collect()
    }

    #[test]
    fn browser_sdk_envelopes() {
        let e = parse(fixture!("sentry-browser-event.envelope")).unwrap();
        assert_eq!(e.header["event_id"], "1808dddabd284e4caa58090f4b5edcb0");
        assert_eq!(types(&e), ["event"]);
        let event: Value = serde_json::from_slice(e.items[0].payload).unwrap();
        assert_eq!(event["exception"]["values"][0]["value"], "fixture error");

        let s = parse(fixture!("sentry-browser-session.envelope")).unwrap();
        assert_eq!(types(&s), ["session"]);
        let c = parse(fixture!("sentry-browser-client-report.envelope")).unwrap();
        assert!(c.header.is_empty());
        assert_eq!(types(&c), ["client_report"]);
    }

    #[test]
    fn length_and_newlines() {
        // With length (payload contains a newline), without length, trailing newline.
        let body = b"{}\n{\"type\":\"attachment\",\"length\":5}\na\nbcd\n{\"type\":\"event\"}\n{\"x\":1}\n";
        let e = parse(body).unwrap();
        assert_eq!(types(&e), ["attachment", "event"]);
        assert_eq!(e.items[0].payload, b"a\nbcd");
        assert_eq!(e.items[1].payload, b"{\"x\":1}");
        // No trailing newline after a length payload, and at the very end.
        let e = parse(b"{}\n{\"type\":\"attachment\",\"length\":2}\nab").unwrap();
        assert_eq!(e.items[0].payload, b"ab");
        // Empty payload with length 0.
        let e = parse(b"{}\n{\"type\":\"attachment\",\"length\":0}\n\n{\"type\":\"event\"}\n{}")
            .unwrap();
        assert_eq!(types(&e), ["attachment", "event"]);
        assert!(e.items[0].payload.is_empty());
    }

    #[test]
    fn crlf_is_tolerated() {
        let body = b"{\"event_id\":\"a\"}\r\n{\"type\":\"event\"}\r\n{\"x\":1}\r\n{\"type\":\"attachment\",\"length\":2}\r\nab\r\n";
        let e = parse(body).unwrap();
        assert_eq!(types(&e), ["event", "attachment"]);
        assert_eq!(e.items[0].payload, b"{\"x\":1}");
        assert_eq!(e.items[1].payload, b"ab");
    }

    #[test]
    fn unknown_items_are_kept_for_the_caller() {
        let e = parse(b"{}\n{\"type\":\"something_new\"}\n{}\n").unwrap();
        assert_eq!(types(&e), ["something_new"]);
        assert_eq!(category("something_new"), "default");
        assert_eq!(category("event"), "error");
        assert_eq!(category("client_report"), "internal");
    }

    #[test]
    fn rejects_broken_envelopes() {
        assert!(parse(b"").is_err());
        assert!(parse(b"not json\n").is_err());
        assert!(parse(b"[]\n").is_err());
        assert!(parse(b"{}\n{\"length\":2}\nab").is_err());
        assert!(parse(b"{}\n{\"type\":\"event\",\"length\":99}\nab").is_err());
        assert!(parse(b"{}\n{\"type\":\"event\",\"length\":-1}\nab").is_err());
        assert!(parse(b"{}\nnope\n").is_err());
        // Header only is a valid (empty) envelope.
        assert!(parse(b"{}").unwrap().items.is_empty());
    }
}
