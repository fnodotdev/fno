//! Audience: who a node, a question or a decision serves.
//!
//! `--scope internal` is this project's own operation and never ships.
//! `--scope customers` serves every customer of the project.
//! `--scope customer:<persona>` serves one persona, named by a PERSONA.md
//! under `~/.fno/profile/customers/<project.id>/<persona>/`. A flat
//! `<persona>.md` beside the directory still reads (the pre-layout
//! fallback). No door defaults it, so the author names the audience each
//! time. Where a decision binds our sessions is a different question,
//! called reach (decision_index.rs).

use crate::backlog::create_cli::why_text_refusal;
use crate::backlog::question_intake::str_field;
use crate::decision_index::SpecError;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::path::PathBuf;

const USAGE: &str = "--scope takes internal (this project's own operation), customers (every customer) or customer:<persona> (one persona)";

/// The directory that holds one project's persona directories.
pub fn persona_dir(project_id: &str) -> PathBuf {
    let root = std::env::var_os("FNO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".fno")))
        .unwrap_or_else(|| PathBuf::from(".fno"));
    root.join("profile").join("customers").join(project_id)
}

/// The file that carries one persona: the D3440 layout reads
/// `<persona>/PERSONA.md` first and falls back to the flat `<persona>.md`
/// the pre-layout files still use. The first lookup after upgrade migrates
/// a flat regular file in place, so live state never waits on a manual
/// move (a manual move outran the installed reader once and broke persona
/// lookups on this machine).
fn persona_file(project_id: &str, persona: &str) -> PathBuf {
    let dir = persona_dir(project_id);
    // One persona once lived flat at the profile root; its file migrates
    // into the project's customers directory with the rest.
    if let Some(profile) = dir.parent() {
        migrate_flat_persona(profile, &dir, persona);
    }
    migrate_flat_persona(&dir, &dir, persona);
    let file = resolve_persona_file(&dir, persona);
    normalize_persona_frontmatter(&file);
    file
}

/// Move one flat persona file into the D3440 layout under the project's
/// directory. Best effort: a refused move leaves the flat file in place
/// and the fallback reads it. A symlink never moves: it is a compat link
/// a reader installed, not live state. A persona that already has the
/// laid-out file never moves: its flat file is the older copy or the
/// compat link.
fn migrate_flat_persona(flat_dir: &std::path::Path, project_dir: &std::path::Path, persona: &str) {
    let flat = flat_dir.join(format!("{persona}.md"));
    let laid = project_dir.join(persona).join("PERSONA.md");
    let is_symlink = flat
        .symlink_metadata()
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(true);
    if !flat.is_file() || is_symlink || laid.exists() {
        return;
    }
    if std::fs::create_dir_all(laid.parent().expect("persona dir has a parent")).is_err() {
        return;
    }
    if std::fs::rename(&flat, &laid).is_err() {
        return;
    }
}

/// Pure resolution against one project's persona directory, so tests pin
/// the layout preference without touching `HOME`.

/// Rewrite a persona's frontmatter to the Agent Skills shape (lead ruling
/// 2026-11-17): top-level `name` and `description`, the fno fields under
/// `metadata`. Old flat keys are accepted for one release and normalized
/// here: the prose status and confidence collapse to their one-word
/// contract values, the confidence prose becomes the evidence line, and a
/// drafting node id in the old status prose becomes `metadata.source`.
/// The description is the first sentence of Who they are. Idempotent:
/// frontmatter that already carries `metadata:` passes through untouched.
fn normalize_persona_frontmatter(laid: &std::path::Path) {
    let Ok(text) = std::fs::read_to_string(laid) else {
        return;
    };
    let Some(idx) = text[4..].find("\n---\n") else {
        return;
    };
    let content_end = 4 + idx;
    let rest = &text[content_end + 5..];
    let content = &text[4..content_end];
    if content.contains("metadata:") {
        return;
    }
    let mut keys: Vec<(String, String)> = Vec::new();
    for line in content.lines() {
        if let Some((k, v)) = line.split_once(':') {
            keys.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let get = |name: &str| keys.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
    let status_prose = get("status").unwrap_or_default();
    if status_prose.is_empty() {
        return;
    }
    let persona = get("persona").unwrap_or_else(|| {
        laid.parent()
            .expect("persona file has a parent")
            .file_name()
            .expect("persona dir has a name")
            .to_string_lossy()
            .to_string()
    });
    let status = if status_prose.contains("approved") && !status_prose.contains("awaiting") {
        "approved"
    } else if status_prose.contains("retired") {
        "retired"
    } else {
        "draft"
    };
    let confidence_prose = get("confidence").unwrap_or_default();
    // "no outside user interviewed yet" names the strongest word it never
    // reached, so a negated clause reads as the weaker confidence.
    let negated = confidence_prose.contains("no outside")
        || confidence_prose.contains("never")
        || confidence_prose.contains("not yet");
    let confidence = if confidence_prose.contains("measured") {
        "measured"
    } else if confidence_prose.contains("interviewed") && !negated {
        "interviewed"
    } else {
        "inferred"
    };
    let source = keys.iter().find_map(|(_, v)| {
        let i = v.find("x-")?;
        // The token keeps its inner hyphens ("x-…") but never ends on one.
        let token: String = v[i..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        let token = token.trim_end_matches('-');
        (!token.is_empty()).then(|| token.to_string())
    });
    let description =
        first_who_sentence(rest).unwrap_or_else(|| format!("The {persona} customer persona."));
    let mut out = String::from("---\n");
    out.push_str(&format!("name: {persona}\n"));
    out.push_str(&format!("description: {description}\n"));
    out.push_str("metadata:\n");
    if let Some(project) = get("project") {
        out.push_str(&format!("  project: \"{project}\"\n"));
    }
    out.push_str(&format!("  status: \"{status}\"\n"));
    if status == "approved" {
        if let Some(date) = get("approved") {
            out.push_str(&format!("  approved: \"{date}\"\n"));
        }
    }
    out.push_str(&format!("  confidence: \"{confidence}\"\n"));
    if !confidence_prose.is_empty() {
        out.push_str(&format!("  evidence: \"{confidence_prose}\"\n"));
    }
    if let Some(source) = source {
        out.push_str(&format!("  source: \"{source}\"\n"));
    }
    out.push_str("---\n");
    out.push_str(rest);
    if std::fs::write(laid, out).is_err() {
        return;
    }
}

/// The frontmatter `name` of a laid-out persona, when it differs from the
/// folder the file lives in. The agentskills spec pins the name to the
/// folder, and the reader rejects a drift.
fn persona_name_mismatch(file: &std::path::Path, persona: &str) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    if !text.starts_with("---\n") {
        return None;
    }
    let content = &text[4..text[4..].find("\n---\n")? + 4];
    let line = content.lines().find(|l| l.starts_with("name:"))?;
    let named = line.split_once(':')?.1.trim();
    (named != persona).then(|| named.to_string())
}

/// The first sentence of the Who-they-are section: the one line the
/// skills-shape `description` needs, read from the body the record
/// already carries.
fn first_who_sentence(body: &str) -> Option<String> {
    let section = body.split("## Who they are").nth(1)?;
    // The sentence may wrap across source lines; join the paragraph
    // before cutting, so the description never ends mid-thought.
    let mut prose = String::new();
    for l in section.lines() {
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') {
            if !prose.is_empty() {
                break;
            }
            continue;
        }
        if !prose.is_empty() {
            prose.push(' ');
        }
        prose.push_str(t);
    }
    let first = prose.split(". ").next()?;
    let mut sentence = first.trim().to_string();
    if !sentence.ends_with('.') {
        sentence.push('.');
    }
    (sentence.chars().count() > 1).then_some(sentence)
}
fn resolve_persona_file(dir: &std::path::Path, persona: &str) -> PathBuf {
    let laid_out = dir.join(persona).join("PERSONA.md");
    if laid_out.is_file() {
        laid_out
    } else {
        dir.join(format!("{persona}.md"))
    }
}

/// `parse_audience` for a door whose flag is spelled differently: every
/// refusal names the flag the caller typed, never one the door does not parse.
pub fn parse_audience_flag(
    raw: Option<&str>,
    project_id: &str,
    flag: &str,
) -> Result<String, SpecError> {
    parse_audience(raw, project_id).map_err(|e| SpecError(e.0.replace("--scope", flag)))
}

/// Check a typed `--scope` value and return its canonical spelling.
/// `project_id` names the persona directory for `customer:<persona>`.
pub fn parse_audience(raw: Option<&str>, project_id: &str) -> Result<String, SpecError> {
    let Some(raw) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return Err(SpecError(format!(
            "--scope is required and has no default, so each record names who it serves. {USAGE}"
        )));
    };
    match raw {
        "internal" | "customers" => Ok(raw.to_string()),
        "global" => Err(SpecError(format!(
            "--scope global is refused: global names every user. {USAGE}. To bind every one of our sessions, pass --reach global"
        ))),
        _ => match raw.strip_prefix("customer:") {
            Some(persona) if persona_slug_ok(persona) => {
                let file = persona_file(project_id, persona);
                if let Some(named) = persona_name_mismatch(&file, persona) {
                    Err(SpecError(format!(
                        "--scope {raw}: {} names '{named}' but lives in the folder for '{persona}', and the reader rejects a name that differs from its folder",
                        file.display()
                    )))
                } else if file.is_file() {
                    Ok(raw.to_string())
                } else {
                    Err(SpecError(format!(
                        "--scope {raw} needs the persona file {}, and it does not exist. Write the persona at {} (a flat <persona>.md beside it still reads), or use --scope customers",
                        file.display(),
                        persona_dir(project_id).join(persona).join("PERSONA.md").display()
                    )))
                }
            }
            Some(_) => Err(SpecError(format!(
                "--scope {raw}: a persona is a lowercase slug (letters, digits, hyphen). {USAGE}"
            ))),
            None => Err(SpecError(format!("--scope {raw:?} is not an audience. {USAGE}"))),
        },
    }
}

/// Stored rows predate the audience rename; both spellings read the same
/// field.
pub fn stored_audience(row: &Value) -> Option<&Value> {
    row.get("audience").or_else(|| row.get("scope"))
}

/// Every persona slug a stored scope names, in stored order. A plain
/// `internal` or `customers` scope names none.
pub fn personas_in_scope(scope: &str) -> Vec<&str> {
    scope
        .split(',')
        .filter_map(|v| v.trim().strip_prefix("customer:"))
        .filter(|p| persona_slug_ok(p))
        .collect()
}

/// The scoping gate (D3526): filing takes the coarse audience and the why,
/// and a node carries its persona and its acceptance by the time it is
/// scoped - the move to ready, a blueprint, or a target start. `stage`
/// names that moment in the refusal. `Some(text)` refuses; the caller adds
/// its own prefix (`refused:` for the doors, the command name for init).
/// A project with no persona on file owes none: `customers` stands as filed.
pub fn scoping_refusal(entry: &Value, stage: &str) -> Option<String> {
    let id = str_field(entry, "id").unwrap_or("?");
    let project = str_field(entry, "project").unwrap_or("fno");
    let gaps = scoping_gaps(entry, project);
    if gaps.is_empty() {
        return None;
    }
    let missing: Vec<&str> = gaps.iter().map(|gap| gap.needs).collect();
    let fields: Vec<&str> = gaps.iter().map(|gap| gap.update).collect();
    Some(format!("{id} is not scoped: {stage} requires {}. Fill in the values and run\nfno backlog update {id} {}", missing.join(", "), fields.join(" ")))
}

/// One fact a row lacks before it is scoped: what the refusal asks for, and
/// the `fno backlog update` words that supply it.
struct ScopingGap {
    needs: &'static str,
    update: &'static str,
}

/// Whether a persona directory holds any persona, in either layout.
fn holds_a_persona(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|rows| {
        rows.flatten().any(|row| {
            let path = row.path();
            path.join("PERSONA.md").is_file()
                || (path.extension().is_some_and(|ext| ext == "md") && path.is_file())
        })
    })
}

fn scoping_gaps(entry: &Value, project_id: &str) -> Vec<ScopingGap> {
    let audience = audience_text(entry);
    let mut gaps = Vec::new();
    if is_blank(entry, "done_means") {
        gaps.push(ScopingGap {
            needs: "--done-means (the acceptance a merge check can read)",
            update: "'done_means=<text>'",
        });
    }
    if is_undecided(audience) {
        gaps.push(ScopingGap {
            needs: "--audience (internal or customer:<persona>) and --why",
            update: "audience=internal 'why=<reason for this audience>'",
        });
    } else if is_coarse(audience) && holds_a_persona(&persona_dir(project_id)) {
        gaps.push(ScopingGap {
            needs: "an existing persona and job for --audience customers, plus --why",
            update: "'audience=customer:<persona>' 'job=<persona>/<job-slug>' 'why=<reason for this audience>'",
        });
    }
    gaps
}

fn audience_text(row: &Value) -> &str {
    stored_audience(row)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
}

fn is_blank(row: &Value, field: &str) -> bool {
    str_field(row, field)
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
}

fn is_undecided(audience: &str) -> bool {
    audience.is_empty() || audience == "audience?"
}

/// `customers` with no persona beside it: enough to file, not to scope.
fn is_coarse(audience: &str) -> bool {
    audience.split(',').any(|t| t.trim() == "customers") && personas_in_scope(audience).is_empty()
}

/// The scope facts a plan's frontmatter stages for the node it lands.
/// `done-means` is the filing flag's spelling, and plans carry both.
#[derive(Debug, Deserialize)]
pub(crate) struct PlanScope {
    audience: Option<String>,
    why: Option<String>,
    #[serde(alias = "done-means")]
    done_means: Option<String>,
}

impl PlanScope {
    /// Read the facts and hold each stated one to the filing door's rules. A
    /// blank value reads as absent. `project_id` finds the persona file.
    pub(crate) fn read(fm: &Map<String, Value>, project_id: &str) -> Result<Self, SpecError> {
        let raw: Self = serde_json::from_value(Value::Object(fm.clone())).map_err(|e| {
            SpecError(format!(
                "audience, why and done_means are each one line of text: {e}"
            ))
        })?;
        let stated = |value: Option<String>| {
            value
                .map(|text| text.trim().to_string())
                .filter(|text| !text.is_empty())
        };
        let scope = Self {
            audience: stated(raw.audience),
            why: stated(raw.why),
            done_means: stated(raw.done_means),
        };
        if scope.audience.is_some() {
            parse_audience_flag(scope.audience.as_deref(), project_id, "audience:")?;
        }
        if let Some(message) = scope
            .why
            .as_deref()
            .and_then(|why| why_text_refusal("why:", why))
        {
            return Err(SpecError(message.trim_start_matches("Error: ").to_string()));
        }
        Ok(scope)
    }

    /// The scoping gate for a plan that mints its own node. No node exists to
    /// update yet, so the remedy is the plan. Every filing door needs a why,
    /// so a missing one refuses here too.
    pub(crate) fn mint_refusal(&self, plan_path: &str, project_id: &str) -> Option<String> {
        let row = json!({"audience": self.audience, "done_means": self.done_means});
        let mut missing: Vec<&str> = scoping_gaps(&row, project_id)
            .iter()
            .map(|gap| gap.needs)
            .collect();
        if self.why.is_none() && !missing.iter().any(|needs| needs.contains("--why")) {
            missing.push("--why (the goal behind the ask)");
        }
        (!missing.is_empty()).then(|| {
            format!(
                "{plan_path} is not scoped: intake requires {}. {PLAN_SCOPE_REMEDY}",
                missing.join(", ")
            )
        })
    }

    /// Stage the facts on a node row. What the node already names stands: the
    /// plan fills a gap, or names the persona behind a coarse audience.
    pub(crate) fn stage(&self, row: &mut Value) {
        let held = audience_text(row).to_string();
        let blank_why = is_blank(row, "why");
        let blank_done = is_blank(row, "done_means");
        let Some(row) = row.as_object_mut() else {
            return;
        };
        if let Some(audience) = &self.audience {
            if *audience != held && (is_undecided(&held) || is_coarse(&held)) {
                if !held.is_empty() {
                    let why = self.why.as_deref();
                    let why = why.unwrap_or("named by the plan's frontmatter");
                    record_audience_change(row, &held, audience, why);
                }
                row.insert("audience".into(), json!(audience));
            }
        }
        if let (true, Some(why)) = (blank_why, &self.why) {
            row.insert("why".into(), json!(why));
        }
        if let (true, Some(done_means)) = (blank_done, &self.done_means) {
            row.insert("done_means".into(), json!(done_means));
        }
    }
}

/// How an author scopes a plan that intake refused.
pub(crate) const PLAN_SCOPE_REMEDY: &str =
    "Set audience: (internal or customer:<persona>), why: and done_means: in the plan's frontmatter, then run intake again";

/// Append one {from, to, at, by, why} entry to the row's audience history,
/// so a customer change is never silent.
pub(crate) fn record_audience_change(
    row: &mut Map<String, Value>,
    from: &str,
    to: &str,
    why: &str,
) {
    let now = crate::claims::now_ms();
    let at = chrono::DateTime::from_timestamp(now / 1000, 0)
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_default();
    let by = crate::outstanding::session_id(&std::env::current_dir().unwrap_or_default())
        .unwrap_or_else(|| "unknown".into());
    let history = row
        .entry("audience_history".to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Some(entries) = history.as_array_mut() {
        entries.push(json!({"from": from, "to": to, "at": at, "by": by, "why": why}));
    }
}

/// The single scope term the board score uses: the highest-impact audience a
/// stored scope names. A list takes its strongest member, never a sum.
pub fn audience_score_term(audience: &str) -> u32 {
    audience
        .split(',')
        .map(str::trim)
        .map(|v| match v {
            v if v.starts_with("customer:") => 60,
            "customers" => 50,
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

/// Check a typed `--job <persona>/<job-slug>` against the record's scope.
/// Required with `customer:<persona>` (the file must carry a
/// `### <job-slug>` heading under a `## Jobs` section), optional with
/// `customers`, refused with `internal`.
pub fn validate_job(scope: &str, jobs: &[String], project_id: &str) -> Result<(), SpecError> {
    let trimmed: Vec<&str> = jobs
        .iter()
        .map(|j| j.trim())
        .filter(|j| !j.is_empty())
        .collect();
    let named_personas = personas_in_scope(scope);
    if named_personas.is_empty() {
        if !trimmed.is_empty() {
            if scope == "internal" {
                return Err(SpecError(
                    "--job is refused with --audience internal: an internal record keeps its free-text reason in the why".to_string(),
                ));
            }
            // `customers` may name jobs for any personas it cares to name.
            return Ok(());
        }
        return Ok(());
    }
    // One job per named persona: each persona file must carry the heading.
    for persona in &named_personas {
        let job = trimmed.iter().find(|j| {
            j.split_once('/')
                .map(|(p, _)| p == *persona)
                .unwrap_or(false)
        });
        let Some(job) = job else {
            return Err(SpecError(format!(
                "--job <persona>/<job-slug> is required for {persona}: a product record for one persona names the job it serves"
            )));
        };
        let Some((job_persona, job_slug)) = job.split_once('/') else {
            return Err(SpecError(format!(
                "--job {job} is not a persona/job pair. The shape is <persona>/<job-slug>, e.g. {persona}/<job-slug>"
            )));
        };
        let file = persona_file(project_id, job_persona);
        let text = std::fs::read_to_string(&file).map_err(|_| {
            SpecError(format!(
                "--job {job} needs the persona file {}, and it does not exist",
                file.display()
            ))
        })?;
        let in_jobs = text.lines().any(|l| l.trim() == "## Jobs");
        let heading = text
            .lines()
            .any(|l| l.contains("###") && l.trim().trim_start_matches('#').trim() == job_slug);
        if !(in_jobs && heading) {
            return Err(SpecError(format!(
                "the persona file {} carries no ### {job_slug} heading under a ## Jobs section, so --job {job} names no job it lists",
                file.display()
            )));
        }
    }
    Ok(())
}

/// The one-paragraph summary a session surface prints for a persona: the
/// first non-heading, non-frontmatter line of the persona file.
pub fn persona_summary(persona: &str, project_id: &str) -> Option<String> {
    let file = persona_file(project_id, persona);
    let text = std::fs::read_to_string(&file).ok()?;
    let mut in_frontmatter = text.starts_with("---");
    for line in text.lines().skip(1) {
        let trimmed = line.trim();
        if in_frontmatter {
            if trimmed == "---" {
                in_frontmatter = false;
            }
            continue;
        }
        if trimmed.starts_with('#') || trimmed.is_empty() {
            continue;
        }
        return Some(trimmed.to_string());
    }
    None
}

fn persona_slug_ok(slug: &str) -> bool {
    // The agentskills spec caps a name at 64 chars.
    !slug.is_empty()
        && slug.len() <= 64
        && !slug.starts_with('-')
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[cfg(test)]
#[path = "audience_tests.rs"]
mod tests;
