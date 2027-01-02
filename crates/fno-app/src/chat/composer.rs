//! The composer's draft: text, a caret or selection, and the IME's marked
//! range. Offsets are bytes on grapheme boundaries; the input handler speaks
//! UTF-16, so the conversions live here too.

use std::ops::Range;
use std::sync::Arc;

use gpui::ImageFormat;
use unicode_segmentation::UnicodeSegmentation;

use crate::keys::Key;

/// One image riding the draft, as the harness will see it: the format and
/// bytes the clipboard carried. The draft holds one image. The send re-puts
/// it on the clipboard and types the harness's image-paste keystroke, so the
/// attachment crosses the pane as a keystroke, never as bytes in the stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub path: Option<std::path::PathBuf>,
    pub format: ImageFormat,
    pub bytes: Arc<Vec<u8>>,
}

impl Attachment {
    pub fn file(path: std::path::PathBuf) -> Self {
        Self {
            path: Some(path),
            format: ImageFormat::Png,
            bytes: Arc::new(Vec::new()),
        }
    }

    pub fn quoted_path(&self) -> Option<String> {
        self.path.as_ref().map(|path| {
            let escaped = path
                .to_string_lossy()
                .replace('\\', "\\\\")
                .replace('"', "\\\"");
            format!("\"{escaped}\"")
        })
    }

    pub fn label(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("Image · {} KB", self.bytes.len() / 1024))
    }
}

#[derive(Default, Clone)]
pub struct Draft {
    text: String,
    selected: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    /// The pasted image, held until the send.
    attachment: Option<Attachment>,
    files: Vec<Attachment>,
    /// Bumped on every text change, so a stored layout can tell it is stale.
    revision: u64,
}

impl Draft {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Attach the clipboard's image. The draft holds one image, so a second
    /// paste replaces it: the newer paste is the one the user means.
    pub fn attach(&mut self, image: Attachment) {
        if image.path.is_some() {
            if !self
                .files
                .iter()
                .any(|existing| existing.path == image.path)
            {
                self.files.push(image);
            }
        } else {
            self.attachment = Some(image);
        }
        self.revision += 1;
    }

    /// The pasted image, or None.
    pub fn attachment(&self) -> Option<&Attachment> {
        self.attachment.as_ref()
    }

    /// Hand the image over and clear, as a send does.
    pub fn take_attachment(&mut self) -> Option<Attachment> {
        self.revision += 1;
        self.attachment.take()
    }

    pub fn files(&self) -> &[Attachment] {
        &self.files
    }

    pub fn remove_file(&mut self, index: usize) {
        if index < self.files.len() {
            self.files.remove(index);
            self.revision += 1;
        }
    }

    pub fn take_files(&mut self) -> Vec<Attachment> {
        self.revision += 1;
        std::mem::take(&mut self.files)
    }

    pub fn marked(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    pub fn selection(&self) -> Range<usize> {
        self.selected.clone()
    }

    pub fn has_selection(&self) -> bool {
        !self.selected.is_empty()
    }

    /// The end of the selection that moves.
    pub fn caret(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selected.clone()]
    }

    /// Hand the text over and reset, as a send does. The image clears with
    /// the text: a sent attachment is spent.
    pub fn take(&mut self) -> String {
        self.selected = 0..0;
        self.reversed = false;
        self.marked = None;
        self.attachment = None;
        self.files.clear();
        self.revision += 1;
        std::mem::take(&mut self.text)
    }

    fn snap(&self, at: usize) -> usize {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        if self.is_grapheme_boundary(at) {
            return at;
        }
        let mut best = self.text.len();
        for (i, _) in self.text.grapheme_indices(true) {
            if i >= at {
                best = i;
                break;
            }
        }
        // Prefer the nearer boundary below when it is closer.
        let below = self.text[..at]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i);
        if at - below <= best - at {
            below
        } else {
            best
        }
    }

    fn is_grapheme_boundary(&self, at: usize) -> bool {
        at == 0 || at == self.text.len() || self.text.grapheme_indices(true).any(|(i, _)| i == at)
    }

    fn set_caret(&mut self, at: usize, extend: bool) {
        let at = self.snap(at);
        if extend {
            let anchor = if self.reversed {
                self.selected.end
            } else {
                self.selected.start
            };
            self.reversed = at < anchor;
            self.selected = at.min(anchor)..at.max(anchor);
        } else {
            self.selected = at..at;
            self.reversed = false;
        }
    }

    pub fn move_to(&mut self, at: usize, extend: bool) {
        self.set_caret(at, extend);
    }

    pub fn select_all(&mut self) {
        self.selected = 0..self.text.len();
        self.reversed = false;
    }

    /// Select the word under `at`, or the run of spaces there.
    pub fn select_word_at(&mut self, at: usize) {
        let at = self.snap(at);
        let mut start = 0;
        let mut end = self.text.len();
        for (i, w) in self.text.split_word_bound_indices() {
            if i <= at && at <= i + w.len() {
                start = i;
                end = i + w.len();
                if at < i + w.len() {
                    break;
                }
            }
        }
        self.selected = start..end;
        self.reversed = false;
    }

    fn prev(&self, at: usize) -> usize {
        self.text[..at]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self, at: usize) -> usize {
        self.text[at..]
            .graphemes(true)
            .next()
            .map_or(self.text.len(), |g| at + g.len())
    }

    pub fn left(&mut self, extend: bool) {
        if !extend && self.has_selection() {
            self.set_caret(self.selected.start, false);
        } else {
            self.set_caret(self.prev(self.caret()), extend);
        }
    }

    pub fn right(&mut self, extend: bool) {
        if !extend && self.has_selection() {
            self.set_caret(self.selected.end, false);
        } else {
            self.set_caret(self.next(self.caret()), extend);
        }
    }

    pub fn word_left(&mut self, extend: bool) {
        let at = self.caret();
        let to = self.text[..at]
            .split_word_bound_indices()
            .rev()
            .find(|(_, w)| w.chars().any(char::is_alphanumeric))
            .map_or(0, |(i, _)| i);
        self.set_caret(to, extend);
    }

    pub fn word_right(&mut self, extend: bool) {
        let at = self.caret();
        let to = self.text[at..]
            .split_word_bound_indices()
            .find(|(_, w)| w.chars().any(char::is_alphanumeric))
            .map_or(self.text.len(), |(i, w)| at + i + w.len());
        self.set_caret(to, extend);
    }

    /// The start of the caret's `\n`-delimited line.
    pub fn home(&mut self, extend: bool) {
        let at = self.caret();
        let to = self.text[..at].rfind('\n').map_or(0, |i| i + 1);
        self.set_caret(to, extend);
    }

    pub fn end(&mut self, extend: bool) {
        let at = self.caret();
        let to = self.text[at..]
            .find('\n')
            .map_or(self.text.len(), |i| at + i);
        self.set_caret(to, extend);
    }

    pub fn doc_start(&mut self, extend: bool) {
        self.set_caret(0, extend);
    }

    pub fn doc_end(&mut self, extend: bool) {
        self.set_caret(self.text.len(), extend);
    }

    /// Replace the selection (or insert at the caret) and put the caret after.
    pub fn replace_selection(&mut self, text: &str) {
        let range = self.selected.clone();
        self.splice(range, text);
        self.marked = None;
    }

    fn splice(&mut self, range: Range<usize>, text: &str) {
        self.text.replace_range(range.clone(), text);
        let at = range.start + text.len();
        self.selected = at..at;
        self.reversed = false;
        self.revision += 1;
    }

    pub fn backspace(&mut self) {
        if self.text.is_empty() {
            if self.files.pop().is_some() {
                self.revision += 1;
            } else if self.attachment.is_some() {
                self.attachment = None;
                self.revision += 1;
            }
            return;
        }
        if !self.has_selection() {
            let at = self.caret();
            self.selected = self.prev(at)..at;
        }
        self.replace_selection("");
    }

    pub fn delete(&mut self) {
        if !self.has_selection() {
            let at = self.caret();
            self.selected = at..self.next(at);
        }
        self.replace_selection("");
    }

    /// The keys that move the caret along a line or delete: the one set
    /// every multi-line field takes. False for any other key.
    pub fn edit_key(&mut self, key: &Key) -> bool {
        let shift = key.shift;
        match key.key {
            "backspace" => self.backspace(),
            "delete" => self.delete(),
            "left" if key.cmd => self.home(shift),
            "left" if key.alt => self.word_left(shift),
            "left" => self.left(shift),
            "right" if key.cmd => self.end(shift),
            "right" if key.alt => self.word_right(shift),
            "right" => self.right(shift),
            "home" => self.home(shift),
            "end" => self.end(shift),
            "up" if key.cmd => self.doc_start(shift),
            "down" if key.cmd => self.doc_end(shift),
            _ => return false,
        }
        true
    }

    pub fn offset_to_utf16(&self, offset: usize) -> usize {
        self.text[..offset.min(self.text.len())]
            .encode_utf16()
            .count()
    }

    pub fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut units = 0;
        for (i, c) in self.text.char_indices() {
            if units >= offset {
                return self.snap(i);
            }
            units += c.len_utf16();
        }
        self.text.len()
    }

    pub fn range_to_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(r.start)..self.offset_to_utf16(r.end)
    }

    pub fn range_from_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(r.start)..self.offset_from_utf16(r.end)
    }

    /// The input handler's write: replace `range` (UTF-16, default the marked
    /// range, else the selection). `mark` keeps the new text as marked text.
    pub fn replace_utf16(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        mark: bool,
        new_selected: Option<Range<usize>>,
    ) {
        let range = range
            .map(|r| self.range_from_utf16(&r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selected.clone());
        self.splice(range.clone(), text);
        if mark && !text.is_empty() {
            let end = range.start + text.len();
            self.marked = Some(range.start..end);
            if let Some(sel) = new_selected {
                let base = self.offset_to_utf16(range.start);
                let a = self.offset_from_utf16(base + sel.start);
                let b = self.offset_from_utf16(base + sel.end);
                self.selected = a.min(b)..a.max(b);
            }
        } else {
            self.marked = None;
        }
    }

    pub fn unmark(&mut self) {
        self.marked = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(text: &str, at: usize) -> Draft {
        let mut d = Draft::default();
        d.replace_selection(text);
        d.move_to(at, false);
        d
    }

    #[test]
    fn insert_lands_at_the_caret() {
        let mut d = draft("helo world", 3);
        d.replace_selection("l");
        assert_eq!(d.text(), "hello world");
        assert_eq!(d.caret(), 4);
    }

    #[test]
    fn backspace_removes_one_grapheme_mid_text() {
        let mut d = draft("ae\u{301}b", 4);
        d.backspace();
        assert_eq!(d.text(), "ab");
        assert_eq!(d.caret(), 1);
    }

    #[test]
    fn typing_over_a_selection_replaces_it() {
        let mut d = draft("hello world", 6);
        d.move_to(11, true);
        assert_eq!(d.selected_text(), "world");
        d.replace_selection("there");
        assert_eq!(d.text(), "hello there");
    }

    #[test]
    fn word_moves_skip_spaces() {
        let mut d = draft("one two three", 13);
        d.word_left(false);
        assert_eq!(d.caret(), 8);
        d.word_left(false);
        assert_eq!(d.caret(), 4);
        d.word_right(false);
        assert_eq!(d.caret(), 7);
    }

    #[test]
    fn utf16_offsets_round_trip_and_snap_inside_a_pair() {
        let mut d = draft("a😀日本", 0);
        let end = d.text().len();
        let u = d.offset_to_utf16(end);
        assert_eq!(u, 5);
        assert_eq!(d.offset_from_utf16(u), end);
        // UTF-16 offset 2 is inside the emoji's surrogate pair.
        d.replace_utf16(Some(2..2), "x", false, None);
        assert!(d.text().starts_with('a') && d.text().contains('x'));
    }

    #[test]
    fn marked_text_replaces_then_commits() {
        let mut d = draft("ab", 1);
        d.replace_utf16(None, "に", true, None);
        assert_eq!(d.marked(), Some(1..4));
        d.replace_utf16(None, "日", true, None);
        assert_eq!(d.text(), "a日b");
        d.replace_utf16(None, "日本", false, None);
        assert_eq!(d.text(), "a日本b");
        assert_eq!(d.marked(), None);
    }

    fn png() -> Attachment {
        Attachment {
            path: None,
            format: gpui::ImageFormat::Png,
            bytes: vec![1, 2, 3].into(),
        }
    }

    #[test]
    fn an_attachment_rides_until_the_send_spends_it() {
        let mut d = Draft::default();
        assert!(d.attachment().is_none());
        for name in ["one.pdf", "two.png", "three.xyz"] {
            d.attach(Attachment::file(std::path::PathBuf::from(name)));
        }
        assert_eq!(d.files().len(), 3);
        d.remove_file(1);
        assert_eq!(
            d.files().iter().map(Attachment::label).collect::<Vec<_>>(),
            ["one.pdf", "three.xyz"]
        );
        let screenshot = Attachment::file(std::path::PathBuf::from(
            "Screenshot 12.30.00\u{202f}PM.png",
        ));
        assert_eq!(
            screenshot.quoted_path().as_deref(),
            Some("\"Screenshot 12.30.00\u{202f}PM.png\"")
        );
        let escaped = Attachment::file(std::path::PathBuf::from("a\\b\".pdf"));
        assert_eq!(escaped.quoted_path().as_deref(), Some("\"a\\\\b\\\".pdf\""));
        assert_eq!(d.take_files().len(), 2);
        assert!(d.files().is_empty());
        d.attach(png());
        assert!(d.attachment().is_some());
        d.replace_selection("look");
        assert!(d.attachment().is_some(), "typing keeps the image");
        assert_eq!(d.take_attachment().is_some(), true);
        assert!(d.attachment().is_none());
        // A send clears the image with the text. The first leg's "look"
        // rides along, the draft is one text field.
        d.attach(png());
        d.replace_selection("again");
        assert_eq!(d.take(), "lookagain");
        assert!(d.attachment().is_none());
    }

    #[test]
    fn backspace_drops_the_attachment_on_empty_text() {
        let mut d = Draft::default();
        d.attach(png());
        d.replace_selection("hi");
        d.backspace();
        assert!(d.attachment().is_some(), "text eats the backspace first");
        while !d.is_empty() {
            d.backspace();
        }
        d.backspace();
        assert!(d.attachment().is_none());
    }
}
