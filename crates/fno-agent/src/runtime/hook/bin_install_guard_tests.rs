use super::*;

const TEST_HOME: &str = "/u/tester";
const BIN_DIR: &str = "/u/tester/.cargo/bin";

/// The pure core the tests drive: the production `decide` reads HOME and
/// CARGO_HOME, and the test runner pins those to a sandbox where the two
/// never agree.
fn denied(cmd: &str) -> String {
    decide_in(TEST_HOME, BIN_DIR, cmd).unwrap_or_else(|| panic!("expected a refusal: {cmd}"))
}

fn allowed(cmd: &str) {
    assert!(
        decide_in(TEST_HOME, BIN_DIR, cmd).is_none(),
        "expected allow: {cmd}"
    );
}

#[test]
fn incident_command_denies() {
    // The exact 19:45:34Z replay, chained form.
    denied("cargo build --manifest-path crates/fno-agent/Cargo.toml --bin fno-agent && cp crates/fno-agent/target/debug/fno-agent \"$HOME/.cargo/bin/\"");
    // Bare form, trailing slash and tilde spellings.
    denied("cp target/debug/fno-agent \"$HOME/.cargo/bin/\"");
    denied("cp target/debug/fno-agent ~/.cargo/bin/");
    denied("mv target/debug/fno-agent ~/.cargo/bin/fno-agent");
    denied("install -m 755 target/debug/fno-agent ~/.cargo/bin/fno-agent");
    denied("ditto target/debug/fno-agent ~/.cargo/bin/fno-agent");
    denied("rsync -a target/debug/fno-agent \"$HOME/.cargo/bin/\"");
    denied("cp -t \"$HOME/.cargo/bin\" target/debug/fno-agent");
    denied("env cp target/debug/fno-agent ~/.cargo/bin/");
    // A glob the shell expands to the live binary name is still the
    // binary.
    denied("cp x ~/.cargo/bin/fno-agent*");
    let r = denied("cp x ~/.cargo/bin/fno-agent-worker");
    assert!(r.contains("FNO_AGENT_FRONT"), "names the pin door: {r}");
    assert!(
        r.contains("fno doctor update"),
        "names the deploy door: {r}"
    );
}

#[test]
fn cargo_install_denies() {
    denied("cargo install --path crates/fno-agent");
    denied("cargo install --path crates/fno-agent --locked");
    denied("cargo install fno-agent");
    denied("cargo install fno-agent-worker");
    denied("cargo install --bin fno-agent --path crates/fno");
    denied("cargo install --package=fno-agent");
    // A repair rename or a different crate still installs.
    allowed("cargo install --list");
    allowed("cargo install sd");
    // The fno image joins the protected set with the one-binary fold: it
    // carries the daemons now, so a cargo-installed copy in the cargo bin
    // dir shadows the deployed one on PATH for every lane spawn.
    denied("cargo install --path crates/fno");
    denied("cargo install fno");
}
