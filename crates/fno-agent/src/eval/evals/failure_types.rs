//! Named failure types and the labelled cases that prove their graders.
//!
//! `evals/bank/failure-types.yaml` names each type and its cost tag. A type's
//! grader is the `grade:` list of each golden labelled with it. Each golden
//! has a fixture at `evals/fixtures/metrics/<golden id>.yaml` with good and
//! bad cases. A type counts as proved only when every one of its goldens
//! passes each good case and fails each bad case, with at least
//! `MIN_CASES` of each. Proving spends no model: the graders run on files.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::bank::{BankError, TaskSpec};

pub const FILENAME: &str = "failure-types.yaml";
/// The label on a golden that records a passing case. It names no failure.
pub const NO_FAILURE: &str = "none";
const MIN_CASES: usize = 3;
const CASE_TIMEOUT_S: i64 = 60;

#[derive(Deserialize)]
pub struct FailureType {
    pub id: String,
    pub cost: String,
    pub description: String,
}

/// `cost_order` lists the cost tags, costliest first.
#[derive(Deserialize)]
pub struct Catalog {
    pub cost_order: Vec<String>,
    pub types: Vec<FailureType>,
}

impl Catalog {
    pub fn load(bank_dir: &Path) -> Result<Catalog, String> {
        let path = bank_dir.join(FILENAME);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let catalog: Catalog = serde_yaml_ng::from_str(&text)
            .map_err(|e| format!("malformed {}: {e}", path.display()))?;
        for t in &catalog.types {
            if !catalog.cost_order.contains(&t.cost) {
                return Err(format!(
                    "{}: type '{}' has cost '{}', which cost_order does not list",
                    path.display(),
                    t.id,
                    t.cost
                ));
            }
        }
        Ok(catalog)
    }
}

#[derive(Deserialize)]
pub(crate) struct Fixture {
    /// Repo files the grader needs, copied into each case.
    #[serde(default)]
    copy: Vec<String>,
    pub(crate) cases: Vec<Case>,
}

#[derive(Deserialize)]
pub(crate) struct Case {
    pub(crate) id: String,
    label: Label,
    /// The files one case writes; a rubric spend or agreement run reads the
    /// work product out of them.
    #[serde(default)]
    pub(crate) files: BTreeMap<String, String>,
    /// Stub binaries by name, shell script bodies. They lead the grader's
    /// PATH, so a CLI golden is proved with no real binary and no network.
    #[serde(default)]
    stub: BTreeMap<String, String>,
}

#[derive(Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Label {
    Good,
    Bad,
}

/// One type's proof. `failures` names each case or golden that broke it.
pub struct Proof {
    pub proved: bool,
    pub failures: Vec<String>,
}

/// The metrics fixture directory beside the bank.
fn metrics_dir(bank_dir: &Path) -> std::path::PathBuf {
    bank_dir.join("../fixtures/metrics")
}

/// A golden's parsed metrics fixture.
pub(crate) fn load_fixture(golden_id: &str, bank_dir: &Path) -> Result<Fixture, String> {
    let path = metrics_dir(bank_dir).join(format!("{golden_id}.yaml"));
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    serde_yaml_ng::from_str(&text).map_err(|e| format!("malformed {}: {e}", path.display()))
}

/// The `--spend` run: real judges grade every fixture case of a rubric
/// golden and the verdicts land whole in `<metrics>/<id>.verdicts.jsonl`.
/// A diff-sourced work product refuses: fixture cases hold file contents.
pub(crate) fn record_rubric_fixture(
    golden: &TaskSpec,
    bank_dir: &Path,
    judge: &dyn crate::evals::rubric::Judge,
) -> Result<usize, String> {
    let fixture = load_fixture(&golden.id, bank_dir)?;
    let check = golden
        .grade
        .iter()
        .find(|c| c.rubric.is_some())
        .ok_or_else(|| format!("{}: no rubric check on the golden", golden.id))?;
    let spec = check
        .rubric
        .as_ref()
        .ok_or_else(|| format!("{}: rubric spec missing", golden.id))?;
    let Some(rel) = &spec.path else {
        return Err(format!(
            "{}: a diff-sourced rubric check has no spend form; use a path work product",
            golden.id
        ));
    };
    let prompt = golden
        .prompt
        .as_deref()
        .ok_or_else(|| format!("{}: no task prompt", golden.id))?;
    let mut rows: Vec<String> = Vec::new();
    for case in &fixture.cases {
        let work_product = case.files.get(rel).ok_or_else(|| {
            format!(
                "{}: fixture case '{}' does not write the work product {rel}",
                golden.id, case.id
            )
        })?;
        for criterion in &spec.criteria {
            let ask = crate::evals::rubric::RubricAsk {
                task_prompt: prompt,
                criterion,
                work_product,
            };
            for v in judge.panel(&ask) {
                let verdict = match &v.fault {
                    Some(why) => format!("fault: {why}"),
                    None => {
                        if v.passed {
                            "pass".to_string()
                        } else {
                            "fail".to_string()
                        }
                    }
                };
                // serde_json escapes the verdict text; a fault carrying
                // quotes or backslashes must not corrupt the record line.
                rows.push(
                    serde_json::json!({
                        "case": case.id,
                        "criterion": criterion.id,
                        "lane": v.lane,
                        "verdict": verdict,
                        "work_product_sha": sha256_text(work_product),
                        "prompt_sha": crate::evals::rubric::prompt_sha(&ask),
                    })
                    .to_string(),
                );
            }
        }
    }
    let out = metrics_dir(bank_dir).join(format!("{}.verdicts.jsonl", golden.id));
    std::fs::write(&out, format!("{}\n", rows.join("\n")))
        .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    Ok(rows.len())
}

/// The hex sha256 of one text, the hash a recorded verdict row carries.
fn sha256_text(text: &str) -> String {
    crate::evals::rubric::text_sha256(text)
}

fn run_case(
    golden: &TaskSpec,
    fixture: &Fixture,
    case: &Case,
    repo_root: &Path,
    metrics: &Path,
) -> Result<bool, String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let write = |rel: &str, bytes: &[u8]| -> Result<(), String> {
        let target = dir.path().join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(target, bytes).map_err(|e| e.to_string())
    };
    for rel in &fixture.copy {
        let bytes = std::fs::read(repo_root.join(rel)).map_err(|e| format!("copy {rel}: {e}"))?;
        write(rel, &bytes)?;
    }
    for (rel, body) in &case.files {
        write(rel, body.as_bytes())?;
    }
    // Outside the graded dir, so a grader that lists files never sees the stub.
    let bin = tempfile::tempdir().map_err(|e| e.to_string())?;
    for (name, body) in &case.stub {
        // A child sh writes the bytes, so no write fd of this process can leak
        // into a sibling fork and fail the exec with Text file busy.
        let path = bin.path().join(name);
        let wrote = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                r#"printf '#!/bin/sh\n%s\n' "$2" > "$1" && chmod 755 "$1""#,
                "sh",
            ])
            .arg(&path)
            .arg(body)
            .status()
            .map_err(|e| e.to_string())?;
        if !wrote.success() {
            return Err(format!("could not write stub {name}: {wrote}"));
        }
    }
    let judge = super::rubric::RecordedJudge::load(metrics, &golden.id, &case.id);
    let outcome = super::grading::grade_checks(
        &golden.grade,
        dir.path(),
        CASE_TIMEOUT_S,
        None,
        Some(bin.path()),
        golden.prompt.as_deref(),
        Some(&judge),
    );
    Ok(outcome.passed)
}

/// What one golden's fixture proves: the empty list means its grader holds.
pub fn golden_failures(golden: &TaskSpec, bank_dir: &Path) -> Vec<String> {
    let id = &golden.id;
    let path = metrics_dir(bank_dir).join(format!("{id}.yaml"));
    let fixture: Fixture = match std::fs::read_to_string(&path)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_yaml_ng::from_str(&t).map_err(|e| e.to_string()))
    {
        Ok(f) => f,
        Err(e) => {
            return vec![format!(
                "{id}: no readable fixture at {}: {e}",
                path.display()
            )]
        }
    };
    let mut failures = Vec::new();
    for (label, word) in [(Label::Good, "good"), (Label::Bad, "bad")] {
        let n = fixture.cases.iter().filter(|c| c.label == label).count();
        if n < MIN_CASES {
            failures.push(format!("{id}: {n} {word} cases, needs {MIN_CASES}"));
        }
    }
    let repo_root = bank_dir.join("../..");
    for case in &fixture.cases {
        let want = case.label == Label::Good;
        match run_case(golden, &fixture, case, &repo_root, &metrics_dir(bank_dir)) {
            Ok(got) if got == want => {}
            Ok(true) => failures.push(format!("{id}: grader passed bad case '{}'", case.id)),
            Ok(false) => failures.push(format!("{id}: grader failed good case '{}'", case.id)),
            Err(e) => failures.push(format!("{id}: case '{}' could not run: {e}", case.id)),
        }
    }
    failures
}

/// The proof of every failure type the catalog names or a golden carries. A
/// type with no golden has no grader, so it reads not proved.
pub fn prove(catalog: &Catalog, tasks: &[TaskSpec], bank_dir: &Path) -> BTreeMap<String, Proof> {
    prove_with(catalog, tasks, &mut |g| golden_failures(g, bank_dir))
}

fn prove_with(
    catalog: &Catalog,
    tasks: &[TaskSpec],
    prove_golden: &mut dyn FnMut(&TaskSpec) -> Vec<String>,
) -> BTreeMap<String, Proof> {
    let mut by_type: BTreeMap<String, Vec<&TaskSpec>> = catalog
        .types
        .iter()
        .map(|t| (t.id.clone(), Vec::new()))
        .collect();
    for task in tasks {
        if let Some(g) = &task.golden {
            if g.failure_type != NO_FAILURE {
                by_type
                    .entry(g.failure_type.clone())
                    .or_default()
                    .push(task);
            }
        }
    }
    let listed = |id: &str| catalog.types.iter().any(|t| t.id == id);
    by_type
        .into_iter()
        .map(|(id, goldens)| {
            let mut failures: Vec<String> = Vec::new();
            for golden in goldens.iter().copied() {
                failures.extend(prove_golden(golden));
            }
            if goldens.is_empty() {
                failures.push("no golden carries this type".into());
            }
            if !listed(&id) {
                failures.push(format!("{FILENAME} does not list this type"));
            }
            let proof = Proof {
                proved: failures.is_empty(),
                failures,
            };
            (id, proof)
        })
        .collect()
}

/// The goldens whose type is not proved. They read `unproved` in a compare,
/// and they cannot fail a gate.
pub fn unproved_tasks(bank_dir: &Path) -> Result<BTreeSet<String>, String> {
    unproved_with(bank_dir, None, &mut |g| golden_failures(g, bank_dir)).map_err(|e| e.0)
}

/// `unproved_tasks` for the types that `listed` carries, each proof read from
/// or written to `kept`.
pub(crate) fn unproved_among(
    bank_dir: &Path,
    listed: &BTreeSet<String>,
    kept: &mut KeptProofs,
) -> Result<BTreeSet<String>, BankError> {
    unproved_with(bank_dir, Some(listed), &mut |g| {
        kept.failures(g, bank_dir, &golden_failures)
    })
}

fn failure_type(task: &TaskSpec) -> Option<&str> {
    task.golden
        .as_ref()
        .map(|g| g.failure_type.as_str())
        .filter(|t| *t != NO_FAILURE)
}

fn unproved_with(
    bank_dir: &Path,
    listed: Option<&BTreeSet<String>>,
    prove_golden: &mut dyn FnMut(&TaskSpec) -> Vec<String>,
) -> Result<BTreeSet<String>, BankError> {
    let mut tasks = super::bank::discover_bank(bank_dir)?;
    if let Some(listed) = listed {
        // A type is proved by all its goldens, so the unlisted ones stay in.
        let types: BTreeSet<String> = tasks
            .iter()
            .filter(|t| listed.contains(&t.id))
            .filter_map(failure_type)
            .map(str::to_string)
            .collect();
        tasks.retain(|t| failure_type(t).is_some_and(|name| types.contains(name)));
    }
    let catalog = Catalog::load(bank_dir).map_err(BankError)?;
    let proofs = prove_with(&catalog, &tasks, prove_golden);
    Ok(tasks
        .iter()
        .filter(|t| failure_type(t).is_some_and(|name| !proofs.get(name).is_some_and(|p| p.proved)))
        .map(|t| t.id.clone())
        .collect())
}

#[derive(Serialize, Deserialize)]
struct KeptProof {
    inputs: String,
    failures: Vec<String>,
}

/// Golden proofs kept in a file, written one by one, so a grade that is killed
/// part way starts at the next golden and not at the first.
pub(crate) struct KeptProofs {
    path: PathBuf,
    goldens: BTreeMap<String, KeptProof>,
}

impl KeptProofs {
    pub(crate) fn open(path: PathBuf) -> KeptProofs {
        let goldens = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        KeptProofs { path, goldens }
    }

    fn failures(
        &mut self,
        golden: &TaskSpec,
        bank_dir: &Path,
        prove_golden: &dyn Fn(&TaskSpec, &Path) -> Vec<String>,
    ) -> Vec<String> {
        let inputs = proof_inputs(golden, bank_dir);
        if let (Some(kept), Some(inputs)) = (self.goldens.get(&golden.id), &inputs) {
            if kept.inputs == *inputs {
                return kept.failures.clone();
            }
        }
        let failures = prove_golden(golden, bank_dir);
        if let Some(inputs) = inputs {
            let failures = failures.clone();
            self.goldens
                .insert(golden.id.clone(), KeptProof { inputs, failures });
            self.save();
        }
        failures
    }

    /// Ends one grade. A failed proof goes: it can be a slow machine, and a
    /// kept one would hide each later regression of its type.
    pub(crate) fn grade_done(mut self) {
        let before = self.goldens.len();
        self.goldens.retain(|_, kept| kept.failures.is_empty());
        if self.goldens.len() != before {
            self.save();
        }
    }

    fn save(&self) {
        let write = || -> std::io::Result<()> {
            if let Some(dir) = self.path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = self
                .path
                .with_extension(format!("json.{}", std::process::id()));
            std::fs::write(&tmp, serde_json::to_string_pretty(&self.goldens)?)?;
            std::fs::rename(&tmp, &self.path)
        };
        if let Err(e) = write() {
            eprintln!("evals: proofs not kept at {}: {e}", self.path.display());
        }
    }
}

/// One hash over this build and every file a golden's proof reads. `None` when
/// one cannot be read: that proof is not kept.
fn proof_inputs(golden: &TaskSpec, bank_dir: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    let metrics = metrics_dir(bank_dir);
    let fixture_text = std::fs::read(metrics.join(format!("{}.yaml", golden.id))).ok()?;
    let fixture: Fixture = serde_yaml_ng::from_slice(&fixture_text).ok()?;
    // Only a rubric golden has recorded verdicts.
    let verdicts =
        std::fs::read(metrics.join(format!("{}.verdicts.jsonl", golden.id))).unwrap_or_default();
    let mut parts = vec![
        env!("FNO_AGENT_GIT_REV").as_bytes().to_vec(),
        std::fs::read(&golden.source_path).ok()?,
        fixture_text,
        verdicts,
    ];
    for rel in &fixture.copy {
        parts.push(std::fs::read(bank_dir.join("../..").join(rel)).ok()?);
    }
    let mut hash = Sha256::new();
    for part in &parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    Some(format!("{:x}", hash.finalize()))
}

#[cfg(test)]
#[path = "failure_types_tests.rs"]
mod tests;
