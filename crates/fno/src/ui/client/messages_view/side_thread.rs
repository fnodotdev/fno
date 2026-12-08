//! One-level side threads: a message with replies shows a count in the
//! main column, and its replies live in a pane to the right of it. A reply
//! to a reply resolves to the same top-level parent, so there is one level.

use super::*;

/// For each row, the index of the top-level row it replies under, or
/// `None` when the row stays in the main column. A reply whose parent is
/// not among `rows` (outside the loaded window) stays in the main column.
pub(super) fn roots(rows: &[&Value]) -> Vec<Option<usize>> {
    let by_id: HashMap<&str, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| (text_of(r, "id"), i))
        .filter(|(id, _)| !id.is_empty())
        .collect();
    rows.iter()
        .map(|row| {
            let mut cur = *by_id.get(text_of(row, "in_reply_to"))?;
            // A reply chain longer than the row list is a cycle.
            for _ in 0..rows.len() {
                let parent = rows.get(cur).map_or("", |r| text_of(r, "in_reply_to"));
                match by_id.get(parent) {
                    Some(&up) => cur = up,
                    None => break,
                }
            }
            Some(cur)
        })
        .collect()
}

/// The marker under a parent: its reply count and the newest reply's time.
pub(super) fn marker(count: usize, newest: &str) -> String {
    let word = if count == 1 { "reply" } else { "replies" };
    match MessagesBoard::ts_time(newest) {
        time if time.is_empty() => format!("  {count} {word} \u{b7} t opens"),
        time => format!("  {count} {word} \u{b7} {time} \u{b7} t opens"),
    }
}

impl MessagesBoard {
    /// Per top-level message id: its reply count and the newest reply's ts.
    pub(super) fn reply_summary(&self) -> HashMap<String, (usize, String)> {
        let rows = self.all_conversation_rows();
        let mut out: HashMap<String, (usize, String)> = HashMap::new();
        for (row, root) in rows.iter().zip(roots(&rows)) {
            let Some(root_row) = root.and_then(|root| rows.get(root)) else {
                continue;
            };
            let entry = out.entry(text_of(root_row, "id").to_string()).or_default();
            entry.0 += 1;
            let ts = text_of(row, "ts");
            if ts > entry.1.as_str() {
                entry.1 = ts.to_string();
            }
        }
        out
    }

    /// The side pane's parent row and its replies, oldest first, while the
    /// pane's root is still in the selected conversation.
    fn side_rows(&self) -> Option<(&Value, Vec<&Value>)> {
        let side = self.side.as_deref()?;
        let rows = self.all_conversation_rows();
        let at = rows.iter().position(|r| text_of(r, "id") == side)?;
        let replies = rows
            .iter()
            .zip(roots(&rows))
            .filter(|(_, root)| *root == Some(at))
            .map(|(row, _)| *row)
            .collect();
        Some((rows.get(at).copied()?, replies))
    }

    /// The pane's parent row, for the comment composer.
    pub(super) fn side_parent(&self) -> Option<Value> {
        self.side_rows().map(|(parent, _)| parent.clone())
    }

    /// Width of the side pane inside a thread column `thread_w` wide: zero
    /// while the pane is closed or the column is too narrow to split.
    pub(super) fn side_w(&self, thread_w: usize) -> usize {
        if thread_w >= 48 && self.side_rows().is_some() {
            (thread_w * 2 / 5).max(24)
        } else {
            0
        }
    }

    /// When `id` names a reply, open its parent's side pane and return the
    /// parent's id.
    pub(super) fn open_reply_parent(&mut self, id: &str) -> Option<String> {
        let parent = {
            let rows = self.all_conversation_rows();
            let at = rows.iter().position(|r| names_message(r, id))?;
            let root = roots(&rows).get(at).copied().flatten()?;
            text_of(rows.get(root)?, "id").to_string()
        };
        self.side = Some(parent.clone());
        Some(parent)
    }

    /// The main-column row with this id.
    pub(crate) fn main_row(&self, id: &str) -> Option<Value> {
        let rows = self.conversation_rows();
        rows.into_iter().find(|r| text_of(r, "id") == id).cloned()
    }

    /// Open `id`'s side pane with the cursor on it, as a snapshot shows it.
    pub(crate) fn show_side(&mut self, id: &str) {
        if let Some(at) = self
            .conversation_rows()
            .iter()
            .position(|r| text_of(r, "id") == id)
        {
            self.cursors[2] = at;
            self.side = Some(id.to_string());
        }
    }

    /// `t` on the selected message: open its side pane, or close it.
    pub(super) fn toggle_side(&mut self) {
        let id = self
            .conversation_rows()
            .get(self.cursors[2])
            .map(|r| text_of(r, "id").to_string())
            .filter(|id| !id.is_empty());
        self.side = match (id, self.side.take()) {
            (Some(id), Some(open)) if id == open => None,
            (Some(id), _) => Some(id),
            (None, _) => None,
        };
    }

    /// The side pane: the parent at the top, then the replies, then the
    /// composer hint.
    pub(super) fn side_lines(&self, w: usize) -> Vec<TLine> {
        let mut lines = vec![TLine::of(&[
            seg("Thread".to_string(), TextStyle::Title),
            seg(
                "  [c] comment \u{b7} [t] close".to_string(),
                TextStyle::Meta,
            ),
        ])];
        let Some((parent, replies)) = self.side_rows() else {
            return lines;
        };
        let wrap_w = w.saturating_sub(2).max(1);
        let push = |lines: &mut Vec<TLine>, row: &Value, role: TextStyle| {
            lines.push(TLine::meta(""));
            let time = Self::ts_time(text_of(row, "ts"));
            lines.push(TLine::of(&[
                seg(
                    self.participant_name(text_of(row, "from_key")),
                    TextStyle::Badge,
                ),
                seg(format!("  {time}"), TextStyle::Meta),
            ]));
            lines.extend(body_lines(text_of(row, "body"), wrap_w, role));
        };
        push(&mut lines, parent, TextStyle::Title);
        lines.push(TLine::meta(""));
        lines.push(TLine::meta(marker_line(replies.len())));
        for reply in replies {
            push(&mut lines, reply, TextStyle::Item);
        }
        lines.push(TLine::meta(""));
        lines.push(TLine::meta("c  write a comment"));
        lines
    }
}

fn marker_line(count: usize) -> String {
    match count {
        0 => "no replies yet".to_string(),
        1 => "1 reply".to_string(),
        n => format!("{n} replies"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(id: &str, parent: &str) -> Value {
        json!({"id": id, "in_reply_to": parent, "ts": id})
    }

    #[test]
    fn roots_group_replies_under_one_top_level_parent() {
        let chain = [row("a", ""), row("b", "a"), row("c", "b"), row("d", "")];
        let refs: Vec<&Value> = chain.iter().collect();
        assert_eq!(roots(&refs), vec![None, Some(0), Some(0), None]);
        let orphan = [row("b", "gone")];
        let refs: Vec<&Value> = orphan.iter().collect();
        assert_eq!(roots(&refs), vec![None], "a parent outside the window");
        let cycle = [row("a", "b"), row("b", "a")];
        let refs: Vec<&Value> = cycle.iter().collect();
        assert_eq!(roots(&refs).len(), 2, "a cycle terminates");
    }
}
