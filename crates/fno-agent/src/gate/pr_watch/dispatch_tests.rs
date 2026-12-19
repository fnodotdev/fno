use super::*;
use std::cell::RefCell;

#[derive(Default)]
struct Fake {
    events: RefCell<Vec<(String, Value)>>,
    notices: RefCell<Vec<String>>,
    tracked: BTreeMap<String, String>,
    obs: Option<Observation>,
    read_fails: bool,
    read_fail_reason: Option<String>,
    reads: RefCell<usize>,
    hold: f64,
    live: bool,
    reviewers: Vec<String>,
    fire: Option<Fire>,
    ritual: Option<RitualAnswer>,
    quota: Option<i64>,
    merge_receipt: Option<Value>,
    frozen: Option<String>,
    lock_refused: bool,
    cut_at_pr: Option<i64>,
}

impl Seams for Fake {
    fn emit(&self, kind: &str, data: Value) -> bool {
        self.events.borrow_mut().push((kind.to_string(), data));
        true
    }
    fn notify(&self, message: &str) {
        self.notices.borrow_mut().push(message.to_string());
    }
    fn acquire_lock(&self, _: &str, _: &str) -> Result<(), String> {
        if self.lock_refused {
            Err("lock held by other".to_string())
        } else {
            Ok(())
        }
    }
    fn release_lock(&self, _: &str, _: &str) {}
    fn is_node_live(&self, _: &str) -> bool {
        self.live
    }
    fn reviewers_for(&self, _: &Path) -> Vec<String> {
        self.reviewers.clone()
    }
    fn read_tracked(
        &self,
        _: &BTreeSet<String>,
    ) -> Result<(BTreeMap<String, String>, i64), DoorError> {
        Ok((self.tracked.clone(), 0))
    }
    fn read_pr(&self, _: &Candidate, _: &[String], _: f64) -> Result<Observation, DoorError> {
        if self.read_fails {
            *self.reads.borrow_mut() += 1;
            let why = self
                .read_fail_reason
                .clone()
                .unwrap_or_else(|| "gh down".to_string());
            return Err(DoorError::Failed(why));
        }
        *self.reads.borrow_mut() += 1;
        Ok(self.obs.clone().unwrap())
    }
    fn graphql_remaining(&self) -> (Option<i64>, Option<String>) {
        (self.quota, None)
    }
    fn merge_ready(&self, _: &Path) -> Result<bool, DoorError> {
        Ok(true)
    }
    fn fire_check(&self, _: &Candidate) -> Result<Fire, DoorError> {
        Ok(self.fire.clone().unwrap())
    }
    fn dispatch_ritual(&self, _: &Candidate, _: &Observation) -> Result<RitualAnswer, DoorError> {
        Ok(self.ritual.clone().unwrap())
    }
    fn flip_draft(&self, _: &Candidate) -> Result<(), DoorError> {
        Ok(())
    }
    fn finish_queue_merge(&self, _: &Path, _: i64) -> Result<(), DoorError> {
        Ok(())
    }
    fn ensure_merge_cleanup(&self, _: &Candidate, _: &str) -> Result<(), DoorError> {
        Ok(())
    }
    fn freeze_refusal(&self, pr: i64) -> Result<Option<String>, DoorError> {
        if self.cut_at_pr == Some(pr) {
            return Err(DoorError::Cut);
        }
        Ok(self.frozen.clone())
    }
    fn gh_backoff_left(&self) -> Result<f64, DoorError> {
        Ok(self.hold)
    }
    fn merge(&self, _: i64, _: &Path) -> Result<Value, DoorError> {
        Ok(self.merge_receipt.clone().unwrap())
    }
}

struct Rig {
    dir: tempfile::TempDir,
    repo: PathBuf,
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    Rig { dir, repo }
}

impl Rig {
    fn store(&self) -> PathBuf {
        self.dir.path().join("state.json")
    }
    fn seed(&self, value: Value) {
        std::fs::write(self.store(), value.to_string()).unwrap();
    }
    fn disk(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.store()).unwrap()).unwrap()
    }
    fn entries(&self) -> Vec<Value> {
        vec![json!({"id": "n1", "cwd": self.repo, "pr_number": 7,
                        "pr_url": "https://github.com/o/r/pull/7"})]
    }
    fn opts(&self) -> SweepOpts {
        SweepOpts {
            store_path: self.store(),
            now_iso: "2026-11-01T00:00:00Z".to_string(),
            max_age_days: 14,
            max_retries: 2,
            graphql_min_remaining: 200,
            dispatch_deadline: None,
            min_repoll_s: 1200,
        }
    }
}

fn open_obs(ts: Option<&str>) -> Observation {
    Observation {
        state: "OPEN".into(),
        latest_review_ts: ts.map(str::to_string),
        ..Default::default()
    }
}

fn kinds(fake: &Fake) -> Vec<String> {
    fake.events
        .borrow()
        .iter()
        .map(|(k, _)| k.clone())
        .collect()
}

const KEY: &str = "o/r#7";

#[test]
fn failed_fires_park_at_the_cap_and_refusals_burn_nothing() {
    let rig = rig();
    rig.seed(json!({KEY: {"last_review_ts": "2026-10-01T00:00:00Z", "retries": 1, "last_seen_state": "OPEN"}}));
    let refused = Fake {
        obs: Some(open_obs(Some("2026-10-30T00:00:00Z"))),
        reviewers: vec!["bot".into()],
        fire: Some(Fire {
            ok: false,
            is_error: false,
        }),
        ..Default::default()
    };
    sweep(&refused, rig.entries(), &rig.opts()).unwrap();
    assert_eq!(rig.disk()[KEY]["retries"], json!(1));

    let failing = Fake {
        obs: Some(open_obs(Some("2026-10-30T00:00:00Z"))),
        reviewers: vec!["bot".into()],
        fire: Some(Fire {
            ok: false,
            is_error: true,
        }),
        ..Default::default()
    };
    // The repoll floor treats a same-instant second sweep as the same
    // tick; park-at-cap needs the next one, two floors later.
    let next_opts = SweepOpts {
        now_iso: "2026-11-01T02:00:00Z".to_string(),
        ..rig.opts()
    };
    sweep(&failing, rig.entries(), &next_opts).unwrap();
    assert_eq!(rig.disk()[KEY]["parked"], json!("retries-exhausted"));
    assert_eq!(failing.notices.borrow().len(), 1);
}

#[test]
fn a_merged_pr_hands_off_once_and_memoizes() {
    let rig = rig();
    rig.seed(json!({KEY: {"last_seen_state": "OPEN", "retries": 0}}));
    let fake = Fake {
        obs: Some(Observation {
            state: "MERGED".into(),
            ..Default::default()
        }),
        ritual: Some(RitualAnswer {
            outcome: "routed-warm".into(),
            detail: None,
        }),
        ..Default::default()
    };
    let result = sweep(&fake, rig.entries(), &rig.opts()).unwrap();
    assert_eq!(result.acted, 1);
    assert!(
        rig.disk().get(KEY).is_none(),
        "a terminal row leaves the cache"
    );
    let delivery: Value =
        serde_json::from_str(&std::fs::read_to_string(delivery_path(&rig.store())).unwrap())
            .unwrap();
    assert_eq!(delivery[KEY]["handled"], json!("MERGED"));
    let dispatched = fake
        .events
        .borrow()
        .iter()
        .find(|(k, _)| k == "pr_watch_dispatched")
        .unwrap()
        .1
        .clone();
    assert_eq!(dispatched["route"], json!("warm"));
    // The memo answers the next tick without a rich read.
    let again = Fake {
        read_fails: true,
        ..Default::default()
    };
    let second = sweep(&again, rig.entries(), &rig.opts()).unwrap();
    assert_eq!(second.skipped, 1);
}

#[test]
fn a_read_failure_marks_unknown_and_stays_out_of_swept() {
    let rig = rig();
    rig.seed(json!({KEY: {"last_seen_state": "OPEN"}}));
    let fake = Fake {
        read_fails: true,
        ..Default::default()
    };
    sweep(&fake, rig.entries(), &rig.opts()).unwrap();
    assert_eq!(rig.disk()[KEY]["last_seen_state"], json!("UNKNOWN"));
    let receipt = fake
        .events
        .borrow()
        .iter()
        .find(|(k, _)| k == "pr_watch_tick")
        .unwrap()
        .1
        .clone();
    assert_eq!(receipt["failed"], json!([KEY]));
    assert_eq!(receipt["merge_scan"]["scanned"], json!(0));
}

#[test]
fn a_budget_hold_pauses_the_sweep_before_any_read() {
    let rig = rig();
    rig.seed(json!({KEY: {"last_seen_state": "OPEN"}}));
    let fake = Fake {
        hold: 45.0,
        ..Default::default()
    };
    let result = sweep(&fake, rig.entries(), &rig.opts()).unwrap();
    assert_eq!(result.budget_hold_s, Some(45.0));
    assert_eq!(*fake.reads.borrow(), 0);
    assert!(kinds(&fake).is_empty());
    assert_eq!(rig.disk()[KEY]["last_seen_state"], json!("OPEN"));
}

#[test]
fn a_live_claim_skips_and_a_low_quota_mints_no_receipt() {
    let rig = rig();
    rig.seed(json!({KEY: {"last_seen_state": "OPEN"}}));
    let claimed = Fake {
        obs: Some(open_obs(None)),
        live: true,
        ..Default::default()
    };
    let result = sweep(&claimed, rig.entries(), &rig.opts()).unwrap();
    assert_eq!(result.skipped, 1);

    let starved = Fake {
        quota: Some(3),
        ..Default::default()
    };
    let result = sweep(&starved, rig.entries(), &rig.opts()).unwrap();
    assert!(result.quota_skip);
    assert!(kinds(&starved).is_empty());
}

#[test]
fn a_held_lock_does_no_work_and_says_so() {
    let rig = rig();
    let fake = Fake {
        lock_refused: true,
        ..Default::default()
    };
    let result = sweep(&fake, rig.entries(), &rig.opts()).unwrap();
    assert!(result.lock_held);
    assert!(kinds(&fake).is_empty());
}

fn queue_row(rig: &Rig) -> QueueRow {
    QueueRow {
        cand: Candidate {
            node_id: "n1".into(),
            pr: 7,
            repo_dir: Some(rig.repo.clone()),
            repo_slug: Some("o/r".into()),
            ..Default::default()
        },
        key: KEY.to_string(),
        grant: Map::new(),
    }
}

fn drain(rig: &Rig, fake: &Fake) -> QueueCounts {
    let mut counts = QueueCounts::default();
    run_execute_queue(
        fake,
        &[queue_row(rig)],
        &rig.store(),
        2,
        "2026-11-05T00:00:00Z",
        &mut counts,
    )
    .unwrap();
    counts
}

#[test]
fn a_freeze_holds_before_any_attempt_is_spent() {
    let rig = rig();
    rig.seed(json!({KEY: {"retries": 0}}));
    let fake = Fake {
        frozen: Some("freeze".into()),
        ..Default::default()
    };
    assert_eq!(drain(&rig, &fake).held, 1);
    assert_eq!(rig.disk()[KEY]["retries"], json!(0));
}

#[test]
fn a_fire_reads_the_envelope_and_not_only_the_exit() {
    assert!(fire_verdict(0, r#"{"is_error": false}"#).ok);
    assert!(fire_verdict(0, r#"{"is_error": true}"#).is_error);
    assert!(fire_verdict(0, "not json").is_error);
    assert!(fire_verdict(1, "").is_error);
    let refused = fire_verdict(crate::spawn_gate::EXIT_FLEET_STOP, "");
    assert!(!refused.ok && !refused.is_error);
}

#[test]
fn a_pr_with_no_node_refuses_the_fire() {
    assert!(fire_argv(&Candidate::default(), Path::new("/")).is_none());
}

#[test]
fn a_cut_mid_queue_keeps_the_counts_of_the_rows_already_handled() {
    let rig = rig();
    rig.seed(json!({KEY: {"retries": 0}}));
    let fake = Fake {
        frozen: Some("freeze".into()),
        cut_at_pr: Some(8),
        ..Default::default()
    };
    let mut second = queue_row(&rig);
    second.cand.pr = 8;
    let mut counts = QueueCounts::default();
    let out = run_execute_queue(
        &fake,
        &[queue_row(&rig), second],
        &rig.store(),
        2,
        "2026-11-05T00:00:00Z",
        &mut counts,
    );
    assert_eq!(out, Err(DoorError::Cut));
    assert_eq!(counts.held, 1);
}
