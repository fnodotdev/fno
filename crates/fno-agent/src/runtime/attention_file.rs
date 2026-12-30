//! The question page format: one page per question in the vault's questions
//! folder, an index of wikilinks, and an Obsidian Base over the folder. The
//! renderer escapes `<`/`>` in every text field it writes, because Obsidian
//! reads an unescaped `<stage>` as an open HTML tag and every checkbox after
//! it stops working. The answer reader unescapes them. Every function here is
//! pure; the arm owns the disk.

use crate::attention::AttentionItem;
use crate::attention_route::Routing;

/// Angle brackets never reach the page raw: they become HTML entities the
/// answer reader unescapes, never tags Obsidian can eat.
pub fn escape_text(text: &str) -> String {
    text.replace('<', "&lt;").replace('>', "&gt;")
}

/// A clause the page joins with ". ": its own closing period is dropped, so
/// a template-shaped "<choice>." never renders "choice.. Next:".
fn clause(text: &str) -> String {
    let text = text.trim_end();
    match text.strip_suffix('.') {
        Some(rest) if !rest.ends_with('.') => escape_text(rest),
        _ => escape_text(text),
    }
}

/// The recommendation's reason without the "Option N, " lead the template
/// asks for, which the page already prints as "Recommended: N, because".
fn reason<'a>(why: &'a str, option: &str) -> &'a str {
    let Some(rest) = why.strip_prefix(format!("Option {option}").as_str()) else {
        return why;
    };
    if let Some(rest) = rest.strip_prefix(',') {
        let rest = rest.trim_start();
        return rest.strip_prefix("because ").unwrap_or(rest);
    }
    rest.strip_prefix(" because ").unwrap_or(why)
}

pub fn unescape_text(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">")
}

/// The page's title: the question's first prose line (a leading internal
/// dedupe bracket dropped, [`crate::attention::display_title`]), cut to 120
/// characters, with the characters that break wikilinks or headings removed.
pub fn page_title(question: &str) -> String {
    let first_line = crate::attention::display_title(question).trim().to_owned();
    let first_line = first_line.as_str();
    let cleaned: String = first_line
        .chars()
        .filter(|c| !matches!(c, '|' | '[' | ']' | '\n' | '\r'))
        .collect();
    cleaned.chars().take(120).collect()
}

// Obsidian hides %% comments even inside a command. Keep request text
// literal in Markdown and keep wikilink delimiters out of the index.
fn literal(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if r"&<>%|[]*_~`\#=".contains(c) {
            out.push_str(&format!("&#{};", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

pub(crate) fn index_title(item: &AttentionItem) -> String {
    if item.is_permission_ask() {
        literal(&item.title)
    } else {
        page_title(&item.title)
    }
}

/// The file-name slug for a page: a short kebab of the question, for the
/// `<ask date>-<id>-<slug>-<node>` page names.
pub fn page_slug(question: &str) -> String {
    let title = page_title(question);
    let mut out = String::new();
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= 24 {
            break;
        }
    }
    out.trim_matches('-').to_string()
}

/// Frontmatter keys for one page. Unknown keys a vault plugin stamps (an
/// `updated:` line) survive a close through the flattened map. `answer`,
/// `answered_at` and `recorded_by` are absent until close.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PageFront {
    pub question_id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub title: String,
    /// The question as a Base column (the ask cell), the user's wording.
    #[serde(default)]
    pub ask: String,
    /// The recommended option as a letter (a, b, c), a Base column.
    #[serde(default)]
    pub recommend: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub asked_at: String,
    /// Base columns beside the routing facts; both carry the ask time at
    /// render, and a vault plugin may stamp `updated` later.
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub updated: String,
    #[serde(default)]
    pub project: String,
    #[serde(default, rename = "harness_session_id")]
    pub harness_session_id: String,
    #[serde(default)]
    pub session_name: String,
    #[serde(default)]
    pub harness: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub node: String,
    #[serde(default)]
    pub blocks: Vec<String>,
    #[serde(default)]
    pub epic: String,
    #[serde(default)]
    pub team: String,
    #[serde(default)]
    pub lead: String,
    /// The arm identity that delivered this page (16 hex over the machine id
    /// and the agents home). Only the stamping arm lost-closes the page: two
    /// machines on one synced vault each read clean stores for the other's
    /// pages, and an unstamped page closes as lost only once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arm: Option<String>,
    /// The user's typed answer cell: a letter (a, b, c), a number, or words.
    /// An empty value is present from render so the Base shows the cell, and
    /// is never an answer (rule 8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_by: Option<String>,
    #[serde(flatten)]
    pub extra: serde_yaml_ng::Mapping,
}

/// The Base column letter for option `n` (1 -> a, 2 -> b, ...).
pub fn option_letter(n: u32) -> String {
    let idx = n.wrapping_sub(1);
    if idx < 26 {
        ((b'a' + idx as u8) as char).to_string()
    } else {
        n.to_string()
    }
}

/// The words a delegate answer records. Plain prose with no command names:
/// the clear checks answer text for authority claims.
pub const DELEGATE_TEXT: &str = "Delegated by the user: the team decides this if it is reversible (yes or costly) and asks the user again if it is not.";

/// The user's answer read out of one page.
#[derive(Debug, Clone, PartialEq)]
pub enum FileAnswer {
    None,
    /// Exactly one option ticked.
    Option(u32),
    /// Words the user wrote under `## Answer`.
    Words(String),
    /// The pin's `- [x] Done` ticked.
    Done,
    /// The user handed the question to the agents (the mux door only; the
    /// page parser never produces it).
    Delegate,
    /// Two or more options ticked; nothing records, one notice.
    TwoTicked,
}

fn fill_unknown(value: &str) -> String {
    if value.trim().is_empty() {
        "unknown".to_string()
    } else {
        value.to_string()
    }
}

fn fill_none(value: Option<&String>) -> String {
    match value {
        Some(v) if !v.trim().is_empty() => v.clone(),
        _ => "none".to_string(),
    }
}

/// Render one item to its page. Only what the asker gave renders: no filler
/// lines for an absent field. Routing facts freeze into the frontmatter at
/// write time.
pub fn render_page(item: &AttentionItem, routing: &Routing) -> String {
    let permission = item.is_permission_ask();
    let title = if permission {
        item.title.clone()
    } else {
        page_title(&item.title)
    };
    let render = |text: &str| {
        if permission {
            literal(text)
        } else {
            escape_text(text)
        }
    };
    let asker = item.asker.as_ref();
    let harness_session_id = asker.and_then(|a| a.session_id.clone()).unwrap_or_default();
    let session_name = routing
        .session_name
        .clone()
        .or_else(|| asker.map(|a| a.handle.clone()))
        .unwrap_or_default();
    let harness = routing
        .harness
        .clone()
        .or_else(|| asker.and_then(|a| a.harness.clone()))
        .unwrap_or_default();
    let node = item
        .node
        .as_deref()
        .filter(|n| !n.is_empty() && *n != "none")
        .map(str::to_string)
        .unwrap_or_default();

    let front = PageFront {
        question_id: item.id.clone(),
        kind: item.kind.clone(),
        status: "open".to_string(),
        title: escape_text(&title),
        ask: escape_text(&title),
        recommend: item
            .recommendation
            .as_ref()
            .map(|r| option_letter(r.option))
            .unwrap_or_default(),
        aliases: vec![escape_text(&title)],
        asked_at: item.created_at.clone(),
        created: item.created_at.clone(),
        updated: item.created_at.clone(),
        project: item.project.clone(),
        harness_session_id: fill_unknown(&harness_session_id),
        session_name: fill_unknown(&session_name),
        harness: fill_unknown(&harness),
        model: fill_unknown(&routing.model.as_deref().unwrap_or("")),
        node: fill_none(if node.is_empty() { None } else { Some(&node) }),
        blocks: item.blocks.clone(),
        epic: fill_none(routing.epic.as_ref()),
        team: fill_none(routing.team.as_ref()),
        lead: fill_none(routing.lead.as_ref()),
        arm: None,
        answer: Some(String::new()),
        answered_at: None,
        recorded_by: None,
        extra: serde_yaml_ng::Mapping::new(),
    };
    // The Base's answer cell reads one column per option: `a`, `b`, `c`, ...
    let mut front = front;
    for option in &item.options {
        front.extra.insert(
            serde_yaml_ng::Value::String(option_letter(option.n)),
            serde_yaml_ng::Value::String(escape_text(&option.text)),
        );
    }
    let front_yaml = serde_yaml_ng::to_string(&front).unwrap_or_default();

    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(front_yaml.trim_end());
    out.push_str("\n---\n\n");
    out.push_str("# ");
    out.push_str(&render(&title));
    out.push('\n');

    if item.kind == "pin" {
        let ask = item
            .body
            .as_deref()
            .filter(|b| !b.is_empty())
            .unwrap_or(&item.title);
        out.push_str("\n## Action\n\n");
        out.push_str(&escape_text(ask));
        out.push_str(
            "\n\n## Answer\n\n- [ ] Done\n<!-- Tick Done, or write your answer below. -->\n",
        );
        return out;
    }

    if let Some(body) = item.body.as_deref().filter(|b| !b.is_empty()) {
        out.push('\n');
        out.push_str(&render(body));
        out.push('\n');
    }
    if let Some(evidence) = item.evidence.as_deref().filter(|_| permission) {
        out.push_str("\n## Evidence\n\n");
        out.push_str(&literal(evidence));
        out.push('\n');
    }

    // The copies carry the question id in their names, so the bare name
    // resolves to one file in the vault.
    if !item.images.is_empty() {
        out.push_str("\n## Screens\n\n");
        for path in &item.images {
            let name = path.rsplit('/').next().unwrap_or(path);
            out.push_str(&format!("![[{name}]]\n"));
        }
    }

    if !item.options.is_empty() {
        out.push_str("\n## Options\n\n");
        for option in &item.options {
            out.push_str(&format!("- [ ] {}. {}", option.n, clause(&option.text)));
            if let Some(next) = option.next.as_deref().filter(|n| !n.is_empty()) {
                out.push_str(&format!(". Next: {}", clause(next)));
            }
            if !option.pros.is_empty() {
                out.push_str(&format!(". Pro: {}", clause(&option.pros.join("; "))));
            }
            if !option.cons.is_empty() {
                out.push_str(&format!(". Con: {}", clause(&option.cons.join("; "))));
            }
            out.push('\n');
        }
    }

    let mut context: Vec<String> = Vec::new();
    if let Some(b) = item.blocked_because.as_deref().filter(|b| !b.is_empty()) {
        context.push(format!("Blocked because: {}", escape_text(b)));
    }
    if let Some(r) = item.options_rationale.as_deref().filter(|r| !r.is_empty()) {
        context.push(format!("Why these options: {}", escape_text(r)));
    }
    if let Some(rec) = &item.recommendation {
        if !rec.why.is_empty() {
            let mut line = format!(
                "Recommended: {}, because {}",
                rec.option,
                clause(reason(&rec.why, &rec.option.to_string()))
            );
            if let Some(d) = rec.downside.as_deref().filter(|d| !d.is_empty()) {
                line.push_str(&format!(". Downside: {}", clause(d)));
            }
            line.push('.');
            context.push(line);
        }
    }
    if let Some(u) = item.unknowns.as_deref().filter(|u| !u.is_empty()) {
        context.push(format!("Not thought through: {}", escape_text(u)));
    }
    if let Some(rev) = item.reversible.as_deref().filter(|r| !r.is_empty()) {
        let mut line = format!("Reversible: {}", escape_text(rev));
        if let Some(c) = item.cost_if_wrong.as_deref().filter(|c| !c.is_empty()) {
            line.push_str(&format!(". Cost if wrong: {}", escape_text(c)));
        }
        context.push(line);
    }
    if let Some(m) = item.meanwhile.as_deref().filter(|m| !m.is_empty()) {
        context.push(format!("Meanwhile: {}", escape_text(m)));
    }
    if !context.is_empty() {
        out.push_str("\n## Context\n\n");
        for line in &context {
            out.push_str(line);
            out.push('\n');
        }
    }

    out.push_str("\n## Answer\n\n");
    out.push_str("<!-- Tick one option above, or write your answer below. -->\n");
    out
}

/// Split a page into its frontmatter and body. `None` when there is no
/// frontmatter or no `question_id`, so non-page files never parse as pages.
pub fn parse_page(text: &str) -> Option<(PageFront, String)> {
    let text = text.strip_prefix("\u{feff}").unwrap_or(text);
    let mut lines = text.lines();
    if !lines.next()?.trim().ends_with("---") {
        return None;
    }
    let mut front = String::new();
    let mut closed = false;
    for line in lines.by_ref() {
        if line.trim() == "---" {
            closed = true;
            break;
        }
        front.push_str(line);
        front.push('\n');
    }
    if !closed {
        return None;
    }
    let rest: String = lines.collect::<Vec<_>>().join("\n");
    let front: PageFront = serde_yaml_ng::from_str(&front).ok()?;
    if front.question_id.trim().is_empty() {
        return None;
    }
    Some((front, rest))
}

/// Hash of the body only, so a frontmatter stamp never restarts a settle
/// window.
pub fn body_hash(text: &str) -> u64 {
    let body = match parse_page(text) {
        Some((_, body)) => body,
        None => text.to_string(),
    };
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in body.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// The settle key: the body hash mixed with the typed `answer` cell, so a
/// Base edit restarts the settle window but a vault plugin's frontmatter
/// stamp does not.
pub fn settle_key(text: &str) -> u64 {
    let cell = parse_page(text)
        .and_then(|(front, _)| front.answer)
        .unwrap_or_default();
    let mut key = body_hash(text);
    for byte in cell.as_bytes() {
        key ^= u64::from(*byte).wrapping_mul(0x9e3779b97f4a7c15);
        key = key.rotate_left(7);
    }
    key
}

/// One section of the body, as its trimmed lines after the `## <name>`
/// heading and before the next heading.
fn section<'a>(body: &'a str, name: &str) -> Option<Vec<&'a str>> {
    let mut lines = body.lines().peekable();
    while let Some(line) = lines.next() {
        if line.trim() == format!("## {name}") {
            let mut out: Vec<&str> = Vec::new();
            for line in lines.by_ref() {
                if line.trim_start().starts_with("## ") {
                    break;
                }
                out.push(line);
            }
            return Some(out);
        }
    }
    None
}

/// One typed answer: a single letter (a, b, c) or digit maps to its option,
/// any other text reads as words. The page cell and the chat lane both read
/// through here, so a reply means the same thing on every surface.
pub fn parse_answer_text(text: &str) -> FileAnswer {
    let cell = text.trim();
    let lowered = cell.to_ascii_lowercase();
    if lowered.len() == 1 {
        let c = lowered.as_bytes()[0];
        if c.is_ascii_lowercase() {
            return FileAnswer::Option(u32::from(c - b'a' + 1));
        }
        if c.is_ascii_digit() {
            return cell
                .parse::<u32>()
                .map(FileAnswer::Option)
                .unwrap_or(FileAnswer::Words(unescape_text(cell)));
        }
    }
    FileAnswer::Words(unescape_text(cell))
}

/// The user's answer read out of one page. The typed `answer` cell in the
/// frontmatter reads first: a letter (a, b, c) or a number maps to its
/// option, any other words read as the answer, and an empty cell is never an
/// answer (rule 8). Then the body: an unticked `- [ ]` line, option or not,
/// is never an answer. Precedence: cell, then `Done`, then one tick, then
/// body words; two or more ticks record nothing.
pub fn read_page_answer(text: &str) -> FileAnswer {
    let Some((front, body)) = parse_page(text) else {
        return FileAnswer::None;
    };
    if let Some(cell) = front
        .answer
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
    {
        return parse_answer_text(cell);
    }
    let mut ticked: Vec<u32> = Vec::new();
    if let Some(lines) = section(&body, "Options") {
        for line in lines {
            let t = line.trim_start();
            if let Some(rest) = t
                .strip_prefix("- [x] ")
                .or_else(|| t.strip_prefix("- [X] "))
            {
                if let Some(n) = rest
                    .split('.')
                    .next()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                {
                    ticked.push(n);
                }
            }
            // An unticked `- [ ]` line is never an answer.
        }
    }
    if ticked.len() >= 2 {
        return FileAnswer::TwoTicked;
    }
    let mut done = false;
    let mut words: Vec<String> = Vec::new();
    if let Some(lines) = section(&body, "Answer") {
        for line in lines {
            let t = line.trim();
            if t.is_empty() || t.starts_with("<!--") || t.starts_with("Recorded:") {
                continue;
            }
            if t.starts_with("- [x] Done") || t.starts_with("- [X] Done") {
                done = true;
                continue;
            }
            if t.starts_with("- [ ] Done") {
                continue;
            }
            if let Some(rest) = t.strip_prefix("- ") {
                // A ticked sub-task the user added: words.
                let w = unescape_text(rest.trim());
                if !w.is_empty() {
                    words.push(w);
                }
                continue;
            }
            words.push(unescape_text(t));
        }
    }
    if done {
        return FileAnswer::Done;
    }
    if ticked.len() == 1 {
        return FileAnswer::Option(ticked[0]);
    }
    if words.is_empty() {
        FileAnswer::None
    } else {
        FileAnswer::Words(words.join(" "))
    }
}

/// Serialize the front back under `---` fences around `body`.
fn page_with_front(front: &PageFront, body: &str) -> Option<String> {
    let yaml = serde_yaml_ng::to_string(front).ok()?;
    let mut out = String::from("---\n");
    out.push_str(yaml.trim_end());
    out.push_str("\n---\n");
    out.push_str(body);
    Some(out)
}

/// Set the four close keys in the frontmatter, keep every other key, and
/// append the receipt (`Recorded: ...`, built by the caller) as the last
/// line under `## Answer`.
pub fn close_page(
    text: &str,
    status: &str,
    answer: &str,
    answered_at: &str,
    recorded_by: &str,
    receipt: &str,
) -> String {
    let Some((mut front, body)) = parse_page(text) else {
        return text.to_string();
    };
    front.status = status.to_string();
    front.answer = (!answer.is_empty()).then(|| answer.to_string());
    front.answered_at = (!answered_at.is_empty()).then(|| answered_at.to_string());
    front.recorded_by = (!recorded_by.is_empty()).then(|| recorded_by.to_string());
    let Some(out) = page_with_front(&front, &body) else {
        return text.to_string();
    };
    let mut out = out.trim_end().to_string();
    out.push_str("\n\n");
    out.push_str(receipt);
    out.push('\n');
    out
}

/// Stamp the delivering arm's identity into an open page's frontmatter.
/// Delivery is the only writer of the stamp, and the stamp later decides
/// who may lost-close the page: only the arm that wrote it.
pub fn stamp_arm(text: &str, arm: &str) -> String {
    let Some((mut front, body)) = parse_page(text) else {
        return text.to_string();
    };
    front.arm = Some(arm.to_string());
    page_with_front(&front, &body).unwrap_or_else(|| text.to_string())
}

/// The page with one more alias, the rest unchanged.
pub fn add_alias(text: &str, alias: &str) -> String {
    let Some((mut front, body)) = parse_page(text) else {
        return text.to_string();
    };
    front.aliases.push(alias.to_string());
    page_with_front(&front, &body).unwrap_or_else(|| text.to_string())
}

/// One open row for the index.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexEntry {
    /// The file stem, so the wikilink resolves in Obsidian.
    pub stem: String,
    pub id: String,
    pub title: String,
    pub kind: String,
    pub blocks: Vec<String>,
    pub lead: String,
    /// The page's ask time; the index sorts newest first.
    pub created: String,
}

/// One closed row for the index.
#[derive(Debug, Clone, PartialEq)]
pub struct DoneEntry {
    pub stem: String,
    pub id: String,
    pub title: String,
    pub status: String,
    pub answered_at: String,
    pub answer: String,
}

fn index_line(entry: &IndexEntry) -> String {
    let mut line = format!("- [[{}|{}]] · {}", entry.stem, entry.title, entry.kind);
    if !entry.blocks.is_empty() {
        line.push_str(&format!(" · blocks {}", entry.blocks.join(", ")));
    }
    line.push_str(&format!(" · {}", entry.lead));
    line
}

/// The generated index page: one wikilink per open page, then the 20 most
/// recent closed pages.
pub fn render_index(open: &[IndexEntry], done: &[DoneEntry]) -> String {
    let mut open: Vec<&IndexEntry> = open.iter().collect();
    open.sort_by(|a, b| b.created.cmp(&a.created));
    let mut out = String::new();
    out.push_str("---\nfno_generated: questions-index\n---\n");
    out.push_str("<!-- GENERATED by the fno attention arm - edits are overwritten. -->\n\n");
    out.push_str(&format!("## Open ({})\n\n", open.len()));
    for entry in open {
        out.push_str(&index_line(entry));
        out.push('\n');
    }
    out.push_str("\n## Done\n\n");
    for entry in done.iter().take(20) {
        let date = entry.answered_at.chars().take(10).collect::<String>();
        let answer: String = entry.answer.chars().take(60).collect();
        out.push_str(&format!(
            "- [[{}|{}]] · {} {} · {}\n",
            entry.stem, entry.title, entry.status, date, answer
        ));
    }
    out
}

/// `index` with the Open row `is_row` names moved to Done and the Open count
/// lowered. `None` when no Open row matches, or the file is not generated.
pub(crate) fn index_closing(index: &str, is_row: &dyn Fn(&str) -> bool) -> Option<String> {
    if !index.contains("GENERATED") {
        return None;
    }
    let mut closed: Vec<String> = Vec::new();
    let mut open = false;
    let mut lines: Vec<String> = Vec::new();
    for line in index.lines() {
        if line.starts_with("## ") {
            open = line.starts_with("## Open");
        }
        let row = line
            .strip_prefix("- [[")
            .and_then(|r| r.split_once("]]"))
            .filter(|(wiki, _)| open && wiki.split_once('|').is_some_and(|(s, _)| is_row(s)));
        match row {
            Some((wiki, _)) => closed.push(format!("- [[{wiki}]] · closed")),
            None => lines.push(line.to_string()),
        }
    }
    if closed.is_empty() {
        return None;
    }
    let left = lines
        .iter()
        .skip_while(|l| !l.starts_with("## Open"))
        .skip(1)
        .take_while(|l| !l.starts_with("## "))
        .filter(|l| l.starts_with("- [["))
        .count();
    let mut out = String::new();
    for line in lines {
        if line.starts_with("## Open") {
            out.push_str(&format!("## Open ({left})\n"));
            continue;
        }
        out.push_str(&line);
        out.push('\n');
        if line.starts_with("## Done") {
            out.push('\n');
            for row in closed.drain(..) {
                out.push_str(&row);
                out.push('\n');
            }
        }
    }
    Some(out)
}

/// The Obsidian Base over the questions folder.
pub const BASE: &str = r#"# GENERATED by the fno attention arm - edits are overwritten.
filters:
  and:
    - 'file.hasProperty("question_id")'
    - 'file.inFolder(this.file.folder)'
formulas:
  question: 'file.asLink(if(ask, ask, title))'
  age_days: 'if(asked_at, (now() - date(asked_at)).days.round(0), "")'
properties:
  formula.question:
    displayName: Question
  formula.age_days:
    displayName: "Age (d)"
  recommend:
    displayName: Rec
  a:
    displayName: "Option a"
  b:
    displayName: "Option b"
  c:
    displayName: "Option c"
views:
  - type: table
    name: "Needs you"
    filters:
      and:
        - 'status == "open"'
    order:
      - formula.question
      - recommend
      - a
      - b
      - c
      - node
      - lead
      - formula.age_days
    sort:
      - property: asked_at
        direction: DESC
  - type: table
    name: "Open by lead"
    filters:
      and:
        - 'status == "open"'
    groupBy:
      property: lead
      direction: ASC
    order:
      - formula.question
      - recommend
      - node
      - formula.age_days
    sort:
      - property: asked_at
        direction: DESC
  - type: table
    name: "Open by node"
    filters:
      and:
        - 'status == "open"'
    groupBy:
      property: node
      direction: ASC
    order:
      - formula.question
      - recommend
      - lead
      - formula.age_days
    sort:
      - property: asked_at
        direction: DESC
  - type: table
    name: Answered
    filters:
      and:
        - 'status != "open"'
    limit: 50
    order:
      - formula.question
      - answer
      - answered_at
      - node
    sort:
      - property: answered_at
        direction: DESC
  - type: cards
    name: Board
    groupBy:
      property: status
      direction: ASC
    order:
      - formula.question
      - recommend
      - node
      - formula.age_days
    sort:
      - property: asked_at
        direction: DESC
"#;

pub fn has_conflict_markers(text: &str) -> bool {
    text.contains("<<<<<<<")
}

#[cfg(test)]
#[path = "attention_file_tests.rs"]
mod tests;
