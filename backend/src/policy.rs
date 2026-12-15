//! Stored CSP policies (#12): parse, lint for weaknesses, diff. Pure functions; the API runs
//! them on every read, nothing is stored.

use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// One policy: directive name (lower case) -> its sources. The first of a repeated directive wins,
/// as in browsers.
pub type Policy = BTreeMap<String, Vec<String>>;

/// Nonces change on every response: all of them are the same source to us.
const NONCE: &str = "'nonce-…'";

/// A header value can hold several policies, separated by commas. Unknown directives are kept.
pub fn parse(text: &str) -> Vec<Policy> {
    text.split(',')
        .map(|p| {
            let mut out = Policy::new();
            for d in p.split(';') {
                let mut tokens = d.split_ascii_whitespace();
                if let Some(name) = tokens.next() {
                    out.entry(name.to_ascii_lowercase())
                        .or_insert_with(|| tokens.map(source).collect());
                }
            }
            out
        })
        .filter(|p| !p.is_empty())
        .collect()
}

/// `text` with every nonce source replaced by `'nonce-…'` and everything else kept byte for
/// byte, so all responses of a policy store as one row (#62). Tokens split as in [`parse`].
pub fn mask_nonces(text: &str) -> String {
    let delim = |c: char| c.is_ascii_whitespace() || c == ';' || c == ',';
    text.split_inclusive(delim)
        .map(|piece| {
            let token = piece.trim_end_matches(delim);
            if token
                .get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case("'nonce-"))
            {
                std::borrow::Cow::Owned(format!("{NONCE}{}", &piece[token.len()..]))
            } else {
                piece.into()
            }
        })
        .collect()
}

/// Keywords, schemes and hosts compare case-insensitively, hash values do not.
fn source(t: &str) -> String {
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("'nonce-") {
        NONCE.to_owned()
    } else if lower.starts_with("'sha") {
        let (prefix, value) = t.split_at(t.find('-').map_or(0, |i| i + 1));
        format!("{}{value}", prefix.to_ascii_lowercase())
    } else {
        lower
    }
}

/// The same text for policies that differ only in nonce, case, order or spacing.
pub fn canonical(policies: &[Policy]) -> String {
    let one = |p: &Policy| {
        p.iter()
            .map(|(name, sources)| {
                [name.as_str()]
                    .into_iter()
                    .chain(sources.iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join("; ")
    };
    policies.iter().map(one).collect::<Vec<_>>().join(", ")
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    High,
    Medium,
    Low,
    Info,
}

/// A weakness of a policy. Field order sorts by severity first.
#[derive(Serialize, Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    pub severity: Severity,
    pub rule: &'static str,
    /// The directive that decides, e.g. `default-src` when `script-src` is missing.
    pub directive: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// Sources that allow scripts or plugins from almost anywhere.
const BROAD: &[&str] = &["*", "http:", "https:", "data:", "blob:"];

/// shortcut: a small list of hosts with known script gadgets (old AngularJS, JSONP, any npm
/// package); grow it from Google's CSP Evaluator lists when users ask for more.
const BYPASS_HOSTS: &[&str] = &[
    "ajax.googleapis.com",
    "cdnjs.cloudflare.com",
    "cdn.jsdelivr.net",
    "unpkg.com",
    "code.angularjs.org",
    "www.google.com",
    "accounts.google.com",
];

/// True when the host source (`https://cdn.example.com/x`, `*.example.com`) covers a bypass host.
fn allows_bypass(source: &str) -> bool {
    let rest = source.split_once("://").map_or(source, |(_, r)| r);
    let host = rest.split(['/', ':']).next().unwrap_or_default();
    BYPASS_HOSTS.iter().any(|b| {
        host == *b
            || host
                .strip_prefix("*.")
                .is_some_and(|d| b.strip_suffix(d).is_some_and(|x| x.ends_with('.')))
    })
}

/// The directive in force for `name`: itself, else `default-src`.
fn effective<'a>(p: &'a Policy, name: &str) -> Option<(&'a str, &'a [String])> {
    [name, "default-src"]
        .into_iter()
        .find_map(|n| p.get_key_value(n))
        .map(|(n, s)| (n.as_str(), s.as_slice()))
}

fn lint_one(p: &Policy) -> Vec<Finding> {
    use Severity::*;
    let mut out = vec![];
    let mut add = |severity, rule, directive: &str, source: Option<&str>| {
        out.push(Finding {
            severity,
            rule,
            directive: directive.to_owned(),
            source: source.map(str::to_owned),
        })
    };
    let broad = |sources: &[String]| -> Vec<String> {
        sources
            .iter()
            .filter(|s| BROAD.contains(&s.as_str()))
            .cloned()
            .collect()
    };

    match effective(p, "script-src") {
        None => add(High, "missing-script-src", "script-src", None),
        Some((dir, sources)) => {
            let has = |s: &str| sources.iter().any(|x| x == s);
            let nonce_or_hash = sources.iter().any(|s| s == NONCE || s.starts_with("'sha"));
            // Browsers ignore host and scheme sources next to 'strict-dynamic', and
            // 'unsafe-inline' next to a nonce, hash or 'strict-dynamic'.
            let strict = has("'strict-dynamic'");
            if has("'unsafe-inline'") && !nonce_or_hash && !strict {
                add(High, "unsafe-inline", dir, Some("'unsafe-inline'"));
            }
            if has("'unsafe-eval'") {
                add(Medium, "unsafe-eval", dir, Some("'unsafe-eval'"));
            }
            if !strict {
                for s in broad(sources) {
                    add(High, "broad-source", dir, Some(&s));
                }
                for s in sources.iter().filter(|s| allows_bypass(s)) {
                    add(High, "bypass-host", dir, Some(s));
                }
            }
            if !has("'report-sample'") && !has("'none'") {
                add(Low, "no-report-sample", dir, None);
            }
        }
    }
    match effective(p, "object-src") {
        None => add(High, "missing-object-src", "object-src", None),
        Some((dir, sources)) => {
            for s in broad(sources) {
                add(High, "broad-source", dir, Some(&s));
            }
        }
    }
    // base-uri and frame-ancestors do not fall back to default-src.
    if !p.contains_key("base-uri") {
        add(Medium, "missing-base-uri", "base-uri", None);
    }
    if !p.contains_key("default-src") {
        add(Medium, "missing-default-src", "default-src", None);
    }
    if !p.contains_key("frame-ancestors") {
        add(Low, "missing-frame-ancestors", "frame-ancestors", None);
    }
    if !p
        .get("require-trusted-types-for")
        .is_some_and(|s| s.iter().any(|x| x == "'script'"))
    {
        add(Info, "no-trusted-types", "require-trusted-types-for", None);
    }
    out.sort();
    out.dedup();
    out
}

/// Findings of a header, most severe first. A browser enforces every policy in it, so a
/// weakness counts only when each policy has it.
pub fn lint(policies: &[Policy]) -> Vec<Finding> {
    let mut each = policies.iter().map(lint_one);
    let first = each.next().unwrap_or_default();
    each.fold(first, |acc, next| {
        acc.into_iter()
            .filter(|f| {
                next.iter()
                    .any(|n| n.rule == f.rule && n.source == f.source)
            })
            .collect()
    })
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Change {
    pub directive: String,
    /// added, removed or changed
    pub status: &'static str,
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

/// Directives and sources that `new` adds to or removes from `old`.
pub fn diff(old: &[Policy], new: &[Policy]) -> Vec<Change> {
    // shortcut: several policies in one header are compared by position; fine while sites keep
    // their header order.
    let flat = |ps: &[Policy]| -> BTreeMap<String, BTreeSet<String>> {
        ps.iter()
            .enumerate()
            .flat_map(|(i, p)| {
                p.iter().map(move |(name, s)| {
                    let key = if i == 0 {
                        name.clone()
                    } else {
                        format!("{name} #{}", i + 1)
                    };
                    (key, s.iter().cloned().collect())
                })
            })
            .collect()
    };
    let (a, b) = (flat(old), flat(new));
    let names: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    names
        .into_iter()
        .filter_map(|name| {
            let status = match (a.get(name), b.get(name)) {
                (None, Some(_)) => "added",
                (Some(_), None) => "removed",
                (Some(x), Some(y)) if x != y => "changed",
                _ => return None,
            };
            let empty = BTreeSet::new();
            let (x, y) = (a.get(name).unwrap_or(&empty), b.get(name).unwrap_or(&empty));
            Some(Change {
                directive: name.clone(),
                status,
                added: y.difference(x).cloned().collect(),
                removed: x.difference(y).cloned().collect(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A policy with none of the findings, to add one weakness at a time.
    const STRONG: &str = "default-src 'self'; script-src 'nonce-r4nd0m' 'strict-dynamic' 'report-sample'; \
        object-src 'none'; base-uri 'none'; frame-ancestors 'self'; require-trusted-types-for 'script'";

    fn rules(text: &str) -> Vec<(&'static str, Option<String>)> {
        lint(&parse(text))
            .into_iter()
            .map(|f| (f.rule, f.source))
            .collect()
    }

    fn only(text: &str, rule: &str) {
        let got = rules(text);
        assert!(
            got.len() == 1 && got[0].0 == rule,
            "{text}: want only {rule}, got {got:?}"
        );
    }

    #[test]
    fn parses_multiple_policies_case_and_quoting() {
        let ps = parse(
            "Script-Src 'SELF' 'Nonce-AbC' 'sha256-AbC=' Https://CDN.Example.com; SCRIPT-SRC *;;  , img-src none ; x-unknown a b",
        );
        assert_eq!(ps.len(), 2);
        assert_eq!(
            ps[0]["script-src"],
            ["'self'", NONCE, "'sha256-AbC='", "https://cdn.example.com"],
            "keywords and hosts lower case, hash value kept, first directive wins"
        );
        assert_eq!(ps[0].len(), 1);
        assert_eq!(
            ps[1]["img-src"],
            ["none"],
            "unquoted none is a host, not 'none'"
        );
        assert_eq!(
            ps[1]["x-unknown"],
            ["a", "b"],
            "unknown directives are kept"
        );
        assert!(parse(" ; , ").is_empty());
    }

    #[test]
    fn canonical_ignores_nonce_order_and_case() {
        let a = canonical(&parse("script-src 'nonce-a' 'self'; default-src 'none'"));
        let b = canonical(&parse("DEFAULT-SRC 'none';script-src  'nonce-b' 'SELF'"));
        assert_eq!(a, b);
        assert_eq!(a, "default-src 'none'; script-src 'nonce-…' 'self'");
    }

    #[test]
    fn mask_nonces_keeps_everything_but_the_nonce_value() {
        assert_eq!(
            mask_nonces("script-src 'nonce-r4nd0m' 'SELF';\tstyle-src 'Nonce-x',img-src 'nonce-y'"),
            "script-src 'nonce-…' 'SELF';\tstyle-src 'nonce-…',img-src 'nonce-…'"
        );
        // Without a nonce the text, and so its stored hash, is unchanged.
        let plain = "Default-Src  'self'; script-src 'sha256-AbC=' https://x.example ;";
        assert_eq!(mask_nonces(plain), plain);
        for text in [
            STRONG,
            "script-src 'nonce-a';script-src 'nonce-b', x 'nonce-",
            "ä 'nonce-ö'",
        ] {
            let masked = mask_nonces(text);
            assert_eq!(mask_nonces(&masked), masked, "idempotent");
            assert_eq!(canonical(&parse(&masked)), canonical(&parse(text)));
        }
    }

    #[test]
    fn strong_policy_has_no_findings() {
        assert_eq!(rules(STRONG), []);
    }

    #[test]
    fn unsafe_inline_counts_only_without_nonce_hash_or_strict_dynamic() {
        let base = "default-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; require-trusted-types-for 'script';";
        only(
            &format!("{base} script-src 'self' 'unsafe-inline' 'report-sample'"),
            "unsafe-inline",
        );
        for ok in ["'nonce-x'", "'sha256-abc'", "'strict-dynamic'"] {
            assert_eq!(
                rules(&format!(
                    "{base} script-src 'unsafe-inline' 'report-sample' {ok}"
                )),
                []
            );
        }
        // Without script-src, default-src decides.
        let f = lint(&parse("default-src 'self' 'unsafe-inline'"));
        assert!(
            f.iter()
                .any(|f| f.rule == "unsafe-inline" && f.directive == "default-src")
        );
    }

    #[test]
    fn unsafe_eval_counts_even_with_a_nonce() {
        only(
            &STRONG.replace("'strict-dynamic'", "'strict-dynamic' 'unsafe-eval'"),
            "unsafe-eval",
        );
    }

    #[test]
    fn broad_sources_in_script_and_object_src() {
        for s in BROAD {
            let got = rules(&STRONG.replace("'nonce-r4nd0m' 'strict-dynamic'", s));
            assert_eq!(got, [("broad-source", Some(s.to_string()))], "{s}");
            only(
                &STRONG.replace("object-src 'none'", &format!("object-src {s}")),
                "broad-source",
            );
        }
        // 'strict-dynamic' makes browsers ignore host and scheme sources in script-src.
        assert_eq!(
            rules(&STRONG.replace("'strict-dynamic'", "'strict-dynamic' https:")),
            []
        );
    }

    #[test]
    fn missing_directives() {
        let without = |d: &str| STRONG.replace(d, "");
        only(&without("base-uri 'none';"), "missing-base-uri");
        only(
            &without("frame-ancestors 'self';"),
            "missing-frame-ancestors",
        );
        only(&without("default-src 'self';"), "missing-default-src");
        only(
            &without("; require-trusted-types-for 'script'"),
            "no-trusted-types",
        );
        // object-src and script-src fall back to default-src; without both they are missing.
        let got = rules(&without("default-src 'self';").replace("object-src 'none';", ""));
        assert_eq!(
            got.iter().map(|r| r.0).collect::<Vec<_>>(),
            ["missing-object-src", "missing-default-src"]
        );
        let got = rules(
            "object-src 'none'; base-uri 'none'; frame-ancestors 'none'; require-trusted-types-for 'script'",
        );
        assert_eq!(
            got.iter().map(|r| r.0).collect::<Vec<_>>(),
            ["missing-script-src", "missing-default-src"]
        );
    }

    #[test]
    fn report_sample() {
        only(&STRONG.replace(" 'report-sample'", ""), "no-report-sample");
        assert_eq!(
            rules(&STRONG.replace("'nonce-r4nd0m' 'strict-dynamic' 'report-sample'", "'none'")),
            []
        );
    }

    #[test]
    fn bypass_hosts() {
        for host in [
            "https://ajax.googleapis.com",
            "ajax.googleapis.com/ajax/libs/",
            "*.googleapis.com",
            "https://*.google.com:443",
            "unpkg.com",
        ] {
            let text = STRONG.replace("'nonce-r4nd0m' 'strict-dynamic'", &format!("'self' {host}"));
            assert_eq!(
                rules(&text),
                [("bypass-host", Some(host.to_string()))],
                "{host}"
            );
        }
        for host in [
            "https://cdn.example.com",
            "*.apis.com",
            "googleapis.com",
            "notunpkg.com",
        ] {
            assert!(!allows_bypass(host), "{host}");
        }
        assert_eq!(
            rules(&STRONG.replace("'strict-dynamic'", "'strict-dynamic' unpkg.com")),
            []
        );
    }

    #[test]
    fn several_policies_count_only_shared_weaknesses() {
        assert_eq!(
            rules(&format!("{STRONG}, script-src * 'unsafe-inline'")),
            []
        );
        let got = lint(&parse(
            "script-src 'unsafe-inline', default-src 'unsafe-inline' 'unsafe-eval'",
        ));
        let names: Vec<_> = got.iter().map(|f| f.rule).collect();
        assert!(
            names.contains(&"unsafe-inline") && !names.contains(&"unsafe-eval"),
            "{names:?}"
        );
        assert_eq!(got[0].severity, Severity::High, "most severe first");
    }

    #[test]
    fn diff_lists_added_removed_and_changed_directives() {
        let old = parse(
            "default-src 'self'; script-src 'self' 'nonce-a' https://a.example; frame-src 'none'",
        );
        let new = parse(
            "default-src 'self'; script-src 'self' 'nonce-b' https://b.example; upgrade-insecure-requests, img-src *",
        );
        let change = |directive: &str, status, added: &[&str], removed: &[&str]| Change {
            directive: directive.into(),
            status,
            added: added.iter().map(|s| s.to_string()).collect(),
            removed: removed.iter().map(|s| s.to_string()).collect(),
        };
        assert_eq!(
            diff(&old, &new),
            [
                change("frame-src", "removed", &[], &["'none'"]),
                change("img-src #2", "added", &["*"], &[]),
                change(
                    "script-src",
                    "changed",
                    &["https://b.example"],
                    &["https://a.example"]
                ),
                change("upgrade-insecure-requests", "added", &[], &[]),
            ]
        );
        assert_eq!(diff(&old, &old), []);
    }
}
