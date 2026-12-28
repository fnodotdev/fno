//! Node-reference plumbing shared by the backlog write commands: the
//! token gate (id grammar or display number), the lookup tiers (exact id,
//! `ab-` short prefix, display number), and the archived-versus-absent
//! refusal. Moved here from `rank_cli` (id gates, PR two) and `get_cli`
//! (resolve tiers) so `update` and `add` reuse one implementation instead
//! of a third copy.

use serde_json::Value;

use std::path::{Path, PathBuf};

use super::settings;

/// `[a-z][a-z0-9]{0,7}-?[0-9a-f]{4,8}` fullmatch - the dash is optional so
/// the dash-less ids the minter briefly minted before 2026-09-27 stay
/// first-class. The graph, not this shape, is the identity check.
pub fn is_wellformed_node_id(s: &str) -> bool {
    if let Some((prefix, suffix)) = s.split_once('-') {
        return valid_prefix(prefix)
            && (valid_hex_suffix(suffix) || is_sequential_tail(prefix, suffix));
    }
    // No dash: try every prefix/hex split. get() (not split_at) keeps a
    // multibyte input a refusal instead of a panic on a non-char boundary.
    let bytes = s.as_bytes();
    (4..=8).any(|tail| {
        bytes.len() > tail && {
            let (Some(head), Some(hex_tail)) = (s.get(..s.len() - tail), s.get(s.len() - tail..))
            else {
                return false;
            };
            valid_prefix(head) && valid_hex_suffix(hex_tail)
        }
    })
}

/// Whether `s` reads as a node id of any project, whatever id mode this
/// machine runs. A subject a gate reads never does.
pub(crate) fn names_a_node(s: &str) -> bool {
    let prefix = s.split_once('-').map(|(prefix, _)| prefix);
    is_wellformed_node_id(s) || crate::law_match::matches_node_id_shape_under(s, prefix)
}

fn valid_prefix(prefix: &str) -> bool {
    let mut chars = prefix.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && chars.count() <= 7
        && prefix
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// The word gate a configured or per-create `--prefix` passes: 1-7 chars,
/// the cap the config writer and the project validator enforce. The id
/// reader above keeps one more char so a legacy 8-char id still resolves.
pub(crate) fn valid_prefix_word(word: &str) -> bool {
    valid_prefix(word) && word.chars().count() <= 7
}

/// A `backlog.id_mode = "sequential"` id (`t-12`): the configured prefix and
/// a number. Gated on the mode, so `wave-1` never reads as an id in a hex
/// project. Scanners call this per token, so the config is read once per
/// process.
pub(crate) fn is_sequential_tail(prefix: &str, tail: &str) -> bool {
    static SEQUENTIAL_PREFIX: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    (1..=7).contains(&tail.len())
        && !tail.starts_with('0')
        && tail.bytes().all(|b| b.is_ascii_digit())
        && SEQUENTIAL_PREFIX
            .get_or_init(super::node_ref::sequential_prefix)
            .as_deref()
            == Some(prefix)
}

/// The configured sequential id prefix (`t`), `None` in hex mode: the
/// mode-and-prefix pair the tail gate and the pattern builders share.
pub(crate) fn sequential_prefix() -> Option<String> {
    settings::node_id_sequential()
        .then(|| settings::node_id_prefix().trim_end_matches('-').to_string())
}

/// The sequential arm of the id grammar as a regex fragment
/// (`t-[1-9][0-9]{0,6}`) for a prefix. Pure over the prefix so tests drive
/// both modes; `sequential_id_pattern` is the production splice.
pub(crate) fn sequential_id_pattern_for(prefix: &str) -> String {
    format!(
        "{}-[1-9][0-9]{{0,6}}",
        regex::escape(prefix.trim_end_matches('-'))
    )
}

/// `sequential_id_pattern_for` under the board config: the configured
/// prefix when `backlog.id_mode = "sequential"`, `None` in hex mode. Regex
/// builders splice it beside the hex arm (the capture shortcode, the
/// plan-filename readers).
pub(crate) fn sequential_id_pattern() -> Option<String> {
    sequential_prefix()
        .as_deref()
        .map(sequential_id_pattern_for)
}

fn valid_hex_suffix(suffix: &str) -> bool {
    (4..=8).contains(&suffix.len())
        && suffix
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// The alternate spellings of one node id (`x-bbbb` <-> `xbbbb`): the
/// minter briefly minted dash-less ids, and resolution is format-agnostic.
/// Empty when the query carries no dash to remove or no room to insert one.
pub fn dash_variants(q: &str) -> Vec<String> {
    let mut alts: Vec<String> = Vec::new();
    if let Some(pos) = q.find('-') {
        alts.push(format!("{}{}", &q[..pos], &q[pos + 1..]));
    } else if q.len() >= 5 {
        for i in 1..q.len().min(9) {
            alts.push(format!("{}-{}", &q[..i], &q[i..]));
        }
    }
    alts
}

/// Well-formed, or it opens with the configured prefix or the legacy `ab-`.
pub fn has_node_id_prefix(s: &str) -> bool {
    if is_wellformed_node_id(s) {
        return true;
    }
    let configured = settings::node_id_prefix();
    s.starts_with(&format!("{configured}-")) || s.starts_with("ab-")
}

/// The claim-store key a node reference reads under: a bare well-formed id
/// reads its `node:` row; every other key shape passes through untouched.
/// The one owner of that rewrite - the CLI status door and the merge-grant
/// verdict both call it, because a bare lookup answers Free on a live row
/// and the two readers must never disagree about the row a node claim
/// lives in.
pub fn claim_key_for(s: &str) -> String {
    if is_wellformed_node_id(s) {
        format!("node:{s}")
    } else {
        s.to_string()
    }
}

/// The row's retired ids: the `aliases` list the update --to rename
/// rewrites and other modules read (mint exclusion, collision checks).
/// Absent on rows never renamed.
pub(crate) fn entry_aliases(entry: &Value) -> Vec<&str> {
    match entry.get("aliases").and_then(Value::as_array) {
        Some(items) => items.iter().filter_map(Value::as_str).collect(),
        None => Vec::new(),
    }
}

/// Deterministic tiers 1 to 3, exact only: exact id, exact slug
/// (case insensitive), bare 4 to 8 lowercase hex re-prefixed by the
/// configured prefix then the legacy `ab-`.
pub fn resolve_tiers<'a>(entries: &'a [Value], query: &str) -> Option<&'a Value> {
    // A dash-leading token is a leaked flag, never a node id (the grammar is
    // lowercase-led): refuse before any graph lookup.
    if query.starts_with('-') {
        return None;
    }
    for e in entries {
        if e.get("id").and_then(Value::as_str) == Some(query) {
            return Some(e);
        }
    }
    // Retired ids: a rename keeps the old id on the row as an alias, so
    // history written before the rename still resolves. Exact match only.
    for e in entries {
        if entry_aliases(e).contains(&query) {
            return Some(e);
        }
    }
    // A short number (`x-15`): the hash tiers above ran first, so a hash that
    // reads like a number still names itself.
    if let Some(id) = crate::numbers::resolve_node(query) {
        if let Some(hit) = entries
            .iter()
            .find(|e| e.get("id").and_then(Value::as_str) == Some(id.as_str()))
        {
            if let Some(line) = number_only_notice(query, &id) {
                eprintln!("{line}");
            }
            return Some(hit);
        }
    }
    let q_lc = query.to_lowercase();
    for e in entries {
        let slug = e.get("slug").and_then(Value::as_str);
        if slug.is_some_and(|s| !s.is_empty()) && slug == Some(q_lc.as_str()) {
            return Some(e);
        }
    }
    let bare_hex = query.len() >= 4
        && query.len() <= 8
        && query
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
    if bare_hex {
        let mut prefixes = vec![settings::node_id_prefix(), "ab".to_string()];
        prefixes.dedup();
        for p in &prefixes {
            let cand = format!("{p}-{query}");
            if let Some(hit) = entries
                .iter()
                .find(|e| e.get("id").and_then(Value::as_str) == Some(cand.as_str()))
            {
                return Some(hit);
            }
        }
    }
    // Dash variants (`x-bbbb` <-> `xbbbb`): the graph confirms the id, not
    // the spelling. Still exact-match only.
    for alt in dash_variants(&q_lc) {
        if let Some(hit) = entries
            .iter()
            .find(|e| e.get("id").and_then(Value::as_str) == Some(alt.as_str()))
        {
            return Some(hit);
        }
    }
    None
}

/// The `resolve_tiers` tiers as one built-once lookup: same tiers, same
/// order, same answer, a hash hit per tier instead of a scan over every
/// entry. The per-row resolvers (the decisions read matching thousands of
/// recorded subjects against the graph) pay the scan per query; the index
/// pays one pass at build and every query after is a hash hit.
/// `resolve_tiers` stays the semantic reference; a parity test pins the two
/// to the same answers.
pub struct ResolutionIndex<'a> {
    by_id: std::collections::HashMap<&'a str, &'a Value>,
    by_alias: std::collections::HashMap<&'a str, &'a Value>,
    by_slug_ci: std::collections::HashMap<String, &'a Value>,
    hex_pref: std::collections::HashMap<&'a str, &'a Value>,
    hex_legacy: std::collections::HashMap<&'a str, &'a Value>,
    /// The id each display number answered. Many rows share one subject, and
    /// each answer is a store read.
    by_number: std::cell::RefCell<std::collections::HashMap<String, Option<String>>>,
}

impl<'a> ResolutionIndex<'a> {
    pub fn new(entries: &'a [Value]) -> Self {
        let pref_dash = format!("{}-", settings::node_id_prefix());
        let mut index = ResolutionIndex {
            by_id: std::collections::HashMap::new(),
            by_alias: std::collections::HashMap::new(),
            by_slug_ci: std::collections::HashMap::new(),
            hex_pref: std::collections::HashMap::new(),
            hex_legacy: std::collections::HashMap::new(),
            by_number: Default::default(),
        };
        for e in entries {
            if let Some(id) = e.get("id").and_then(Value::as_str) {
                index.by_id.entry(id).or_insert(e);
                if let Some(body) = id.strip_prefix(pref_dash.as_str()) {
                    if is_bare_hex(body) {
                        index.hex_pref.entry(body).or_insert(e);
                    }
                }
                if let Some(body) = id.strip_prefix("ab-") {
                    if is_bare_hex(body) {
                        index.hex_legacy.entry(body).or_insert(e);
                    }
                }
            }
            for alias in entry_aliases(e) {
                index.by_alias.entry(alias).or_insert(e);
            }
            // The slug tier compares the stored slug to the folded query, so
            // a slug `to_lowercase` would change never answers: index only
            // the slugs that spelling can reach.
            if let Some(slug) = e.get("slug").and_then(Value::as_str) {
                if !slug.is_empty() && slug == slug.to_lowercase() {
                    index.by_slug_ci.entry(slug.to_string()).or_insert(e);
                }
            }
        }
        index
    }

    /// The tiers in `resolve_tiers` order: exact id, alias, short number
    /// (`x-15`), slug casefold, bare hex under the configured prefix then the
    /// legacy `ab-`, dash variants. A dash-leading query refuses before any
    /// lookup, the leaked-flag contract.
    pub fn resolve(&self, query: &str) -> Option<&'a Value> {
        self.resolve_tiers_with(query, true)
    }

    /// `resolve_twice` for a subject a row recorded at `recorded_at`. A hit
    /// through the number tier alone must name a node that existed by then:
    /// an all-digit hash id whose node is gone would otherwise
    /// attach to the later node that took that display number. Either
    /// timestamp unreadable keeps the plain answer.
    pub fn resolve_stored_id(&self, stored: &str, recorded_at: Option<&str>) -> Option<String> {
        let stored = stored.trim();
        let hit = self
            .resolve_tiers_with(stored, true)
            .or_else(|| self.resolve_tiers_with(stored.to_lowercase().as_str(), true))?;
        let exact = self.resolve_tiers_with(stored, false).is_some()
            || self
                .resolve_tiers_with(stored.to_lowercase().as_str(), false)
                .is_some();
        if !exact && created_after(hit, recorded_at) {
            return None;
        }
        entry_id_string(hit)
    }

    fn resolve_tiers_with(&self, query: &str, number_tier: bool) -> Option<&'a Value> {
        if query.starts_with('-') {
            return None;
        }
        if let Some(e) = self.by_id.get(query) {
            return Some(e);
        }
        if let Some(e) = self.by_alias.get(query) {
            return Some(e);
        }
        if number_tier && crate::numbers::reads_as_node_number(query) {
            let mut by_number = self.by_number.borrow_mut();
            let id = by_number
                .entry(query.to_string())
                .or_insert_with(|| crate::numbers::resolve_node(query));
            if let Some(e) = id.as_deref().and_then(|id| self.by_id.get(id)) {
                return Some(e);
            }
        }
        let q_lc = query.to_lowercase();
        if let Some(e) = self.by_slug_ci.get(&q_lc) {
            return Some(e);
        }
        if is_bare_hex(query) {
            if let Some(e) = self.hex_pref.get(query) {
                return Some(e);
            }
            if let Some(e) = self.hex_legacy.get(query) {
                return Some(e);
            }
        }
        for alt in dash_variants(&q_lc) {
            if let Some(e) = self.by_id.get(alt.as_str()) {
                return Some(e);
            }
        }
        None
    }

    /// The id `resolve` lands on: the `resolved_once` shape over the index.
    pub fn resolve_id(&self, query: &str) -> Option<String> {
        self.resolve(query).and_then(entry_id_string)
    }

    /// The matcher's two-call dance over the index: the spelling, then its
    /// casefold.
    pub fn resolve_twice(&self, stripped: &str) -> Option<String> {
        self.resolve_id(stripped)
            .or_else(|| self.resolve_id(stripped.to_lowercase().as_str()))
    }
}

fn entry_id_string(entry: &Value) -> Option<String> {
    entry["id"].as_str().map(str::to_string)
}

/// Whether a node was created after `at`. An unreadable stamp on either side
/// answers false: the caller keeps the plain resolution.
fn created_after(node: &Value, at: Option<&str>) -> bool {
    let parse = |s: &str| chrono::DateTime::parse_from_rfc3339(s).ok();
    let created = node["created_at"].as_str().and_then(parse);
    match (created, at.and_then(parse)) {
        (Some(created), Some(at)) => created > at,
        _ => false,
    }
}

/// The bare-hex shape both hex tiers gate on: 4 to 8 lowercase hex bytes, the
/// exact guard `resolve_tiers` applies to a query before it tries candidates.
fn is_bare_hex(query: &str) -> bool {
    query.len() >= 4
        && query.len() <= 8
        && query
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// The `_find_node` ladder: exact id, then the legacy `ab-` short-prefix
/// fuzzy tier (only for `ab-` ids shorter than the full 11 chars). An
/// ambiguous prefix names the candidates on stderr and reads as a miss, the
/// caller's not-found contract.
pub fn find_node<'a>(entries: &'a [Value], node_id: &str) -> Option<&'a Value> {
    entries.get(find_node_index(entries, node_id)?)
}

/// The find_node tiers over indices, for callers that must mutate the row
/// they resolved (the same node the immutable view would have returned).
pub fn find_node_index(entries: &[Value], node_id: &str) -> Option<usize> {
    // Same leaked-flag refusal as resolve_tiers: a dash-leading token never
    // reaches the graph.
    if node_id.starts_with('-') {
        return None;
    }
    if node_id.starts_with("ab-") && node_id.len() < 11 {
        let candidates: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.starts_with(node_id))
            })
            .map(|(i, _)| i)
            .collect();
        match candidates.as_slice() {
            [one] => return Some(*one),
            // An empty prefix tier falls through to the exact and alias
            // tiers: a short spelling of a retired `ab-` alias is an exact
            // alias hit, never a miss.
            [] => {}
            many => {
                let ids: Vec<&str> = many
                    .iter()
                    .filter_map(|i| entries[*i].get("id").and_then(Value::as_str))
                    .collect();
                eprintln!(
                    "[graph] ambiguous prefix '{node_id}' matches: {}",
                    ids.join(", ")
                );
                return None;
            }
        }
    }
    // Dash variants (`x-bbbb` <-> `xbbbb`), still exact-match only: the graph
    // confirms the id, not the spelling. Exact spelling wins first.
    if let Some(exact) = entries
        .iter()
        .position(|e| e.get("id").and_then(Value::as_str) == Some(node_id))
    {
        return Some(exact);
    }
    // Retired ids resolve to the row that carries them, the same tier the
    // read ladder serves.
    if let Some(hit) = entries
        .iter()
        .position(|e| entry_aliases(e).contains(&node_id))
    {
        return Some(hit);
    }
    // A display number (`x-15`): the exact and alias tiers ran first, so a
    // real id that reads like a number still names itself. The number table
    // carries the row, the graph confirms the id.
    if let Some(id) = crate::numbers::resolve_node(node_id) {
        if let Some(hit) = entries
            .iter()
            .position(|e| crate::backlog::row_facts::RowFacts::id_of(e) == Some(id.as_str()))
        {
            if let Some(line) = number_only_notice(node_id, &id) {
                eprintln!("{line}");
            }
            return Some(hit);
        }
    }
    for alt in dash_variants(&node_id.to_lowercase()) {
        if let Some(hit) = entries
            .iter()
            .position(|e| e.get("id").and_then(Value::as_str) == Some(alt.as_str()))
        {
            return Some(hit);
        }
    }
    None
}

/// The stderr line for a token that is both a display number and the shape of
/// an all-digit hash id (`pre-2844`: four to eight decimal digits), served by the
/// number tier alone. It names both readings so a typo of a hash id is seen
/// before a write lands on the node the number names. `None` for any other
/// token.
pub(crate) fn number_only_notice(token: &str, served_id: &str) -> Option<String> {
    let digits = token.split_once('-').map_or("", |(_, d)| d);
    let hash_width = (4..=8).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit());
    (hash_width && token != served_id).then(|| {
        format!(
            "note: no node has id '{token}'; '{token}' is the display number of {served_id}, \
             so that node was used. If you meant a hash id, retype it."
        )
    })
}

/// The token gate the write doors apply: the id grammar, or a display
/// number (`x-15`) that resolution may carry to a row. A gate refusal on a
/// number-shaped token would send a lead back to the board for the hex id,
/// so the gate lets the shape through and the tiers decide.
pub fn names_node_token(s: &str) -> bool {
    has_node_id_prefix(s) || crate::numbers::reads_as_node_number(s)
}

/// The refusal suffix a display-number-shaped token earns on a write miss:
/// the door names both id forms, so a caller holding a board number reaches
/// for the hex id instead of retyping the number. A held number never
/// reaches this line; the number tier resolves it first. Empty for any
/// other token, so the caller's plain line stands.
pub(crate) fn display_miss_suffix(token: &str) -> String {
    // A sequential id is its own number: no other form to name.
    if crate::numbers::reads_as_node_number(token) && !settings::node_id_sequential() {
        format!(
            "; '{token}' reads as a display number (prefix-digits): nothing resolves it here. \
             Writes need the node's id form (prefix-hex)."
        )
    } else {
        String::new()
    }
}

/// Where a resolved row lives, in the order the ladder serves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Residency {
    /// A working-graph row without an `archived_at` stamp.
    Live,
    /// A working-graph row the archive sweep stamped. A write still lands
    /// on it; it never wakes the row or moves its status.
    Archived,
    /// No store row carries it; a legacy `graph-archive` file does. That
    /// file is read-only, so a write door refuses.
    ArchiveFile(PathBuf),
}

/// One resolution answer: the canonical id, the matched row, and where the
/// row lives. `row` rides along for callers that tier-check the hit (get's
/// strict number-collision check reads the row's aliases). A store-resident
/// hit carries the light index row (id, slug, aliases, archived_at), so a
/// caller that needs more fields loads them by the canonical id; an
/// archive-file hit carries the full row the file serves.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub id: String,
    pub residency: Residency,
    pub row: Value,
}

/// Why a door got no writable answer. `NoMatch` and `ArchiveFile` carry the
/// print-ready refusal body; an `Unreadable` store is distinct from a token
/// miss, because the token may name a row the store would answer with.
#[derive(Debug)]
pub enum ResolveMiss {
    NoMatch {
        line: String,
    },
    ArchiveFile {
        line: String,
    },
    Unreadable {
        error: super::graph_store::StoreError,
    },
}

impl ResolveMiss {
    /// The body a door prints after its own `Error:` prefix.
    pub fn refusal_body(&self) -> String {
        match self {
            ResolveMiss::NoMatch { line } | ResolveMiss::ArchiveFile { line } => line.clone(),
            ResolveMiss::Unreadable { error } => {
                format!("the graph could not be read: {error}")
            }
        }
    }
}

/// The print-ready miss body: `no node resolves to '<token>'`, plus the
/// both-forms suffix when the token reads as a display number.
pub fn miss_line(token: &str) -> String {
    format!(
        "no node resolves to '{token}'{}",
        display_miss_suffix(token)
    )
}

/// The one ladder every node token resolves through: the exact tiers over
/// get's residency order - live rows first, then archived rows, then the
/// legacy `graph-archive` files. One read of the light resolution index
/// answers every tier: the index carries id, slug and the retired-id
/// aliases, so full store rows never load here and a lookup costs the index
/// scan, not the whole-export read. Exact tiers only: a title never
/// resolves here, so a write door that runs this first cannot
/// free-text-match a row. Read-only: it names the row, it never writes, so
/// it cannot wake a node or move a status.
pub fn resolve_node_token(graph: &Path, token: &str) -> Result<Resolved, ResolveMiss> {
    let index = match super::read_resolution_index(graph) {
        Ok(rows) => rows,
        Err(error) => {
            return Err(ResolveMiss::Unreadable {
                error: error.into(),
            })
        }
    };
    // Live rows outrank archived ones, and most store rows are archived: one
    // pass over both would let an archived row's alias beat a live row's
    // exact id or slug, the inversion the find ladder never had.
    let (live, archived) = index
        .into_iter()
        .partition(|row| row.get("archived_at").and_then(Value::as_str).is_none());
    for (rows, residency) in [(&live, Residency::Live), (&archived, Residency::Archived)] {
        if let Some(hit) = resolve_tiers(rows, token) {
            return Ok(resolved_from(hit, residency));
        }
    }
    // The find ladder's legacy `ab-` short-prefix tier runs last, over both
    // partitions combined in residency order, so a prefix that matches one
    // row in each reads as the ambiguity it is.
    let combined: Vec<&Value> = live.iter().chain(archived.iter()).collect();
    if let Some(hit) = short_legacy_prefix(&combined, token) {
        let residency = if hit.get("archived_at").and_then(Value::as_str).is_some() {
            Residency::Archived
        } else {
            Residency::Live
        };
        return Ok(resolved_from(hit, residency));
    }
    if let Some(state_dir) = settings::state_dir() {
        for name in ["graph-archive.db", "graph-archive.json"] {
            let rows = super::graph_store::archive_rows_from(&state_dir, name);
            if let Some(hit) = resolve_tiers(&rows, token) {
                return Ok(resolved_from(
                    hit,
                    Residency::ArchiveFile(super::graph_store::archive_file_path(&state_dir, name)),
                ));
            }
        }
    }
    Err(ResolveMiss::NoMatch {
        line: miss_line(token),
    })
}

/// The find ladder's legacy `ab-` short-prefix tier, as a last resort after
/// every `resolve_tiers` tier missed: an `ab-` token shorter than the full
/// 11 chars resolves by unique id prefix. An ambiguous prefix names the
/// candidates on stderr and reads as a miss, the same contract `find_node`
/// prints. A short prefix never shadows an exact spelling: those tiers have
/// already answered.
fn short_legacy_prefix<'a>(rows: &[&'a Value], token: &str) -> Option<&'a Value> {
    if !(token.starts_with("ab-") && token.len() < 11) {
        return None;
    }
    let candidates: Vec<&'a Value> = rows
        .iter()
        .filter(|e| {
            e.get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.starts_with(token))
        })
        .copied()
        .collect();
    match candidates.as_slice() {
        [one] => Some(one),
        [] => None,
        many => {
            let ids: Vec<&str> = many
                .iter()
                .filter_map(|e| e.get("id").and_then(Value::as_str))
                .collect();
            eprintln!(
                "[graph] ambiguous prefix '{token}' matches: {}",
                ids.join(", ")
            );
            None
        }
    }
}

fn resolved_from(row: &Value, residency: Residency) -> Resolved {
    Resolved {
        id: row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        residency,
        row: row.clone(),
    }
}

/// The write-door shape of the ladder: a store-resident row (live or
/// archived) resolves, because a write lands on the canonical id and
/// respects the row's standing. An archive-file row and a token miss
/// refuse with the door's print-ready body. At most one row can match:
/// the tiers are exact and the store's id and slug are unique, so a write
/// never has to choose between two nodes.
pub fn resolve_for_write(graph: &Path, token: &str) -> Result<Resolved, ResolveMiss> {
    let resolved = resolve_node_token(graph, token)?;
    match &resolved.residency {
        Residency::Live | Residency::Archived => Ok(resolved),
        Residency::ArchiveFile(file) => Err(ResolveMiss::ArchiveFile {
            line: format!(
                "'{}' lives in the archive file {}; rows there are read-only, so nothing writes to them",
                resolved.id,
                file.display()
            ),
        }),
    }
}

/// Whether setting `node.parent = proposed_parent_id` forms a cycle: the
/// proposed parent's ancestor chain already reaches the node.
pub fn would_create_cycle(entries: &[Value], node_id: &str, proposed_parent_id: &str) -> bool {
    if proposed_parent_id == node_id {
        return true;
    }
    if entries.is_empty() {
        return false;
    }
    let id_to_entry: std::collections::HashMap<&str, &Value> = entries
        .iter()
        .filter_map(|e| e.get("id").and_then(Value::as_str).map(|id| (id, e)))
        .collect();
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    seen.insert(node_id);
    let mut current = Some(proposed_parent_id);
    while let Some(cur) = current {
        if cur == node_id || !seen.insert(cur) {
            return true;
        }
        let Some(ancestor) = id_to_entry.get(cur) else {
            return false;
        };
        current = ancestor.get("parent").and_then(Value::as_str);
    }
    false
}

/// Whether parenting `node` under `parent_node` breaks the two-level epic
/// cap: both epics, and either the parent is already nested or the node owns
/// an epic subtree.
pub fn would_exceed_epic_depth(entries: &[Value], node: &Value, parent_node: &Value) -> bool {
    if node.get("type").and_then(Value::as_str) != Some("epic")
        || parent_node.get("type").and_then(Value::as_str) != Some("epic")
    {
        return false;
    }
    let id_to_entry: std::collections::HashMap<&str, &Value> = entries
        .iter()
        .filter_map(|e| e.get("id").and_then(Value::as_str).map(|id| (id, e)))
        .collect();
    // (a) walk UP from the parent: any epic ancestor means it is nested.
    let mut seen: std::collections::HashSet<String> = Default::default();
    let mut current = parent_node.get("parent").and_then(Value::as_str);
    while let Some(cur) = current {
        if !seen.insert(cur.to_string()) {
            break;
        }
        let Some(ancestor) = id_to_entry.get(cur) else {
            break;
        };
        if ancestor.get("type").and_then(Value::as_str) == Some("epic") {
            return true;
        }
        current = ancestor.get("parent").and_then(Value::as_str);
    }
    // (b) walk DOWN from the node: an epic descendant means the node is
    // itself a mission; nesting it under an epic exceeds the cap.
    if let Some(nid) = node.get("id").and_then(Value::as_str) {
        for desc_id in crate::backlog_ready::descendants_of(entries, nid) {
            if let Some(desc) = id_to_entry.get(desc_id.as_str()) {
                if desc.get("type").and_then(Value::as_str) == Some("epic") {
                    return true;
                }
            }
        }
    }
    false
}

/// The blocker-ladder validation: every id exists, none is the node itself,
/// and no (transitive) blocked_by chain already reaches the node.
pub fn validate_blockers(
    blockers: &[String],
    entries: &[Value],
    task_id: &str,
) -> Result<(), (String, i32)> {
    let id_to_entry: std::collections::HashMap<&str, &Value> = entries
        .iter()
        .filter_map(|e| e.get("id").and_then(Value::as_str).map(|id| (id, e)))
        .collect();
    for bid in blockers {
        if !id_to_entry.contains_key(bid.as_str()) {
            return Err((format!("Error: unknown blocker id '{bid}'"), 2));
        }
        if bid == task_id {
            return Err((format!("Error: node cannot block itself ({task_id})"), 2));
        }
        let mut visited: std::collections::HashSet<String> = Default::default();
        let mut stack = vec![bid.clone()];
        while let Some(curr) = stack.pop() {
            if curr == task_id {
                return Err((
                    format!("Error: cycle detected - {bid} (transitively) depends on {task_id}"),
                    2,
                ));
            }
            if !visited.insert(curr.clone()) {
                continue;
            }
            if let Some(entry) = id_to_entry.get(curr.as_str()) {
                if let Some(blocked) = entry.get("blocked_by").and_then(Value::as_array) {
                    stack.extend(
                        blocked
                            .iter()
                            .filter_map(|v| v.as_str())
                            .map(str::to_string),
                    );
                }
            }
        }
    }
    Ok(())
}

/// `_resolve_asserted_id`: a caller-asserted reference must resolve through
/// the exact tiers, and never name the node itself.
pub fn resolve_asserted_id(
    token: &str,
    entries: &[Value],
    flag: &str,
    self_id: Option<&str>,
) -> Result<String, (String, i32)> {
    match resolve_tiers(entries, token) {
        Some(hit) => {
            let resolved = hit
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if let Some(self_id) = self_id {
                if resolved == self_id {
                    return Err((
                        format!("Error: {flag} cannot reference the node itself ({self_id})"),
                        1,
                    ));
                }
            }
            Ok(resolved)
        }
        None => Err((
            format!("Error: {flag} '{token}' does not resolve to a node"),
            1,
        )),
    }
}

/// The `(pr_number, pr_url)` refs one node carries: the primary pair first,
/// then every `additional_prs` entry, deduplicated by number.
pub(crate) fn node_pr_refs(node: &Value) -> Vec<(i64, Option<String>)> {
    let mut refs: Vec<(i64, Option<String>)> = Vec::new();
    let mut seen: std::collections::HashSet<i64> = Default::default();
    if let Some(n) = node.get("pr_number").and_then(Value::as_i64) {
        refs.push((
            n,
            node.get("pr_url")
                .and_then(Value::as_str)
                .map(str::to_string),
        ));
        seen.insert(n);
    }
    if let Some(extras) = node.get("additional_prs").and_then(Value::as_array) {
        for extra in extras {
            let Some(obj) = extra.as_object() else {
                continue;
            };
            // A reopen-demoted row carries its recorded outcome and the
            // history mark: record-keeping, not a promised ship; no gate
            // waits on it and no split counts it.
            if obj.get("history").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            if let Some(n) = obj.get("number").and_then(Value::as_i64) {
                if seen.insert(n) {
                    refs.push((
                        n,
                        obj.get("url").and_then(Value::as_str).map(str::to_string),
                    ));
                }
            }
        }
    }
    refs
}

/// Un-contain `node_id`, dropping the PR refs inherited from its owner so the
/// owner's merge cannot close it. The python twin lives in `graph/_contain.py`.
pub fn release_contained(entries: &mut [Value], node_id: &str) -> Result<(), String> {
    let idx = entries
        .iter()
        .position(|e| e.get("id").and_then(Value::as_str) == Some(node_id))
        .ok_or_else(|| format!("no node resolves to '{node_id}'"))?;
    let Some(owner_id) = entries[idx]
        .get("contained_in")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return Ok(());
    };
    entries[idx]
        .as_object_mut()
        .expect("row is an object")
        .remove("contained_in");
    let owner = entries
        .iter()
        .find(|e| e.get("id").and_then(Value::as_str) == Some(owner_id.as_str()))
        .cloned();
    let keys: std::collections::HashSet<(i64, String)> = owner
        .as_ref()
        .map(|o| {
            node_pr_refs(o)
                .into_iter()
                .map(|(n, u)| {
                    let slug = crate::backlog::pr_link::repo_slug_from_url(u.as_deref())
                        .unwrap_or_default()
                        .to_lowercase();
                    (n, slug)
                })
                .collect()
        })
        .unwrap_or_default();
    let own_number = entries[idx].get("pr_number").and_then(Value::as_i64);
    let own_slug = crate::backlog::pr_link::repo_slug_from_url(
        entries[idx].get("pr_url").and_then(Value::as_str),
    )
    .map(|s| s.to_lowercase());
    let own_in_keys = own_number
        .map(|n| keys.contains(&(n, own_slug.clone().unwrap_or_default())))
        .unwrap_or(false);
    let obj = entries[idx].as_object_mut().expect("row is an object");
    if own_in_keys {
        obj.insert("pr_number".into(), Value::Null);
        obj.insert("pr_url".into(), Value::Null);
        obj.insert("merge_status".into(), Value::Null);
    }
    if !keys.is_empty() {
        if let Some(extra) = obj.get("additional_prs").cloned() {
            let filtered = match extra {
                Value::Array(items) => Value::Array(
                    items
                        .into_iter()
                        .filter(|item| {
                            let Some(map) = item.as_object() else {
                                return false; // python drops non-dict rows here
                            };
                            let number: Option<i64> = map.get("number").and_then(Value::as_i64);
                            let slug: Option<String> = crate::backlog::pr_link::repo_slug_from_url(
                                map.get("url").and_then(Value::as_str),
                            )
                            .map(|s: String| s.to_lowercase());
                            match (number, slug) {
                                (Some(n), Some(s)) => !keys.contains(&(n, s)),
                                _ => true,
                            }
                        })
                        .collect(),
                ),
                other => other,
            };
            obj.insert("additional_prs".into(), filtered);
        }
    }
    obj.insert("released_from".into(), Value::String(owner_id));
    Ok(())
}

#[cfg(test)]
#[path = "node_ref_tests.rs"]
mod tests;
