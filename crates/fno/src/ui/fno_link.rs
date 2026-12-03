//! The `fno://` link and the board link that stands in for it.
//!
//! One strict parser for every surface that receives a node link: the mux
//! pane click, the web board's address bar, and the desktop app. A link names
//! a destination and nothing else. The result type has no "started" variant
//! and this module calls no spawn door, so a link can only navigate or
//! prefill; the opener reads cwd, harness, model and account from its own
//! graph and config.
//!
//! Grammar (exact, lower case, ASCII):
//!
//! ```text
//! fno://node/<id>[?launch=target|blueprint][&machine=<fleet name>]
//! fno://item/<id>
//! <board base>/backlog?node=<id>[&launch=..][&machine=..]
//! ```

/// The longest link the parser reads, in bytes.
pub const MAX_LINK_LEN: usize = 256;

const SCHEME: &str = "fno://";
const PAIRING_SCHEME: &str = "fno-remote:";

/// Which lifecycle command a launch link prefills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launch {
    Target,
    Blueprint,
}

impl Launch {
    pub fn word(self) -> &'static str {
        match self {
            Launch::Target => "target",
            Launch::Blueprint => "blueprint",
        }
    }
}

/// A node destination: the node, an optional prefill, an optional fleet name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeLink {
    pub id: String,
    pub launch: Option<Launch>,
    pub machine: Option<String>,
}

/// Where a valid link points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FnoLink {
    Node(NodeLink),
    /// Reserved for question links; parsed so the phone and desktop agree.
    Item(String),
}

/// Why a link was refused. Every refusal is typed so a surface can say it in
/// words; none of them carries a destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    TooLong,
    BadChar,
    Percent,
    Fragment,
    Pairing,
    Scheme,
    Userinfo,
    Port,
    Host,
    Path,
    BadId,
    EmptyKey,
    RepeatedKey(String),
    UnknownKey(String),
    BadValue(String),
    MissingNode,
}

impl Refusal {
    /// A one-line reason for a notice or a page.
    pub fn words(&self) -> String {
        match self {
            Refusal::TooLong => format!("link is over {MAX_LINK_LEN} bytes"),
            Refusal::BadChar => "link holds a space, control or non-ASCII character".into(),
            Refusal::Percent => "link holds a percent escape".into(),
            Refusal::Fragment => "link holds a fragment".into(),
            Refusal::Pairing => "a pairing offer is not a node link".into(),
            Refusal::Scheme => "link is not an fno link".into(),
            Refusal::Userinfo => "link holds user info".into(),
            Refusal::Port => "link holds a port".into(),
            Refusal::Host => "link names no known destination".into(),
            Refusal::Path => "link path is not a single id".into(),
            Refusal::BadId => "link holds a malformed id".into(),
            Refusal::EmptyKey => "link holds an empty key".into(),
            Refusal::RepeatedKey(k) => format!("link repeats the key {k}"),
            Refusal::UnknownKey(k) => format!("link holds the unknown key {k}"),
            Refusal::BadValue(k) => format!("link holds a bad value for {k}"),
            Refusal::MissingNode => "link names no node".into(),
        }
    }
}

/// A node id: a lower-case prefix of 1 to 8 letters and digits starting with
/// a letter, a dash, then a lower-case alphanumeric suffix (hex or a
/// sequential number).
pub fn is_node_id(s: &str) -> bool {
    let Some((prefix, suffix)) = s.split_once('-') else {
        return false;
    };
    let lower_digit = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    (1..=8).contains(&prefix.len())
        && prefix.starts_with(|c: char| c.is_ascii_lowercase())
        && prefix.chars().all(lower_digit)
        && !suffix.is_empty()
        && suffix.len() <= 16
        && suffix.chars().all(lower_digit)
}

/// A fleet machine name: ASCII letters, digits, `.`, `_` and `-`, starting
/// with a letter or digit, at most 64 bytes. Never a host, port or path.
pub fn is_machine_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn is_item_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

fn screen(s: &str) -> Result<(), Refusal> {
    if s.len() > MAX_LINK_LEN {
        return Err(Refusal::TooLong);
    }
    if s.chars()
        .any(|c| !c.is_ascii() || c.is_ascii_whitespace() || c.is_ascii_control())
    {
        return Err(Refusal::BadChar);
    }
    if s.contains('%') {
        return Err(Refusal::Percent);
    }
    if s.contains('#') {
        return Err(Refusal::Fragment);
    }
    Ok(())
}

#[derive(Default)]
struct Query {
    node: Option<String>,
    launch: Option<Launch>,
    machine: Option<String>,
}

fn parse_query(q: &str, allow_node: bool) -> Result<Query, Refusal> {
    let mut out = Query::default();
    let mut seen: Vec<&str> = Vec::new();
    for pair in q.split('&') {
        let (key, value) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None if pair.is_empty() => return Err(Refusal::EmptyKey),
            None => (pair, ""),
        };
        if key.is_empty() {
            return Err(Refusal::EmptyKey);
        }
        let known = matches!(key, "launch" | "machine") || (allow_node && key == "node");
        if !known {
            return Err(Refusal::UnknownKey(key.to_string()));
        }
        if seen.contains(&key) {
            return Err(Refusal::RepeatedKey(key.to_string()));
        }
        seen.push(key);
        let bad = || Refusal::BadValue(key.to_string());
        match key {
            "node" if is_node_id(value) => out.node = Some(value.to_string()),
            "launch" => {
                out.launch = Some(match value {
                    "target" => Launch::Target,
                    "blueprint" => Launch::Blueprint,
                    _ => return Err(bad()),
                })
            }
            "machine" if is_machine_name(value) => out.machine = Some(value.to_string()),
            _ => return Err(bad()),
        }
    }
    Ok(out)
}

/// Parse an `fno://` link.
pub fn parse(s: &str) -> Result<FnoLink, Refusal> {
    screen(s)?;
    if s.starts_with(PAIRING_SCHEME) {
        return Err(Refusal::Pairing);
    }
    let rest = s.strip_prefix(SCHEME).ok_or(Refusal::Scheme)?;
    let (host, tail) = rest.split_once('/').ok_or(Refusal::Path)?;
    if host.contains('@') {
        return Err(Refusal::Userinfo);
    }
    if host.contains(':') {
        return Err(Refusal::Port);
    }
    let (path, query) = match tail.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (tail, None),
    };
    if path.contains('/') {
        return Err(Refusal::Path);
    }
    match host {
        "node" => {
            if !is_node_id(path) {
                return Err(Refusal::BadId);
            }
            let q = match query {
                Some(q) => parse_query(q, false)?,
                None => Query::default(),
            };
            Ok(FnoLink::Node(NodeLink {
                id: path.to_string(),
                launch: q.launch,
                machine: q.machine,
            }))
        }
        "item" => {
            if !is_item_id(path) {
                return Err(Refusal::BadId);
            }
            if let Some(q) = query {
                let key = q.split(['&', '=']).next().unwrap_or_default();
                return Err(Refusal::UnknownKey(key.to_string()));
            }
            Ok(FnoLink::Item(path.to_string()))
        }
        _ => Err(Refusal::Host),
    }
}

/// Every valid `fno://` link in a line of pane text, as half-open CHAR
/// ranges. A candidate runs to the next space or control character, gives
/// back trailing sentence punctuation, and counts only when [`parse`]
/// accepts it, so hostile or malformed text stays plain text.
pub fn find_links(text: &str) -> Vec<(usize, usize)> {
    if !text.contains(SCHEME) {
        return Vec::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let scheme: Vec<char> = SCHEME.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + scheme.len() <= chars.len() {
        if chars[i..i + scheme.len()] != scheme[..] {
            i += 1;
            continue;
        }
        let mut end = i;
        while end < chars.len() && !chars[end].is_whitespace() && !chars[end].is_control() {
            end += 1;
        }
        while end > i && ".,;:!?'\")]}".contains(chars[end - 1]) {
            end -= 1;
        }
        let candidate: String = chars[i..end].iter().collect();
        if parse(&candidate).is_ok() {
            out.push((i, end));
            i = end;
        } else {
            i += scheme.len();
        }
    }
    out
}

/// Parse the board form: `<base>/backlog?node=<id>[&launch=..][&machine=..]`.
/// `base` is the board's own origin (for example `http://127.0.0.1:7788`),
/// matched byte for byte; a link to any other origin is refused.
pub fn parse_board(base: &str, s: &str) -> Result<NodeLink, Refusal> {
    screen(s)?;
    let rest = s.strip_prefix(base).ok_or(Refusal::Host)?;
    let query = rest.strip_prefix("/backlog?").ok_or(Refusal::Path)?;
    let q = parse_query(query, true)?;
    Ok(NodeLink {
        id: q.node.ok_or(Refusal::MissingNode)?,
        launch: q.launch,
        machine: q.machine,
    })
}

fn tail(link: &NodeLink, lead: &str) -> String {
    let mut out = String::new();
    let mut sep = lead;
    if let Some(l) = link.launch {
        out.push_str(&format!("{sep}launch={}", l.word()));
        sep = "&";
    }
    if let Some(m) = &link.machine {
        out.push_str(&format!("{sep}machine={m}"));
    }
    out
}

/// The `fno://` form of a node link.
pub fn format_scheme(link: &NodeLink) -> String {
    format!("{SCHEME}node/{}{}", link.id, tail(link, "?"))
}

/// The board form of a node link, token-free.
pub fn format_board(base: &str, link: &NodeLink) -> String {
    format!("{base}/backlog?node={}{}", link.id, tail(link, "&"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "http://127.0.0.1:7788";

    fn node(id: &str, launch: Option<Launch>, machine: Option<&str>) -> FnoLink {
        FnoLink::Node(NodeLink {
            id: id.into(),
            launch,
            machine: machine.map(str::to_string),
        })
    }

    #[test]
    fn fno_link_table() {
        let long = format!("fno://node/x-1?machine={}", "a".repeat(260));
        let ok: Vec<(&str, FnoLink)> = vec![
            ("fno://node/fno-a3f9", node("fno-a3f9", None, None)),
            ("fno://node/x-15", node("x-15", None, None)),
            (
                "fno://node/fno-a3f9?launch=target",
                node("fno-a3f9", Some(Launch::Target), None),
            ),
            (
                "fno://node/fno-a3f9?launch=blueprint",
                node("fno-a3f9", Some(Launch::Blueprint), None),
            ),
            (
                "fno://node/fno-a3f9?machine=imac-2",
                node("fno-a3f9", None, Some("imac-2")),
            ),
            (
                "fno://node/fno-a3f9?launch=target&machine=imac-2",
                node("fno-a3f9", Some(Launch::Target), Some("imac-2")),
            ),
            ("fno://item/q-77", FnoLink::Item("q-77".into())),
        ];
        for (s, want) in &ok {
            assert_eq!(parse(s).as_ref(), Ok(want), "{s}");
            if let FnoLink::Node(n) = want {
                assert_eq!(format_scheme(n), *s, "scheme round trip {s}");
                let board = format_board(BASE, n);
                assert_eq!(parse_board(BASE, &board).as_ref(), Ok(n), "board {board}");
            }
        }
        let refused: Vec<(&str, Refusal)> = vec![
            ("", Refusal::Scheme),
            ("https://example.com/", Refusal::Scheme),
            ("FNO://node/x-1", Refusal::Scheme),
            ("fno-remote://pair/abc", Refusal::Pairing),
            (long.as_str(), Refusal::TooLong),
            ("fno://node/x-1 ", Refusal::BadChar),
            ("fno://node/x-1\n", Refusal::BadChar),
            ("fno://node/x-\u{202e}1", Refusal::BadChar),
            ("fno://node/x%2d1", Refusal::Percent),
            ("fno://node/x-1#top", Refusal::Fragment),
            ("fno://user@node/x-1", Refusal::Userinfo),
            ("fno://node:80/x-1", Refusal::Port),
            ("fno://Node/x-1", Refusal::Host),
            ("fno://session/x-1", Refusal::Host),
            ("fno://node", Refusal::Path),
            ("fno://node/x-1/extra", Refusal::Path),
            ("fno://node/", Refusal::BadId),
            ("fno://node/X-1", Refusal::BadId),
            ("fno://node/..", Refusal::BadId),
            ("fno://node/x-1?", Refusal::EmptyKey),
            ("fno://node/x-1?&launch=target", Refusal::EmptyKey),
            ("fno://node/x-1?=target", Refusal::EmptyKey),
            (
                "fno://node/x-1?launch=target&launch=blueprint",
                Refusal::RepeatedKey("launch".into()),
            ),
            ("fno://node/x-1?cwd=/tmp", Refusal::UnknownKey("cwd".into())),
            (
                "fno://node/x-1?token=abc",
                Refusal::UnknownKey("token".into()),
            ),
            (
                "fno://node/x-1?node=x-2",
                Refusal::UnknownKey("node".into()),
            ),
            (
                "fno://node/x-1?launch=force",
                Refusal::BadValue("launch".into()),
            ),
            ("fno://node/x-1?launch", Refusal::BadValue("launch".into())),
            (
                "fno://node/x-1?machine=a/b",
                Refusal::BadValue("machine".into()),
            ),
            (
                "fno://node/x-1?machine=host:22",
                Refusal::BadValue("machine".into()),
            ),
            ("fno://item/q-1?x=1", Refusal::UnknownKey("x".into())),
        ];
        for (s, why) in &refused {
            assert_eq!(parse(s).as_ref(), Err(why), "{s:?}");
        }
        assert_eq!(
            parse_board(BASE, &format!("{BASE}/backlog?node=x-1")).map(|n| n.id),
            Ok("x-1".into())
        );
        let line = "see fno://node/x-1?launch=target. then fno://node/X-1 and fno://item/q-2)";
        assert_eq!(find_links(line), vec![(4, 32), (58, 72)], "{line}");
        let board_refused: Vec<(String, Refusal)> = vec![
            ("http://evil.test/backlog?node=x-1".into(), Refusal::Host),
            (format!("{BASE}/other?node=x-1"), Refusal::Path),
            (
                format!("{BASE}/backlog?launch=target"),
                Refusal::MissingNode,
            ),
            (
                format!("{BASE}/backlog?node=x-1&token=t"),
                Refusal::UnknownKey("token".into()),
            ),
            (
                format!("{BASE}/backlog?node=x-1&node=x-2"),
                Refusal::RepeatedKey("node".into()),
            ),
            (format!("{BASE}/backlog?node=x-1#f"), Refusal::Fragment),
        ];
        for (s, why) in &board_refused {
            assert_eq!(parse_board(BASE, s).as_ref(), Err(why), "{s}");
        }
    }
}
