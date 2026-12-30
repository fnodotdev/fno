//! Contracts for the codex converge engine, against a fake Codex that keeps
//! one registry per CODEX_HOME and copies real payloads into its cache, so
//! candidate validation and the digest checks run for real. The release
//! checkout is sparse, as a `--sparse .agents/plugins` add leaves it: the
//! catalog pins a version and `plugin add` clones the plugin from the pin.

use super::*;
use std::collections::HashMap;

/// The installed fno release every test converges to.
const RELEASE: &str = "0.4.0";
const SHA: &str = "1eb661a3fb9e365ca38cdc9ceb2084fcfe660181";

#[derive(Default, Clone)]
struct Registry {
    marketplaces: Vec<Value>,
    plugins: Vec<Value>,
}

struct Fake {
    /// What `marketplace add fnodotdev/fno` checks out: the catalog only.
    release_root: PathBuf,
    /// What `marketplace add fnodotdev/fno --ref stable` checks out.
    stable_root: PathBuf,
    /// Fail as a call killed at its limit, not as exit 17.
    fail_as_timeout: bool,
    homes: HashMap<PathBuf, Registry>,
    calls: Vec<(PathBuf, Vec<String>)>,
    /// Fail this argv (joined by spaces) in a live home, this many times.
    fail: Option<(String, usize)>,
    /// Answer this argv (joined by spaces) with unparseable stdout, any home.
    garbage: Option<String>,
    /// Whether SIGINT was held pending during the last live `plugin add`.
    sigint_held_on_live_add: Option<bool>,
    /// Whether `cache_dir(live, MARKETPLACE)` already existed, non-empty,
    /// at the start of each live `plugin add fno@fno`: AC2-HP, the live
    /// folder stays in place through the call that replaces it.
    fno_cache_present_at_add: Vec<bool>,
    /// List a plugin freshly added in the live home without its
    /// `marketplaceSource`.
    drop_market_source: bool,
    live: PathBuf,
}

fn ran(code: i32, stdout: Value, stderr: &str) -> Ran {
    Ran {
        code,
        stdout: stdout.to_string(),
        stderr: stderr.into(),
    }
}

fn copy_tree(from: &Path, to: &Path) {
    let mut files = Vec::new();
    walk_files(from, &mut files);
    for file in files {
        let dest = to.join(file.strip_prefix(from).unwrap());
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::copy(&file, &dest).unwrap();
    }
}

impl Fake {
    fn new(tmp: &Path) -> Fake {
        Fake {
            release_root: catalog_source(&tmp.join("release-checkout"), "v0.4.0"),
            stable_root: plugin_source(&tmp.join("stable-checkout"), "0.4.5"),
            fail_as_timeout: false,
            homes: HashMap::new(),
            calls: Vec::new(),
            fail: None,
            garbage: None,
            sigint_held_on_live_add: None,
            fno_cache_present_at_add: Vec::new(),
            drop_market_source: false,
            live: tmp.join("codex-home"),
        }
    }

    fn call(&mut self, argv: &[String], home: &Path) -> Ran {
        self.calls.push((home.to_path_buf(), argv.to_vec()));
        if home == self.live && argv.get(2).map(String::as_str) == Some("add") {
            // SAFETY: reads this thread's mask into a zeroed set.
            let held = unsafe {
                let mut mask: libc::sigset_t = std::mem::zeroed();
                libc::pthread_sigmask(libc::SIG_BLOCK, std::ptr::null(), &mut mask);
                libc::sigismember(&mask, libc::SIGINT) == 1
            };
            self.sigint_held_on_live_add = Some(held);
            if argv.get(3).map(String::as_str) == Some(PLUGIN_ID) {
                let present = fs::read_dir(cache_dir(home, MARKETPLACE))
                    .is_ok_and(|mut entries| entries.next().is_some());
                self.fno_cache_present_at_add.push(present);
            }
        }
        let joined = argv.join(" ");
        if let Some((target, left)) = &mut self.fail {
            if *left > 0 && *target == joined && home == self.live {
                *left -= 1;
                if self.fail_as_timeout {
                    return ran(TIMED_OUT, json!({}), "timed out after 30s");
                }
                return ran(17, json!({}), "injected failure");
            }
        }
        if self.garbage.as_deref() == Some(joined.as_str()) {
            return Ran {
                code: 0,
                stdout: "not json".into(),
                stderr: String::new(),
            };
        }
        let a: Vec<&str> = argv.iter().map(String::as_str).collect();
        let release_root = if joined.contains("--ref stable") {
            self.stable_root.clone()
        } else {
            self.release_root.clone()
        };
        let drop_source = self.drop_market_source && home == self.live;
        let reg = self.homes.entry(home.to_path_buf()).or_default();
        match a.as_slice() {
            ["git", "ls-remote", _, tag, ..] => Ran {
                code: 0,
                stdout: format!("{SHA}\t{tag}\n"),
                stderr: String::new(),
            },
            ["codex", "plugin", "marketplace", "list", "--json"] => {
                let rows: Vec<Value> = reg
                    .marketplaces
                    .iter()
                    .map(|row| {
                        let mut row = row.clone();
                        row.as_object_mut().unwrap().remove("key");
                        row
                    })
                    .collect();
                ran(0, json!({"marketplaces": rows}), "")
            }
            ["codex", "plugin", "list", "--json", NO_REMOTE] => {
                ran(0, json!({"installed": reg.plugins}), "")
            }
            ["codex", "plugin", "list", "--available", "--marketplace", m, "--json", NO_REMOTE] => {
                let root = reg
                    .marketplaces
                    .iter()
                    .find(|row| row["name"] == *m)
                    .map(|row| PathBuf::from(row["root"].as_str().unwrap()));
                let version = root.and_then(|r| manifest_version(&r).ok());
                ran(
                    0,
                    json!({"available": [{"pluginId": PLUGIN_ID, "version": version}]}),
                    "",
                )
            }
            ["codex", "plugin", "marketplace", "add", src, ..] => {
                let (kind, root) = if *src == RELEASE_SOURCE {
                    ("git", release_root)
                } else {
                    ("local", PathBuf::from(src))
                };
                let name = if root
                    .file_name()
                    .is_some_and(|n| n == LEGACY_DEV_MARKETPLACE)
                {
                    LEGACY_DEV_MARKETPLACE
                } else {
                    MARKETPLACE
                };
                reg.marketplaces.push(json!({
                    "name": name,
                    "root": root.display().to_string(),
                    "marketplaceSource": {"sourceType": kind, "source": src},
                }));
                let flag = |name: &str| {
                    a.windows(2)
                        .filter_map(|w| match w {
                            [k, v] if *k == name => Some(*v),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                };
                let git_ref = flag("--ref").first().copied();
                config_marketplace(home, name, Some((kind, src, git_ref, flag("--sparse"))));
                ran(0, json!({}), "")
            }
            // Codex removes by config key: the listed name, unless the
            // marketplace was added under another name.
            ["codex", "plugin", "marketplace", "remove", key, "--json"] => {
                let before = reg.marketplaces.len();
                reg.marketplaces.retain(|row| row_key(row) != *key);
                if reg.marketplaces.len() == before {
                    let err = format!("Error: marketplace `{key}` is not configured or installed");
                    return ran(1, json!({}), &err);
                }
                config_marketplace(home, key, None);
                ran(0, json!({}), "")
            }
            ["codex", "plugin", "marketplace", "upgrade", ..] => ran(0, json!({}), ""),
            ["codex", "plugin", "remove", id, "--json"] => {
                reg.plugins.retain(|row| row["pluginId"] != *id);
                // Real Codex 0.180.0 deletes the live cache folder on
                // remove; a fake that only dropped the registry row hid
                // the bug where a refresh's remove+add left a gap with
                // no folder in it at all.
                if let Some((_, market_name)) = id.split_once('@') {
                    let _ = fs::remove_dir_all(cache_dir(home, market_name));
                }
                ran(0, json!({}), "")
            }
            ["codex", "plugin", "add", id, "--json"] => {
                let market_name = id.split_once('@').unwrap().1;
                let Some(market) = reg
                    .marketplaces
                    .iter()
                    .find(|row| row["name"] == market_name)
                    .cloned()
                else {
                    return ran(1, json!({}), "no such marketplace");
                };
                let root = PathBuf::from(market["root"].as_str().unwrap());
                let (version, cache) = match manifest_version(&root) {
                    Ok(version) => (version.clone(), root.clone()),
                    // A sparse root: clone the plugin at the catalog's pin.
                    Err(_) => {
                        let version = catalog_version(&root).unwrap();
                        let clone = root.with_file_name(format!("plugin-{version}"));
                        (version.clone(), plugin_source(&clone, &version))
                    }
                };
                copy_tree(
                    &cache,
                    &cache_dir(home, market_name).join(PLUGIN_DIR).join(&version),
                );
                let mut row = json!({
                    "pluginId": id,
                    "marketplaceName": market_name,
                    "version": version,
                    "installed": true,
                    "enabled": true,
                });
                // Codex omits the source of a marketplace keyed under
                // another name.
                if row_key(&market) == market_name && !drop_source {
                    row["marketplaceSource"] = market["marketplaceSource"].clone();
                }
                // Real Codex swaps an already-installed copy in place (two
                // renames); it never ends up with two registry rows for
                // the same plugin id just because `add` ran with no
                // preceding `remove` (the exact case a market_ok refresh
                // now takes).
                reg.plugins.retain(|row| row["pluginId"] != *id);
                reg.plugins.push(row);
                ran(0, json!({}), "")
            }
            _ => ran(1, json!({}), &format!("unexpected {joined}")),
        }
    }

    fn live_calls(&self) -> Vec<String> {
        self.calls
            .iter()
            .filter(|(home, _)| *home == self.live)
            .map(|(_, argv)| argv.join(" "))
            .collect()
    }
}

fn row_key(row: &Value) -> &str {
    row.get("key")
        .or_else(|| row.get("name"))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// Keep `config.toml`'s marketplace table in step with the registry, as
/// Codex does.
fn config_marketplace(
    home: &Path,
    key: &str,
    source: Option<(&str, &str, Option<&str>, Vec<&str>)>,
) {
    let path = home.join("config.toml");
    let mut doc: toml::Table = fs::read_to_string(&path)
        .map(|t| t.parse().unwrap())
        .unwrap_or_default();
    let table = doc
        .entry("marketplaces")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
        .unwrap();
    match source {
        Some((kind, src, git_ref, sparse)) => {
            let mut row = toml::Table::new();
            row.insert("source_type".into(), kind.into());
            row.insert("source".into(), src.into());
            if let Some(r) = git_ref {
                row.insert("ref".into(), r.into());
            }
            if !sparse.is_empty() {
                row.insert("sparse_paths".into(), sparse.into());
            }
            table.insert(key.into(), toml::Value::Table(row));
        }
        None => {
            table.remove(key);
        }
    }
    fs::create_dir_all(home).unwrap();
    fs::write(&path, toml::to_string(&doc).unwrap()).unwrap();
}

/// A sparse release checkout: the catalog pinning `fno` to a tag, no plugin.
fn catalog_source(root: &Path, tag: &str) -> PathBuf {
    fs::create_dir_all(root.join(".agents/plugins")).unwrap();
    fs::write(
        root.join(CATALOG_PATH),
        json!({"name": "fno", "plugins": [{"name": "fno", "source": {"ref": tag}}]}).to_string(),
    )
    .unwrap();
    root.to_path_buf()
}

fn plugin_source(root: &Path, version: &str) -> PathBuf {
    fs::create_dir_all(root.join(".codex-plugin")).unwrap();
    fs::write(
        root.join(".codex-plugin/plugin.json"),
        json!({"name": "fno", "version": version}).to_string(),
    )
    .unwrap();
    fs::create_dir_all(root.join("skills/target")).unwrap();
    fs::write(root.join("skills/target/SKILL.md"), "# target\n").unwrap();
    root.to_path_buf()
}

fn converge_with(
    fake: &mut Fake,
    channel: &str,
    source: Option<&Path>,
    refresh: bool,
) -> Res<Converged> {
    converge_release(fake, channel, source, refresh, RELEASE)
}

fn converge_release(
    fake: &mut Fake,
    channel: &str,
    source: Option<&Path>,
    refresh: bool,
    release: &str,
) -> Res<Converged> {
    let home = fake.live.clone();
    let req = Request {
        channel,
        refresh,
        source,
        validate_candidate: true,
    };
    converge_at(
        &mut |argv: &[String], h: &Path| fake.call(argv, h),
        &home,
        &req,
        release,
    )
}

fn inspect_with(fake: &mut Fake) -> Value {
    inspect_release(fake, RELEASE)
}

fn inspect_release(fake: &mut Fake, release: &str) -> Value {
    let home = fake.live.clone();
    inspect_at(
        &mut |argv: &[String], h: &Path| fake.call(argv, h),
        &home,
        release,
    )
}

/// A machine on the pre-rename dev identity: `fno@footnote-dev` from a
/// `footnote-dev` marketplace, with its cache.
fn legacy_dev_machine(fake: &mut Fake, tmp: &Path) {
    let legacy = plugin_source(&tmp.join("old").join(LEGACY_DEV_MARKETPLACE), "0.2.0");
    let live = fake.live.clone();
    for argv in [
        vec![
            "codex",
            "plugin",
            "marketplace",
            "add",
            legacy.to_str().unwrap(),
            "--json",
        ],
        vec!["codex", "plugin", "add", "fno@footnote-dev", "--json"],
    ] {
        let argv: Vec<String> = argv.into_iter().map(String::from).collect();
        assert_eq!(fake.call(&argv, &live).code, 0);
    }
    fake.calls.clear();
}

#[test]
fn a_failed_switch_restores_the_working_install_and_its_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(tmp.path());
    let stage = plugin_source(&tmp.path().join("stage"), "0.3.0");
    converge_with(&mut fake, "dev", Some(&stage), false).unwrap();
    let config = "# a user comment survives\n[plugins.\"fno@fno\"]\nenabled = true\n";
    fs::write(fake.live.join("config.toml"), config).unwrap();
    let marker = fs::read(marker_path(&fake.live)).unwrap();
    let before = fingerprint(&fake.homes[&fake.live].clone().into_state());

    fake.fail = Some(("codex plugin add fno@fno --json".into(), 1));
    let err = converge_with(&mut fake, "release", None, false).unwrap_err();
    assert_eq!(err.stage, "plugin-add");
    // An interrupt during the switch waits for the rollback that just ran.
    assert_eq!(fake.sigint_held_on_live_add, Some(true));
    assert_eq!(fs::read(marker_path(&fake.live)).unwrap(), marker);
    assert_eq!(
        fs::read_to_string(fake.live.join("config.toml")).unwrap(),
        config
    );
    assert_eq!(
        fingerprint(&fake.homes[&fake.live].clone().into_state()),
        before
    );
    assert!(
        version_cache(&fake.live, "0.3.0").is_dir(),
        "the quarantined cache is back"
    );
    assert_eq!(inspect_with(&mut fake)["status"], "fresh");
}

/// AC2-HP: a refresh of the same version never leaves the live `fno`
/// marketplace cache missing during the `plugin add` that replaces it, and
/// the quarantine copy it took is gone once the refresh lands.
#[test]
fn a_refresh_keeps_the_live_cache_in_place_through_the_add() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(tmp.path());
    let stage = plugin_source(&tmp.path().join("stage"), "0.3.0");
    converge_with(&mut fake, "dev", Some(&stage), false).unwrap();
    assert!(version_cache(&fake.live, "0.3.0").is_dir());

    let done = converge_with(&mut fake, "dev", Some(&stage), true).unwrap();
    assert_eq!(done.action, "refreshed");
    // The first add (fresh install) finds no cache yet; the refresh's add
    // is the one this task guards, and it must find the live folder.
    assert_eq!(
        fake.fno_cache_present_at_add,
        vec![false, true],
        "the refresh add found the live cache still in place"
    );
    assert!(version_cache(&fake.live, "0.3.0").is_dir());
    let stranded: usize = fs::read_dir(owned_dir(&fake.live))
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with(".fno."))
        })
        .count();
    assert_eq!(stranded, 0, "the copy quarantine is cleaned up on success");
}

/// AC2-HP: the same remove-skip that covers a refresh also covers a
/// selected-plugin repair with no refresh flag at all - a disabled row
/// with the right marketplace source still needs only `plugin add`, never
/// a teardown first.
#[test]
fn a_disabled_row_repairs_through_the_add_with_no_refresh() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(tmp.path());
    let stage = plugin_source(&tmp.path().join("stage"), "0.3.0");
    converge_with(&mut fake, "dev", Some(&stage), false).unwrap();
    assert!(version_cache(&fake.live, "0.3.0").is_dir());

    fake.homes
        .get_mut(&fake.live)
        .unwrap()
        .plugins
        .iter_mut()
        .find(|row| row["pluginId"] == PLUGIN_ID)
        .unwrap()["enabled"] = json!(false);

    converge_with(&mut fake, "dev", Some(&stage), false).unwrap();
    assert!(
        !fake
            .live_calls()
            .iter()
            .any(|c| c.starts_with("codex plugin remove")),
        "market_ok held, so no remove ran for the repair: {:?}",
        fake.live_calls()
    );
    let reg = fake.homes.get(&fake.live).unwrap();
    let row = reg
        .plugins
        .iter()
        .find(|row| row["pluginId"] == PLUGIN_ID)
        .unwrap();
    assert_eq!(row["enabled"], json!(true), "the add re-enabled the plugin");
    assert!(version_cache(&fake.live, "0.3.0").is_dir());
}

#[test]
fn a_failed_rollback_is_persisted_and_named_first() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(tmp.path());
    let stage = plugin_source(&tmp.path().join("stage"), "0.3.0");
    converge_with(&mut fake, "dev", Some(&stage), false).unwrap();

    // The switch fails, then the rollback's re-add fails too.
    fake.fail = Some(("codex plugin add fno@fno --json".into(), 2));
    let err = converge_with(&mut fake, "release", None, false).unwrap_err();
    assert_eq!(err.stage, "rollback-failure");
    assert!(err
        .detail
        .starts_with("plugin-add: injected failure; rollback failed:"));
    let verdict = inspect_with(&mut fake);
    assert_eq!(
        (verdict["status"].as_str(), verdict["issue"].as_str()),
        (Some("error"), Some("rollback-failure"))
    );
    assert_eq!(verdict["remedy"], remedy("release"));
    // The stranded quarantine carries the 32-hex suffix reclaim sweeps.
    let stranded: Vec<String> = fs::read_dir(owned_dir(&fake.live))
        .unwrap()
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_prefix(".fno.")
                .map(str::to_string)
        })
        .collect();
    assert_eq!(stranded.len(), 1, "{stranded:?}");
    assert!(
        stranded[0].len() == 32
            && stranded[0]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );

    // The failed rollback left no plugin. The next converge clears the
    // receipt and installs the release channel.
    assert_eq!(
        converge_with(&mut fake, "release", None, false)
            .unwrap()
            .action,
        "installed"
    );
    assert!(!receipt_path(&fake.live).exists());
}

/// A machine on the retired `stable` branch: marketplace added with `--ref
/// stable`, plugin 0.4.5, and the marker the old converge wrote.
fn stable_machine(fake: &mut Fake, config: &str) {
    let live = fake.live.clone();
    fs::create_dir_all(&live).unwrap();
    fs::write(live.join("config.toml"), config).unwrap();
    for argv in [
        vec![
            "codex",
            "plugin",
            "marketplace",
            "add",
            RELEASE_SOURCE,
            "--ref",
            "stable",
            "--json",
        ],
        vec!["codex", "plugin", "add", PLUGIN_ID, "--json"],
    ] {
        let argv: Vec<String> = argv.into_iter().map(String::from).collect();
        assert_eq!(fake.call(&argv, &live).code, 0);
    }
    let marker = json!({"channel": "release", "marketplace": MARKETPLACE,
        "ref": "stable", "source": RELEASE_SOURCE});
    write_atomic(&marker_path(&live), format!("{marker}\n").as_bytes()).unwrap();
    fake.calls.clear();
}

#[test]
fn a_release_install_pins_the_installed_release_and_moves_only_with_it() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(tmp.path());
    let done = converge_with(&mut fake, "release", None, false).unwrap();
    assert_eq!((done.action, done.version.as_str()), ("installed", RELEASE));
    let live = fake.live_calls();
    let root = resolved(&release_root(&fake.live));
    let add = format!("codex plugin marketplace add {} --json", root.display());
    assert!(live.contains(&add), "{live:?}");
    assert!(
        !live
            .iter()
            .any(|c| c.starts_with("codex") && c.contains("fnodotdev/fno")),
        "no git marketplace follows main: {live:?}"
    );
    let catalog = fs::read_to_string(root.join(CATALOG_PATH)).unwrap();
    assert!(catalog.contains("\"ref\":\"v0.4.0\""), "{catalog}");
    assert!(catalog.contains(SHA), "{catalog}");
    assert_eq!(inspect_with(&mut fake)["status"], "fresh");

    // fno moves to a new release: the old pin reads stale until a converge.
    let verdict = inspect_release(&mut fake, "0.5.0");
    assert_eq!(
        (verdict["status"].as_str(), verdict["issue"].as_str()),
        (Some("stale"), Some("release-mismatch"))
    );
    fake.calls.clear();
    let done = converge_release(&mut fake, "release", None, false, "0.5.0").unwrap();
    assert_eq!(done.version, "0.5.0");
    let live = fake.live_calls();
    assert!(
        !live.iter().any(|c| c.contains(" remove ")),
        "the same marketplace re-adds in place: {live:?}"
    );
    assert_eq!(
        inspect_release(&mut fake, "0.5.0").pointer("/status"),
        Some(&json!("fresh"))
    );
}

#[test]
fn a_stable_pin_moves_to_the_sparse_release_and_a_failed_move_goes_back() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(tmp.path());
    let config = "[model]\nname = \"keep\"\n";
    stable_machine(&mut fake, config);
    let verdict = inspect_with(&mut fake);
    assert_eq!(verdict.pointer("/status"), Some(&json!("stale")));
    let before = fingerprint(&fake.homes[&fake.live].clone().into_state());

    fake.fail = Some(("codex plugin add fno@fno --json".into(), 1));
    fake.fail_as_timeout = true;
    let err = converge_with(&mut fake, "release", None, false).unwrap_err();
    assert_eq!(err.stage, "plugin-add");
    assert!(door_failure(&err, RELEASE_REMEDY).contains(RELEASE_REMEDY));
    let live = fake.live_calls();
    assert!(
        live.contains(
            &"codex plugin marketplace add fnodotdev/fno --ref stable --json".to_string()
        ),
        "{live:?}"
    );
    assert_eq!(
        fingerprint(&fake.homes[&fake.live].clone().into_state()),
        before
    );
    assert!(fs::read_to_string(marker_path(&fake.live))
        .unwrap()
        .contains("stable"));

    fake.calls.clear();
    let done = converge_with(&mut fake, "release", None, false).unwrap();
    assert_eq!(done.version, RELEASE);
    let live = fake.live_calls();
    assert!(live.iter().any(|c| c.contains("marketplace remove fno")));
    let kept = fs::read_to_string(fake.live.join("config.toml")).unwrap();
    assert!(kept.contains("[model]\nname = \"keep\""), "{kept}");
    assert_eq!(inspect_with(&mut fake)["status"], "fresh");
}

#[test]
fn a_list_that_times_out_fails_before_a_change_and_retries_in_a_rollback() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(tmp.path());
    let stage = plugin_source(&tmp.path().join("stage"), "0.3.0");
    converge_with(&mut fake, "dev", Some(&stage), false).unwrap();
    let marker = fs::read(marker_path(&fake.live)).unwrap();
    let config = fs::read(fake.live.join("config.toml")).unwrap();

    fake.fail_as_timeout = true;
    fake.fail = Some(("codex plugin marketplace list --json".into(), 1));
    let err = converge_with(&mut fake, "dev", Some(&stage), true).unwrap_err();
    assert_eq!(err.stage, "marketplace-list");
    assert!(door_failure(&err, DEV_REMEDY).contains(DEV_REMEDY));
    assert!(!receipt_path(&fake.live).exists());
    assert_eq!(fs::read(marker_path(&fake.live)).unwrap(), marker);
    assert_eq!(fs::read(fake.live.join("config.toml")).unwrap(), config);

    // The switch fails after a change; the rollback's first list times out and is read again.
    fake.fail_as_timeout = false;
    fake.fail = Some(("codex plugin add fno@fno --json".into(), 1));
    fake.calls.clear();
    let mut slow_once = true;
    let home = fake.live.clone();
    let req = Request {
        channel: "release",
        refresh: false,
        source: None,
        validate_candidate: true,
    };
    let err = converge_at(
        &mut |argv: &[String], h: &Path| {
            let rollback_list = slow_once
                && h == home
                && argv.join(" ") == "codex plugin list --json --disable=remote_plugin"
                && fake.live_calls().iter().any(|c| c.contains("plugin add"));
            if rollback_list {
                slow_once = false;
                return Ran {
                    code: TIMED_OUT,
                    stdout: String::new(),
                    stderr: "timed out after 30s".into(),
                };
            }
            fake.call(argv, h)
        },
        &home,
        &req,
        RELEASE,
    )
    .unwrap_err();
    assert_eq!(err.stage, "plugin-add");
    assert!(!slow_once, "the rollback list timed out and was read again");
    assert!(!receipt_path(&home).exists());
}

#[test]
fn every_refusal_lands_before_the_live_install_moves() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(tmp.path());
    legacy_dev_machine(&mut fake, tmp.path());
    let untouched = |fake: &Fake| {
        let moved = fake
            .live_calls()
            .iter()
            .any(|c| c.contains(" remove ") || c.contains(" add "));
        !moved && !marker_path(&fake.live).exists()
    };

    // Unreadable live state.
    fake.garbage = Some("codex plugin list --json --disable=remote_plugin".into());
    let err = converge_with(&mut fake, "release", None, false).unwrap_err();
    assert_eq!(err.stage, "plugin-list");
    assert!(untouched(&fake));

    // A candidate Codex cannot parse never replaces the working channel.
    fake.garbage = Some(
        "codex plugin list --available --marketplace fno --json --disable=remote_plugin".into(),
    );
    let err = converge_with(&mut fake, "release", None, false).unwrap_err();
    assert_eq!(err.stage, "candidate-plugin-list");
    assert!(untouched(&fake));

    // A symlinked legacy cache is refused, not followed.
    fake.garbage = None;
    let cache = cache_dir(&fake.live, LEGACY_DEV_MARKETPLACE);
    fs::remove_dir_all(&cache).unwrap();
    std::os::unix::fs::symlink(tmp.path(), &cache).unwrap();
    let err = converge_with(&mut fake, "release", None, false).unwrap_err();
    assert_eq!(err.stage, "cache-quarantine");
    assert!(untouched(&fake));
}

/// Hook trust approves a bundle on this verdict, so only the bytes the last
/// converge staged may pass it.
#[test]
fn only_the_bytes_the_last_converge_staged_read_as_staged() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(tmp.path());
    let stage = plugin_source(&tmp.path().join("stage"), "0.3.0");
    converge_with(&mut fake, "dev", Some(&stage), false).unwrap();
    let home = fake.live.clone();
    let bundle = version_cache(&home, "0.3.0");
    assert_eq!(unstaged_reason(&home, &bundle), None);

    let elsewhere = plugin_source(&tmp.path().join("elsewhere"), "0.3.0");
    let reason = unstaged_reason(&home, &elsewhere).unwrap();
    assert!(reason.contains("outside the fno plugin cache"), "{reason}");

    fs::write(bundle.join("skills/target/SKILL.md"), "# edited\n").unwrap();
    let reason = unstaged_reason(&home, &bundle).unwrap();
    assert!(reason.contains(DEV_REMEDY), "{reason}");

    // A marker from before the digest was recorded vouches for nothing.
    converge_with(&mut fake, "dev", Some(&stage), true).unwrap();
    assert_eq!(unstaged_reason(&home, &bundle), None);
    let old = json!({"channel": "dev", "marketplace": MARKETPLACE, "source": stage});
    fs::write(marker_path(&home), old.to_string()).unwrap();
    let reason = unstaged_reason(&home, &bundle).unwrap();
    assert!(reason.contains("recorded no digest"), "{reason}");
}

impl Registry {
    fn into_state(self) -> State {
        parse_state(
            &json!({"marketplaces": self.marketplaces}).to_string(),
            &json!({"installed": self.plugins}).to_string(),
        )
        .unwrap()
    }
}
