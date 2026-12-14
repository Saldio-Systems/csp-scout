//! Error grouping v1 (ADR 0016), after the rules Sentry documents for its "newstyle" strategy.
//! Works on the normalised event (`event::normalize`), so symbolicated frames group by their
//! original file and function. No Sentry code is used.

use crate::enrich::{sha256, truncate};
use serde_json::Value;

pub const VERSION: i32 = 1;

/// The grouping hash: SDK `fingerprint` (with `{{ default }}` expanded), else the default.
pub fn hash(event: &Value) -> Vec<u8> {
    let default = default_components(event);
    let fingerprint: Vec<&str> = event["fingerprint"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let parts: Vec<String> = if fingerprint.is_empty() {
        default
    } else {
        fingerprint
            .iter()
            .flat_map(|f| {
                if matches!(f.trim(), "{{ default }}" | "{{default}}") {
                    default.clone()
                } else {
                    vec![format!("fp:{f}")]
                }
            })
            .collect()
    };
    let mut input = format!("error-v{VERSION}");
    for p in &parts {
        input.push('\0');
        input.push_str(p);
    }
    sha256(input.as_bytes())
}

/// What makes up the default hash, in Sentry's order: stack frames of the exception chain,
/// else exception type and parameterised value, else the parameterised message.
fn default_components(event: &Value) -> Vec<String> {
    let exceptions = exceptions(event);
    let frames: Vec<Vec<String>> = exceptions.iter().map(|e| frame_parts(e, true)).collect();
    // The app variant if any exception has in-app frames, else the system variant (all frames).
    let frames = if frames.iter().any(|f| !f.is_empty()) {
        frames
    } else {
        exceptions.iter().map(|e| frame_parts(e, false)).collect()
    };
    if frames.iter().any(|f| !f.is_empty()) {
        // The value is ignored when frames contribute: it often holds ids or user input.
        return exceptions
            .iter()
            .zip(frames)
            .flat_map(|(e, f)| std::iter::once(format!("type:{}", str(e, "type"))).chain(f))
            .collect();
    }
    if !exceptions.is_empty() {
        return exceptions
            .iter()
            .flat_map(|e| {
                [
                    format!("type:{}", str(e, "type")),
                    format!("value:{}", parameterize(str(e, "value"))),
                ]
            })
            .collect();
    }
    let message = event["message"].as_str().unwrap_or_default();
    vec![format!(
        "message:{}",
        parameterize(message.lines().next().unwrap_or_default())
    )]
}

fn exceptions(event: &Value) -> Vec<&Value> {
    event["exception"]["values"]
        .as_array()
        .map(|v| v.iter().collect())
        .unwrap_or_default()
}

fn str<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

/// Each frame as module or base file name, function and context line; never line or column.
fn frame_parts(exception: &Value, in_app_only: bool) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for f in exception["stacktrace"]["frames"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if in_app_only && f["in_app"] != Value::Bool(true) {
            continue;
        }
        let file = str(f, "filename");
        let abs = str(f, "abs_path");
        let function = str(f, "function");
        if [file, abs].iter().any(|p| is_native(p)) || function == "eval" {
            continue;
        }
        let place = match str(f, "module") {
            "" => base_name(if file.is_empty() { abs } else { file }),
            m => m.to_owned(),
        };
        let function = js_function(function);
        if place.is_empty() && function.is_empty() {
            continue;
        }
        let part = format!(
            "frame:{place}\0{function}\0{}",
            str(f, "context_line").trim()
        );
        // Recursion: repeated frames count once.
        if out.last() != Some(&part) {
            out.push(part);
        }
    }
    out
}

fn is_native(path: &str) -> bool {
    matches!(path, "<anonymous>" | "[native code]" | "native")
}

/// Lowercased base name; query and fragment never count.
fn base_name(path: &str) -> String {
    let path = path.split(['?', '#']).next().unwrap_or_default();
    path.rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// `Object.foo.bar` → `bar`, `async foo` → `foo`; anonymous names do not count.
fn js_function(name: &str) -> String {
    let name = name
        .trim()
        .trim_start_matches("async ")
        .trim_start_matches("new ");
    let last = name.rsplit('.').next().unwrap_or_default();
    match last {
        "<anonymous>" | "?" | "<unknown>" => String::new(),
        _ => last.to_owned(),
    }
}

/// Title shown everywhere (list, alerts, stream): `Type: parameterised value` of the primary
/// (last) exception, else the parameterised first message line.
pub fn title(event: &Value) -> String {
    let t = match exceptions(event).last() {
        Some(e) => match (str(e, "type"), parameterize(str(e, "value"))) {
            ("", v) => v,
            (t, v) if v.is_empty() => t.to_owned(),
            (t, v) => format!("{t}: {v}"),
        },
        None => parameterize(
            event["message"]
                .as_str()
                .unwrap_or_default()
                .lines()
                .next()
                .unwrap_or_default(),
        ),
    };
    let t = if t.trim().is_empty() {
        "<unlabeled event>".to_owned()
    } else {
        t
    };
    truncate(t.trim(), 200)
}

/// Where it happened: `file in function` of the last in-app frame, else the transaction.
pub fn culprit(event: &Value) -> String {
    let frame = exceptions(event).last().and_then(|e| {
        let frames = e["stacktrace"]["frames"].as_array()?;
        frames
            .iter()
            .rev()
            .find(|f| f["in_app"] == Value::Bool(true))
            .or(frames.last())
    });
    let c = match frame {
        Some(f) => {
            let file = match str(f, "module") {
                "" => str(f, "filename")
                    .split(['?', '#'])
                    .next()
                    .unwrap_or_default(),
                m => m,
            };
            match (file, str(f, "function")) {
                ("", func) => func.to_owned(),
                (file, "") => file.to_owned(),
                (file, func) => format!("{file} in {func}"),
            }
        }
        None => str(event, "transaction").to_owned(),
    };
    truncate(&c, 200)
}

/// Replaces values that differ per occurrence with placeholders: e-mails, URLs, UUIDs,
/// hex ids, IPs, numbers and dates. A hand-written scanner: no regex dependency.
pub fn parameterize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut token = String::new();
    let flush = |token: &mut String, out: &mut String| {
        if !token.is_empty() {
            out.push_str(&classify(token));
            token.clear();
        }
    };
    for c in s.chars() {
        // A URL keeps its query: `=` splits only outside URLs.
        let sep = "'\"()[]{},;<>`".contains(c) || (c == '=' && !token.contains("://"));
        if c.is_whitespace() || sep {
            flush(&mut token, &mut out);
            out.push(c);
        } else {
            token.push(c);
        }
    }
    flush(&mut token, &mut out);
    out
}

fn classify(token: &str) -> String {
    // Sentence punctuation stays outside the placeholder: "id 42." → "id <int>."
    let core = token.trim_end_matches(['.', ':', '!', '?']);
    let tail = &token[core.len()..];
    let placeholder = if core.is_empty() {
        None
    } else if core.contains("://") {
        Some("<url>")
    } else if is_email(core) {
        Some("<email>")
    } else if is_uuid(core) {
        Some("<uuid>")
    } else if is_ipv4(core) {
        Some("<ip>")
    } else if is_hex(core) {
        Some("<hex>")
    } else if is_numberish(core) {
        Some("<int>")
    } else {
        None
    };
    match placeholder {
        Some(p) => format!("{p}{tail}"),
        None => token.to_owned(),
    }
}

fn is_email(t: &str) -> bool {
    t.split_once('@')
        .is_some_and(|(user, host)| !user.is_empty() && host.contains('.') && !host.ends_with('.'))
}

fn is_uuid(t: &str) -> bool {
    let groups: Vec<&str> = t.split('-').collect();
    groups.iter().map(|g| g.len()).eq([8, 4, 4, 4, 12])
        && groups
            .iter()
            .all(|g| g.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn is_ipv4(t: &str) -> bool {
    let host = t.rsplit_once(':').map_or(t, |(h, port)| {
        if port.bytes().all(|b| b.is_ascii_digit()) {
            h
        } else {
            t
        }
    });
    host.parse::<std::net::Ipv4Addr>().is_ok()
}

/// `0x1f…`, or at least 8 hex digits with a digit among them (so plain words stay).
fn is_hex(t: &str) -> bool {
    let body = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    let all_hex = !body.is_empty() && body.bytes().all(|b| b.is_ascii_hexdigit());
    all_hex
        && (body.len() < t.len() || (body.len() >= 8 && body.bytes().any(|b| b.is_ascii_digit())))
}

/// Integers, decimals, versions, dates and times: digits with separators only.
fn is_numberish(t: &str) -> bool {
    let t = t.strip_prefix(['-', '+']).unwrap_or(t);
    t.bytes().next().is_some_and(|b| b.is_ascii_digit())
        && t.bytes()
            .all(|b| b.is_ascii_digit() || b".,:-+/_TZ".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn frame(file: &str, function: &str, line: u32, in_app: bool) -> Value {
        json!({ "filename": file, "abs_path": format!("https://shop.example.com/{file}?v=1"),
                "function": function, "lineno": line, "colno": 7, "in_app": in_app,
                "context_line": "  throw new Error(x)" })
    }

    fn error(ty: &str, value: &str, frames: Vec<Value>) -> Value {
        json!({ "exception": { "values": [
            { "type": ty, "value": value, "stacktrace": { "frames": frames } }
        ] } })
    }

    #[test]
    fn same_bug_on_other_lines_and_values_groups_together() {
        let a = error(
            "TypeError",
            "x is undefined (id 41)",
            vec![
                frame("vendor.js", "r", 1, false),
                frame("app/cart.js", "Cart.addItem", 10, true),
            ],
        );
        let b = error(
            "TypeError",
            "x is undefined (id 977)",
            vec![
                frame("vendor.js", "q", 9, false),
                frame("app/cart.js", "Cart.addItem", 99, true),
            ],
        );
        assert_eq!(hash(&a), hash(&b));
        // Another function is another bug.
        let c = error(
            "TypeError",
            "x is undefined (id 41)",
            vec![frame("app/cart.js", "Cart.remove", 10, true)],
        );
        assert_ne!(hash(&a), hash(&c));
        // Another type too.
        let d = error(
            "RangeError",
            "x is undefined (id 41)",
            vec![frame("app/cart.js", "Cart.addItem", 10, true)],
        );
        assert_ne!(hash(&a), hash(&d));
    }

    #[test]
    fn without_frames_the_parameterised_value_counts() {
        // The captured browser fixture: only anonymous and eval frames.
        let raw = std::fs::read("tests/fixtures/sentry-browser-event.envelope").unwrap();
        let env = super::super::envelope::parse(&raw).unwrap();
        let ev: Value = serde_json::from_slice(env.items[0].payload).unwrap();
        assert!(
            default_components(&ev)
                .iter()
                .all(|c| !c.starts_with("frame:"))
        );
        assert_eq!(
            default_components(&ev),
            ["type:Error", "value:fixture error"]
        );
        let a = error("Error", "order 12 failed for a@b.ch", vec![]);
        let b = error("Error", "order 13 failed for c@d.ch", vec![]);
        let c = error("Error", "payment failed", vec![]);
        assert_eq!(hash(&a), hash(&b));
        assert_ne!(hash(&a), hash(&c));
    }

    #[test]
    fn messages_and_fingerprints() {
        let a = json!({ "message": "User 42 logged in\nsecond line" });
        let b = json!({ "message": "User 7 logged in\nother" });
        assert_eq!(hash(&a), hash(&b));
        // A custom fingerprint replaces the default ...
        let mut x = error("E", "a", vec![frame("a.js", "f", 1, true)]);
        let mut y = error("F", "b", vec![frame("b.js", "g", 1, true)]);
        x["fingerprint"] = json!(["checkout"]);
        y["fingerprint"] = json!(["checkout"]);
        assert_eq!(hash(&x), hash(&y));
        // ... and {{ default }} keeps it as one part.
        x["fingerprint"] = json!(["{{ default }}", "eu"]);
        y["fingerprint"] = json!(["{{ default }}", "eu"]);
        assert_ne!(hash(&x), hash(&y));
        let plain = error("E", "a", vec![frame("a.js", "f", 1, true)]);
        assert_ne!(hash(&x), hash(&plain));
    }

    #[test]
    fn frame_normalisation() {
        // Base names, last function part, recursion collapsed, anonymous frames dropped.
        let a = error(
            "E",
            "",
            vec![
                frame("src/A.js", "Foo.bar", 1, true),
                frame("src/A.js", "Foo.bar", 2, true),
                frame("<anonymous>", "x", 3, true),
            ],
        );
        let b = error("E", "", vec![frame("other/dir/a.js", "bar", 5, true)]);
        assert_eq!(hash(&a), hash(&b));
        // No in-app frames: all frames count (system variant).
        let c = error("E", "v", vec![frame("lib.js", "f", 1, false)]);
        assert_eq!(
            default_components(&c),
            ["type:E", "frame:lib.js\0f\0throw new Error(x)"]
        );
        // This table pins v1: a change here means a new grouping version.
        assert_eq!(
            crate::ingest::hex(&hash(&b)),
            crate::ingest::hex(&sha256(
                "error-v1\0type:E\0frame:a.js\0bar\0throw new Error(x)".as_bytes()
            ))
        );
    }

    #[test]
    fn parameterisation() {
        for (input, want) in [
            ("order 42 failed", "order <int> failed"),
            ("id 42.", "id <int>."),
            ("mail a.b@c.ch now", "mail <email> now"),
            ("GET https://x.ch/a?b=1 404", "GET <url> <int>"),
            ("user 6f1e2d3c-1a2b-4c5d-8e9f-001122334455", "user <uuid>"),
            ("from 10.0.0.1:8080", "from <ip>"),
            ("hash deadbeef12 and 0xff", "hash <hex> and <hex>"),
            ("id=42 ok", "id=<int> ok"),
            ("at 2026-12-14T10:00:00Z", "at <int>"),
            ("reading 'x'", "reading 'x'"),
            (
                "Cannot read (reading 'length')",
                "Cannot read (reading 'length')",
            ),
            ("cafebabe", "cafebabe"),
        ] {
            assert_eq!(parameterize(input), want, "{input}");
        }
    }

    #[test]
    fn titles_and_culprits() {
        let e = error(
            "TypeError",
            "x of 42 at a@b.ch",
            vec![
                frame("app/cart.js?v=3", "addItem", 1, true),
                frame("vendor.js", "r", 2, false),
            ],
        );
        assert_eq!(title(&e), "TypeError: x of <int> at <email>");
        assert_eq!(culprit(&e), "app/cart.js in addItem");
        assert_eq!(title(&json!({ "message": "Boom 7" })), "Boom <int>");
        assert_eq!(title(&json!({})), "<unlabeled event>");
        assert_eq!(culprit(&json!({ "transaction": "/checkout" })), "/checkout");
    }
}
