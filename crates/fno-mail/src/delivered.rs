//! The delivered header: the one reader for a mail turn's first line, moved
//! here from `fno-agent::runtime::mail_header` so every consumer (the agent,
//! the serve mappers, the desktop app) calls the same test instead of
//! carrying its own. The law form is `` `@sender · id` `` (d-b720d23c); the
//! legacy stored form keeps a third ` · subject` field, and a legacy turn
//! may continue on the same line through the " ⏎ " body separator or the
//! `NewlineRule::OneLine` single space ([`fno_mail::turn::one_line`]).
//!
//! Acceptance is deliberately LENIENT relative to [`fno_mail::turn`]:
//! `TurnText::parse` reads turns the store wrote back, while this module
//! reads whatever a transcript carries, including older shapes.

/// The fields a delivered header carries: the sender without its `@`, the
/// message id, and the subject when the legacy three-field form kept one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderFields {
    pub sender: String,
    pub id: String,
    pub subject: Option<String>,
}

/// The header's inner span and what follows it: the opening backtick through
/// the first closing backtick whose remainder is the line's end, the
/// transcript's one-line body separator " ⏎ " (a legacy stored turn renders
/// on ONE physical line, header then separator then body), or one space -
/// the `NewlineRule::OneLine` keystrokes (`one_line`), which collapse every
/// whitespace run, the header's new line included, to one space; the law
/// form is two physical lines. `None` when no closer reads.
pub fn split_header_span(trimmed: &str) -> Option<(&str, &str)> {
    let rest = trimmed.strip_prefix('`')?;
    let mut from = 0;
    while let Some(rel) = rest[from..].find('`') {
        let close = from + rel;
        let tail = &rest[close + 1..];
        if tail.is_empty() || tail.starts_with(' ') {
            return Some((&rest[..close], tail));
        }
        from = close + 1;
    }
    None
}

/// The span's fields: sender, id, and an optional subject - the law's
/// two-field form carries none. A three-field span keeps the subject as
/// everything after the second separator, not the third split field: it
/// may itself carry a backtick or a " · " separator.
pub fn header_fields(inner: &str) -> Option<(&str, &str, Option<&str>)> {
    let mut parts = inner.splitn(3, " · ");
    Some((parts.next()?, parts.next()?, parts.next()))
}

/// The line's header fields when the whole line reads as a delivered-mail
/// header: one backticked span of `sender · id` (the law form) or
/// `sender · id · subject` (the legacy stored form), the sender `@name` or
/// `name` with no spaces, the id `fmail-` plus 12 hex or a legacy number (the message-id
/// forms the mux-messages group rules on) or a legacy `msg-…` token that still
/// resolves. The span closes at the line's end or before the " ⏎ " body
/// separator; a subject may carry a backtick or " · " and must be nonempty.
/// This is the reader's shape test and the forged-body detector.
pub fn header_of(line: &str) -> Option<HeaderFields> {
    let trimmed = line.trim();
    let (inner, _tail) = split_header_span(trimmed)?;
    let (sender, id, subject) = header_fields(inner)?;
    let bare = sender.strip_prefix('@').unwrap_or(sender);
    if bare.is_empty() || bare.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    let id_ok = crate::address::is_mail_id(id)
        || id.strip_prefix("msg-").is_some_and(|rest| !rest.is_empty());
    if !id_ok {
        return None;
    }
    if let Some(s) = subject {
        if s.trim().is_empty() {
            return None;
        }
    }
    Some(HeaderFields {
        sender: bare.to_string(),
        id: id.to_string(),
        subject: subject.map(|s| s.to_string()),
    })
}

/// True when the whole line reads as a delivered-mail header.
pub fn is_header_line(line: &str) -> bool {
    header_of(line).is_some()
}

/// True when any line of `body` is shaped like a delivered header. A send
/// carrying one refuses: a body cannot forge a second message's first line.
pub fn body_holds_header_line(body: &str) -> bool {
    body.lines().any(is_header_line)
}

/// The count a held-release framing line declares: `3 held messages · sent
/// 17:24 to 18:23 · held 9m`. No `@`, no backticks, never a header itself.
pub fn held_release_count(line: &str) -> Option<usize> {
    let rest = line.trim().strip_suffix('m')?;
    let mut parts = rest.split(" · ");
    let (head, sent, held) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let held_ok = held
        .strip_prefix("held ")
        .is_some_and(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_digit()));
    let (count, tail) = head.split_once(" held messages")?;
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

/// The repeats a fold line accounts for: `` `fno-lead-wake x26, newest 119m` ``,
/// with an optional `, ids a,b` list. The backticked span covers the whole
/// line, so it never reads as a header or a framing line.
pub fn held_release_fold_count(line: &str) -> Option<usize> {
    let inner = line.trim().strip_prefix('`')?.strip_suffix('`')?;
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

/// One held mail inside a release turn. A fold line reads as one entry from
/// its name, with no id to reply to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldMail {
    pub sender: String,
    pub id: String,
    pub body: String,
}

/// A whole held-release turn: what the framing line says and every mail in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldRelease {
    pub count: usize,
    /// The framing line after the count: `sent 17:24 to 18:23 · held 9m`.
    pub window: String,
    pub mails: Vec<HeldMail>,
}

/// Read a held-release turn. `None` unless the mails and fold lines account
/// for exactly the declared count, so a turn that only looks like one stays
/// an ordinary turn.
pub fn held_release(text: &str) -> Option<HeldRelease> {
    let mut lines = text.lines();
    let first = lines.next()?;
    let count = held_release_count(first)?;
    let window = first.trim().split_once(" · ")?.1.to_string();
    let mut mails: Vec<HeldMail> = Vec::new();
    let (mut accounted, mut folding) = (0, false);
    for line in lines {
        if let Some(repeats) = held_release_fold_count(line) {
            let inner = line.trim().trim_matches('`');
            let summary = inner.split(", ids ").next().unwrap_or(inner);
            let (name, rest) = summary.split_once(" x")?;
            mails.push(HeldMail {
                sender: name.to_string(),
                id: String::new(),
                body: format!("x{rest}"),
            });
            accounted += repeats;
            folding = true;
        } else if folding {
            return None;
        } else if let Some(header) = header_of(line) {
            let (_, tail) = split_header_span(line.trim())?;
            mails.push(HeldMail {
                sender: header.sender,
                id: header.id,
                body: tail.trim_start().trim_start_matches('⏎').trim().to_string(),
            });
            accounted += 1;
        } else {
            let mail = mails.last_mut()?;
            if held_release_count(line).is_some() {
                return None;
            }
            if !mail.body.is_empty() {
                mail.body.push('\n');
            }
            mail.body.push_str(line);
        }
    }
    (accounted == count).then_some(HeldRelease {
        count,
        window,
        mails,
    })
}

/// The row id one held mail streams under, so a client can keep a release's
/// mails together. `base` is the release turn's own row id.
pub fn held_row_id(count: usize, window: &str, base: &str, n: usize) -> String {
    format!("held\u{1f}{count}\u{1f}{window}\u{1f}{base}\u{1f}{n}")
}

/// The count, window and release row id a [`held_row_id`] carries.
pub fn parse_held_row_id(id: &str) -> Option<(usize, &str, &str)> {
    let mut parts = id.strip_prefix("held\u{1f}")?.split('\u{1f}');
    let count = parts.next()?.parse().ok()?;
    Some((count, parts.next()?, parts.next()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delivered_header_reader_holds_every_form() {
        let law = header_of("`@candor · fmail-0badc0de1234`").unwrap();
        assert_eq!(law.sender, "candor");
        assert_eq!(law.id, "fmail-0badc0de1234");
        assert_eq!(law.subject, None);
        let plain = header_of("`candor · msg-1 · hi`").unwrap();
        assert_eq!(plain.sender, "candor");
        assert_eq!(plain.id, "msg-1");
        assert_eq!(plain.subject.as_deref(), Some("hi"));
        assert!(header_of("`candor · fmail-0badc0de1234` ⏎ body line").is_some());
        for junk in [
            "just a body",
            "`@candor · not-an-id`",
            "`@candor · msg-`",
            "`@can dor · fmail-0badc0de1234`",
            "`@candor · fmail-0badc0de1234`xtail",
            "`@candor · fmail-0badc0de1234 · `",
        ] {
            assert!(header_of(junk).is_none(), "{junk:?} must refuse");
        }

        assert!(is_header_line("  `@candor · fmail-0badc0de1234`  "));
        assert!(is_header_line("`@candor · fmail-0badc0de1234` tail"));
        assert!(!is_header_line(
            "typed words then `@candor · fmail-0badc0de1234`"
        ));

        assert!(body_holds_header_line(
            "lead in\n`@a · fmail-0badc0de1234`\ntrail"
        ));
        assert!(!body_holds_header_line(
            "lead in\nwords then `@a · fmail-0badc0de1234`\ntrail"
        ));

        let release = "3 held messages · sent 17:24 to 18:23 · held 9m\n\
            `@a · fmail-0badc0de1234`\none\ntwo\n`wake x2, newest 5m`";
        let held = held_release(release).unwrap();
        assert_eq!(held.window, "sent 17:24 to 18:23 · held 9m");
        assert_eq!(held.count, 3);
        let [first, fold] = held.mails.as_slice() else {
            panic!("two entries: {held:?}");
        };
        assert_eq!(first.body, "one\ntwo");
        assert_eq!((fold.sender.as_str(), fold.id.as_str()), ("wake", ""));
        assert!(held_release(&release.replace("3 held", "4 held")).is_none());
        let row = held_row_id(3, &held.window, "u1", 0);
        assert_eq!(
            parse_held_row_id(&row),
            Some((3, held.window.as_str(), "u1"))
        );
    }
}
