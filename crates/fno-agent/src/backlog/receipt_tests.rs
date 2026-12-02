use super::*;
use std::io::{self, Write};

struct BrokenPipe;

impl Write for BrokenPipe {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::from(io::ErrorKind::BrokenPipe))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_broken_pipe_on_the_receipt_neither_panics_nor_propagates() {
    emit_line_to(BrokenPipe, "noted t-1: the ruling survives a closed pipe");
}
