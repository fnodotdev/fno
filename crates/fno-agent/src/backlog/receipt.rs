//! Receipt emission for write commands: print after the store commit, and
//! never let a closed stdout turn a landed write into a reported failure.
//! A reader that closed the pipe (`fno backlog note | head`) cut the
//! display on purpose; the receipt is the display, the store write is the
//! product. Rust std ignores SIGPIPE, so a closed reader surfaces to
//! `println!` as EPIPE and panics: exit 101 with the write landed, which
//! every caller reads as failure. Swallowing the error is the contract.
use std::io::Write;

/// One receipt line to stdout, errors ignored on purpose (see module doc).
pub fn emit_line(line: &str) {
    emit_line_to(std::io::stdout(), line);
}

/// The same emission against any writer; the test seam for the contract.
pub fn emit_line_to<W: Write>(mut out: W, line: &str) {
    let _ = out
        .write_all(line.as_bytes())
        .and_then(|()| out.write_all(b"\n"))
        .and_then(|()| out.flush());
}

#[cfg(test)]
#[path = "receipt_tests.rs"]
mod tests;
