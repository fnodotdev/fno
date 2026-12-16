//! The diff comments a reviewer queues in the diff view, and the one
//! message they leave as.

/// One queued comment: the file, the line it names, the words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    pub path: String,
    pub line: u64,
    pub text: String,
}

/// The diff comments queued for one session, in queue order. Held in
/// memory, so a restart drops it; only a send clears it.
#[derive(Debug, Default, Clone)]
pub struct Queue {
    rows: Vec<Comment>,
}

impl Queue {
    /// Queue one comment, in queue order.
    pub fn push(&mut self, row: Comment) {
        self.rows.push(row);
    }

    pub fn rows(&self) -> &[Comment] {
        &self.rows
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The batch as one message: a header line, then one `path:line  text`
    /// line per comment, in queue order. None when the queue is empty, so
    /// an empty send sends nothing.
    pub fn batch(&self) -> Option<String> {
        if self.rows.is_empty() {
            return None;
        }
        let mut out = format!("Diff comments ({}):", self.rows.len());
        for r in &self.rows {
            out.push('\n');
            out.push_str(&format!("{}:{}  {}", r.path, r.line, r.text));
        }
        Some(out)
    }

    /// Empty the queue. The send runs it, never the queue itself.
    pub fn clear(&mut self) {
        self.rows.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(path: &str, line: u64, text: &str) -> Comment {
        Comment {
            path: path.into(),
            line,
            text: text.into(),
        }
    }

    #[test]
    fn two_comments_batch_into_one_message_in_queue_order_then_clear() {
        let mut q = Queue::default();
        q.push(comment("src/app.rs", 40, "rename this"));
        q.push(comment("src/app.rs", 57, "delete that"));
        let msg = q.batch().expect("a nonempty queue batches");
        // One header, then one row per comment, in queue order: two lines
        // plus the header, joined by single newlines.
        let lines: Vec<&str> = msg.lines().collect();
        assert_eq!(lines.len(), 3, "one header plus one row per comment");
        assert_eq!(lines[0], "Diff comments (2):");
        assert_eq!(lines[1], "src/app.rs:40  rename this");
        assert_eq!(lines[2], "src/app.rs:57  delete that");
        q.clear();
        assert!(q.is_empty());
        assert_eq!(q.batch(), None);
    }

    #[test]
    fn an_empty_queue_batches_nothing() {
        let q = Queue::default();
        assert_eq!(q.batch(), None);
    }
}
