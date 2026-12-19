use super::*;

struct HomePin {
    dir: PathBuf,
}

impl HomePin {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "mail-teach-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    fn home(&self) -> AgentsHome {
        AgentsHome::at(self.dir.clone())
    }
}

impl Drop for HomePin {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn transcript_with_boundary(dir: &Path, epoch: i64) -> PathBuf {
    let path = dir.join(format!("transcript-{epoch}.jsonl"));
    let ts = chrono::DateTime::from_timestamp(epoch, 0)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    std::fs::write(
        &path,
        format!(
                "{{\"type\":\"assistant\",\"timestamp\":\"{ts}\"}}\n\
                 {{\"type\":\"summary\",\"subtype\":\"compact_boundary\",\"timestamp\":\"{ts}\"}}\n"
            ),
    )
    .unwrap();
    path
}

#[test]
fn teach_state_contract() {
    // The lesson lifecycle the node's test names: a fresh session is
    // due (its first header teaches), the stamp silences every later
    // carrier, and a NEWER transcript boundary makes it due exactly
    // once again.
    let pin = HomePin::new("state");
    let home = pin.home();
    let t1 = transcript_with_boundary(&pin.dir, 1_000);
    assert!(
        teach_if_due_at(home.root(), "s1", None, None, false),
        "never taught is due"
    );
    assert!(
        teach_if_due_at(home.root(), "s1", Some(&t1), None, true),
        "record stamps the lesson"
    );
    assert_eq!(
        taught_boundary(&teach_path_at(home.root(), "s1")),
        Some(1_000),
        "the stamp holds the boundary the lesson rode"
    );
    assert!(
        !teach_if_due_at(home.root(), "s1", Some(&t1), None, true),
        "taught stays silent"
    );
    let t2 = transcript_with_boundary(&pin.dir, 2_000);
    assert!(
        teach_if_due_at(home.root(), "s1", Some(&t2), None, true),
        "a newer boundary re-teaches"
    );
    assert!(
        !teach_if_due_at(home.root(), "s1", Some(&t2), None, true),
        "and only once"
    );
    // A harness whose transcript carries no known boundary shape (pi,
    // opencode) reads as "no boundary observed": the stamp silences it
    // forever after the first lesson. A missing transcript leaves the
    // never-taught case due.
    let plain = pin.dir.join("plain.jsonl");
    std::fs::write(&plain, "{\"type\":\"assistant\"}\n").unwrap();
    assert!(teach_if_due_at(home.root(), "s2", Some(&plain), None, true));
    assert!(!teach_if_due_at(
        home.root(),
        "s2",
        Some(&plain),
        None,
        true
    ));
    assert!(
        teach_if_due_at(home.root(), "s3", None, None, false),
        "a missing transcript leaves never-taught due"
    );
    // The lesson names the LIVE read command: the const the dispatch arm
    // itself matches on, so a rename follows in the same edit.
    let line = crate::chats::teach_line();
    assert!(
        line.contains(&format!(
            "fno agent mail {} <id>",
            crate::chats::MAIL_READ_COMMAND
        )),
        "{line}"
    );
    assert!(line.contains("`fmail-<id>`"), "{line}");
}
