#[test]
fn the_checkin_naming_and_theme_flows() {
    fn a_person_named_holder_checks_in_with_no_rename() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(tmp.path(), json!([team_row("gus", "x-aaaa", 2, "sess-g")]));
        apply_team_naming(
            &store_path(tmp.path()),
            &registry_path(tmp.path()),
            None,
            None,
            Some("fleet ops"),
            Some(2),
            "x-aaaa",
        )
        .unwrap();
        let live = live_names(&registry_path(tmp.path())).unwrap();
        assert_eq!(live.get("x-aaaa").map(String::as_str), Some("gus"));
        // A redraw over a named holder refuses and draws nothing.
        let err = apply_team_naming(
            &store_path(tmp.path()),
            &registry_path(tmp.path()),
            Some("redraw"),
            None,
            None,
            Some(2),
            "x-aaaa",
        )
        .unwrap_err();
        assert!(err.contains("already named gus"), "{err}");
        let live = live_names(&registry_path(tmp.path())).unwrap();
        assert_eq!(live.get("x-aaaa").map(String::as_str), Some("gus"));
    }
    // A reboot stamps `status: exited` on a lead the sweep then measures
    // alive. The fresh word decides both ways; a stale one falls back;
    // a deliberate stop stands over an alive word.
    fn a_rebooted_lead_measured_alive_still_holds_its_team() {
        let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let row = |name: &str,
                   scope: &str,
                   status: &str,
                   word: &str,
                   at: &str,
                   stop: serde_json::Value| {
            json!({
                "name": name, "status": status, "role_scope": scope,
                "role_level": 0, "cwd": "/repo", "harness": "claude",
                "harness_session_id": format!("sess-{name}"),
                "created_at": "2026-09-23T20:00:00Z",
                "liveness": word, "liveness_measured_at": at, "stop": stop,
            })
        };
        let stop = json!({"by": "user", "at": now});
        let old = "2026-01-01T00:00:00Z";
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(
            tmp.path(),
            json!([
                row("stopped", "fno-books", "exited", "alive", &now, stop),
                row("atticus", "fno", "exited", "alive", &now, json!(null)),
                row("gone", "fnh", "live", "dead", &now, json!(null)),
                row("stale", "fno-web", "exited", "alive", old, json!(null)),
            ]),
        );
        apply_team_naming(
            &store_path(tmp.path()),
            &registry_path(tmp.path()),
            None,
            None,
            Some("fleet ops"),
            Some(0),
            "fno",
        )
        .unwrap();
        let live = live_names(&registry_path(tmp.path())).unwrap();
        assert_eq!(live.keys().collect::<Vec<_>>(), vec!["fno"], "{live:?}");
    }
    fn an_unnamed_live_team_cannot_complete_checkin() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(tmp.path(), json!([team_row("lead-a", "fno", 1, "sess-a")]));
        let err = apply_team_naming(
            &store_path(tmp.path()),
            &registry_path(tmp.path()),
            None,
            None,
            None,
            Some(1),
            "fno",
        )
        .unwrap_err();
        assert!(err.contains("every live team needs a name"), "{err}");
        // `--name redraw` is the machine's draw, never the name: the team
        // binds a pool name and no history row records the word.
        let snaps = tmp.path().join("registry-snapshots");
        std::fs::create_dir_all(&snaps).unwrap();
        let pre_ledger = json!({"agents": [
            team_row("wren", "x-old", 1, "sess-w"),
            team_row("lead-a", "fno", 1, "sess-a"),
        ]});
        std::fs::write(snaps.join("registry.json.legacy"), pre_ledger.to_string()).unwrap();
        apply_team_naming(
            &store_path(tmp.path()),
            &registry_path(tmp.path()),
            Some("redraw"),
            None,
            None,
            Some(1),
            "fno",
        )
        .unwrap();
        let bound = read(&store_path(tmp.path())).unwrap().teams["fno"]
            .name
            .clone();
        assert!(
            crate::name_draw::NAME_POOL
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&bound)),
            "{bound}"
        );
        let used = history_names(&store_path(tmp.path())).unwrap();
        assert!(!used.contains("redraw") && used.contains(&bound.to_ascii_lowercase()));
        // A pruned row's name in a registry snapshot stays used.
        assert!(used.contains("wren"), "{used:?}");
    }

    fn a_successor_checkin_keeps_the_label_and_the_record_mirrors_it() {
        let tmp = tempfile::TempDir::new().unwrap();
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        write_registry(
            tmp.path(),
            json!([team_row("lead-old", "x-aaaa", 2, "sess-old")]),
        );
        name_team(&store, &registry, "x-aaaa", "barnaby").unwrap();
        carry_succession(
            &store,
            "x-aaaa",
            Some(PendingSuccession {
                successor_name: "Avery".into(),
                successor_session: Some("sess-successor".into()),
                predecessor_name: "barnaby".into(),
                predecessor_session: Some("sess-old".into()),
                ts: now_stamp(),
            }),
        )
        .unwrap();
        write_registry(
            tmp.path(),
            json!([team_row("Avery", "x-aaaa", 2, "sess-successor")]),
        );
        apply_team_naming(
            &store,
            &registry,
            None,
            None,
            Some("native backlog"),
            Some(2),
            "x-aaaa",
        )
        .unwrap();
        let rows = crate::state::load_registry(&registry).unwrap();

        assert_eq!(rows.entries[0].name, "Avery");
        let dump = snapshot(&store).unwrap();
        assert_eq!(dump["teams"]["x-aaaa"]["name"], json!("Avery"));
    }

    fn a_duplicate_live_name_refuses_naming_and_names_the_holder() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(
            tmp.path(),
            json!([
                team_row("lead-a", "x-aaaa", 2, "sess-a"),
                team_row("lead-b", "fno", 1, "sess-b"),
            ]),
        );
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        apply_team_naming(
            &store,
            &registry,
            Some("barnaby"),
            None,
            Some("native backlog"),
            Some(2),
            "x-aaaa",
        )
        .unwrap();
        let err = apply_team_naming(
            &store,
            &registry,
            Some("barnaby"),
            None,
            None,
            Some(1),
            "fno",
        )
        .unwrap_err();
        assert!(err.contains("barnaby"), "{err}");
        assert!(err.contains("x-aaaa"), "{err}");
    }

    fn naming_an_already_named_team_refuses() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(tmp.path(), json!([team_row("lead-b", "fno", 1, "sess-b")]));
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        apply_team_naming(
            &store,
            &registry,
            Some("barnaby"),
            None,
            None,
            Some(1),
            "fno",
        )
        .unwrap();
        let err = apply_team_naming(
            &store,
            &registry,
            Some("ernest"),
            None,
            None,
            Some(1),
            "fno",
        )
        .unwrap_err();
        assert!(err.contains("already named"), "{err}");
    }

    fn combining_the_two_naming_flags_refuses() {
        let tmp = tempfile::TempDir::new().unwrap();
        assert!(apply_team_naming(
            &store_path(tmp.path()),
            &registry_path(tmp.path()),
            Some("a"),
            Some("old"),
            None,
            None,
            "fno"
        )
        .is_err());
    }

    fn the_team_line_leads_and_the_unnamed_line_teaches_the_flag() {
        assert_eq!(
            team_line_text(
                Some("Kestrel"),
                "Lead of native backlog",
                "x-dddd,x-eeee,x-ffff"
            ),
            "Kestrel, Lead of native backlog (x-dddd,x-eeee,x-ffff)"
        );
        assert_eq!(
            team_line_text(None, "L1 fno", "fno"),
            "unnamed lead - name it once: fno agent hq checkin --name redraw"
        );
    }

    fn a_themed_l2_checkin_records_theme_and_title() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(
            tmp.path(),
            json!([team_row("kestrel", "x-dddd,x-eeee,x-ffff", 2, "sess-k")]),
        );
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        name_team(&store, &registry, "x-dddd,x-eeee,x-ffff", "kestrel").unwrap();
        let shown = set_theme(&store, &registry, "x-dddd,x-eeee,x-ffff", "native backlog").unwrap();
        assert_eq!(shown, "Lead of native backlog");
        let dump = snapshot(&store).unwrap();
        let rec = &dump["teams"]["x-dddd,x-eeee,x-ffff"];
        assert_eq!(rec["theme"], json!("native backlog"));
        assert_eq!(rec["title"], json!("Lead of native backlog"));
        assert_eq!(
            stored_title(&store, "x-dddd,x-eeee,x-ffff").as_deref(),
            Some("Lead of native backlog")
        );
    }

    fn a_refused_checkin_binds_nothing() {
        // The node's incident: an L0 check-in with --name redraw and no
        // theme refused, but only AFTER the draw had bound a fresh team
        // name, against apply_team_naming's own documented contract. The
        // refusal must land before any name action commits: the store
        // stays team-less and the ledger grows no row.
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(tmp.path(), json!([team_row("lead-a", "fno", 0, "sess-a")]));
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        let err = apply_team_naming(
            &store,
            &registry,
            Some("redraw"),
            None,
            None,
            Some(0),
            "fno",
        )
        .unwrap_err();
        assert!(err.contains("names its theme"), "{err}");
        let after = read(&store).unwrap();
        assert!(
            after.teams.is_empty(),
            "a refused check-in bound {:?}",
            after.teams
        );
        let used = history_names(&store).unwrap();
        assert!(used.is_empty(), "a refused check-in wrote {used:?}");
        // With no flag at all, one refusal names both missing facts.
        let err =
            apply_team_naming(&store, &registry, None, None, None, Some(0), "fno").unwrap_err();
        assert!(
            err.contains("--name redraw") && err.contains("--theme <theme>"),
            "{err}"
        );
    }

    fn a_record_left_by_another_session_never_asks_for_a_redraw() {
        let tmp = tempfile::TempDir::new().unwrap();
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        let check_in = |name: Option<&str>| {
            apply_team_naming(
                &store,
                &registry,
                name,
                None,
                Some("fleet ops"),
                Some(2),
                "x-aaaa",
            )
        };
        write_registry(
            tmp.path(),
            json!([team_row("valentina", "x-aaaa", 2, "sess-v")]),
        );
        name_team(&store, &registry, "x-aaaa", "valentina").unwrap();
        // Another live session holds the record: the refusal names it and the
        // flag that works, and the theme never lands in that record.
        write_registry(
            tmp.path(),
            json!([
                team_row("gus", "x-aaaa", 2, "sess-g"),
                team_row("valentina", "x-bbbb", 2, "sess-v"),
            ]),
        );
        let err = check_in(None).unwrap_err();
        assert!(
            err.contains("sess-v") && err.contains("--name gus") && !err.contains("redraw"),
            "{err}"
        );
        assert_eq!(theme_for(&store, "x-aaaa"), None);
        // That session is gone: the record is this team's own.
        write_registry(
            tmp.path(),
            json!([team_row("lead-b", "x-aaaa", 2, "sess-b")]),
        );
        check_in(None).unwrap();
        assert_eq!(theme_for(&store, "x-aaaa").as_deref(), Some("fleet ops"));
    }

    fn binder_reclaims_own_name_through_the_rename_door() {
        // The binder session's own earlier name is its own, not a reuse
        // (the exemption name_team already applies). A different holder
        // renaming its team onto that name still refuses.
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(
            tmp.path(),
            json!([
                team_row("valentina", "x-aaaa", 0, "sess-v"),
                team_row("wren", "x-bbbb", 2, "sess-w"),
            ]),
        );
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        name_team(&store, &registry, "x-aaaa", "valentina").unwrap();
        name_team(&store, &registry, "x-bbbb", "wren").unwrap();
        history_append(
            &store,
            NameHistoryEntry::here("esther", "x-aaaa", Some("sess-v".into()), "bound"),
        )
        .unwrap();
        let renamed = rename_team(&store, &registry, "sess-v", "esther", true, false).unwrap();
        let (from, to) = renamed.expect("the binder reclaims its own name");
        assert_eq!(to, "esther", "{from} -> {to}");
        let refused = rename_team(&store, &registry, "sess-w", "esther", true, false).unwrap_err();
        // After the binder's reclaim the name is LIVE again over x-aaaa,
        // so a different holder hits the live-holder refusal, not the
        // never-reuse ledger. Either way the name is untakeable.
        assert!(refused.contains("held by valentina"), "{refused}");
    }

    fn binder_rebinds_own_name_on_checkin() {
        // The binder session rebinds the name it bound while its team's
        // store record is gone (the resumed-lead shape): the ledger row
        // it wrote at the original bind is its own, not a reuse.
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(tmp.path(), json!([team_row("atticus", "fno", 0, "sess-a")]));
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        history_append(
            &store,
            NameHistoryEntry::here("atticus", "fno", Some("sess-a".into()), "bound"),
        )
        .unwrap();
        let shown = name_team(&store, &registry, "fno", "Atticus").unwrap();
        assert_eq!(shown, "Atticus");
        let after = read(&store).unwrap();
        assert!(
            after
                .teams
                .iter()
                .any(|(scope, rec)| scope == "fno" && rec.name == "Atticus"),
            "{:?}",
            after.teams
        );
    }

    fn a_beat_without_a_theme_refuses_and_names_the_flag() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(
            tmp.path(),
            json!([team_row("kestrel", "x-aaaa", 2, "sess-k")]),
        );
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        name_team(&store, &registry, "x-aaaa", "kestrel").unwrap();
        let err =
            apply_team_naming(&store, &registry, None, None, None, Some(2), "x-aaaa").unwrap_err();
        assert!(
            err.contains("every lead names its theme once per scope"),
            "{err}"
        );
        assert!(err.contains("--theme"), "{err}");
    }

    fn an_l1_refuses_a_theme_and_titles_by_project() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(tmp.path(), json!([team_row("folio", "fno", 1, "sess-f")]));
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        name_team(&store, &registry, "fno", "folio").unwrap();
        let err = set_theme(&store, &registry, "fno", "native backlog").unwrap_err();
        assert!(err.contains("takes the project name"), "{err}");
        assert_eq!(title(1, "fno", None), "Head of fno");
        let dump = snapshot(&store).unwrap();
        assert_eq!(dump["teams"]["fno"]["title"], json!("Head of fno"));
    }

    fn titles_fall_back_to_the_scope_and_unknown_levels_keep_the_level_form() {
        assert_eq!(title(0, "fno", None), "Chief of fno");
        assert_eq!(title(0, "fno", Some("ReadyRule")), "Chief of ReadyRule");
        assert_eq!(title(2, "x-aaaa", None), "Lead of x-aaaa");
        assert_eq!(title(7, "fno", Some("native backlog")), "L7 fno");
        assert_eq!(
            legacy_label(2, "x-dddd,x-eeee,x-ffff"),
            "L2 x-dddd,x-eeee,x-ffff"
        );
    }

    fn a_theme_with_a_quote_or_bad_length_refuses() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(
            tmp.path(),
            json!([team_row("kestrel", "x-aaaa", 2, "sess-k")]),
        );
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        name_team(&store, &registry, "x-aaaa", "kestrel").unwrap();
        for bad in ["na\"tive", "na<ti", "x"] {
            let err = set_theme(&store, &registry, "x-aaaa", bad).unwrap_err();
            assert!(err.contains("2-40 characters"), "{err}");
        }
        assert!(set_theme(&store, &registry, "x-aaaa", "o'brien-team").is_ok());
    }

    fn the_theme_is_set_once_per_scope_and_the_same_theme_is_a_noop() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(
            tmp.path(),
            json!([team_row("kestrel", "x-aaaa", 2, "sess-k")]),
        );
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        name_team(&store, &registry, "x-aaaa", "kestrel").unwrap();
        set_theme(&store, &registry, "x-aaaa", "native backlog").unwrap();
        assert_eq!(
            set_theme(&store, &registry, "x-aaaa", "native backlog").unwrap(),
            "Lead of native backlog"
        );
        let err = set_theme(&store, &registry, "x-aaaa", "other theme").unwrap_err();
        assert!(err.contains("native backlog"), "{err}");
        assert!(err.contains("set once per scope"), "{err}");
    }

    fn a_rescope_carries_the_theme_and_title_and_the_next_beat_needs_no_new_one() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(
            tmp.path(),
            json!([team_row("kestrel", "x-aaaa", 2, "sess-k")]),
        );
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        name_team(&store, &registry, "x-aaaa", "kestrel").unwrap();
        set_theme(&store, &registry, "x-aaaa", "native backlog").unwrap();
        // AC1-HP: the clock stamped on the old arm, the re-scope, and the
        // next stamp on the new arm: the carried start and term survive.
        let mk = |scope: &str, created: &str, term: Option<&str>| LeadManifest {
            scope: scope.to_string(),
            created_at: Some(created.to_string()),
            harness_session_id: Some("sess-k".to_string()),
            term: term.map(str::to_string),
            ..Default::default()
        };
        let (t0, t1, t2) = (
            "2026-09-20T12:00:00Z",
            "2026-09-29T21:00:00Z",
            "2026-09-29T22:00:00Z",
        );
        stamp_lead(&store, &mk("x-aaaa", t0, Some("span:200h")), None).unwrap();
        // The told-to re-scope: the same holder now holds a scope grown
        // by one epic. The theme and title it titled stay.
        write_registry(
            tmp.path(),
            json!([team_row("kestrel", "x-aaaa,x-bbbb", 2, "sess-k")]),
        );
        keep_from(&store, &registry, "x-aaaa", "x-aaaa,x-bbbb").unwrap();
        let dump = snapshot(&store).unwrap();
        let rec = &dump["teams"]["x-aaaa,x-bbbb"];
        assert_eq!(rec["theme"], json!("native backlog"));
        assert_eq!(rec["title"], json!("Lead of native backlog"));
        // The next arm on the new scope folds the carried clock in.
        stamp_lead(&store, &mk("x-aaaa,x-bbbb", t1, None), None).unwrap();
        let view = lead_view_in(&store, &mk("x-aaaa,x-bbbb", t1, None));
        assert_eq!(view.created_at.as_deref(), Some(t0));
        assert_eq!(view.term.as_deref(), Some("span:200h"));
        // AC4-EDGE: a same-scope re-arm (a newer manifest, same scope)
        // starts fresh; the carried clock does not apply.
        let view = lead_view_in(&store, &mk("x-aaaa,x-bbbb", t2, None));
        assert_eq!(view.created_at.as_deref(), Some(t2));
        assert_eq!(view.term, None);
        // The carried theme satisfies the once-per-team check: the next
        // beat needs no new theme.
        apply_team_naming(
            &store,
            &registry,
            None,
            None,
            None,
            Some(2),
            "x-aaaa,x-bbbb",
        )
        .unwrap();
        // A level change rebuilds the title: the themed L2 lead landing
        // on an L0 Chief row reads Chief of the same theme.
        write_registry(
            tmp.path(),
            json!([team_row("kestrel", "x-cccc", 0, "sess-k")]),
        );
        keep_from(&store, &registry, "x-aaaa,x-bbbb", "x-cccc").unwrap();
        let dump = snapshot(&store).unwrap();
        assert_eq!(dump["teams"]["x-cccc"]["theme"], json!("native backlog"));
        assert_eq!(
            dump["teams"]["x-cccc"]["title"],
            json!("Chief of native backlog")
        );
        // A re-scope that lands on an L1 row drops the theme: a Head
        // takes no theme, and its title recomputes from the project.
        write_registry(tmp.path(), json!([team_row("kestrel", "fno", 1, "sess-k")]));
        keep_from(&store, &registry, "x-cccc", "fno").unwrap();
        let dump = snapshot(&store).unwrap();
        assert!(dump["teams"]["fno"].get("theme").is_none());
        assert_eq!(dump["teams"]["fno"]["title"], json!("Head of fno"));
    }
    fn an_org_promote_rescope_carries_the_record_and_the_carry_names_an_unnamed_team() {
        let tmp = tempfile::TempDir::new().unwrap();
        let store = store_path(tmp.path());
        // The record at the old scope moves to the landing scope, bound
        // to the holder session the caller just committed.
        let seed = |store: &Path| {
            std::fs::write(
                store,
                serde_json::to_string(&json!({
                    "version": 1,
                    "teams": {"x-aaaa": {
                        "name": "kestrel", "generation": 2,
                        "holder_session": "sess-k",
                        "nodes": [], "updated_at": "2026-09-23T20:00:00Z",
                        "theme": "native backlog"}},
                }))
                .unwrap(),
            )
            .unwrap();
        };
        seed(&store);
        assert!(carry_rescope(&store, "x-aaaa", "x-bbbb", "sess-k", 2).unwrap());
        let dump = snapshot(&store).unwrap();
        assert!(dump["teams"].get("x-aaaa").is_none());
        assert_eq!(dump["teams"]["x-bbbb"]["name"], json!("kestrel"));
        assert_eq!(dump["teams"]["x-bbbb"]["holder_session"], json!("sess-k"));
        assert_eq!(dump["teams"]["x-bbbb"]["generation"], json!(2));
        assert_eq!(dump["teams"]["x-bbbb"]["theme"], json!("native backlog"));
        assert_eq!(
            dump["teams"]["x-bbbb"]["title"],
            json!("Lead of native backlog")
        );
        // A record bound to another session refuses and stays put.
        seed(&store);
        assert!(carry_rescope(&store, "x-aaaa", "x-bbbb", "sess-other", 2).is_err());
        assert!(snapshot(&store).unwrap()["teams"].get("x-aaaa").is_some());
        // A first role (no record at the vacated scope) carries nothing,
        // and a same-scope re-grant moves nothing.
        assert!(!carry_rescope(&store, "x-zzzz", "x-cccc", "sess-z", 2).unwrap());
        assert!(!carry_rescope(&store, "x-bbbb", "x-bbbb", "sess-k", 2).unwrap());
        // The scope already has a record, so the holder-name carry is a
        // no-op; a colliding name over an unnamed scope refuses naming
        // the team that holds it.
        assert_eq!(
            carry_holder_name(&store, "sess-k", 2, "x-aaaa", "kestrel").unwrap(),
            None
        );
        let err = carry_holder_name(&store, "sess-b", 2, "x-bbbb", "kestrel").unwrap_err();
        assert!(err.contains("kestrel"), "{err}");
        // A fresh role with a people-shaped row name names the team from
        // the row; a hex-shaped name and a sessionless carry stay unnamed.
        assert_eq!(
            carry_holder_name(&store, "sess-d", 1, "x-dddd", "harriet").unwrap(),
            Some("harriet".to_string())
        );
        let dump = snapshot(&store).unwrap();
        assert_eq!(dump["teams"]["x-dddd"]["name"], json!("harriet"));
        assert_eq!(dump["teams"]["x-dddd"]["generation"], json!(1));
        assert_eq!(dump["teams"]["x-dddd"]["holder_session"], json!("sess-d"));
        assert_eq!(
            carry_holder_name(&store, "sess-e", 1, "x-eeee", "t-x-9g").unwrap(),
            None
        );
        assert_eq!(
            carry_holder_name(&store, "", 1, "x-ffff", "marlow").unwrap(),
            None
        );
        assert_eq!(
            carry_holder_name(&store, "sess-f", 1, "x-ffff", "Redraw").unwrap(),
            None
        );
        assert!(snapshot(&store).unwrap()["teams"].get("x-eeee").is_none());
        assert!(snapshot(&store).unwrap()["teams"].get("x-ffff").is_none());
    }
    fn a_resumed_lead_rebinds_the_name_its_own_session_held() {
        let tmp = tempfile::TempDir::new().unwrap();
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        write_registry(tmp.path(), json!([team_row("hazel", "fno", 1, "sess-h")]));
        name_team(&store, &registry, "fno", "hazel").unwrap();
        // The resume drops the store record; the ledger and row stay.
        std::fs::remove_file(&store).unwrap();
        assert_eq!(
            name_team(&store, &registry, "fno", "hazel").unwrap(),
            "hazel"
        );
        // A different session still cannot take the retired name.
        write_registry(
            tmp.path(),
            json!([team_row("lead-b", "x-bbbb", 1, "sess-b")]),
        );
        let err = name_team(&store, &registry, "x-bbbb", "hazel").unwrap_err();
        assert!(err.contains("retired"), "{err}");
    }
    fn a_dead_ledger_degrades_the_naming_judge_to_the_mirror() {
        let tmp = tempfile::TempDir::new().unwrap();
        let store = store_path(tmp.path());
        write_registry(tmp.path(), json!([team_row("gus", "x-aaaa", 2, "sess-g")]));
        crate::name_ledger::route_to_primary(None);
        crate::team_names::history_append(
            &store,
            NameHistoryEntry::here("odile", "x-aaaa", Some("sess-old".into()), "bound"),
        )
        .unwrap();
        crate::name_ledger::route_to_primary(Some(crate::store_remote::test_primary::dead()));
        // A name the mirror holds is still retired on the mirror's word
        // alone; a fresh name binds without the primary.
        let err = carry_holder_name(&store, "sess-g", 2, "x-aaaa", "odile").unwrap_err();
        assert!(err.contains("retired"), "{err}");
        assert_eq!(
            carry_holder_name(&store, "sess-g", 2, "x-aaaa", "briar").unwrap(),
            Some("briar".to_string())
        );
        crate::name_ledger::route_to_primary(None);
    }

    an_org_promote_rescope_carries_the_record_and_the_carry_names_an_unnamed_team();
    a_resumed_lead_rebinds_the_name_its_own_session_held();
    a_refused_checkin_binds_nothing();
    a_record_left_by_another_session_never_asks_for_a_redraw();
    binder_reclaims_own_name_through_the_rename_door();
    binder_rebinds_own_name_on_checkin();
    an_unnamed_live_team_cannot_complete_checkin();
    a_person_named_holder_checks_in_with_no_rename();
    a_rebooted_lead_measured_alive_still_holds_its_team();
    a_successor_checkin_keeps_the_label_and_the_record_mirrors_it();
    a_duplicate_live_name_refuses_naming_and_names_the_holder();
    naming_an_already_named_team_refuses();
    combining_the_two_naming_flags_refuses();
    the_team_line_leads_and_the_unnamed_line_teaches_the_flag();
    a_themed_l2_checkin_records_theme_and_title();
    a_beat_without_a_theme_refuses_and_names_the_flag();
    an_l1_refuses_a_theme_and_titles_by_project();
    titles_fall_back_to_the_scope_and_unknown_levels_keep_the_level_form();
    a_theme_with_a_quote_or_bad_length_refuses();
    the_theme_is_set_once_per_scope_and_the_same_theme_is_a_noop();
    a_rescope_carries_the_theme_and_title_and_the_next_beat_needs_no_new_one();
    a_dead_ledger_degrades_the_naming_judge_to_the_mirror();
}
use super::*;
use serde_json::json;
use std::path::PathBuf;

fn store_path(tmp: &Path) -> PathBuf {
    tmp.join("team_names.json")
}

fn registry_path(tmp: &Path) -> PathBuf {
    tmp.join("registry.json")
}

/// One live team over `scope` held by `name` with `session`. The row
/// shape mirrors territory.rs's registry_fixture.
fn write_registry(tmp: &Path, rows: serde_json::Value) {
    let doc = json!({
        "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
        "agents": rows,
    });
    crate::registry_store::seed_raw(&registry_path(tmp), doc.to_string());
}

fn team_row(name: &str, scope: &str, level: u8, session: &str) -> serde_json::Value {
    json!({
        "name": name, "status": "live", "role_scope": scope,
        "role_level": level, "cwd": "/repo", "harness": "claude",
        "harness_session_id": session,
        "created_at": "2026-09-23T20:00:00Z",
    })
}

#[test]
fn carry_succession_bumps_generation_pends_the_predecessor_and_unbinds_twice() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_registry(
        tmp.path(),
        json!([team_row("lead-a", "x-aaaa", 2, "sess-a")]),
    );
    name_team(
        &store_path(tmp.path()),
        &registry_path(tmp.path()),
        "x-aaaa",
        "barnaby",
    )
    .unwrap();
    // The predecessor's lead clock: the successor must not read it.
    stamp_lead(
        &store_path(tmp.path()),
        &LeadManifest {
            scope: "x-aaaa".into(),
            created_at: Some("2026-09-20T12:00:00Z".into()),
            harness_session_id: Some("sess-a".into()),
            term: Some("span:200h".into()),
            ..Default::default()
        },
        None,
    )
    .unwrap();
    assert!(carry_succession(&store_path(tmp.path()), "x-aaaa", None).is_err());
    let before = snapshot(&store_path(tmp.path())).unwrap();
    assert_eq!(before["teams"]["x-aaaa"]["generation"], json!(1));
    assert_eq!(before["teams"]["x-aaaa"]["holder_session"], json!("sess-a"));
    // A marked carry pends the succession for the reap sweep's revert.
    carry_succession(
        &store_path(tmp.path()),
        "x-aaaa",
        Some(PendingSuccession {
            successor_name: "Avery".into(),
            successor_session: None,
            predecessor_name: "lead-a".into(),
            predecessor_session: Some("sess-a".into()),
            ts: now_stamp(),
        }),
    )
    .unwrap();
    // A second succession before the successor checks in reads generation 3.
    let dump = snapshot(&store_path(tmp.path())).unwrap();
    assert_eq!(dump["teams"]["x-aaaa"]["generation"], json!(2));
    assert_eq!(dump["teams"]["x-aaaa"]["holder_session"], json!(null));
    let pending = &dump["teams"]["x-aaaa"]["pending_succession"];
    assert_eq!(pending["successor_name"], json!("Avery"));
    assert_eq!(pending["predecessor_name"], json!("lead-a"));
    assert_eq!(pending["predecessor_session"], json!("sess-a"));
    assert!(pending["ts"].is_string());
    // AC3-EDGE: a successor is a new session. The carried clock keys on the
    // predecessor's session, so the successor's manifest reads from its own
    // arm; the predecessor's term is not read.
    let successor_manifest = LeadManifest {
        scope: "x-aaaa".into(),
        created_at: Some("2026-09-29T23:00:00Z".into()),
        harness_session_id: Some("sess-successor".into()),
        ..Default::default()
    };
    let view = lead_view_in(&store_path(tmp.path()), &successor_manifest);
    assert_eq!(
        view.created_at.as_deref(),
        Some("2026-09-29T23:00:00Z"),
        "a successor starts from its own manifest"
    );
    assert_eq!(view.term, None);
}

#[test]
fn a_missing_or_malformed_store_leaves_the_display_on_the_registry() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_registry(tmp.path(), json!([team_row("lead-a", "fno", 1, "sess-a")]));
    let names = live_names(&registry_path(tmp.path())).unwrap();
    assert_eq!(names.get("fno").map(String::as_str), Some("lead-a"));
    std::fs::write(store_path(tmp.path()), "{not json").unwrap();
    let names = live_names(&registry_path(tmp.path())).unwrap();
    assert_eq!(names.get("fno").map(String::as_str), Some("lead-a"));
    // The store read itself still refuses: the naming ceremony and the
    // bookkeeping keep the fail-closed contract.
    assert!(read(&store_path(tmp.path())).is_err());
    let tmp2 = tempfile::TempDir::new().unwrap();
    assert!(live_names(&registry_path(tmp2.path())).unwrap().is_empty());
}
#[test]
fn one_name_per_session_registry_wins() {
    fn the_display_reads_the_label_not_the_record() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(
            tmp.path(),
            json!([team_row("aubin", "x-aaaa", 2, "sess-a")]),
        );
        std::fs::write(
            store_path(tmp.path()),
            serde_json::to_string(&json!({
                "version": 1,
                "teams": {"x-aaaa": {
                    "name": "Zenobia", "generation": 1,
                    "holder_session": "sess-a", "nodes": [],
                    "updated_at": "2026-09-23T20:00:00Z"}},
            }))
            .unwrap(),
        )
        .unwrap();
        let names = live_names(&registry_path(tmp.path())).unwrap();
        assert_eq!(names.get("x-aaaa").map(String::as_str), Some("aubin"));
    }

    fn a_redraw_on_a_named_team_refuses_without_burning_a_draw() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(
            tmp.path(),
            json!([team_row("kestrel", "x-aaaa", 2, "sess-k")]),
        );
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        name_team(&store, &registry, "x-aaaa", "kestrel").unwrap();
        let before = history_names(&store).unwrap();
        let err = name_team(&store, &registry, "x-aaaa", "redraw").unwrap_err();
        assert!(err.contains("already named"), "{err}");
        assert_eq!(history_names(&store).unwrap(), before, "no name burned");
    }

    fn a_redraw_rename_takes_the_machines_draw_for_a_team_holder() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(
            tmp.path(),
            json!([team_row("t-1ab9-w1", "x-aaaa", 2, "sess-a")]),
        );
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        name_team(&store, &registry, "x-aaaa", "kestrel").unwrap();
        assert_eq!(
            draw_for_holder(&store, &registry, "sess-none").unwrap(),
            None
        );
        let drawn = draw_for_holder(&store, &registry, "sess-a")
            .unwrap()
            .expect("a team holder draws");
        assert!(valid_person_name(&drawn), "{drawn}");
        let (_, to) = rename_team(&store, &registry, "sess-a", &drawn, true, true)
            .unwrap()
            .expect("the holder's team renames onto its draw");
        assert_eq!(to, display(&drawn, 1));
    }

    fn a_refused_theme_leaves_no_freshly_bound_name() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(
            tmp.path(),
            json!([team_row("lead-a", "x-aaaa", 2, "sess-a")]),
        );
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        let before = history_names(&store).unwrap();
        let err = apply_team_naming(
            &store,
            &registry,
            Some("barnaby"),
            None,
            Some("bad!theme"),
            Some(2),
            "x-aaaa",
        )
        .unwrap_err();
        assert!(err.contains("a theme is 2-40"), "{err}");
        assert!(read(&store).unwrap().teams.get("x-aaaa").is_none());
        let rows = crate::state::load_registry(&registry).unwrap();
        assert_eq!(rows.entries[0].name, "lead-a");
        assert_eq!(history_names(&store).unwrap(), before);
    }

    fn the_record_mirrors_the_label_and_the_ceremony_stays_reachable() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_registry(
            tmp.path(),
            json!([team_row("t-1ab9-w1", "x-aaaa", 2, "sess-a")]),
        );
        let store = store_path(tmp.path());
        let registry = registry_path(tmp.path());
        std::fs::write(
            store_path(tmp.path()),
            serde_json::to_string(&json!({
                "version": 1,
                "teams": {"x-aaaa": {
                    "name": "Zenobia", "generation": 1,
                    "holder_session": "sess-a", "nodes": [],
                    "updated_at": "2026-09-23T20:00:00Z"}},
            }))
            .unwrap(),
        )
        .unwrap();
        ensure_named_team(&store, &registry, "x-aaaa").unwrap();
        let dump = snapshot(&store).unwrap();
        assert_eq!(dump["teams"]["x-aaaa"]["name"], json!("t-1ab9-w1"));
        apply_team_naming(
            &store,
            &registry,
            Some("barnaby"),
            None,
            None,
            None,
            "x-aaaa",
        )
        .unwrap();
        let dump = snapshot(&store).unwrap();
        assert_eq!(dump["teams"]["x-aaaa"]["name"], json!("barnaby"));
        let rows = crate::state::load_registry(&registry).unwrap();
        assert_eq!(rows.entries[0].name, "barnaby");
    }

    the_display_reads_the_label_not_the_record();
    a_redraw_on_a_named_team_refuses_without_burning_a_draw();
    a_redraw_rename_takes_the_machines_draw_for_a_team_holder();
    a_refused_theme_leaves_no_freshly_bound_name();
    the_record_mirrors_the_label_and_the_ceremony_stays_reachable();
}
