//! One seam for "long text from an argument or a file", the twin of
//! `fno/text_or_file.py`. The refusal texts must stay byte-equal to it; each
//! caller keeps its own exit code and stream.

use std::io::Read;

/// The text from whichever form was given; `None` when neither. Refuses both
/// at once, reads `-` as stdin, and refuses an unreadable file. `what` names
/// the text in the refusal (`the prompt`, `the details`).
pub fn read_text_arg(
    inline: Option<&str>,
    path: Option<&str>,
    what: &str,
) -> Result<Option<String>, String> {
    let Some(path) = path else {
        return Ok(inline.map(str::to_string));
    };
    if inline.is_some() {
        return Err(format!(
            "error: provide {what} once - inline or as a file, not both"
        ));
    }
    if path == "-" {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| format!("error: cannot read -: {e}"))?;
        return Ok(Some(buf));
    }
    std::fs::read_to_string(path)
        .map(Some)
        .map_err(|e| format!("error: cannot read {path}: {e}"))
}

#[cfg(test)]
#[path = "text_or_file_tests.rs"]
mod tests;
