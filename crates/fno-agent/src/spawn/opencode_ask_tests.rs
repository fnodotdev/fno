use super::*;

fn home(dir: &std::path::Path) -> crate::paths::AgentsHome {
    crate::paths::AgentsHome::at(dir.to_path_buf())
}

// The pointer sends the caller to `pane send`, which does not submit. If the
// submit step ever gets edited back out, the remedy silently starts failing
// for anyone who follows it literally.
#[test]
fn ask_refusal_names_the_submit_step() {
    assert!(ASK_REFUSAL.contains("mux pane send"), "keeps the pointer");
    assert!(
        ASK_REFUSAL.contains("does not submit"),
        "names that --text alone leaves the prompt unsent"
    );
    assert!(ASK_REFUSAL.contains(r"\r"), "names the plain submit key");
    assert!(
        ASK_REFUSAL.contains(r"\t"),
        "names the pasted-block submit key"
    );
}

// Raw JSON (not a typed RegistryEntry) so this test only names the fields
// it cares about; every other field has a `#[serde(default)]` on the real
// struct and deserializes fine without them.
fn write_registry_row(home: &crate::paths::AgentsHome, name: &str, provider: &str) {
    std::fs::create_dir_all(home.registry_json().parent().unwrap()).unwrap();
    let body = serde_json::json!({
        "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
        "agents": [{
            "name": name,
            "harness": provider,
            "provider": provider,
            "cwd": "/x",
            "status": "live",
            "created_at": "2026-01-01T00:00:00Z",
        }],
    });
    crate::registry_store::seed_raw(&home.registry_json(), body.to_string());
}

// v2's --model parses provider/model; a bare name lands as a provider with
// an empty model and the turn dies mid-flight deep in the server. The door
// refuses and names the qualified id instead of failing late.
#[test]
fn bare_opencode_model_refuses_naming_the_qualified_form() {
    let error = require_qualified_model(Some("glm-5.3-flash")).unwrap_err();
    assert!(error.contains("provider/model"), "names the shape: {error}");
    assert!(
        error.contains("zai-coding-plan/glm-5.3-flash"),
        "names the concrete remedy: {error}"
    );
    assert!(
        error.contains("glm-5.3-flash"),
        "echoes what arrived: {error}"
    );
}

#[test]
fn qualified_empty_and_absent_opencode_models_pass_the_gate() {
    require_qualified_model(Some("zai-coding-plan/glm-5.3-flash")).unwrap();
    require_qualified_model(Some("")).unwrap();
    require_qualified_model(None).unwrap();
}

#[test]
fn existing_opencode_row_refuses_by_registry_lookup_alone() {
    // No --provider flag needed: the registry lookup resolves it, exactly
    // like the "agent already exists" case the finding named.
    let dir = tempfile::tempdir().unwrap();
    let h = home(dir.path());
    write_registry_row(&h, "oc", "opencode");
    let params = serde_json::json!({});
    assert_eq!(maybe_run_opencode_ask(&h, &params, "oc"), Some(2));
}

#[test]
fn argv_routes_footnote_slash_command_as_plain_message() {
    // `build_opencode_argv` itself has no `--command` flag to reach for: a
    // rendered `/fno:command args` rides as one plain positional argv
    // element. `dispatch_opencode_once` never calls this builder with a
    // slash command in practice - a live probe found `run` cannot expand a
    // command at all, by this shape or any other, so that caller routes a
    // slash seed through the serve's `/command` HTTP route instead
    // (`opencode_serve::dispatch_command_once`). This function's slash
    // branch stays reachable only through the untaken `OpencodeProvider`
    // trait path (provider.rs).
    assert_eq!(
        build_opencode_argv("/fno:target --no-merge x-aaaa", None, &[]),
        vec![
            "opencode",
            "run",
            "--dangerously-skip-permissions",
            "/fno:target --no-merge x-aaaa"
        ]
    );
    assert_eq!(
        build_opencode_argv("/fno:blueprint my multi word idea", None, &[]),
        vec![
            "opencode",
            "run",
            "--dangerously-skip-permissions",
            "/fno:blueprint my multi word idea"
        ]
    );
}

/// Every flag `opencode run` registers, verified against `packages/cli/src/
/// commands/commands.ts` at tags v2.0.20 and v2.5.1 (both raw files read
/// live; identical `run` flag set except v2.5.1 added `--archived`).
/// `--command` is absent from both.
const OPENCODE_RUN_FLAGS: &[&str] = &[
    "--continue",
    "-c",
    "--session",
    "-s",
    "--fork",
    "--worktree",
    "-w",
    "--model",
    "-m",
    "--agent",
    "--format",
    "--file",
    "-f",
    "--title",
    "--archived",
    "--thinking",
    "--auto",
    "--yolo",
    "--dangerously-skip-permissions",
    "--standalone",
    "--server",
];

// A slash message never reaches `build_opencode_argv` in production (see the
// prior test's comment), but the pure function stays pinned to the real
// `opencode run` flag set anyway: it is still what the untaken
// `OpencodeProvider` trait path emits.
#[test]
fn headless_argv_only_uses_flags_opencode_run_accepts() {
    for message in [
        "build feature X",
        "/fno:target --no-merge x-aaaa",
        "/fno:blueprint my multi word idea",
        "/fno:ship",
    ] {
        let argv = build_opencode_argv(message, Some("zai-coding-plan/glm-5.3-flash"), &[]);
        for token in argv.iter().skip(3) {
            if token != "--" && token.starts_with('-') {
                assert!(
                    OPENCODE_RUN_FLAGS.contains(&token.as_str()),
                    "{token:?} is not a flag opencode run v2.0.20/v2.5.1 accepts (argv={argv:?})"
                );
            }
        }
    }
}

#[test]
fn effort_variant_persists_arbitrary_provider_value() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("model.json");
    std::fs::write(&path, r#"{"variant":{"other/model":"low"}}"#).unwrap();

    apply_opencode_variant_at(&path, "opencode/custom-model", "provider-defined-effort")
        .expect("variant write succeeds");

    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(value["variant"]["other/model"], "low");
    assert_eq!(
        value["variant"]["opencode/custom-model"],
        "provider-defined-effort"
    );
}
