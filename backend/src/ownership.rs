//! Ownership rules (ADR 0032): the last rule that matches an issue names the user it is assigned
//! to. Rules are the project's own lines (`path:src/pay/* anna`) after a pasted CODEOWNERS file.
//! The alert dispatcher calls `assign` for issues that are new, came back or escalated.

use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

pub const MAX_RULES: usize = 2000;
const MAX_PATTERN: usize = 500;
/// File names and modules looked at per issue.
const MAX_VALUES: usize = 200;
/// Per project and dispatcher tick. The dispatcher sends everyone's alerts, so one project's rules
/// must not hold it up; issues not reached in time stay unassigned.
const BUDGET: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq)]
enum Field {
    Path,
    Module,
    Url,
    Tag(String),
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Token {
    Char(char),
    /// One character; in CODEOWNERS not a slash.
    One {
        slash: bool,
    },
    /// Any number of characters; in CODEOWNERS a `*` stops at a slash.
    Many {
        slash: bool,
    },
    /// `**/`: any number of whole folders. `InDirs` is the state inside a folder name.
    Dirs,
    InDirs,
}

/// What may follow a match.
#[derive(Debug, PartialEq, Clone, Copy)]
enum End {
    Exact,
    /// The end or a slash: a folder owns everything in it.
    Within,
    /// Only a slash: `docs/` is a folder, not a file.
    Folder,
}

#[derive(Debug, PartialEq)]
pub struct Rule {
    field: Field,
    tokens: Vec<Token>,
    /// Longest plain text of the pattern: a value without it cannot match.
    literal: String,
    end: End,
    fold: bool,
    /// Names as written; empty in CODEOWNERS means "nobody".
    owners: Vec<String>,
}

impl Rule {
    fn new(field: Field, tokens: Vec<Token>, end: End, fold: bool, owners: Vec<String>) -> Rule {
        let literal = tokens
            .split(|t| !matches!(t, Token::Char(_)))
            .max_by_key(|run| run.len())
            .into_iter()
            .flatten()
            .filter_map(|t| match t {
                Token::Char(c) => Some(*c),
                _ => None,
            })
            .collect();
        Rule {
            field,
            tokens,
            literal,
            end,
            fold,
            owners,
        }
    }

    fn matches(&self, s: &Subject) -> bool {
        let one = |v: &str| self.matches_text(v);
        match &self.field {
            Field::Path => s.paths.iter().any(|v| one(v)),
            Field::Module => s.modules.iter().any(|v| one(v)),
            Field::Url => s.urls.iter().any(|v| one(v)),
            Field::Tag(key) => s.tags.iter().any(|(k, v)| k == key && one(v)),
        }
    }

    /// Follows all possible states at once, so a match costs at most pattern times text.
    fn matches_text(&self, text: &str) -> bool {
        let folded;
        let text = if self.fold {
            folded = text.to_lowercase();
            &folded
        } else {
            text
        };
        if !text.contains(&self.literal) {
            return false;
        }
        let n = self.tokens.len();
        let mut now = vec![false; n + 1];
        let mut next = vec![false; n + 1];
        self.enter(&mut now, 0);
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            next.fill(false);
            for i in (0..n).filter(|i| now[*i]) {
                match self.tokens[i] {
                    Token::Char(want) if want == c => self.enter(&mut next, i + 1),
                    Token::One { slash } if slash || c != '/' => self.enter(&mut next, i + 1),
                    Token::Many { slash } if slash || c != '/' => self.enter(&mut next, i),
                    Token::Dirs if c != '/' => self.enter(&mut next, i + 1),
                    Token::InDirs if c == '/' => self.enter(&mut next, i - 1),
                    Token::InDirs => self.enter(&mut next, i),
                    _ => {}
                }
            }
            // Where the repository starts in a file name is unknown, so a path may match from
            // any folder on.
            if c == '/' && self.field == Field::Path {
                self.enter(&mut next, 0);
            }
            std::mem::swap(&mut now, &mut next);
            let ends = matches!(
                (self.end, chars.peek()),
                (End::Exact | End::Within, None) | (End::Within | End::Folder, Some('/'))
            );
            if ends && now[n] {
                return true;
            }
        }
        false
    }

    /// Marks a state and those reachable without reading a character.
    fn enter(&self, states: &mut [bool], i: usize) {
        // Already entered, with all that follows: a long run of `*` must not cost n² per character.
        if states[i] {
            return;
        }
        states[i] = true;
        match self.tokens.get(i) {
            Some(Token::Many { .. }) => self.enter(states, i + 1),
            Some(Token::Dirs) => self.enter(states, i + 2),
            _ => {}
        }
    }
}

/// What rules look at: the latest event of an issue, or its latest reports.
#[derive(Default)]
struct Subject {
    paths: Vec<String>,
    modules: Vec<String>,
    urls: Vec<String>,
    tags: Vec<(String, String)>,
}

/// The project's own rules, or the first line that is wrong.
pub fn parse_rules(text: &str) -> Result<Vec<Rule>, String> {
    let mut out = vec![];
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let rule = parse_rule(line).map_err(|e| format!("line {}: {e}", n + 1))?;
        out.push(rule);
        if out.len() > MAX_RULES {
            return Err(format!("at most {MAX_RULES} rules"));
        }
    }
    Ok(out)
}

fn parse_rule(line: &str) -> Result<Rule, &'static str> {
    const FORM: &str = "expected path:, module:, url: or tags.NAME:, a pattern and a user";
    let (field, rest) = line.split_once(':').ok_or(FORM)?;
    let field = match field {
        "path" => Field::Path,
        "module" => Field::Module,
        "url" => Field::Url,
        f => match f.strip_prefix("tags.") {
            Some(key) if !key.is_empty() && !key.contains(char::is_whitespace) => {
                Field::Tag(key.into())
            }
            _ => return Err(FORM),
        },
    };
    // Quotes allow spaces: tags.browser:"Mobile Safari" anna
    let (pattern, owners) = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"').ok_or("closing quote missing")?,
        None => rest.split_once(char::is_whitespace).ok_or(FORM)?,
    };
    let owners: Vec<String> = owners
        .split_whitespace()
        .map(|o| o.trim_start_matches('@').to_lowercase())
        .collect();
    if pattern.is_empty() || owners.is_empty() {
        return Err(FORM);
    }
    if pattern.len() > MAX_PATTERN {
        return Err("pattern too long");
    }
    let tokens = pattern
        .to_lowercase()
        .chars()
        .map(|c| match c {
            '*' => Token::Many { slash: true },
            '?' => Token::One { slash: true },
            c => Token::Char(c),
        })
        .collect();
    Ok(Rule::new(field, tokens, End::Exact, true, owners))
}

/// A CODEOWNERS file: its rules, and the numbers of lines it cannot use (`!pattern`, sections).
pub fn parse_codeowners(text: &str) -> (Vec<Rule>, Vec<usize>) {
    let (mut rules, mut ignored) = (vec![], vec![]);
    for (n, line) in text.lines().enumerate() {
        let mut words = codeowners_words(line);
        if words.is_empty() {
            continue;
        }
        let pattern = words.remove(0);
        match codeowners_tokens(&pattern) {
            Some((tokens, end)) if rules.len() < MAX_RULES => {
                rules.push(Rule::new(Field::Path, tokens, end, false, words));
            }
            _ => ignored.push(n + 1),
        }
    }
    (rules, ignored)
}

/// Splits at spaces that are not escaped; `#` at the start of a word begins a comment.
fn codeowners_words(line: &str) -> Vec<String> {
    let mut words = vec![];
    let mut word = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '#' if word.is_empty() => break,
            c if c.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            '\\' => {
                word.push('\\');
                word.extend(chars.next());
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

fn codeowners_tokens(pattern: &str) -> Option<(Vec<Token>, End)> {
    if pattern.starts_with(['!', '[', '^']) || pattern.len() > MAX_PATTERN {
        return None;
    }
    // A leading slash means the repository root, which is unknown here (see `matches_text`).
    let p = pattern.trim_start_matches('/');
    let (p, end) = match p.strip_suffix('/') {
        Some(p) => (p, End::Folder),
        // `docs/*` owns the files in docs, not those in its folders.
        None if p == "*" => (p, End::Within),
        None if p.ends_with("/*") => (p, End::Exact),
        None => (p, End::Within),
    };
    let mut tokens = vec![];
    let mut rest = p;
    while let Some(c) = rest.chars().next() {
        let at_start = matches!(tokens.last(), None | Some(Token::Char('/') | Token::InDirs));
        if at_start && let Some(r) = rest.strip_prefix("**/") {
            tokens.extend([Token::Dirs, Token::InDirs]);
            rest = r;
        } else if let Some(r) = rest.strip_prefix("**") {
            tokens.push(Token::Many { slash: true });
            rest = r;
        } else {
            rest = &rest[c.len_utf8()..];
            tokens.push(match c {
                '*' => Token::Many { slash: false },
                '?' => Token::One { slash: false },
                '\\' => {
                    let c = rest.chars().next()?;
                    rest = &rest[c.len_utf8()..];
                    Token::Char(c)
                }
                c => Token::Char(c),
            });
        }
    }
    (!tokens.is_empty()).then_some((tokens, end))
}

/// Every name the rules mention, sorted.
pub fn names(rules: &[Rule]) -> BTreeSet<&str> {
    rules
        .iter()
        .flat_map(|r| r.owners.iter().map(String::as_str))
        .collect()
}

#[derive(Debug, PartialEq)]
struct TimeUp;

fn last_match<'a>(
    rules: &'a [Rule],
    s: &Subject,
    until: Instant,
) -> Result<Option<&'a Rule>, TimeUp> {
    for r in rules.iter().rev() {
        if Instant::now() >= until {
            return Err(TimeUp);
        }
        if r.matches(s) {
            return Ok(Some(r));
        }
    }
    Ok(None)
}

/// The rules of one project with the users their names stand for.
struct Ownership {
    codeowners: Vec<Rule>,
    /// Name in the CODEOWNERS file -> user.
    owners: HashMap<String, i64>,
    rules: Vec<Rule>,
}

impl Ownership {
    /// The last matching rule decides, also when none of its owners is an active user: an
    /// earlier, more general rule would name the wrong person.
    /// `Err` when the time is up.
    fn owner_until(
        &self,
        s: &Subject,
        active: &HashMap<String, i64>,
        until: Instant,
    ) -> Result<Option<i64>, TimeUp> {
        if let Some(r) = last_match(&self.rules, s, until)? {
            return Ok(r.owners.iter().find_map(|o| active.get(o).copied()));
        }
        let Some(r) = last_match(&self.codeowners, s, until)? else {
            return Ok(None);
        };
        Ok(r.owners
            .iter()
            .filter_map(|o| self.owners.get(o).copied())
            .find(|id| active.values().any(|a| a == id)))
    }
}

/// Issue, source file, exceptions, and per event or report its URL, tags and columns.
type SubjectRow = (i64, String, Option<Value>, Option<Value>);

/// One violation occurs on many pages, so the newest report alone would hide a matching page.
const REPORTS: i64 = 20;

/// Assigns those of the given (project, issue) pairs that nobody is assigned to, judged by their
/// latest event or reports. Never changes an assignee.
pub async fn assign(db: &PgPool, issues: &[(i64, i64)]) -> Result<(), sqlx::Error> {
    let projects: Vec<i64> = issues.iter().map(|i| i.0).collect();
    let stored: Vec<(i64, String, String, Value)> = sqlx::query_as(
        "SELECT project_id, rules, codeowners, owners FROM ownership WHERE project_id = ANY($1)",
    )
    .bind(&projects)
    .fetch_all(db)
    .await?;
    if stored.is_empty() {
        return Ok(());
    }
    let active: HashMap<String, i64> =
        sqlx::query_as("SELECT username, id FROM users WHERE disabled_at IS NULL")
            .fetch_all(db)
            .await?
            .into_iter()
            .collect();
    for (project, rules, codeowners, owners) in stored {
        let ownership = Ownership {
            codeowners: parse_codeowners(&codeowners).0,
            owners: serde_json::from_value(owners).unwrap_or_default(),
            // Checked on save.
            rules: parse_rules(&rules).unwrap_or_default(),
        };
        let ids: Vec<i64> = issues
            .iter()
            .filter(|i| i.0 == project)
            .map(|i| i.1)
            .collect();
        let rows: Vec<SubjectRow> = sqlx::query_as(
            "SELECT i.id, i.source_file, e.exceptions, COALESCE(e.seen, r.seen)
             FROM issues i
             LEFT JOIN LATERAL (
                 SELECT data->'exception'->'values' AS exceptions, jsonb_build_array(jsonb_build_object(
                     'url', COALESCE(data->'request'->>'url', data->'feedback'->>'url'),
                     'tags', data->'tags', 'browser', browser, 'os', os, 'release', release,
                     'environment', environment)) AS seen
                 FROM events WHERE issue_id = i.id ORDER BY received_at DESC, id DESC LIMIT 1) e ON true
             LEFT JOIN LATERAL (
                 SELECT jsonb_agg(jsonb_build_object(
                     'url', 'https://' || document_host || document_path,
                     'tags', tags, 'browser', browser, 'os', os, 'release', release,
                     'environment', env)) AS seen
                 FROM (SELECT * FROM reports WHERE issue_id = i.id
                       ORDER BY received_at DESC LIMIT $2) latest) r ON true
             WHERE i.id = ANY($1) AND i.assignee_id IS NULL",
        )
        .bind(&ids)
        .bind(REPORTS)
        .fetch_all(db)
        .await?;
        let users = active.clone();
        // Many rules times many stack frames: not on a thread that serves requests.
        let found = tokio::task::spawn_blocking(move || {
            let until = Instant::now() + BUDGET;
            let mut found: Vec<(i64, i64)> = vec![];
            for row in rows {
                let id = row.0;
                match ownership.owner_until(&subject(row), &users, until) {
                    Ok(user) => found.extend(user.map(|u| (id, u))),
                    Err(TimeUp) => {
                        tracing::warn!(project, "ownership rules too slow, issues stay unassigned");
                        break;
                    }
                }
            }
            found
        })
        .await
        .map_err(|e| sqlx::Error::Io(std::io::Error::other(e)))?;
        let mut by_user: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
        for (issue, user) in found {
            by_user.entry(user).or_default().push(issue);
        }
        for (user, ids) in by_user {
            sqlx::query(
                "UPDATE issues SET assignee_id = $1 WHERE id = ANY($2) AND assignee_id IS NULL",
            )
            .bind(user)
            .bind(&ids)
            .execute(db)
            .await?;
        }
    }
    Ok(())
}

fn subject(row: SubjectRow) -> Subject {
    let (_, source_file, exceptions, seen) = row;
    let mut s = Subject::default();
    s.paths.extend(Some(source_file).filter(|f| !f.is_empty()));
    // Only the application's own frames: a library in the stack does not own the error.
    let frames = exceptions
        .iter()
        .flat_map(|e| e.as_array().into_iter().flatten())
        .flat_map(|e| e["stacktrace"]["frames"].as_array().into_iter().flatten())
        .filter(|f| f["in_app"] == Value::Bool(true));
    let (mut paths, mut modules) = (BTreeSet::new(), BTreeSet::new());
    for f in frames {
        paths.extend(
            ["filename", "abs_path"]
                .iter()
                .filter_map(|k| f[k].as_str()),
        );
        modules.extend(f["module"].as_str());
    }
    s.paths
        .extend(paths.into_iter().take(MAX_VALUES).map(str::to_owned));
    s.modules
        .extend(modules.into_iter().take(MAX_VALUES).map(str::to_owned));
    let (mut urls, mut tags) = (BTreeSet::new(), BTreeSet::new());
    for one in seen.iter().flat_map(|v| v.as_array().into_iter().flatten()) {
        urls.extend(one["url"].as_str());
        let columns = ["browser", "os", "release", "environment"].map(|k| (k, &one[k]));
        let own = one["tags"].as_object().into_iter().flatten();
        tags.extend(
            columns
                .into_iter()
                .chain(own.map(|(k, v)| (k.as_str(), v)))
                .filter_map(|(k, v)| Some((k, v.as_str().filter(|v| !v.is_empty())?))),
        );
    }
    s.urls.extend(urls.into_iter().map(str::to_owned));
    s.tags
        .extend(tags.into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(p: &str) -> Subject {
        Subject {
            paths: vec![p.into()],
            ..Subject::default()
        }
    }

    #[test]
    fn own_rules_match_whole_values() {
        let hit = |rule: &str, s: &Subject| parse_rules(rule).unwrap()[0].matches(s);
        for (rule, file, want) in [
            ("path:src/pay/* anna", "src/pay/deep/card.ts", true),
            (
                "path:src/pay/* anna",
                "https://shop.example.com/src/pay/card.ts",
                true,
            ),
            ("path:SRC/pay/* anna", "src/PAY/card.ts", true),
            ("path:src/pay/* anna", "mysrc/pay/card.ts", false),
            ("path:src/pay anna", "src/pay/card.ts", false),
            ("path:c?rd.ts anna", "src/pay/card.ts", true),
            ("path:* anna", "x", true),
        ] {
            assert_eq!(hit(rule, &path(file)), want, "{rule} {file}");
        }
        let s = Subject {
            urls: vec!["https://shop.example.com/checkout/pay".into()],
            modules: vec!["shop.cart".into()],
            tags: vec![("browser".into(), "Mobile Safari".into())],
            ..Subject::default()
        };
        assert!(hit("url:*/checkout* anna", &s));
        assert!(!hit("url:/checkout* anna", &s), "a URL matches as a whole");
        assert!(hit("module:shop.* anna", &s));
        assert!(!hit("module:cart anna", &s));
        assert!(hit("tags.browser:\"Mobile Safari\" anna", &s));
        assert!(!hit("tags.os:* anna", &s));
        assert!(!hit("path:* anna", &s), "no file, no match");
    }

    #[test]
    fn wrong_rules_name_their_line() {
        for bad in [
            "src/* anna",
            "path:src/*",
            "path: anna",
            "tags.:x anna",
            "path:\"a anna",
        ] {
            let e = parse_rules(&format!("# comment\n\n{bad}")).unwrap_err();
            assert!(e.starts_with("line 3: "), "{bad}: {e}");
        }
        let many = "path:a b\n".repeat(MAX_RULES + 1);
        assert!(parse_rules(&many).is_err());
    }

    /// The examples of GitHub's documentation, with the repository at any depth.
    #[test]
    fn codeowners_patterns() {
        for (pattern, file, want) in [
            ("*", "any/file.rs", true),
            ("*.js", "web/src/app.js", true),
            ("*.js", "web/src/app.ts", false),
            ("/build/logs/", "build/logs/a/b.txt", true),
            ("/build/logs/", "build/logs", false),
            ("docs/*", "docs/start.md", true),
            ("docs/*", "docs/build/start.md", false),
            ("apps/", "x/apps/y/z.ts", true),
            ("/docs/", "https://h.example/docs/a.md", true),
            ("**/logs", "build/logs/x", true),
            ("**/logs", "deep/er/logs/x", true),
            ("a/**/b.ts", "a/b.ts", true),
            ("a/**/b.ts", "a/x/y/b.ts", true),
            ("a/**/b.ts", "a/xb.ts", false),
            ("a/**", "a/x/y", true),
            ("src/Cart.vue", "src/cart.vue", false),
            ("src/Cart.vue", "src/Cart.vue", true),
            ("my\\ dir/", "my dir/x", true),
        ] {
            let (rules, ignored) = parse_codeowners(&format!("{pattern} @a"));
            assert!(ignored.is_empty(), "{pattern}");
            assert_eq!(rules[0].matches(&path(file)), want, "{pattern} {file}");
        }
        let (rules, ignored) =
            parse_codeowners("# c\n*.md @org/docs a@b.ch # note\n!x @a\n[Section]\n/free/\n");
        assert_eq!(ignored, [3, 4]);
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].owners, ["@org/docs", "a@b.ch"]);
        assert_eq!(Vec::from_iter(names(&rules)), ["@org/docs", "a@b.ch"]);
    }

    #[test]
    fn the_last_match_decides() {
        let active = HashMap::from([("anna".to_owned(), 1), ("ben".to_owned(), 2)]);
        let o = Ownership {
            codeowners: parse_codeowners("* @all\n/src/ @gone @web\n/src/free/\n/src/x/ @unmapped")
                .0,
            owners: HashMap::from([("@all".into(), 1), ("@gone".into(), 9), ("@web".into(), 2)]),
            rules: parse_rules(
                "path:src/pay/* anna\npath:src/pay/old/* gone ben\npath:src/pay/none/* gone",
            )
            .unwrap(),
        };
        for (file, want) in [
            ("lib/a.ts", Some(1)),
            ("src/a.ts", Some(2)), // 9 is not active
            ("src/free/a.ts", None),
            ("src/x/a.ts", None),
            ("src/pay/a.ts", Some(1)),
            ("src/pay/old/a.ts", Some(2)),
            ("src/pay/none/a.ts", None),
        ] {
            assert_eq!(o.owner(&path(file), &active), want, "{file}");
        }
    }

    #[test]
    fn hostile_patterns_stay_fast() {
        let rule = &parse_rules(&format!("path:{}b anna", "*a".repeat(200))).unwrap()[0];
        let start = std::time::Instant::now();
        assert!(!rule.matches(&path(&format!("{}c", "a".repeat(500)))));
        assert!(!rule.matches(&path(&format!("b{}", "a".repeat(500)))));
        assert!(start.elapsed().as_secs() < 2);
    }

    impl Ownership {
        /// The owner when time does not run out.
        fn owner(&self, s: &Subject, active: &HashMap<String, i64>) -> Option<i64> {
            self.owner_until(s, active, Instant::now() + BUDGET)
                .unwrap()
        }
    }

    #[test]
    fn no_owner_when_time_is_up() {
        let o = Ownership {
            rules: parse_rules("path:* anna").unwrap(),
            codeowners: Vec::new(),
            owners: HashMap::from([("anna".to_string(), 1)]),
        };
        let past = Instant::now();
        assert_eq!(
            o.owner_until(
                &path("a.ts"),
                &HashMap::from([("anna".to_owned(), 1)]),
                past
            ),
            Err(TimeUp),
            "never a guess from the rules read so far"
        );
    }

    #[test]
    fn long_wildcard_runs_stay_fast() {
        let start = Instant::now();
        let text = format!("{}c", "a/".repeat(1000));
        for pattern in ["*a".repeat(200) + "b", "*".repeat(499) + "b"] {
            let rule = &parse_rules(&format!("path:{pattern} anna")).unwrap()[0];
            // Contains the literal, so the quick check does not answer.
            assert!(!rule.matches(&path(&format!("b{text}"))));
        }
        for pattern in ["**/".repeat(160) + "b", "*".repeat(498) + "b"] {
            let rules = parse_codeowners(&format!("{pattern} @a")).0;
            assert!(!rules[0].matches(&path(&format!("bx/{text}"))));
        }
        assert!(start.elapsed().as_secs() < 1, "{:?}", start.elapsed());
    }
}
