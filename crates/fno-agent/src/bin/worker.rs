//! `fno-agent-worker`: a thin main over [`fno_agent::entry::worker_main`],
//! which carries the lane catalog and the worker body. Wave 4 of the
//! one-binary fold deletes this bin; until then the name keeps
//! working, and fno dispatches the same body in process (`fno agent internal
//! runtime worker`, or argv[0] `fno-agent-worker`).

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    fno_agent::entry::worker_main(args);
}
