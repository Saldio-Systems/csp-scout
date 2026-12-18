//! Pure helpers that turn raw report values into analysable dimensions.

use sha2::{Digest, Sha256};
use url::Url;

pub const MAX_URL: usize = 2048;

const EXTENSION_SCHEMES: &[&str] = &[
    "chrome-extension",
    "moz-extension",
    "safari-extension",
    "safari-web-extension",
    "ms-browser-extension",
    "edge-extension",
    "webkit-masked-url", // Safari hides extension URLs behind this scheme
];

/// Cuts `s` to at most `max` bytes on a char boundary.
pub fn truncate(s: &str, max: usize) -> String {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

pub struct CleanUrl {
    pub scheme: String,
    /// Host, with the port only when it is not the scheme default.
    pub host: String,
    pub path: String,
    /// The whole URL without credentials, fragment and (if asked) query.
    pub full: String,
}

/// Parses an absolute hierarchical URL and drops credentials, the fragment and optionally the query.
pub fn clean_url(raw: &str, strip_query: bool) -> Option<CleanUrl> {
    let mut u = Url::parse(raw.trim()).ok()?;
    if u.cannot_be_a_base() {
        return None;
    }
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.set_fragment(None);
    if strip_query {
        u.set_query(None);
    }
    let host = match (u.host_str(), u.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_owned(),
        _ => String::new(),
    };
    Some(CleanUrl {
        scheme: u.scheme().to_owned(),
        host: truncate(&host, 255),
        path: truncate(u.path(), MAX_URL),
        full: truncate(u.as_str(), MAX_URL),
    })
}

#[derive(Default, Debug, PartialEq)]
pub struct Utm {
    pub source: String,
    pub medium: String,
    pub campaign: String,
    pub term: String,
    pub content: String,
}

/// The `utm_*` values of a page URL, decoded and cut to 128 bytes; the first of a repeated key wins.
pub fn utm(raw: &str) -> Utm {
    let mut out = Utm::default();
    let Ok(u) = Url::parse(raw.trim()) else {
        return out;
    };
    for (k, v) in u.query_pairs() {
        let slot = match k.as_ref() {
            "utm_source" => &mut out.source,
            "utm_medium" => &mut out.medium,
            "utm_campaign" => &mut out.campaign,
            "utm_term" => &mut out.term,
            "utm_content" => &mut out.content,
            _ => continue,
        };
        if slot.is_empty() {
            *slot = truncate(v.trim(), 128);
        }
    }
    out
}

/// A URL as stored: cleaned when it parses, otherwise only cut to length.
pub fn clean_or_cut(raw: &str, strip_query: bool) -> String {
    clean_url(raw, strip_query).map_or_else(|| truncate(raw.trim(), MAX_URL), |u| u.full)
}

pub struct Blocked {
    pub kind: &'static str,
    pub host: String,
    pub uri: String,
}

/// Sorts `blocked-uri` / `blockedURL` into a category. `doc_scheme` detects mixed content.
pub fn classify_blocked(raw: &str, doc_scheme: &str, strip_query: bool) -> Blocked {
    let lower = raw.trim().to_ascii_lowercase();
    let keyword = match lower.as_str() {
        "" => Some("unknown"),
        "inline" => Some("inline"),
        "eval" => Some("eval"),
        "wasm-eval" => Some("wasm-eval"),
        "trusted-types-policy" => Some("trusted-types-policy"),
        "trusted-types-sink" => Some("trusted-types-sink"),
        "self" => Some("self"),
        _ => None,
    };
    let bare = |kind: &'static str| Blocked {
        kind,
        host: String::new(),
        uri: kind.to_owned(),
    };
    if let Some(kind) = keyword {
        return bare(kind);
    }
    // Firefox and Chrome send only the scheme ("data", "chrome-extension") for some sources.
    let scheme = lower.split(':').next().unwrap_or_default();
    match scheme {
        // The content of data: URIs is never stored.
        "data" => return bare("data"),
        "blob" => return bare("blob"),
        "filesystem" => return bare("filesystem"),
        "about" => return bare("about"),
        s if EXTENSION_SCHEMES.contains(&s) => {
            let u = clean_url(raw, strip_query);
            return Blocked {
                kind: "extension",
                host: u.as_ref().map(|u| u.host.clone()).unwrap_or_default(),
                uri: u.map_or_else(|| s.to_owned(), |u| u.full),
            };
        }
        _ => {}
    }
    match clean_url(raw, strip_query) {
        Some(u) if matches!(u.scheme.as_str(), "http" | "https" | "ws" | "wss") => {
            let mixed = doc_scheme == "https" && matches!(u.scheme.as_str(), "http" | "ws");
            Blocked {
                kind: if mixed { "mixed-content" } else { "host" },
                host: u.host,
                uri: u.full,
            }
        }
        _ => Blocked {
            kind: "other",
            host: String::new(),
            uri: truncate(scheme, 64),
        },
    }
}

/// Browser extensions, injected code and non-web documents: counted, hidden by default.
pub fn is_noise(blocked_kind: &str, source_file: &str, doc_scheme: &str) -> bool {
    let source = source_file.to_ascii_lowercase();
    blocked_kind == "extension"
        || EXTENSION_SCHEMES
            .iter()
            .any(|s| source.strip_prefix(s).is_some_and(|r| r.starts_with(':')))
        || !matches!(doc_scheme, "http" | "https")
}

pub fn browser(ua: &str) -> &'static str {
    let has = |p: &str| ua.contains(p);
    let lower = ua.to_ascii_lowercase();
    if ua.trim().is_empty() {
        "Unknown"
    } else if ["bot", "crawler", "spider", "headless"]
        .iter()
        .any(|p| lower.contains(p))
    {
        "Bot"
    } else if has("Edg/") || has("EdgA/") || has("EdgiOS/") {
        "Edge"
    } else if has("OPR/") || has("Opera") {
        "Opera"
    } else if has("SamsungBrowser/") {
        "Samsung Internet"
    } else if has("Firefox/") || has("FxiOS/") {
        "Firefox"
    } else if has("CriOS/") || has("Chrome/") || has("Chromium/") {
        "Chrome"
    } else if has("Safari/") {
        "Safari"
    } else {
        "Other"
    }
}

/// Major version of the detected browser, e.g. "131".
pub fn browser_version(ua: &str) -> String {
    let tokens: &[&str] = match browser(ua) {
        "Edge" => &["Edg/", "EdgA/", "EdgiOS/"],
        "Opera" => &["OPR/"],
        "Samsung Internet" => &["SamsungBrowser/"],
        "Firefox" => &["Firefox/", "FxiOS/"],
        "Chrome" => &["CriOS/", "Chrome/", "Chromium/"],
        "Safari" => &["Version/"],
        _ => &[],
    };
    tokens
        .iter()
        .find_map(|t| ua.split_once(t))
        .map(|(_, rest)| {
            rest.chars()
                .take_while(char::is_ascii_digit)
                .take(6)
                .collect()
        })
        .unwrap_or_default()
}

pub fn device(ua: &str) -> &'static str {
    let has = |p: &str| ua.contains(p);
    if ua.trim().is_empty() {
        "unknown"
    } else if browser(ua) == "Bot" {
        "bot"
    } else if has("iPad") || has("Tablet") || (has("Android") && !has("Mobile")) {
        "tablet"
    } else if has("Mobi") || has("iPhone") || has("iPod") {
        "mobile"
    } else {
        "desktop"
    }
}

/// First tag of Accept-Language ("de-CH,de;q=0.9" -> "de-CH").
pub fn language(accept_language: &str) -> String {
    let first = accept_language
        .split([',', ';'])
        .next()
        .unwrap_or_default()
        .trim();
    if first.len() <= 16
        && first
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        first.to_owned()
    } else {
        String::new()
    }
}

pub fn os(ua: &str) -> &'static str {
    let has = |p: &str| ua.contains(p);
    if ua.trim().is_empty() {
        "Unknown"
    } else if has("Windows") {
        "Windows"
    } else if has("iPhone") || has("iPad") || has("iPod") {
        "iOS"
    } else if has("Android") {
        "Android"
    } else if has("CrOS") {
        "ChromeOS"
    } else if has("Macintosh") || has("Mac OS X") {
        "macOS"
    } else if has("Linux") {
        "Linux"
    } else {
        "Other"
    }
}

pub fn sha256(data: &[u8]) -> Vec<u8> {
    Sha256::digest(data).to_vec()
}

/// Groups reports into issues. Parts are NUL-separated so ("ab", "c") != ("a", "bc").
pub fn fingerprint(project_id: i64, parts: &[&str]) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(project_id.to_le_bytes());
    for p in parts {
        h.update([0]);
        h.update(p.as_bytes());
    }
    h.finalize().to_vec()
}

/// Empty list: every host is allowed.
pub fn host_allowed(patterns: &[String], host: &str) -> bool {
    patterns.is_empty() || host_matches(patterns, host)
}

/// `example.com` matches only itself, `*.example.com` only its subdomains. Ports are ignored.
pub fn host_matches(patterns: &[String], host: &str) -> bool {
    let host = host.rsplit_once(':').map_or(host, |(h, _)| h);
    !host.is_empty()
        && patterns.iter().any(|p| match p.strip_prefix("*.") {
            Some(suffix) => host
                .strip_suffix(suffix)
                .is_some_and(|sub| sub.ends_with('.') && sub.len() > 1),
            None => p.eq_ignore_ascii_case(host),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_lose_credentials_fragment_and_query() {
        let u = clean_url("https://user:pw@shop.example.com:8443/a/b?token=1#x", true).unwrap();
        assert_eq!(u.host, "shop.example.com:8443");
        assert_eq!(u.path, "/a/b");
        assert_eq!(u.full, "https://shop.example.com:8443/a/b");
        let kept = clean_url("https://shop.example.com/a?x=1", false).unwrap();
        assert_eq!(kept.full, "https://shop.example.com/a?x=1");
        assert!(clean_url("inline", true).is_none());
    }

    #[test]
    fn utm_values_from_page_urls() {
        let all = utm(
            "https://shop.example.com/a?utm_source=news&utm_medium=email&utm_campaign=winter&utm_term=csp&utm_content=top&session=s3cret",
        );
        assert_eq!(
            all,
            Utm {
                source: "news".into(),
                medium: "email".into(),
                campaign: "winter".into(),
                term: "csp".into(),
                content: "top".into(),
            }
        );
        let partial = utm("https://shop.example.com/?utm_campaign=brand&x=1");
        assert_eq!(
            (partial.campaign.as_str(), partial.source.as_str()),
            ("brand", "")
        );
        assert_eq!(utm("https://shop.example.com/a?x=1"), Utm::default());
        assert_eq!(utm("not a url"), Utm::default());
        let encoded =
            utm("https://a.example/?utm_campaign=Winter%20Sale%20%C3%A4&utm_term=csp+scout");
        assert_eq!(
            (encoded.campaign.as_str(), encoded.term.as_str()),
            ("Winter Sale ä", "csp scout")
        );
        let repeated = utm("https://a.example/?utm_source=first&utm_source=second&utm_medium=");
        assert_eq!(
            (repeated.source.as_str(), repeated.medium.as_str()),
            ("first", "")
        );
        let long = utm(&format!(
            "https://a.example/?utm_content={}",
            "é".repeat(100)
        ));
        assert_eq!(long.content.len(), 128);
    }

    #[test]
    fn blocked_categories() {
        let k = |raw: &str| classify_blocked(raw, "https", true).kind;
        assert_eq!(k("inline"), "inline");
        assert_eq!(k("EVAL"), "eval");
        assert_eq!(k("wasm-eval"), "wasm-eval");
        assert_eq!(k("trusted-types-sink"), "trusted-types-sink");
        assert_eq!(k("data"), "data");
        assert_eq!(k("data:image/png;base64,AAAA"), "data");
        assert_eq!(k("blob"), "blob");
        assert_eq!(k("chrome-extension"), "extension");
        assert_eq!(k("http://img.example.org/p.gif"), "mixed-content");
        assert_eq!(k("wss://live.example.org/socket"), "host");
        assert_eq!(k(""), "unknown");
        assert_eq!(k("android-webview-video-poster"), "other");

        let b = classify_blocked("https://evil.example.net/s.js?v=3", "https", true);
        assert_eq!(
            (b.host.as_str(), b.uri.as_str()),
            ("evil.example.net", "https://evil.example.net/s.js")
        );
        assert_eq!(
            classify_blocked("data:text/html,<script>", "https", true).uri,
            "data"
        );
        let ext = classify_blocked("chrome-extension://abcdef/inject.js", "https", true);
        assert_eq!((ext.kind, ext.host.as_str()), ("extension", "abcdef"));
    }

    #[test]
    fn noise() {
        assert!(is_noise("extension", "", "https"));
        assert!(is_noise(
            "inline",
            "moz-extension://1234/content.js",
            "https"
        ));
        assert!(is_noise("inline", "", "file"));
        assert!(!is_noise(
            "host",
            "https://shop.example.com/app.js",
            "https"
        ));
    }

    #[test]
    fn user_agents() {
        let cases = [
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
                "Chrome",
                "Windows",
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0",
                "Edge",
                "Windows",
            ),
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15",
                "Safari",
                "macOS",
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1",
                "Safari",
                "iOS",
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/131.0 Mobile/15E148 Safari/604.1",
                "Chrome",
                "iOS",
            ),
            (
                "Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0",
                "Firefox",
                "Linux",
            ),
            (
                "Mozilla/5.0 (Linux; Android 14; SM-S918B) AppleWebKit/537.36 (KHTML, like Gecko) SamsungBrowser/26.0 Chrome/122.0 Mobile Safari/537.36",
                "Samsung Internet",
                "Android",
            ),
            (
                "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)",
                "Bot",
                "Other",
            ),
            ("", "Unknown", "Unknown"),
        ];
        for (ua, b, o) in cases {
            assert_eq!((browser(ua), os(ua)), (b, o), "{ua}");
        }
        let (chrome, iphone, ipad) = (
            cases[0].0,
            cases[3].0,
            "Mozilla/5.0 (iPad; CPU OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1",
        );
        assert_eq!(
            (browser_version(chrome), device(chrome)),
            ("131".to_owned(), "desktop")
        );
        assert_eq!(
            (browser_version(iphone), device(iphone)),
            ("18".to_owned(), "mobile")
        );
        assert_eq!(device(ipad), "tablet");
        assert_eq!(device(cases[7].0), "bot");
        assert_eq!(browser_version(cases[1].0), "131"); // Edge, not the Chrome token
        assert_eq!(language("de-CH,de;q=0.9,en;q=0.8"), "de-CH");
        assert_eq!(language("<script>"), "");
    }

    #[test]
    fn fingerprint_is_stable_and_unambiguous() {
        let a = fingerprint(1, &["script-src-elem", "host", "evil.example.net"]);
        assert_eq!(
            a,
            fingerprint(1, &["script-src-elem", "host", "evil.example.net"])
        );
        assert_ne!(
            a,
            fingerprint(2, &["script-src-elem", "host", "evil.example.net"])
        );
        assert_ne!(fingerprint(1, &["ab", "c"]), fingerprint(1, &["a", "bc"]));
        // Pinned: changing the formula would split every existing issue.
        let hex: String = a.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "fef88eeb15d86ae578cd9b1b0c662ee96c84d781419afc89182deae2c7d6e1ef"
        );
    }

    #[test]
    fn allowed_hosts() {
        let p = vec!["shop.example.com".to_owned(), "*.example.org".to_owned()];
        assert!(host_allowed(&[], "anything"));
        assert!(host_allowed(&p, "shop.example.com"));
        assert!(host_allowed(&p, "shop.example.com:8443"));
        assert!(host_allowed(&p, "a.example.org"));
        assert!(!host_allowed(&p, "example.org"));
        assert!(!host_allowed(&p, "evilexample.org"));
        assert!(!host_allowed(&p, "other.example.com"));
        assert!(!host_matches(&[], "a.example.org"));
        assert!(host_matches(&p, "x.example.org"));
    }

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("äöü", 3), "ä");
        assert_eq!(truncate("abc", 10), "abc");
    }
}
