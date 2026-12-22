#![allow(clippy::indexing_slicing)]

use super::*;

fn scratch_home(dir: &Path) -> (AgentsHome, PathBuf) {
    let home = AgentsHome::at(dir.join(".fno/agents"));
    std::fs::create_dir_all(home.root().parent().unwrap()).unwrap();
    let cwd = dir.join("repo");
    std::fs::create_dir_all(&cwd).unwrap();
    (home, cwd)
}

#[test]
fn unchanged_mark_serves_cached_items_without_refolding() {
    let temp = tempfile::tempdir().unwrap();
    let (home, cwd) = scratch_home(temp.path());
    let cache = NeedsCache::new();
    let calls = std::cell::Cell::new(0);
    let compute = || {
        calls.set(calls.get() + 1);
        (json!({"as_of": 1, "items": []}), None)
    };

    let (_, _, first_age) = cache.items(&home, &cwd, compute).unwrap();
    let (_, _, second_age) = cache
        .items(&home, &cwd, || {
            calls.set(calls.get() + 1);
            (json!({"as_of": 2, "items": []}), None)
        })
        .unwrap();

    assert_eq!(first_age, 0);
    assert!(second_age < ITEMS_CACHE_TTL.as_secs());
    assert_eq!(calls.get(), 1, "unchanged inputs do not refold");
}

#[test]
fn an_answer_row_changes_the_mark_and_recomputes_items() {
    let temp = tempfile::tempdir().unwrap();
    let (home, cwd) = scratch_home(temp.path());
    let cache = NeedsCache::new();
    let calls = std::cell::Cell::new(0);
    let compute = || {
        calls.set(calls.get() + 1);
        (json!({"items": []}), None)
    };
    cache.items(&home, &cwd, compute).unwrap();

    let journal = crate::paths::space_dir(&cwd).join("events.jsonl");
    crate::event_store::append_envelope(
        &journal,
        &json!({"ts":"2026-12-19T19:00:00Z","type":"attention_answer","source":"test","data":{"item_id":"q-1","sink":"test","authority":"sink"}}).to_string(),
        None,
    )
    .unwrap();
    cache
        .items(&home, &cwd, || {
            calls.set(calls.get() + 1);
            (json!({"items": [{"id":"q-1","state":"answered"}]}), None)
        })
        .unwrap();

    assert_eq!(calls.get(), 2, "a new answer invalidates the cached fold");
}

#[test]
fn unreadable_items_are_not_cached() {
    let temp = tempfile::tempdir().unwrap();
    let (home, cwd) = scratch_home(temp.path());
    let cache = NeedsCache::new();
    let calls = std::cell::Cell::new(0);

    let (payload, error, _) = cache
        .items(&home, &cwd, || {
            calls.set(calls.get() + 1);
            (
                json!({"sources": [{"store": "events.jsonl", "readable": false}]}),
                Some("events.jsonl: permission denied".to_string()),
            )
        })
        .unwrap();
    assert_eq!(
        payload["sources"][0]["store"], "events.jsonl",
        "the failed answer keeps its unreadable source details"
    );
    assert_eq!(error.as_deref(), Some("events.jsonl: permission denied"));
    assert!(cache
        .items(&home, &cwd, || {
            calls.set(calls.get() + 1);
            (json!({"items": []}), None)
        })
        .is_ok());
    assert_eq!(calls.get(), 2);
}

#[test]
fn rpc_keeps_unreadable_source_details_in_its_answer() {
    let temp = tempfile::tempdir().unwrap();
    let (home, cwd) = scratch_home(temp.path());
    let journal = crate::paths::space_dir(&cwd).join("events.jsonl");
    std::fs::create_dir_all(&journal).unwrap();
    let req = Request::new(
        1,
        "agent.needs",
        json!({"cwd": cwd.to_string_lossy(), "leg": "items"}),
    );

    let response = rpc(&home, &req);
    let crate::protocol::ResponsePayload::Ok(answer) = response.payload else {
        panic!("unreadable source is returned with its payload");
    };
    assert_eq!(answer["answer"]["sources"][0]["readable"], false);
    assert!(answer["error"]
        .as_str()
        .is_some_and(|error| error.starts_with("events.jsonl:")));
}

#[test]
fn window_read_returns_internal_when_another_window_is_in_flight() {
    let cache = NeedsCache::new();
    let _items_guard = cache.compute.lock().unwrap();
    let independent = window_answer(1, &cache.window_compute, || json!({"items": []}));
    assert_eq!(independent.result().unwrap()["answer"]["items"], json!([]));
    drop(_items_guard);

    let _window_guard = cache.window_compute.lock().unwrap();
    let response = window_answer(1, &cache.window_compute, || {
        panic!("held lock must skip the read")
    });
    let error = response.error().expect("held lock is reported as an error");
    assert_eq!(error.code, ErrorCode::Internal);
    assert_eq!(
        error.message,
        "a compute is in flight and no current cached answer is available"
    );
}
