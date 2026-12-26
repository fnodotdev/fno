use std::process::Command;

#[derive(Debug, PartialEq, Eq)]
struct Selection {
    cargo_agents: bool,
    cargo_mux: bool,
    python_full: bool,
    skill_bundles: bool,
}

impl Selection {
    fn lanes(cargo_agents: bool, cargo_mux: bool, python_full: bool) -> Self {
        Selection {
            cargo_agents,
            cargo_mux,
            python_full,
            skill_bundles: false,
        }
    }
}

fn select_jobs(event: &str, paths: Option<&[String]>, bundles: Option<&[String]>) -> Selection {
    // Main runs every lane on every push, and the nightly builds only a green
    // main sha, so a break a narrowed PR misses is caught within the hour and
    // never ships. Only the bundle freshness job selects on main: it rides
    // the full lanes there.
    if event != "pull_request" {
        return Selection::lanes(true, true, true);
    }
    // An unreadable diff or manifest fails closed: run the check rather than
    // trust a selection we could not compute.
    let skill_bundles = match (paths.filter(|paths| !paths.is_empty()), bundles) {
        (Some(paths), Some(watched)) => paths.iter().any(|path| names_a_bundle_path(path, watched)),
        _ => true,
    };
    // Every heavy path runs every lane. The narrow crates-only shapes were
    // unsound twice over: the fno crate's tests read the fno-agent surface
    // (menu caps cap its commands, baselines pin them), and the Python suite
    // reaches Rust through the native doors, so enumerating the readers
    // per-file kept skipping lanes that then failed on main. When the
    // selector cannot prove a lane unaffected, it runs it. Only a light-only
    // diff (prose, skills, hooks, images) proves its own reach.
    let selection = match paths.filter(|paths| !paths.is_empty()) {
        // An unreadable or empty diff also fails closed.
        None => Selection::lanes(true, true, true),
        Some(paths) => {
            if paths.iter().all(|p| is_light(p)) {
                Selection::lanes(false, false, false)
            } else {
                Selection::lanes(true, true, true)
            }
        }
    };
    Selection {
        skill_bundles,
        ..selection
    }
}

/// Files a full lane reads at build or test time although they sit under a
/// light tree. Keep in step with the include_str! sites under crates/ and
/// the docs paths cli-ci.yml's push filter names.
const LANE_INPUTS: &[&str] = &[
    "docs/architecture/activity-feed.md",
    "docs/architecture/background-processes.md",
    "docs/architecture/decision-record.md",
    "docs/architecture/help-routing.md",
    "docs/architecture/product-boundaries.md",
    "docs/env-vars.md",
    "docs/config.example.toml",
    "docs/configuration-guide.md",
    "docs/harnesses/capability-matrix.md",
    "docs/mux-key-reference.md",
    "docs/reaping-faq.md",
    "docs/state-root-layout.tsv",
];

const LIGHT_TREES: &[&str] = &["docs/", "skills/", "hooks/"];

const LIGHT_EXTENSIONS: &[&str] = &[".md", ".png", ".jpg", ".jpeg", ".gif", ".svg", ".webp"];

fn is_light(path: &str) -> bool {
    if LANE_INPUTS.contains(&path) {
        return false;
    }
    if LIGHT_TREES.iter().any(|tree| path.starts_with(tree)) {
        return true;
    }
    // Prose and images outside the code and test trees; a .md there can be a
    // compiled prompt or a test fixture.
    !["crates/", "cli/", "tests/", "evals/"]
        .iter()
        .any(|tree| path.starts_with(tree))
        && LIGHT_EXTENSIONS.iter().any(|ext| path.ends_with(ext))
}

/// Exact file match, or a change anywhere beneath a directory-valued
/// source/dest (pack rows and some canonical trees name directories).
fn names_a_bundle_path(path: &str, watched: &[String]) -> bool {
    watched.iter().any(|w| {
        path == w
            || path
                .strip_prefix(w.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// Paths skill-bundles.yaml pins: every declared source plus every generated
/// destination (dest values are relative to `skills/<skill>/`). A change to
/// any of these must run the bundle freshness check: PR 2719 changed
/// scripts/validate-plan.sh green while both bundled copies drifted, because
/// no lane member owned them. Pack rows are invisible to this scan on
/// purpose: their paths live in plugins/*/plugin.yaml, which the workflow
/// trigger never fires on. Line shapes mirror the Python parser's fallback
/// (comment runs to end of line, `- ` prefixes the list entries), so the
/// header's doc examples never scan as paths.
fn bundle_watch_set() -> Option<Vec<String>> {
    let text = std::fs::read_to_string("skill-bundles.yaml").ok()?;
    Some(bundle_watch_set_from(&text))
}

fn bundle_watch_set_from(text: &str) -> Vec<String> {
    let mut skill = String::new();
    // The manifest pins itself: an edit that adds or retargets a row without
    // regenerating the copies is the exact drift this lane exists to catch,
    // and that edit names no source or dest.
    let mut set = vec!["skill-bundles.yaml".to_string()];
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let line = line.strip_prefix("- ").unwrap_or(line);
        if let Some(rest) = line.strip_prefix("skill:") {
            skill = rest.trim().trim_matches('"').trim_matches('\'').to_string();
        } else if let Some(rest) = line.strip_prefix("source:") {
            let value = rest.trim().trim_matches('"').trim_matches('\'');
            if !value.is_empty() {
                set.push(value.to_string());
            }
        } else if let Some(rest) = line.strip_prefix("dest:") {
            let value = rest.trim().trim_matches('"').trim_matches('\'');
            if !value.is_empty() && !skill.is_empty() {
                set.push(format!("skills/{skill}/{value}"));
            }
        }
    }
    set
}

// Unbounded on purpose: a standalone bin cannot reach the runtime timeout helpers, and this only runs a local git diff.
#[allow(clippy::disallowed_methods)]
fn changed_paths(base: &str, head: &str) -> Option<Vec<String>> {
    let range = format!("{base}...{head}");
    let output = Command::new("git")
        .args(["diff", "--name-only", "--no-renames", &range])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let paths: Vec<String> = String::from_utf8(output.stdout)
        .ok()?
        .lines()
        .map(str::to_owned)
        .collect();
    (!paths.is_empty()).then_some(paths)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let event = args.first().map(String::as_str).unwrap_or("");
    let selection = if event == "pull_request" {
        let paths = args
            .get(1)
            .zip(args.get(2))
            .and_then(|(base, head)| changed_paths(base, head));
        let bundles = bundle_watch_set();
        select_jobs(event, paths.as_deref(), bundles.as_deref())
    } else {
        select_jobs(event, None, None)
    };
    println!("cargo_agents={}", selection.cargo_agents);
    println!("cargo_mux={}", selection.cargo_mux);
    println!("python_full={}", selection.python_full);
    println!("skill_bundles={}", selection.skill_bundles);
}

// src/bin/*.rs files are bin targets, so the sibling lives under tests/ to
// stay undiscovered.
#[cfg(test)]
#[path = "tests/pr-affected_tests.rs"]
mod tests;
