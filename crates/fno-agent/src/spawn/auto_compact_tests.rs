use super::*;
use std::fs;

struct Lab {
    dir: tempfile::TempDir,
}

impl Lab {
    fn new() -> Lab {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("cfg")).unwrap();
        fs::create_dir_all(dir.path().join("cwd/.claude")).unwrap();
        Lab { dir }
    }
    fn cfg(&self) -> PathBuf {
        self.dir.path().join("cfg")
    }
    fn cwd(&self) -> PathBuf {
        self.dir.path().join("cwd")
    }
    fn put(&self, rel: &str, body: &str) {
        fs::write(self.dir.path().join(rel), body).unwrap();
    }
    fn run(&self, env: &[(&str, &str)]) -> AutoCompact {
        let pairs: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let get = move |k: &str| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        resolve(
            Some(&self.cfg()),
            &self.cwd(),
            &get,
            &self.dir.path().join("no-managed.json"),
        )
    }
}

#[test]
fn claude_json_false_alone_is_a_leftover_and_reads_on() {
    let lab = Lab::new();
    lab.put("cfg/.claude.json", r#"{"autoCompactEnabled": false}"#);
    let got = lab.run(&[]);
    assert!(got.on);
    assert_eq!(got.source, Source::ClaudeJsonLeftover);
    assert_eq!(got.describe(), "on (over a .claude.json leftover false)");
}

#[test]
fn a_user_false_or_a_disable_var_is_a_choice() {
    let lab = Lab::new();
    lab.put("cfg/settings.json", r#"{"autoCompactEnabled": false}"#);
    let got = lab.run(&[]);
    assert!(!got.on);
    assert_eq!(got.source, Source::UserSettings);

    let lab = Lab::new();
    let got = lab.run(&[("DISABLE_AUTO_COMPACT", "1")]);
    assert!(!got.on);
    assert_eq!(got.describe(), "off (DISABLE_AUTO_COMPACT in env)");
    assert!(got.off_warning().unwrap().contains("off for this worker"));

    // A malformed size never hides an explicit false.
    let lab = Lab::new();
    lab.put(
        "cfg/settings.json",
        r#"{"autoCompactEnabled": false, "autoCompactWindow": "big"}"#,
    );
    assert!(!lab.run(&[]).on);

    let lab = Lab::new();
    lab.put("cfg/settings.json", r#"{"env":{"DISABLE_COMPACT":"1"}}"#);
    assert_eq!(lab.run(&[]).source, Source::EnvDisable("DISABLE_COMPACT"));
}

#[test]
fn project_beats_user_and_nothing_set_is_default_on() {
    let lab = Lab::new();
    lab.put("cfg/settings.json", r#"{"autoCompactEnabled": true}"#);
    lab.put(
        "cwd/.claude/settings.json",
        r#"{"autoCompactEnabled": false}"#,
    );
    let got = lab.run(&[]);
    assert!(!got.on);
    assert_eq!(got.source, Source::ProjectSettings);
    let lab = Lab::new();
    let got = lab.run(&[]);
    assert!(got.on);
    assert_eq!(got.describe(), "on (default)");
}

#[test]
fn a_user_model_window_is_read_and_written_unless_the_route_names_one() {
    let lab = Lab::new();
    lab.put(
        "cfg/settings.json",
        r#"{"autoCompactWindow":1000000,"modelSettings":{"claude-opus-4-6":{"autoCompactWindow":1000000}}}"#,
    );
    let got = lab.run(&[]);
    let size = got.size.clone().unwrap();
    assert_eq!(size.model_windows["claude-opus-4-6"], 1_000_000);

    let (mut env, mut root) = (Map::new(), Map::new());
    got.write_into(&mut env, &mut root);
    assert_eq!(root["autoCompactEnabled"], Value::Bool(true));
    assert_eq!(root["autoCompactWindow"], Value::from(1_000_000u64));

    let mut env = Map::new();
    env.insert(WINDOW_ENV.to_string(), Value::String("200000".into()));
    let mut root = Map::new();
    got.write_into(&mut env, &mut root);
    assert_eq!(root["autoCompactEnabled"], Value::Bool(true));
    assert!(!root.contains_key("autoCompactWindow"));
}
