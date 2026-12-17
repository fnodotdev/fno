//! The product boundary, proven against the real manifests and the real
//! resolvers: the mux links the runtime on one twin-pinned edge, the
//! runtime never links the mux back, and a requested graph operation
//! without its worker produces the classified refusal naming the component
//! and the repair.

// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Every test here either spawns `cargo metadata` (which inherits this
/// process's env) or mutates worker-resolver env. Serializing all three
/// keeps the inherited env deterministic under any test runner.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root resolves from the crate manifest")
}

/// Run `cargo metadata --no-deps --offline` for one manifest and return the
/// named package's dependency rows as (name, kind, version-req) plus its own
/// version. kind is None for a normal dependency, Some("dev") for dev,
/// Some("build") for build. The version rides along because one call must
/// prove a pin: the requirer's req has to equal the requirer's own release.
fn package_manifest_facts(
    manifest: &Path,
    package: &str,
) -> (Vec<(String, Option<String>, String)>, String) {
    let output = std::process::Command::new("cargo")
        .args([
            "metadata",
            "--no-deps",
            "--offline",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(manifest)
        .output()
        .expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "cargo metadata succeeded for {}: {}",
        manifest.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    let doc: Value = serde_json::from_slice(&output.stdout).expect("metadata is JSON");
    let packages = doc["packages"].as_array().expect("packages array");
    assert!(
        !packages.is_empty(),
        "positive control: metadata saw packages for {}",
        manifest.display()
    );
    let pkg = packages
        .iter()
        .find(|p| p["name"] == package)
        .unwrap_or_else(|| panic!("package {package} appears in its own metadata"));
    let deps = pkg["dependencies"].as_array().expect("dependencies array");
    let rows = deps
        .iter()
        .map(|d| {
            (
                d["name"].as_str().unwrap_or_default().to_string(),
                d["kind"].as_str().map(str::to_string),
                d["req"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    let version = pkg["version"].as_str().unwrap_or_default().to_string();
    (rows, version)
}

#[test]
fn the_runtime_never_links_the_mux() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let manifest = repo_root().join("crates/fno-agent/Cargo.toml");
    let (deps, _) = package_manifest_facts(&manifest, "fno-agent");
    let mux_links: Vec<&(String, Option<String>, String)> =
        deps.iter().filter(|(name, _, _)| name == "fno").collect();
    assert!(
        mux_links.is_empty(),
        "the runtime crate carries no dependency on the mux crate at all: {mux_links:?}"
    );
}

#[test]
fn the_mux_links_the_runtime_on_a_twin_pinned_edge() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let runtime_manifest = repo_root().join("crates/fno-agent/Cargo.toml");
    let mux_manifest = repo_root().join("crates/fno/Cargo.toml");
    let (_, runtime_version) = package_manifest_facts(&runtime_manifest, "fno-agent");
    let (mux_deps, _) = package_manifest_facts(&mux_manifest, "fno");
    let edges: Vec<&(String, Option<String>, String)> = mux_deps
        .iter()
        .filter(|(name, _, _)| name == "fno-agent")
        .collect();
    assert_eq!(
        edges.len(),
        1,
        "the mux carries exactly one edge into the runtime: {edges:?}"
    );
    let (_, kind, req) = edges.first().expect("length asserted above");
    assert_eq!(
        kind.as_deref(),
        None,
        "the edge is a real dependency, not dev or build"
    );
    assert_eq!(
        req.trim_start_matches('^'),
        runtime_version.as_str(),
        "the mux rides the runtime's own release: the twin pin moves in lockstep"
    );
}

#[test]
fn a_requested_graph_operation_without_its_worker_names_component_and_repair() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let graph = std::env::temp_dir().join(format!("fno-pb-graph-{}.json", std::process::id()));
    let var = "FNO_AGENT_WORKER";
    let saved = std::env::var_os(var);
    let saved_path = std::env::var_os("PATH");
    // A resolver miss through the documented override seam: the typed refusal
    // must name the component and the repair, never an anonymous IO error.
    // Sanitizing PATH too: an installed worker on the test machine's PATH
    // would satisfy the resolver and turn this refusal into a success.
    std::env::set_var(var, "/nonexistent/fno-agent-worker");
    std::env::set_var("PATH", "/nonexistent");
    let result = fno::store_client::call(&graph, "begin", serde_json::json!({}));
    match saved {
        Some(v) => std::env::set_var(var, v),
        None => std::env::remove_var(var),
    }
    match saved_path {
        Some(v) => std::env::set_var("PATH", v),
        None => std::env::remove_var("PATH"),
    }
    let err = result
        .err()
        .expect("the store call refuses without a worker");
    assert!(
        matches!(err, fno::store_client::StoreClientError::Unreachable(_)),
        "no lane reached the store: {err:?}"
    );
    let err = err.to_string();
    assert!(
        err.contains("fno-agent-worker"),
        "names the component: {err}"
    );
    assert!(err.contains("FNO_AGENT_WORKER"), "names the repair: {err}");
}
