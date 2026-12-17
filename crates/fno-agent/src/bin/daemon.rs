//! `fno-agent-daemon`: a thin main over [`fno_agent::entry::daemon_main`],
//! which carries the usage contract and the daemon body. Wave 4 of the
//! one-binary fold deletes this bin; until then the name keeps
//! working, and fno dispatches the same body in process (`fno agent internal
//! runtime daemon`, or argv[0] `fno-agent-daemon`).

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    fno_agent::entry::daemon_main(args);
}
