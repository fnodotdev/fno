//! The delivered mail header: one backticked first line,
//! `` `@candor · fmail-0badc0de1234` ``, where the `<fno_mail>` tag used to
//! open the turn.
//!
//! The header replaces the tag at the source (the envelope renderer writes
//! it; no display-time rewrite). User law d-b720d23c: the header carries
//! exactly two facts, the sender (the shape, and who to answer) and the
//! msg id (reply resolution and drain dedup join on it). The turn's last
//! line, outside the header, names the reply command
//! (`reply: fno mail reply --to <id>`); readers strip it. When a body is
//! present the subject drops - the body IS the content - and the body
//! follows whole. A header-only mail (empty body) keeps a third field:
//! the sender's `--subject`, else the summary, because there is no body
//! to carry the message.
//!
//! A body can never forge one: any line shaped like a header inside a sent
//! body refuses the send, the same rule as the tag-in-body refusal it
//! replaces (the forged tag could read as a second message; so can the
//! header line). Older transcripts keep the three-field form (sender · id
//! · subject); the readers below still parse it.

use serde_json::Value;

use crate::mail_ids::{ascii_lower, attr_in, header_fields, opens_tag, split_header_span};
pub use crate::mail_ids::{delivered_msg_id_with, ids_in_text_with, is_header_line};

/// The summary cut: at most this many words of the body's first sentence.
pub const SUMMARY_MAX_WORDS: usize = 12;

/// The reply line a delivered turn ends with. The header keeps its two
/// facts; this last line names the command that answers by mail, so a receiver
/// does not answer in its own pane.
pub const REPLY_TRAILER_PREFIX: &str = "reply: fno mail reply --to ";

/// The trailing reply line for message `id`.
pub fn reply_trailer(id: &str) -> String {
    format!("{REPLY_TRAILER_PREFIX}{id}")
}

/// `body` without its last line when that line is a reply trailer. Readers
/// call this before any other body step, so a stored turn reads as the
/// sender wrote it.
pub fn strip_reply_trailer(body: &str) -> &str {
    let trimmed = body.trim_end_matches(['\r', '\n']);
    let (head, last) = trimmed.rsplit_once('\n').unwrap_or(("", trimmed));
    if last.starts_with(REPLY_TRAILER_PREFIX) {
        head
    } else {
        body
    }
}

/// Which spelling a delivered header's sender takes: fno-mail owns the type,
/// since only fno-mail builds a live turn.
pub use fno_mail::turn::HeaderForm;

/// The body's summary: its first sentence, cut to at most 12 words. A body
/// with no sentence end, or one that opens with a code fence or a bare URL,
/// takes its first line cut at 12 words; a body empty after trimming
/// summarizes as `(empty)`.
pub fn summary_of(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return "(empty)".to_string();
    }
    // A backtick in the cut text renders as a single quote, so the summary
    // can never close the header's inline code early (AC6-HP).
    let first_sentence = first_sentence_of(trimmed).replace('`', "'");
    cut_words(&first_sentence, SUMMARY_MAX_WORDS)
}

#[derive(serde::Deserialize)]
pub struct HeldMessage {
    pub sender: String,
    pub sent_at: String,
    pub id: String,
    pub body: String,
}

#[derive(serde::Deserialize)]
pub struct HeldRelease {
    pub held_for_s: i64,
    pub harness: Option<String>,
    pub messages: Vec<HeldMessage>,
}

/// Render one held-mail delivery with the original message identities intact.
/// The framing line describes the delay and keeps the true total; every
/// following header belongs to the sender and id of one message from the
/// bus. Near-identical repeats from one sender collapse (user 2026-11-09:
/// 26 wake mails drowned the one mail that mattered): bodies whose
/// digit-and-whitespace shape matches group into one backticked fold line
/// (`` `name x26, newest 119m` ``) trailing the whole-rendered unique mail.
pub fn render_held_release(release: &HeldRelease) -> String {
    render_held_release_at(
        release,
        chrono::Local::now().fixed_offset(),
        crate::numbers::mail_token,
    )
}

/// [`render_held_release`] against a fixed clock, so the fold line's
/// `newest` age is testable, with the id token under the caller's control:
/// delivery passes the minting number token, a test passes identity.
pub fn render_held_release_at(
    release: &HeldRelease,
    now: chrono::DateTime<chrono::FixedOffset>,
    token: impl Fn(&str) -> String,
) -> String {
    let mut messages: Vec<&HeldMessage> = release.messages.iter().collect();
    messages.sort_by(|left, right| {
        match (parse_sent_at(&left.sent_at), parse_sent_at(&right.sent_at)) {
            (Some(left), Some(right)) => left.cmp(&right),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
    });
    let sent: Vec<String> = messages
        .iter()
        .map(|message| local_sent_time(&message.sent_at))
        .collect();
    let sent_range = match (sent.first(), sent.last()) {
        (Some(first), Some(last)) if first != last => format!("{first} to {last}"),
        (Some(first), _) => first.clone(),
        _ => "unknown".to_string(),
    };
    let minutes = if release.held_for_s > 0 {
        (release.held_for_s + 59) / 60
    } else {
        0
    };
    let count = messages.len();
    let form = release
        .harness
        .as_deref()
        .and_then(crate::harness_capabilities::packaged_mail_header_at)
        .map(|at| {
            if at {
                HeaderForm::Mention
            } else {
                HeaderForm::Plain
            }
        })
        .unwrap_or(HeaderForm::Mention);
    let mut lines = vec![format!(
        "Mail: {count} held messages · sent {sent_range} · held {minutes}m"
    )];
    struct Item {
        bare: String,
        sent: Option<chrono::DateTime<chrono::FixedOffset>>,
        summary: Option<String>,
        body: String,
    }
    let items: Vec<Item> = messages
        .iter()
        .map(|message| {
            let body = unwrap_held_body(&message.body);
            let (body, existing_header) = strip_leading_header(&body);
            let body = strip_reply_trailer(&body).to_string();
            // The bus row's sender is the raw session handle; the live header
            // carried the name. Trust that name only when the header's id is
            // this message's id, so a forged body cannot rename its sender.
            let named = existing_header
                .as_deref()
                .and_then(|header| header_sender_for(header, &message.id));
            Item {
                bare: named
                    .unwrap_or_else(|| crate::system_sender::canonical(&message.sender))
                    .to_string(),
                sent: parse_sent_at(&message.sent_at),
                summary: existing_header.and_then(|header| header_summary(&header)),
                body,
            }
        })
        .collect();
    type Member = (usize, Option<chrono::DateTime<chrono::FixedOffset>>);
    let mut groups: std::collections::HashMap<(String, String), Vec<Member>> =
        std::collections::HashMap::new();
    for (index, item) in items.iter().enumerate() {
        groups
            .entry((item.bare.clone(), body_shape(&item.body)))
            .or_default()
            .push((index, item.sent));
    }
    let folded: std::collections::HashSet<usize> = groups
        .values()
        .filter(|group| group.len() > 1)
        .flat_map(|group| group.iter().map(|(index, _)| *index))
        .collect();
    for (index, (message, item)) in messages.iter().zip(items.iter()).enumerate() {
        if folded.contains(&index) {
            continue;
        }
        // The law form: a bodied header names sender and id, the body rides
        // whole; a header-only message keeps a third field, legacy summary first.
        let third = header_third_field(None, &item.body)
            .map(|summary| item.summary.clone().unwrap_or(summary));
        lines.push(render_header(
            form,
            &item.bare,
            &token(&message.id),
            third.as_deref(),
        ));
        lines.push(item.body.clone());
        lines.push(reply_trailer(&token(&message.id)));
    }
    // Fold lines trail the whole-rendered unique mail, oldest newest first
    // (the locked held-mail ruling's order), name as the tiebreak. A group
    // whose newest sent_at never parses keeps rendering whole: the fold
    // line's `newest` age must stay truthful.
    let mut folds: Vec<(&(String, String), &Vec<Member>)> = groups
        .iter()
        .filter(|(_, group)| group.len() > 1)
        .filter(|(_, group)| group.iter().any(|(_, sent)| sent.is_some()))
        .collect();
    folds.sort_by(|left, right| {
        let newest = |group: &Vec<Member>| group.iter().filter_map(|(_, sent)| *sent).max();
        newest(left.1)
            .cmp(&newest(right.1))
            .then_with(|| left.0.cmp(right.0))
    });
    for ((bare, _), group) in folds {
        let newest = group
            .iter()
            .filter_map(|(_, sent)| *sent)
            .max()
            .expect("retained only groups with a parsed sent_at");
        let seconds = (now - newest).num_seconds().max(0);
        let age = (seconds + 59) / 60;
        let ids = group
            .iter()
            .filter_map(|(index, _)| messages.get(*index))
            .map(|message| token(&message.id))
            .collect::<Vec<_>>()
            .join(",");
        lines.push(fold_line(bare, group.len(), age, &ids));
    }
    lines.join("\n")
}

/// The fold's grouping shape: every digit run collapses to one `#` and every
/// whitespace run to one space, so wake mails that differ only in their
/// minute count share a shape. Bodies differing any other way never group.
fn body_shape(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut digits = false;
    let mut space = false;
    for c in body.chars() {
        if c.is_ascii_digit() {
            if !digits {
                out.push('#');
                digits = true;
            }
            space = false;
        } else if c.is_whitespace() {
            if !space {
                out.push(' ');
                space = true;
            }
            digits = false;
        } else {
            out.push(c);
            digits = false;
            space = false;
        }
    }
    out
}

fn local_sent_time(value: &str) -> String {
    parse_sent_at(value)
        .map(|stamp| {
            stamp
                .with_timezone(&chrono::Local)
                .format("%H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "unknown".to_string())
}

/// The inner text of a body that is exactly one legacy paired envelope,
/// else the body unchanged. A body with prose around the envelope stays.
fn strip_paired_envelope(body: &str) -> String {
    let trimmed = body.trim();
    let Some(block) = paired_envelope_block(trimmed) else {
        return body.to_string();
    };
    if block != trimmed {
        return body.to_string();
    };
    let Some(open_end) = block.find('>') else {
        return body.to_string();
    };
    block[open_end + 1..block.len() - "</fno_mail>".len()].to_string()
}

fn unwrap_held_body(body: &str) -> String {
    strip_paired_envelope(body)
}
/// The one fold form: `` `name x26, newest 119m, ids a,b` ``.
fn fold_line(name: &str, count: usize, newest_min: i64, ids: &str) -> String {
    format!("`{name} x{count}, newest {newest_min}m, ids {ids}`")
}

/// One stored (`routine`) bus row, as the prompt drain read it.
pub(crate) struct StoredRow<'a> {
    pub(crate) from: &'a str,
    pub(crate) id: &'a str,
    pub(crate) ts: &'a str,
    pub(crate) body: &'a str,
}

/// Stored notices as one line per sender, in first-arrival order. A lone row
/// keeps its text on that line; repeats fold to a count, and `fno mail show`
/// reaches each full text by id.
pub(crate) fn stored_lines(
    rows: &[StoredRow<'_>],
    now: chrono::DateTime<chrono::FixedOffset>,
) -> Vec<String> {
    let mut senders: Vec<&str> = Vec::new();
    for row in rows {
        if !senders.contains(&row.from) {
            senders.push(row.from);
        }
    }
    senders
        .into_iter()
        .map(|sender| {
            let own: Vec<&StoredRow<'_>> = rows.iter().filter(|row| row.from == sender).collect();
            if let [one] = own.as_slice() {
                let body = one.body.split_whitespace().collect::<Vec<_>>().join(" ");
                return format!("{sender}: {body}  id:{}", one.id);
            }
            let newest = own.iter().filter_map(|row| parse_sent_at(row.ts)).max();
            let age = newest.map_or(0, |at| ((now - at).num_seconds().max(0) + 59) / 60);
            let ids = own.iter().map(|row| row.id).collect::<Vec<_>>().join(",");
            fold_line(sender, own.len(), age, &ids)
        })
        .collect()
}

fn parse_sent_at(value: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    chrono::DateTime::parse_from_rfc3339(value).ok()
}

/// The body a reader sees: a leading delivered-header line is removed, a
/// fence that wraps the whole body under the header (the pane lane's
/// framing) is stripped, a header whose summary was also pasted as the
/// body's own first line loses that repeat, and a body that is exactly one
/// legacy paired envelope reads as its inner text at render time (the
/// operator's 2026-10-05 ask: the raw tag never shows again; `chats migrate
/// --envelopes` still rewrites the bytes at rest).
pub fn display_body(body: &str) -> String {
    let (rest, header) = strip_leading_header(body);
    let rest = strip_body_fence(strip_reply_trailer(&rest)).to_string();
    let rest = strip_paired_envelope(&rest);
    match header.as_deref().and_then(header_summary) {
        Some(summary) => strip_display_repeat(&rest, &summary),
        None => rest,
    }
}

fn strip_leading_header(body: &str) -> (String, Option<String>) {
    let Some((header, rest)) = body.split_once('\n') else {
        return (body.to_string(), None);
    };
    if !is_header_line(header) {
        return (body.to_string(), None);
    }
    (rest.to_string(), Some(header.to_string()))
}

/// A pane-delivered body rides inside a backtick fence one run longer than
/// any run it holds, and the pane lane marks its OPEN fence `fno-pane`.
/// Only that marked shape strips: a body's own fenced code block (no
/// marker) keeps its fences. The close is a bare run at least as long as
/// the open.
fn strip_body_fence(body: &str) -> &str {
    let Some((first, rest)) = body.split_once('\n') else {
        return body;
    };
    let Some(open) = first.strip_suffix("fno-pane") else {
        return body;
    };
    if open.is_empty() || !open.bytes().all(|b| b == b'`') {
        return body;
    }
    let Some((inner, last)) = rest.rsplit_once('\n') else {
        return body;
    };
    if !last.is_empty() && last.len() >= open.len() && last.bytes().all(|b| b == b'`') {
        inner
    } else {
        body
    }
}

/// The sender a stripped header named, without its `@`, when the header's
/// id is `id`.
fn header_sender_for<'a>(header: &'a str, id: &str) -> Option<&'a str> {
    let (inner, _) = split_header_span(header.trim())?;
    let (sender, header_id, _) = header_fields(inner)?;
    let bare = sender.strip_prefix('@').unwrap_or(sender);
    (crate::numbers::mail_hash(header_id) == id && !bare.is_empty()).then_some(bare)
}

fn header_summary(header: &str) -> Option<String> {
    let (inner, _) = split_header_span(header.trim())?;
    let (_, _, subject) = header_fields(inner)?;
    let subject = subject?;
    Some(cut_words(subject, SUMMARY_MAX_WORDS).replace('`', "'"))
}

/// The display-time repeat strip: the header's summary repeats only as the
/// body's own whole first line (`summary\nrest`) - the projection shows
/// the body without the header, so a sentence that merely prefixes a
/// longer first line is body text and stays, and a body that is nothing
/// but the summary stays too. This serves stored legacy three-field
/// headers; the law form carries no summary to repeat.
fn strip_display_repeat(body: &str, summary: &str) -> String {
    if summary.is_empty() {
        return body.to_string();
    }
    let leading_len = body.len() - body.trim_start().len();
    let (leading, content) = body.split_at(leading_len);
    let Some(rest) = content.strip_prefix(summary) else {
        return body.to_string();
    };
    let Some(rest) = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))
    else {
        return body.to_string();
    };
    if rest.is_empty() {
        return body.to_string();
    }
    format!("{leading}{rest}")
}

/// The first sentence: up to the first `.`, `!` or `?` that ends a word
/// (so `e.g.` mid-line does not end one), else the first line.
fn first_sentence_of(text: &str) -> String {
    let head = text.lines().next().unwrap_or(text);
    let mut end = head.len();
    for (idx, ch) in head.char_indices() {
        if matches!(ch, '.' | '!' | '?') {
            let boundary = head[idx + ch.len_utf8()..]
                .chars()
                .next()
                .map(|next| next.is_whitespace() || next == '`')
                .unwrap_or(true);
            // A single letter before the period (an initial, or the g in
            // e.g.) means the period is not a sentence end.
            let word_len = head[..idx]
                .chars()
                .rev()
                .take_while(|c| c.is_alphanumeric())
                .count();
            if boundary && word_len != 1 {
                end = idx + ch.len_utf8();
                break;
            }
        }
    }
    head[..end].trim().to_string()
}

/// The first `max` words, words split on whitespace.
fn cut_words(text: &str, max: usize) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() <= max {
        return text.trim().to_string();
    }
    words[..max].join(" ")
}

/// A remote sender's address split into its host and session handle:
/// `u:mac2/1683f144` gives `("mac2", "1683f144")`. `None` for any
/// address without the `user:host/handle` shape.
pub fn remote_parts(from: &str) -> Option<(&str, &str)> {
    let (_, rest) = from.split_once(':')?;
    let (host, handle) = rest.split_once('/')?;
    (!host.is_empty() && !handle.is_empty()).then_some((host, handle))
}

/// The rendered header line, backticks included, no trailing newline. The
/// third field rides only when the caller passes one
/// ([`header_third_field`] decides): a bodied mail's header is the law's
/// two-field form.
pub fn render_header(
    form: HeaderForm,
    sender: &str,
    msg_id: &str,
    subject: Option<&str>,
) -> String {
    let who = match form {
        HeaderForm::Mention => format!("@{sender}"),
        HeaderForm::Plain => sender.to_string(),
    };
    match subject {
        Some(subject) => format!("`{who} · {msg_id} · {subject}`"),
        None => format!("`{who} · {msg_id}`"),
    }
}

/// The header's third field: the sender's subject when one was given, else
/// the body's first sentence. A whitespace-only subject reads as none.
pub fn header_subject(subject: Option<&str>, body: &str) -> String {
    match subject.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => s.to_string(),
        None => summary_of(body),
    }
}

/// The header's third field under user law d-b720d23c: `None` when a body
/// is present - the header names sender and id only, and the body carries
/// the content whole. A header-only mail (empty body) keeps the third
/// field, because there is no body to carry the message.
pub fn header_third_field(subject: Option<&str>, body: &str) -> Option<String> {
    if body.trim().is_empty() {
        Some(header_subject(subject, body))
    } else {
        None
    }
}

/// True when any line of `body` is shaped like a delivered header. A send
/// carrying one refuses: a body cannot forge a second message's first line.
pub fn body_holds_header_line(body: &str) -> bool {
    body.lines().any(is_header_line)
}

/// True when the whole line reads as a held-release fold line: one
/// backticked span `` `name x3, newest 5m` ``. Fold lines never read as a
/// header (no ` · `-separated id field) or as a framing line (no
/// ` held messages · `), and a body holding one refuses to send: a folded
/// release reads that line as the fold section's start.
pub fn is_held_release_fold_line(line: &str) -> bool {
    held_release_fold_count(line).is_some()
}

/// True when any line of `body` is shaped like a release fold line. A send
/// carrying one refuses: the fold shape must stay the renderer's alone.
pub fn body_holds_fold_line(body: &str) -> bool {
    body.lines().any(is_held_release_fold_line)
}

/// How a delivered turn is framed. `Header` is the new first line, `LegacyTag`
/// the `<fno_mail ...>` open this design retires (old transcripts keep it),
/// `CrossSession` the ask-lane relay framing that never changes. `Bare` is
/// everything else - an operator turn, a plain command, transcript prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    Header,
    LegacyTag,
    CrossSession,
    Bare,
}

/// The held-mail release turn's framing line: `Mail: 3 held messages · sent 17:24
/// to 18:23 · held 9m` - no `@`, no backticks, never a header itself. Each
/// whole-rendered held message follows under its own header line, oldest
/// first by sent time (the locked held-mail ruling); repeats collapse to
/// trailing fold lines the validator counts through their `x<count>`.
pub fn is_held_release_line(line: &str) -> bool {
    held_release_count(line).is_some()
}

fn held_release_count(line: &str) -> Option<usize> {
    let trimmed = line.trim();
    let rest = trimmed.strip_suffix('m')?;
    let mut parts = rest.split(" · ");
    let (head, sent, held) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let held_ok = held
        .strip_prefix("held ")
        .is_some_and(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_digit()));
    let (count, tail) = head.split_once(" held messages")?;
    let count = count.strip_prefix("Mail: ").unwrap_or(count);
    if !held_ok
        || !sent.starts_with("sent ")
        || !tail.is_empty()
        || count.is_empty()
        || !count.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    count.parse().ok().filter(|count| *count > 0)
}

/// The fold line a repeated held message renders as: one backticked span
/// `` `fno-lead-wake x26, newest 119m` `` - the user's own form. The shape
/// can never read as a header (no ` · `-separated id field) and never as a
/// framing line (no ` held messages · `), so the parser negatives hold
/// structurally; the backticked span must cover the whole line.
fn held_release_fold_count(line: &str) -> Option<usize> {
    let trimmed = line.trim();
    let inner = trimmed.strip_prefix('`')?.strip_suffix('`')?;
    if inner.contains('`') {
        return None;
    }
    let (summary, ids) = inner
        .split_once(", ids ")
        .map_or((inner, None), |(summary, ids)| (summary, Some(ids)));
    let rest = summary.strip_suffix('m')?;
    let (head, newest) = rest.split_once(", newest ")?;
    let (name, count) = head.split_once(" x")?;
    if name.is_empty() || name.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    let digits = |value: &str| !value.is_empty() && value.chars().all(|c| c.is_ascii_digit());
    if !digits(count) || !digits(newest) {
        return None;
    }
    let count: usize = count.parse().ok().filter(|count| *count > 0)?;
    if ids.is_some_and(|ids| {
        ids.split(',')
            .any(|id| id.is_empty() || id.chars().any(char::is_whitespace))
            || ids.split(',').count() != count
    }) {
        return None;
    }
    Some(count)
}

pub(crate) fn held_release_fold_ids(line: &str) -> Vec<String> {
    if held_release_fold_count(line).is_none() {
        return Vec::new();
    }
    line.trim()
        .strip_suffix('`')
        .and_then(|line| line.split_once(", ids "))
        .map(|(_, ids)| ids.split(',').map(crate::numbers::mail_hash).collect())
        .unwrap_or_default()
}

/// True when a complete held-release turn accounts for its declared message
/// count: each whole-rendered message is one header line with its body
/// following, and each trailing fold line accounts `x<count>` for the
/// repeats it collapsed. Fold lines come after the unique mail; a header
/// after the folds starts, or body past a fold line, refuses.
pub fn is_held_release_turn(text: &str) -> bool {
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        return false;
    };
    let Some(expected) = held_release_count(first) else {
        return false;
    };
    let mut accounted = 0;
    let mut in_body = false;
    let mut folding = false;
    for line in lines {
        let fold = held_release_fold_count(line);
        if folding {
            let Some(count) = fold else {
                return false;
            };
            accounted += count;
        } else if let Some(count) = fold {
            accounted += count;
            folding = true;
            in_body = false;
        } else if is_header_line(line) {
            accounted += 1;
            in_body = true;
        } else if in_body {
            if is_held_release_line(line) {
                return false;
            }
        } else {
            return false;
        }
    }
    accounted == expected
}

/// Classify a delivered turn's framing from its head. The one classifier the
/// Rust readers call directly and the Python readers reach through
/// `mail-envelope --classify`, so no second shape test exists anywhere. A
/// held release turn is Header-framed: its first line is the framing line,
/// and every message under it carries a real header.
pub fn classify(text: &str) -> Framing {
    let head = text.trim_start();
    if opens_tag(head, "<cross-session-message") {
        return Framing::CrossSession;
    }
    if opens_tag(head, "<fno_mail") {
        return Framing::LegacyTag;
    }
    if head.lines().next().is_some_and(is_header_line) {
        return Framing::Header;
    }
    if head.lines().next().is_some_and(is_held_release_line) {
        return Framing::Header;
    }
    Framing::Bare
}

/// The header's sender when the store backs it: the first line must parse as
/// a delivered header and the caller's lookup (the chats store) must hold the
/// header's id under the sender the header names. A leading `@` does not
/// distinguish the two spellings. `None` when the shape, the id or the
/// sender does not match - the store is what makes a header trusted.
pub fn verified_sender(text: &str, lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
    let line = text.trim_start().lines().next()?;
    let (inner, _) = split_header_span(line.trim())?;
    let (sender, id, _) = header_fields(inner)?;
    let bare = sender.strip_prefix('@').unwrap_or(sender);
    let stored = lookup(&crate::numbers::mail_hash(id))?;
    (stored.strip_prefix('@').unwrap_or(&stored) == bare).then(|| bare.to_string())
}

/// A JSONL transcript as the text its records carry. A hook delivery puts
/// the header inside a JSON string, so its line breaks arrive as `\n`
/// escapes within one record: the header is a line only once each record's
/// strings are decoded. A line that is not JSON passes through as is.
pub fn decoded_transcript(text: &str) -> String {
    fn leaves(value: &Value, out: &mut String) {
        match value {
            Value::String(s) => {
                out.push_str(s);
                out.push('\n');
            }
            Value::Array(items) => items.iter().for_each(|v| leaves(v, out)),
            Value::Object(map) => map.values().for_each(|v| leaves(v, out)),
            _ => {}
        }
    }
    let mut out = String::new();
    for line in text.lines() {
        match serde_json::from_str::<Value>(line) {
            Ok(record) => leaves(&record, &mut out),
            Err(_) => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

/// Every header turn in `text`: `{id, sender}` per line that parses as a
/// delivered-mail header (the sender without its `@`). The transcript receipt
/// reader's header-side input, beside `legacy_tags`.
pub fn header_turns(text: &str) -> Vec<Value> {
    delivered_headers(text)
        .into_iter()
        .filter(|h| h.line_start)
        .map(|h| serde_json::json!({"id": h.id, "sender": h.sender}))
        .collect()
}

/// One delivered header and the body it carries.
#[derive(Debug, Clone, PartialEq)]
pub struct DeliveredHeader {
    /// The sender without its `@`.
    pub sender: String,
    pub id: String,
    /// The same-line tail (the one-line forms), else the lines after the
    /// header up to the next header or held-release line.
    pub body: String,
    /// False when the header sits after typed words on its line: the
    /// harness glued queued mail onto a typed turn.
    pub line_start: bool,
}

/// Every delivered header in `text`, each with its body. A header may open
/// mid-line after typed words, the shape `typed_part` cuts at.
pub fn delivered_headers(text: &str) -> Vec<DeliveredHeader> {
    let mut out: Vec<DeliveredHeader> = Vec::new();
    let mut body: Vec<&str> = Vec::new();
    let flush = |out: &mut Vec<DeliveredHeader>, body: &mut Vec<&str>| {
        if let Some(last) = out.last_mut() {
            if last.body.is_empty() {
                last.body = body.join("\n").trim().to_string();
            }
        }
        body.clear();
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if is_held_release_line(trimmed) || is_held_release_fold_line(trimmed) {
            flush(&mut out, &mut body);
            continue;
        }
        // A header that opens the line wins; else the first `@ header after
        // typed words on the line (queued mail glued onto a typed turn).
        let at_start = is_header_line(trimmed).then_some(0);
        let at = at_start.or_else(|| {
            trimmed
                .match_indices("`@")
                .map(|(i, _)| i)
                .find(|&i| i > 0 && is_header_line(&trimmed[i..]))
        });
        let found = at.and_then(|i| {
            let (inner, tail) = split_header_span(&trimmed[i..])?;
            let (sender, id, _) = header_fields(inner)?;
            Some((i, sender, id, tail))
        });
        match found {
            Some((at, sender, id, tail)) => {
                flush(&mut out, &mut body);
                let tail = tail.trim();
                let tail = tail.strip_prefix('⏎').unwrap_or(tail).trim();
                out.push(DeliveredHeader {
                    sender: sender.trim_start_matches('@').to_string(),
                    id: crate::numbers::mail_hash(id),
                    body: tail.to_string(),
                    line_start: at == 0,
                });
            }
            None if !out.is_empty() => body.push(line),
            None => {}
        }
    }
    flush(&mut out, &mut body);
    out
}

/// True when `text` holds a real legacy `<fno_mail` open tag (boundary-aware,
/// case-insensitive) or a `</fno_mail>` close, anywhere. The forgery guard and
/// the one check the Python adapter exposes as `contains_fno_mail_tag`.
pub fn text_holds_legacy_tag(text: &str) -> bool {
    let low = ascii_lower(text);
    if low.contains("</fno_mail>") {
        return true;
    }
    let mut start = 0;
    while let Some(idx) = low[start..].find("<fno_mail") {
        let abs = start + idx;
        let boundary = matches!(
            low[abs + 9..].chars().next(),
            None | Some(' ') | Some('\t') | Some('\n') | Some('\r') | Some('>')
        );
        if boundary {
            return true;
        }
        start = abs + 9;
    }
    low.contains("</fno_mail>")
}

/// The msg id a delivered turn carries, whatever its framing: the header's
/// middle token resolved through the numbers store, or the legacy tag's
/// `id="…"` attribute. `None` when the turn names no id.
pub fn delivered_msg_id(text: &str) -> Option<String> {
    delivered_msg_id_with(text, &crate::numbers::mail_hash)
}

/// Every delivered-mail id `text` carries, anywhere. Reply resolution and
/// dedup read through this one scan.
pub fn ids_in_text(text: &str) -> Vec<String> {
    ids_in_text_with(text, &crate::numbers::mail_hash)
}

/// Every legacy open tag's key attributes, anywhere in `text`, for the
/// transcript receipt reader: `{id, from, from_session, to}` per real open
/// tag (`null` when an attribute is absent; the id may be empty).
pub fn legacy_tags(text: &str) -> Vec<Value> {
    let low = ascii_lower(text);
    let mut out = Vec::new();
    let mut start = 0;
    while let Some(idx) = low[start..].find("<fno_mail") {
        let abs = start + idx;
        let boundary = matches!(
            low[abs + 9..].chars().next(),
            None | Some(' ') | Some('\t') | Some('\n') | Some('\r') | Some('>')
        );
        if boundary {
            if let Some(rel_end) = low[abs..].find('>') {
                let tag = &text[abs..=abs + rel_end];
                out.push(serde_json::json!({
                    "id": attr_in(tag, "id").unwrap_or_default(),
                    "from": attr_in(tag, "from"),
                    "from_session": attr_in(tag, "from_session"),
                    "to": attr_in(tag, "to"),
                }));
            }
        }
        start = abs + 9;
    }
    out
}

/// The paired legacy envelope block `<fno_mail …>…</fno_mail>` when the open
/// tag carries an `id` attribute - the drain-dedup key's input. `None` with no
/// paired block or no id: a pre-redesign producer is un-dedupable.
pub fn paired_envelope_block(text: &str) -> Option<String> {
    let low = ascii_lower(text);
    let open = {
        let mut start = 0;
        loop {
            let idx = low[start..].find("<fno_mail")?;
            let abs = start + idx;
            let boundary = matches!(
                low[abs + 9..].chars().next(),
                None | Some(' ') | Some('\t') | Some('\n') | Some('\r') | Some('>')
            );
            if boundary {
                break abs;
            }
            start = abs + 9;
        }
    };
    let open_end = open + low[open..].find('>')?;
    attr_in(&text[open..=open_end], "id")?;
    let close = open_end + low[open_end..].find("</fno_mail>")?;
    Some(text[open..close + "</fno_mail>".len()].to_string())
}

/// The single-line relay wire form: `<fno_mail from="…" …> body` on ONE line,
/// no close tag - the ask-lane hop's shape. Returns `(from_session, body)`;
/// `from=` must be the first attribute, at most one space separates it from
/// the body.
pub fn relay_parse_line(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    let low = ascii_lower(line);
    let rest = low.strip_prefix("<fno_mail")?;
    let ws = rest.len() - rest.trim_start().len();
    if ws == 0 {
        return None;
    }
    if !rest[ws..].starts_with("from=\"") {
        return None;
    }
    let open_end = low.find('>')?;
    let from_rest = &line[9 + ws + 6..open_end];
    let from_end = from_rest.find('"')?;
    let body = line[open_end + 1..]
        .strip_prefix([' ', '\t'])
        .unwrap_or(&line[open_end + 1..]);
    Some((&from_rest[..from_end], body))
}

#[cfg(test)]
#[path = "mail_header_tests.rs"]
mod tests;
