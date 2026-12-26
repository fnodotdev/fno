//! The `fno-agent` program. Its body is the library's, so `fno` can run it too.

fn main() {
    fno_agent::client_main::main();
}
