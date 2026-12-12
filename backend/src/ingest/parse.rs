//! Reads both report formats into one shape:
//! - `report-uri` (CSP Level 2): `{"csp-report": {"document-uri": ...}}`, kebab-case keys
//! - Reporting API (`report-to`): `[{"type": "csp-violation", "body": {"documentURL": ...}}]`

use serde_json::{Map, Value};

/// More reports in one request than this are ignored (browsers batch far fewer).
pub const MAX_REPORTS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    CspReport,
    ReportsApi,
}

impl Format {
    pub fn as_str(self) -> &'static str {
        match self {
            Format::CspReport => "csp-report",
            Format::ReportsApi => "reports-api",
        }
    }
}

#[derive(Debug)]
pub struct RawReport {
    pub format: Format,
    pub document_uri: String,
    pub referrer: String,
    pub blocked_uri: String,
    /// `effective-directive`, else `violated-directive` (older Safari sends the whole directive).
    pub directive: String,
    pub policy: String,
    pub disposition: String,
    pub source_file: String,
    pub line: Option<i32>,
    pub column: Option<i32>,
    pub sample: String,
    pub status_code: Option<i32>,
    /// Only the Reporting API carries it; legacy reports use the request header.
    pub user_agent: Option<String>,
    /// Reporting API `age`: milliseconds between the violation and the upload.
    pub age_ms: Option<i64>,
    pub body: Map<String, Value>,
}

pub fn parse(body: &[u8]) -> Result<Vec<RawReport>, &'static str> {
    // PostgreSQL text and jsonb cannot hold NUL; refuse instead of failing the whole batch later.
    if body.windows(6).any(|w| w.eq_ignore_ascii_case(b"\\u0000")) {
        return Err("NUL characters are not supported");
    }
    match serde_json::from_slice(body).map_err(|_| "body is not JSON")? {
        Value::Object(mut o) => match o.remove("csp-report") {
            Some(Value::Object(r)) => Ok(vec![from_body(Format::CspReport, r, None, None)]),
            // A single Reporting API object; other report types are valid but ignored.
            _ if o.contains_key("type") => Ok(api_item(o).into_iter().collect()),
            _ => Err("unknown report format"),
        },
        Value::Array(items) => Ok(items
            .into_iter()
            .take(MAX_REPORTS)
            .filter_map(|i| match i {
                Value::Object(o) => api_item(o),
                _ => None,
            })
            .collect()),
        _ => Err("unknown report format"),
    }
}

fn api_item(mut o: Map<String, Value>) -> Option<RawReport> {
    if o.get("type").and_then(Value::as_str) != Some("csp-violation") {
        return None;
    }
    let Some(Value::Object(body)) = o.remove("body") else {
        return None;
    };
    let text = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_owned);
    let mut r = from_body(Format::ReportsApi, body, text("user_agent"), text("url"));
    r.age_ms = o.get("age").and_then(Value::as_i64).filter(|a| *a >= 0);
    Some(r)
}

fn from_body(
    format: Format,
    body: Map<String, Value>,
    user_agent: Option<String>,
    url: Option<String>,
) -> RawReport {
    let s = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| body.get(*k).and_then(text))
            .unwrap_or_default()
    };
    let n = |keys: &[&str]| keys.iter().find_map(|k| body.get(*k).and_then(int));

    let mut document_uri = s(&["document-uri", "documentURL", "document-url"]);
    if document_uri.is_empty() {
        document_uri = url.unwrap_or_default();
    }
    let mut directive = s(&["effective-directive", "effectiveDirective"]);
    if directive.is_empty() {
        directive = s(&["violated-directive", "violatedDirective"]);
    }
    let referrer = s(&["referrer"]);
    let blocked_uri = s(&["blocked-uri", "blockedURL", "blocked-url"]);
    let policy = s(&["original-policy", "originalPolicy"]);
    let disposition = s(&["disposition"]);
    let source_file = s(&["source-file", "sourceFile"]);
    let sample = s(&["script-sample", "sample"]);
    let line = n(&["line-number", "lineNumber"]);
    let column = n(&["column-number", "columnNumber"]);
    let status_code = n(&["status-code", "statusCode"]);

    RawReport {
        format,
        document_uri,
        referrer,
        blocked_uri,
        directive,
        policy,
        disposition,
        source_file,
        line,
        column,
        sample,
        status_code,
        user_agent,
        age_ms: None,
        body,
    }
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Browsers send numbers as numbers or, in older versions, as strings.
fn int(v: &Value) -> Option<i32> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .and_then(|i| i32::try_from(i).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! fixture {
        ($name:literal) => {
            include_bytes!(concat!("../../tests/fixtures/", $name))
        };
    }

    #[test]
    fn legacy_chrome() {
        let r = &parse(fixture!("chrome-legacy-host.json")).unwrap()[0];
        assert_eq!(r.format, Format::CspReport);
        assert_eq!(r.directive, "script-src-elem");
        assert_eq!(r.blocked_uri, "https://evil.example.net/skimmer.js?v=3");
        assert_eq!(r.status_code, Some(200));
        assert!(r.policy.starts_with("default-src"));
        assert!(r.user_agent.is_none());
    }

    #[test]
    fn legacy_safari_without_effective_directive_and_string_numbers() {
        let r = &parse(fixture!("safari-legacy.json")).unwrap()[0];
        assert_eq!(r.directive, "script-src 'self' https://cdn.example.com");
        assert_eq!((r.line, r.column), (Some(3), Some(15)));
        assert_eq!(r.disposition, "");
    }

    #[test]
    fn reporting_api_batch_skips_other_types() {
        let rs = parse(fixture!("chrome-reports-api.json")).unwrap();
        assert_eq!(rs.len(), 2);
        assert_eq!(rs[0].format, Format::ReportsApi);
        assert_eq!(rs[0].blocked_uri, "inline");
        assert_eq!(rs[0].line, Some(121));
        assert_eq!(rs[0].sample, "console.log(\"lo");
        assert!(rs[0].user_agent.as_deref().unwrap().contains("Chrome/131"));
        assert_eq!(rs[1].disposition, "report");
        assert_eq!((rs[0].age_ms, rs[1].age_ms), (Some(120), Some(3)));
    }

    #[test]
    fn single_reporting_api_object_and_document_url_fallback() {
        let one = br#"{"type":"csp-violation","url":"https://a.example/x","body":{"blockedURL":"eval","effectiveDirective":"script-src"}}"#;
        let rs = parse(one).unwrap();
        assert_eq!(rs[0].document_uri, "https://a.example/x");
        let other = br#"{"type":"deprecation","body":{}}"#;
        assert!(parse(other).unwrap().is_empty());
    }

    #[test]
    fn rejects_garbage_and_caps_batches() {
        assert!(parse(b"not json").is_err());
        assert!(parse(b"{\"foo\":1}").is_err());
        assert!(parse(b"42").is_err());
        assert!(parse(br#"{"csp-report":{"blocked-uri":"a\u0000b"}}"#).is_err());
        let item = r#"{"type":"csp-violation","body":{"blockedURL":"inline"}}"#;
        let many = format!("[{}]", vec![item; MAX_REPORTS + 50].join(","));
        assert_eq!(parse(many.as_bytes()).unwrap().len(), MAX_REPORTS);
    }
}
