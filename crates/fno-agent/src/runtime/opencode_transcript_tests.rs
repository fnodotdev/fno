use super::*;
use crate::provenance::BusIndex;
use rusqlite::Connection;

const NOW_MS: i64 = 1_785_781_960_124;

fn user_msg() -> &'static str {
    r#"{"role":"user","time":{"created":1785781960124}}"#
}

/// The plan fixture: one top-level session in /fixture/project whose user
/// message has one typed text part, one synthetic text part, and one tool
/// part; one child session with a parent_id; one top-level session in
/// /elsewhere.
fn fixture_store(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-opencode-test-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("opencode.db");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
            "CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, time_updated INTEGER);
             CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
             CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, data TEXT);",
        )
        .unwrap();
    for (id, parent, directory) in [
        ("s1", None, "/fixture/project"),
        ("s2", Some("s1"), "/fixture/project"),
        ("s3", None, "/elsewhere"),
    ] {
        conn.execute(
            "INSERT INTO session VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![id, parent, directory, NOW_MS],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO message VALUES ('m1', 's1', ?1, ?2)",
        rusqlite::params![NOW_MS, user_msg()],
    )
    .unwrap();
    for (id, data) in [
        (
            r#"p1"#,
            r#"{"type":"text","text":"please widen the review gate"}"#,
        ),
        (
            "p2",
            r#"{"type":"text","text":"<environment_context>ignored</environment_context>","synthetic":true}"#,
        ),
        ("p3", r#"{"type":"tool","tool":"bash","callID":"c1"}"#),
    ] {
        conn.execute(
            "INSERT INTO part VALUES (?1, 'm1', 's1', ?2)",
            rusqlite::params![id, data],
        )
        .unwrap();
    }
    db
}

#[test]
fn roots_narrow_to_the_project_and_drop_children() {
    let db = fixture_store("roots");
    let src = OpencodeSource {
        dbs: vec![db.clone()],
        roots: Some(vec![PathBuf::from("/fixture/project")]),
    };
    let sessions = src.sessions(0);
    assert_eq!(
        sessions.len(),
        1,
        "top-level s1 only, no child, no elsewhere"
    );
    assert_eq!(sessions[0].session_id, "s1");
    assert_eq!(
        sessions[0].path,
        PathBuf::from(format!("{}#s1", db.display()))
    );
    let _ = std::fs::remove_dir_all(db.parent().unwrap());
}

#[test]
fn the_render_classifies_operator_synthetic_and_tool() {
    let db = fixture_store("render");
    let src = OpencodeSource {
        dbs: vec![db.clone()],
        roots: None,
    };
    let file = &src.sessions(0)[0];
    let raw = src.read(file);
    let turns = src.turns(&raw);
    let mut counters: std::collections::BTreeMap<&str, u64> = std::collections::BTreeMap::new();
    for turn in &turns {
        let p = crate::provenance::classify_turn(&turn.obj, &BusIndex::empty(), "s1");
        *counters.entry(p.label()).or_insert(0) += 1;
    }
    assert_eq!(counters.get("unknown"), Some(&1), "typed text part");
    assert_eq!(
        counters.get("harness_synthetic"),
        Some(&1),
        "synthetic text part"
    );
    assert_eq!(src.tool_uses(&raw), 1, "tool part");
    let _ = std::fs::remove_dir_all(db.parent().unwrap());
}

/// The positive control on opencode 1.14.50's REAL `session` schema: the
/// reader must answer a store whose every NOT NULL column is present,
/// and its freshness window must exclude a 3-day-old session. The
/// columns mirror `sqlite3 .schema session` on 1.14.50.
fn real_schema_store(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-opencode-real-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("opencode.db");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
            "CREATE TABLE `session` (
                `id` text PRIMARY KEY,
                `project_id` text NOT NULL,
                `parent_id` text,
                `slug` text NOT NULL,
                `directory` text NOT NULL,
                `title` text NOT NULL,
                `version` text NOT NULL,
                `share_url` text,
                `summary_additions` integer,
                `summary_deletions` integer,
                `summary_files` integer,
                `summary_diffs` text,
                `revert` text,
                `permission` text,
                `time_created` integer NOT NULL,
                `time_updated` integer NOT NULL,
                `time_compacting` integer,
                `time_archived` integer,
                `workspace_id` text,
                `path` text,
                `agent` text,
                `model` text,
                `cost` real DEFAULT 0 NOT NULL,
                `tokens_input` integer DEFAULT 0 NOT NULL,
                `tokens_output` integer DEFAULT 0 NOT NULL,
                `tokens_reasoning` integer DEFAULT 0 NOT NULL,
                `tokens_cache_read` integer DEFAULT 0 NOT NULL,
                `tokens_cache_write` integer DEFAULT 0 NOT NULL,
                `metadata` text
            );
            CREATE TABLE `message` (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
            CREATE TABLE `part` (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, data TEXT);",
        )
        .unwrap();
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let old_ms = now_ms - 3 * 24 * 3600 * 1000;
    for (id, slug, updated) in [
        ("ses_fresh", "fresh-session", now_ms),
        ("ses_stale", "stale-session", old_ms),
    ] {
        conn.execute(
                "INSERT INTO session (id, project_id, slug, directory, title, version, time_created, time_updated) \
                 VALUES (?1, 'proj', ?2, '/fixture/real', 't', '1.14.50', ?3, ?3)",
                rusqlite::params![id, slug, updated],
            )
            .unwrap();
    }
    conn.execute(
        "INSERT INTO message VALUES ('m1', 'ses_fresh', ?1, ?2)",
        rusqlite::params![now_ms, user_msg()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO part VALUES ('p1', 'm1', 'ses_fresh', ?1)",
        rusqlite::params![r#"{"type":"text","text":"real-schema control"}"#],
    )
    .unwrap();
    db
}

#[test]
fn real_schema_session_window_lists_fresh_and_drops_stale() {
    let db = real_schema_store("window");
    let src = OpencodeSource {
        dbs: vec![db.clone()],
        roots: None,
    };
    let ids: Vec<String> = src
        .sessions(1)
        .iter()
        .map(|s| s.session_id.clone())
        .collect();
    assert_eq!(ids, vec!["ses_fresh".to_string()], "stale is out of window");
    // The read path answers the fresh session's parts on the same store.
    let file = &src.sessions(1)[0];
    assert!(src.read(file).contains("real-schema control"));
    // With the fresh session gone, sessions(1) lists nothing.
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute("DELETE FROM session WHERE id = 'ses_fresh'", [])
            .unwrap();
    }
    assert!(src.sessions(1).is_empty());
    let _ = std::fs::remove_dir_all(db.parent().unwrap());
}

/// The 2.x positive control: same window and read contract as the 1.x
/// real-schema control, against a store whose reader-touched columns
/// mirror upstream's `session_v2` family DDL.
fn v2_store(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-opencode-v2-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("opencode.db");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
            "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT NOT NULL, time_updated INTEGER NOT NULL);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, type TEXT NOT NULL, seq INTEGER NOT NULL, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, data TEXT NOT NULL);
             CREATE TABLE session_part (message_id TEXT NOT NULL, session_id TEXT NOT NULL, ordinal INTEGER NOT NULL, type TEXT NOT NULL, call_id TEXT, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY (message_id, ordinal));",
        )
        .unwrap();
    // A live clock: the 1-day window in v2_real_schema_window_and_read
    // must reject the stale row for real, not because a pinned stamp
    // aged out.
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(NOW_MS);
    for (id, updated) in [
        ("ses_fresh", now_ms),
        ("ses_stale", now_ms - 3 * 24 * 3600 * 1000),
    ] {
        conn.execute(
                "INSERT INTO session_v2 (id, parent_id, directory, time_updated) VALUES (?1, NULL, '/fixture/v2', ?2)",
                rusqlite::params![id, updated],
            )
            .unwrap();
    }
    conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, time_created, time_updated, data) VALUES \
             ('vm1', 'ses_fresh', 'user', 1, ?1, ?1, ?2)",
            rusqlite::params![now_ms, r#"{"text":"v2 real-schema control"}"#],
        )
        .unwrap();
    conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, time_created, time_updated, data) VALUES \
             ('vm2', 'ses_fresh', 'assistant', 2, ?1, ?1, ?2)",
            rusqlite::params![now_ms, r#"{"time":{"created":2}}"#],
        )
        .unwrap();
    conn.execute(
            "INSERT INTO session_part (message_id, session_id, ordinal, type, call_id, time_created, time_updated, data) VALUES \
             ('vm2', 'ses_fresh', 0, 'tool', 'c1', ?1, ?1, ?2)",
            rusqlite::params![
                now_ms,
                r#"{"type":"tool","name":"bash","state":{"status":"completed","input":{}}}"#
            ],
        )
        .unwrap();
    // The inline shape: real stores keep the tool items on the message
    // row and never write session_part.
    conn.execute(
            "INSERT INTO session_v2 (id, parent_id, directory, time_updated) VALUES ('ses_v2b', NULL, '/fixture/v2', ?1)",
            rusqlite::params![now_ms - 1000],
        )
        .unwrap();
    conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, time_created, time_updated, data) VALUES \
             ('vm1b', 'ses_v2b', 'user', 1, ?1, ?1, ?2)",
            rusqlite::params![now_ms - 1000, r#"{"text":"v2 inline control"}"#],
        )
        .unwrap();
    conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, time_created, time_updated, data) VALUES \
             ('vm2b', 'ses_v2b', 'assistant', 2, ?1, ?1, ?2)",
            rusqlite::params![
                now_ms - 1000,
                r#"{"time":{"created":2,"completed":3},"content":[{"type":"tool","name":"bash","state":{"status":"completed","input":{}}},{"type":"text","text":"done"}]}"#
            ],
        )
        .unwrap();
    db
}

#[test]
fn v2_real_schema_window_and_read() {
    let db = v2_store("v2win");
    let src = OpencodeSource {
        dbs: vec![db.clone()],
        roots: None,
    };
    let ids: Vec<String> = src
        .sessions(1)
        .iter()
        .map(|s| s.session_id.clone())
        .collect();
    // The 1-day window keeps both fresh rows (v2b is 1 second old) and
    // drops the 3-day-old stale one.
    assert_eq!(ids, vec!["ses_fresh".to_string(), "ses_v2b".to_string()]);
    let fresh = src
        .sessions(1)
        .into_iter()
        .next()
        .expect("the fresh session lists");
    let raw = src.read(&fresh);
    assert!(
        raw.contains("v2 real-schema control"),
        "user text renders: {raw}"
    );
    assert_eq!(src.tool_uses(&raw), 1, "tool part renders");
    let inline = src
        .sessions(2)
        .into_iter()
        .find(|s| s.session_id == "ses_v2b")
        .expect("the inline session lists");
    let raw_inline = src.read(&inline);
    assert!(
        raw_inline.contains("v2 inline control"),
        "inline user text renders: {raw_inline}"
    );
    assert_eq!(
        src.tool_uses(&raw_inline),
        1,
        "inline content renders the tool"
    );
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute(
            "DELETE FROM session_v2 WHERE id IN ('ses_fresh', 'ses_v2b')",
            [],
        )
        .unwrap();
    }
    assert!(src.sessions(1).is_empty());
    let _ = std::fs::remove_dir_all(db.parent().unwrap());
}

/// The claim witness's per-session read: a row answers its
/// `time_updated` in seconds through both schema families, a readable
/// store with no row answers None, and everything is read-only. The
/// OPENCODE_DB injection is the same env `opencode_stores` reads.
#[test]
fn session_time_updated_reads_both_families_and_misses_cleanly() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let restore = std::env::var_os("OPENCODE_DB");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let v2 = v2_store("tupdated");
    std::env::set_var("OPENCODE_DB", &v2);
    let fresh = opencode_session_time_updated("ses_fresh").unwrap();
    assert!(now.saturating_sub(fresh) <= 60, "{fresh} vs now {now}");
    let stale = opencode_session_time_updated("ses_stale").unwrap();
    assert!(
        now.saturating_sub(stale) > 2 * 24 * 3600,
        "{stale} vs {now}"
    );
    assert_eq!(opencode_session_time_updated("ses_absent"), None);
    let v1 = fixture_store("tupdated");
    std::env::set_var("OPENCODE_DB", &v1);
    assert_eq!(
        opencode_session_time_updated("s1"),
        Some(NOW_MS as u64 / 1000)
    );
    assert_eq!(opencode_session_time_updated("no-such"), None);
    match restore {
        Some(v) => std::env::set_var("OPENCODE_DB", v),
        None => {
            std::env::remove_var("OPENCODE_DB");
        }
    }
    let _ = std::fs::remove_dir_all(v2.parent().unwrap());
    let _ = std::fs::remove_dir_all(v1.parent().unwrap());
}
