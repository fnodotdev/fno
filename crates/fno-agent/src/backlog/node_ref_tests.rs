use super::*;
use serde_json::json;

#[test]
fn a_node_created_after_the_ruling_is_never_its_subject() {
    let node = json!({"id": "x-aaaa", "created_at": "2026-10-12T16:10:19+00:00"});
    assert!(created_after(&node, Some("2026-08-25T00:00:00Z")));
    assert!(!created_after(&node, Some("2026-11-01T00:00:00Z")));
    assert!(!created_after(&node, None));
    assert!(!created_after(&node, Some("not a time")));
}

#[test]
fn resolvers_refuse_a_flag_shaped_token_before_the_graph() {
    // A leaked flag (`claim acquire got id --strict`) must never reach the
    // lookup tiers, exact or aliased.
    let entries = vec![json!({"id": "x-aaaa", "slug": "a"})];
    assert!(resolve_tiers(&entries, "x-aaaa").is_some());
    assert!(resolve_tiers(&entries, "--strict").is_none());
    assert!(resolve_tiers(&entries, "-strict").is_none());
    assert!(find_node(&entries, "--strict").is_none());
    assert!(find_node(&entries, "-x-aaaa").is_none());
    // The dash-shaped alias of a real id is a flag leak too, not a spelling.
    assert!(resolve_tiers(&entries, "-aaaa").is_none());
}

#[test]
fn find_node_prefers_the_exact_id_over_a_number_shaped_token() {
    // The exact tier outranks the display-number tier whatever the
    // machine's number table holds, so an all-digit id stays itself.
    let entries = vec![json!({"id": "x-15"}), json!({"id": "x-bbbb"})];
    assert!(find_node(&entries, "x-15").is_some());
    assert!(find_node_index(&entries, "x-15").is_some());
}

#[test]
fn a_hash_width_number_served_by_the_number_tier_names_both_readings() {
    let note = number_only_notice("pre-2844", "pre-ea0e").unwrap();
    assert!(note.contains("no node has id 'pre-2844'"));
    assert!(note.contains("display number of pre-ea0e"));
    assert!(number_only_notice("pre-15", "pre-ea0e").is_none());
    assert!(number_only_notice("pre-2844", "pre-2844").is_none());
    assert!(number_only_notice("pre-ea0e", "pre-ea0e").is_none());
}

#[test]
fn a_display_number_miss_names_both_forms_and_other_tokens_stay_plain() {
    let miss = display_miss_suffix("x-7777");
    assert!(miss.contains("display number"));
    assert!(miss.contains("x-7777"));
    assert!(miss.contains("prefix-hex"));
    // Hex-shaped and word tokens keep the caller's plain line.
    assert_eq!(display_miss_suffix("x-dddd"), "");
    assert_eq!(display_miss_suffix("slack-slug"), "");
    assert_eq!(display_miss_suffix("--flag"), "");
}

#[test]
fn find_node_unique_prefix_resolves_and_ambiguous_refuses() {
    let entries = vec![
        json!({"id": "ab-1a2b3c4d"}),
        json!({"id": "ab-1234abcd"}),
        json!({"id": "x-bbbb2222"}),
    ];
    assert!(find_node(&entries, "ab-1a2b3c4d").is_some());
    // Both stored ids carry the bare `ab-` family prefix, so the fuzzy
    // tier names two candidates and reads as a miss.
    assert!(find_node(&entries, "ab-").is_none());
    assert!(find_node(&entries, "x-bbbb2222").is_some());
    assert!(find_node(&entries, "x-missing").is_none());
}

#[test]
fn blocker_validation_refuses_unknown_self_and_cycle() {
    let entries = vec![
        json!({"id": "x-aaaa1111"}),
        json!({"id": "x-bbbb2222", "blocked_by": ["x-aaaa1111"]}),
    ];
    assert!(validate_blockers(&["x-11118888".into()], &entries, "x-aaaa1111").is_err());
    assert!(validate_blockers(&["x-aaaa1111".into()], &entries, "x-aaaa1111").is_err());
    // x-bbbb2222 transitively depends on x-aaaa1111.
    assert!(validate_blockers(&["x-bbbb2222".into()], &entries, "x-aaaa1111").is_err());
    assert!(validate_blockers(&["x-bbbb2222".into()], &entries, "x-dddd4444").is_ok());
}

#[test]
fn resolution_index_answers_what_resolve_tiers_answers() {
    // Fixtures covering every tier and every precedence the scan order
    // decides: an id that is also another row's alias, a shared alias, a
    // duplicate id, a mixed-case slug the folded query can never reach.
    // Both legs consult the same machine number table at the same tier,
    // so number-shaped queries compare equal whatever it holds.
    let entries = vec![
        json!({"id": "x-abcd1234", "slug": "exact-hit"}),
        json!({"id": "x-dddd", "aliases": ["retired-one"], "slug": "slug-case"}),
        json!({"id": "x-eeee", "aliases": ["x-dddd", "twin"]}),
        json!({"id": "x-ffff", "aliases": ["twin"]}),
        json!({"id": "ab-9999", "slug": "MixedCase"}),
        json!({"id": "x-dup"}),
        json!({"id": "x-dup"}),
        json!({"id": "x-15", "aliases": ["x-16"]}),
    ];
    let index = ResolutionIndex::new(&entries);
    let queries = [
        "x-abcd1234",  // exact id
        "exact-hit",   // slug tier, exact case
        "EXACT-HIT",   // slug tier, folded query
        "retired-one", // alias tier
        "x-dddd",      // id tier outranks another row's alias on the word
        "twin",        // shared alias: first row wins
        "x-dup",       // duplicate id: first row wins
        "abcd1234",    // bare hex under the configured prefix
        "beef",        // bare hex, short body
        "9999",        // bare hex under the legacy `ab-`
        "X-EEEE",      // uppercase never reaches the hex or dash tiers
        "xeeee",       // dash variant of a real id
        "x-16",        // alias outranks the number tier
        "x-15",        // an id that reads like a number still names itself
        "slug-case",
        "SLUG-CASE",
        "MixedCase", // a slug `to_lowercase` would change never answers
        "mixedcase",
        "zzzz",      // hex-shaped, no entry
        "x-missing", // plain miss
        "-x-eeee",   // dash-leading: leaked flag
        "--strict",
        "",
    ];
    for q in queries {
        let scanned = resolve_tiers(&entries, q).and_then(|e| e.get("id").and_then(Value::as_str));
        let indexed = index.resolve_id(q);
        assert_eq!(scanned, indexed.as_deref(), "query {q:?}");
    }
    // Dash-leading refuses on both paths before any lookup.
    assert_eq!(resolve_tiers(&entries, "-x"), None);
    assert_eq!(index.resolve("-x"), None);
    // An empty index (the soft read's degrade) answers None.
    let empty = ResolutionIndex::new(&[]);
    assert_eq!(empty.resolve("x-abcd1234"), None);
}

fn write_graph(entries: &[Value]) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("graph.json");
    crate::graph_store::seed_rows(&path, entries).expect("seed graph.db");
    (dir, path)
}

#[test]
fn resolve_node_token_answers_residency_and_the_write_door_refuses_the_archive_file() {
    let now = crate::graph_store::now_isoformat();
    let (dir, graph) = write_graph(&[
        json!({"id": "x-aaaa1111", "slug": "alpha-one", "title": "Alpha One", "status": "ready"}),
        // Residency is presence of the stamp, not its content; the nodes
        // table CHECKs the stamp as a timestamp, so the seed mints a real
        // one at run time and no date lands in the file.
        json!({"id": "x-cccc3333", "slug": "charlie-three", "status": "done", "aliases": ["alpha-one"], "archived_at": now.as_str()}),
        json!({"id": "ab-cccc4444", "slug": "delta-four"}),
    ]);
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", dir.path().to_str().unwrap());
    // Exact tier and folded slug tier both name the live row.
    let live = resolve_node_token(&graph, "x-aaaa1111").expect("exact id");
    assert_eq!(live.id, "x-aaaa1111");
    assert_eq!(live.residency, Residency::Live);
    let folded = resolve_node_token(&graph, "ALPHA-ONE").expect("folded slug");
    assert_eq!(folded.id, "x-aaaa1111");
    assert_eq!(folded.residency, Residency::Live);
    // A retired alias on an archived row never outranks a live row's exact
    // slug: the tiers run over live rows first, then archived ones, the
    // residency order get serves. Most store rows are archived, so one
    // combined pass would make that inversion the common case.
    let beats_alias = resolve_node_token(&graph, "alpha-one").expect("live slug");
    assert_eq!(beats_alias.id, "x-aaaa1111");
    assert_eq!(beats_alias.residency, Residency::Live);
    // Exact tiers only: a title never resolves here, so a write door that
    // runs this first cannot free-text-match a row.
    let title_miss = resolve_node_token(&graph, "alpha one").expect_err("titles never resolve");
    assert!(matches!(title_miss, ResolveMiss::NoMatch { .. }));
    // The legacy `ab-` short-prefix tier answers when every exact tier
    // missed, the same contract find_node serves.
    let short = resolve_node_token(&graph, "ab-cccc").expect("short prefix");
    assert_eq!(short.id, "ab-cccc4444");
    // An archived-stamped store row reports Archived, and a write door may
    // still resolve it: residency is reported, never a wake or a move.
    let stamped = resolve_node_token(&graph, "charlie-three").expect("archived slug");
    assert_eq!(stamped.id, "x-cccc3333");
    assert_eq!(stamped.residency, Residency::Archived);
    assert!(resolve_for_write(&graph, "charlie-three").is_ok());
    // A token that names no node misses on the store and on the archive
    // files alike, so a write has no row to touch.
    let miss = resolve_node_token(&graph, "x-missing").expect_err("no match");
    assert!(matches!(miss, ResolveMiss::NoMatch { .. }));
    assert!(miss
        .refusal_body()
        .contains("no node resolves to 'x-missing'"));
    assert!(resolve_for_write(&graph, "x-missing").is_err());
    // Rows only an archive file carries resolve there, and the write door
    // refuses naming the file: rows there are read-only.
    let archive = crate::graph_store::archive_file_path(dir.path(), "graph-archive.json");
    std::fs::create_dir_all(archive.parent().unwrap()).expect("archive dir");
    std::fs::write(
        &archive,
        r#"{"entries":[{"id":"x-eeee2222","slug":"echo-two","status":"done"}]}"#,
    )
    .expect("write archive");
    let filed = resolve_node_token(&graph, "echo-two").expect("archive row");
    assert_eq!(filed.id, "x-eeee2222");
    assert_eq!(filed.residency, Residency::ArchiveFile(archive.clone()));
    let refused = resolve_for_write(&graph, "echo-two").expect_err("read-only rows");
    assert!(matches!(refused, ResolveMiss::ArchiveFile { .. }));
    assert!(refused.refusal_body().contains("read-only"));
    assert!(refused.refusal_body().contains(archive.to_str().unwrap()));
}
