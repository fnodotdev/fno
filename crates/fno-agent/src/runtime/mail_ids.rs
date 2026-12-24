//! The delivered-mail id scan: header spans, legacy open tags, and the ids
//! they carry. It reaches no other module of this crate (the header token to
//! hash-id lookup is passed in), so build.rs copies it into fno, whose front
//! door answers `mail sent` in process.

/// The header's inner span and what follows it. One reader lives in
/// `fno_mail::delivered`; this crate and `fno` call it.
pub fn split_header_span(trimmed: &str) -> Option<(&str, &str)> {
    fno_mail::delivered::split_header_span(trimmed)
}

/// The span's fields: sender, id, and an optional subject.
pub fn header_fields(inner: &str) -> Option<(&str, &str, Option<&str>)> {
    fno_mail::delivered::header_fields(inner)
}

/// True when the whole line reads as a delivered-mail header; the shape test
/// and the forged-body detector.
pub fn is_header_line(line: &str) -> bool {
    fno_mail::delivered::is_header_line(line)
}

/// True when `head` starts with `tag` at a delimiter (space, `>`, newline,
/// end), case-insensitive - the same boundary rule the injection door's
/// framing test uses, so a `<fno_mailicious` prefix never reads as a tag.
pub fn opens_tag(head: &str, tag: &str) -> bool {
    let head_lower = head.to_lowercase();
    let tag_lower = tag.to_lowercase();
    match head_lower.strip_prefix(tag_lower.as_str()) {
        Some(rest) => matches!(
            rest.chars().next(),
            Some(' ') | Some('\t') | Some('\n') | Some('\r') | Some('>') | None
        ),
        None => false,
    }
}

/// The msg id a delivered turn carries, whatever its framing: the header's
/// middle token, or the legacy tag's `id="…"` attribute. Reply resolution
/// and drain dedup join on this; `None` when the turn names no id.
pub fn delivered_msg_id_with(text: &str, hash: &dyn Fn(&str) -> String) -> Option<String> {
    let head = text.trim_start();
    if opens_tag(head, "<fno_mail") {
        let open_end = head.find('>').map(|e| e + 1).unwrap_or(head.len());
        // attr_in enforces the attribute boundary (`xid="` never matches).
        let id = attr_in(&head[..open_end], "id")?;
        return (!id.is_empty()).then(|| id);
    }
    let line = head.lines().next()?;
    if !is_header_line(line) {
        return None;
    }
    let (inner, _) = split_header_span(line.trim())?;
    let (_, id, _) = header_fields(inner)?;
    Some(hash(id))
}

/// ASCII-only case fold that preserves byte offsets, so a match position in
/// the folded copy indexes the original.
pub fn ascii_lower(text: &str) -> String {
    text.chars().map(|c| c.to_ascii_lowercase()).collect()
}

/// Every delivered-mail id `text` carries, anywhere: the middle token of a
/// header line, or the `id="…"` attribute of a legacy open tag. Reply
/// resolution and dedup read through this one scan.
pub fn ids_in_text_with(text: &str, hash: &dyn Fn(&str) -> String) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        if let Some(id) = delivered_msg_id_with(line, hash) {
            out.push(id);
        }
    }
    let low = ascii_lower(text);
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
                if let Some(id) = attr_in(tag, "id") {
                    out.push(id);
                }
            }
        }
        start = abs + 9;
    }
    out
}

/// One attribute value (`name="…"`) in one legacy open tag, `None` when the
/// tag carries none. A preceding word character (`xid="`) never matches - the
/// attribute boundary the old `\\bid="` regex enforced.
pub fn attr_in(tag: &str, name: &str) -> Option<String> {
    let low = ascii_lower(tag);
    let needle = format!("{name}=\"");
    let mut from = 0;
    while let Some(p) = low[from..].find(needle.as_str()) {
        let abs = from + p;
        let prev_ok = match low[..abs].chars().next_back() {
            None => true,
            Some(c) => matches!(c, ' ' | '\t' | '<'),
        };
        if prev_ok {
            let rest = &tag[abs + needle.len()..];
            let end = rest.find('"')?;
            return Some(rest[..end].to_string());
        }
        from = abs + needle.len();
    }
    None
}
