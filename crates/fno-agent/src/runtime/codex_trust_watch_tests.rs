use super::*;
use std::cell::{Cell, RefCell};

fn report(status: &'static str) -> HookTrustReport {
    let refused = if status == "untrusted" { 42 } else { 0 };
    HookTrustReport {
        status,
        checked: 42,
        trusted: 42 - refused,
        not_trusted: refused,
        modified: refused,
        untrusted: 0,
        disabled: 0,
        reason: None,
    }
}

/// A Codex home with one installed bundle, and counts of what each pass did.
struct Codex {
    home: tempfile::TempDir,
    asked: Cell<u32>,
    told: RefCell<Vec<String>>,
}

impl Codex {
    fn new() -> Self {
        let codex = Self {
            home: tempfile::tempdir().unwrap(),
            asked: Cell::new(0),
            told: RefCell::default(),
        };
        codex.write("plugins/cache/fno/fno/0.0.1/hooks/codex-hooks.json", "{}");
        codex.trust_rows("a");
        codex
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.home.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn trust_rows(&self, hash: &str) {
        let row = format!("[hooks.state.\"fno@fno:stop:0\"]\ntrusted_hash = \"{hash}\"\n");
        self.write("config.toml", &row);
    }

    /// One pass; returns (asks, notices) so far.
    fn pass(&self, status: &'static str, mail_lands: bool) -> (u32, usize) {
        let ask = |_: &Path| {
            self.asked.set(self.asked.get() + 1);
            report(status)
        };
        let tell = |text: &str| {
            if mail_lands {
                self.told.borrow_mut().push(text.to_string());
            }
            mail_lands
        };
        pass(self.home.path(), ask, tell).unwrap();
        (self.asked.get(), self.told.borrow().len())
    }
}

#[test]
fn each_break_is_told_once_and_an_unchanged_bundle_asks_nothing() {
    let codex = Codex::new();
    assert_eq!(codex.pass("ok", true), (1, 0));
    assert_eq!(codex.pass("untrusted", true), (1, 0), "nothing changed");

    codex.write("plugins/cache/fno/fno/0.0.1/tsconfig.json", "{}");
    assert_eq!(codex.pass("untrusted", true), (2, 0), "maybe mid-install");
    assert_eq!(codex.pass("untrusted", false), (2, 0), "the mail is owed");
    assert_eq!(
        codex.pass("untrusted", true),
        (2, 1),
        "sent, not asked again"
    );
    assert_eq!(codex.pass("untrusted", true), (2, 1));
    let text = codex.told.borrow().concat();
    assert!(text.starts_with(SENDER_LINE), "{text}");
    assert!(
        text.contains("42 of 42") && text.contains("tsconfig.json"),
        "{text}"
    );

    codex.write("plugins/cache/fno/fno/0.0.1/types.d.ts", "");
    assert_eq!(codex.pass("untrusted", true), (3, 1));
    assert_eq!(codex.pass("untrusted", true), (3, 1), "the same break");

    codex.trust_rows("b");
    assert_eq!(codex.pass("ok", true), (4, 1), "repaired");
    codex.write("plugins/cache/fno/fno/0.0.1/again", "");
    assert_eq!(codex.pass("untrusted", true), (5, 1));
    codex.trust_rows("c");
    assert_eq!(codex.pass("ok", true), (6, 1), "an install finished");
    codex.write("plugins/cache/fno/fno/0.0.1/last", "");
    assert_eq!(codex.pass("untrusted", true), (7, 1));
    assert_eq!(codex.pass("untrusted", true), (7, 2), "a new break");
}

#[test]
fn no_answer_saves_nothing_sends_nothing_and_asks_again() {
    let codex = Codex::new();
    assert_eq!(codex.pass("error", true), (1, 0));
    assert!(!codex.home.path().join("footnote/hook-trust.json").exists());
    assert_eq!(codex.pass("unreachable", true), (2, 0));
    assert_eq!(codex.pass("untrusted", true), (3, 0));
    assert_eq!(codex.pass("untrusted", true), (3, 1));
}
