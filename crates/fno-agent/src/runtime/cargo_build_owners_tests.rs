// Test harness: the only child is the stub cargo written below.
use super::*;
use crate::reclaim::tests::ENV_LOCK;

/// A repo with one manifest and a cargo that counts its launches.
struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let this = Self { dir };
        std::fs::create_dir_all(this.at("tree/crates/a")).unwrap();
        this.write("tree/crates/a/Cargo.toml", "[package]\nname = 'a'\n");
        this.cargo("cargo 1.0.0");
        std::env::set_var("CARGO", this.at("cargo"));
        this
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::create_dir_all(self.at(path).parent().unwrap()).unwrap();
        std::fs::write(self.at(path), text).unwrap();
    }

    fn cargo(&self, version: &str) {
        let (log, dep) = (self.at("log"), self.at("tree/dep/Cargo.toml"));
        crate::write_exec_stub(
            self.dir.path(),
            "cargo",
            &format!(
                "#!/bin/sh\n[ \"$1\" = --version ] && {{ echo '{version}'; exit 0; }}\n\
                 echo ask >> '{}'\n\
                 echo '{{\"build_directory\":\"/base/00/aa\",\"packages\":[{{\"name\":\"a\",\"manifest_path\":\"{}\"}}]}}'\n",
                log.display(),
                dep.display()
            ),
        );
    }

    /// One sweep's question about the tree: its answer and the launches it took.
    fn ask(&self) -> (TreeAnswer, usize) {
        let _ = std::fs::remove_file(self.at("log"));
        let mut owners = Owners::open(Some(self.at("state/owners.json")), Path::new("/base"));
        let answer = owners.answer(&self.at("tree")).unwrap();
        owners.save(SystemTime::now(), None);
        let log = std::fs::read_to_string(self.at("log")).unwrap_or_default();
        (answer, log.lines().count())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::env::remove_var("CARGO");
    }
}

#[test]
fn cargo_is_asked_again_only_when_something_it_reads_has_changed() {
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = Fixture::new();
    let (first, launches) = f.ask();
    assert_eq!(launches, 2, "one manifest, both bases");
    assert_eq!(f.ask(), (first.clone(), 0));

    // Each of these files was absent before, or outside the tree's own list.
    f.write("tree/dep/Cargo.toml", "[package]\nname = 'dep'\n");
    assert_eq!(f.ask().1, 2, "a path dependency's manifest");
    f.write(".cargo/config.toml", "[build]\nbuild-dir = '/other'\n");
    assert_eq!(f.ask().1, 2, "a config in a parent folder");
    f.write("tree/rust-toolchain.toml", "[toolchain]\n");
    assert_eq!(f.ask().1, 2, "a toolchain file");
    f.write("tree/crates/b/Cargo.toml", "[package]\nname = 'b'\n");
    assert_eq!(f.ask().1, 4, "a new crate");
    assert_eq!(f.ask().1, 0);
    f.cargo("cargo 2.0.0");
    assert_eq!(f.ask().1, 4, "a new cargo");

    // A pattern can match a folder that nobody has made yet.
    f.write("tree/Cargo.toml", "[workspace]\nmembers = ['libs/*']\n");
    assert_eq!((f.ask().1, f.ask().1), (6, 6));
}

#[test]
fn doctor_names_a_cap_that_is_late_or_waits_for_a_person() {
    let now = SystemTime::now();
    let mut store = Store::default();
    let mut cap = |base: &str, hours: u64, waiting_bytes| {
        let ran_at = unix_secs(now) - hours * 3600;
        let cap = Cap {
            ran_at,
            waiting_bytes,
        };
        store.caps.insert(base.to_string(), cap);
        warning(&store, now)
    };
    assert_eq!(cap("/a", 1, 0), None);
    assert!(cap("/b", 25, 0).unwrap().contains("/b has not run for 25"));
    assert!(cap("/a", 1, 79 << 30).unwrap().contains("/a need"));
    assert!(cap("/c", 1, 0).unwrap().contains("79 GB"));
}
