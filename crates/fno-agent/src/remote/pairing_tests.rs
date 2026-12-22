use super::super::grant::{decide, GrantRefusal, Place, Target};
use super::*;

fn home() -> (tempfile::TempDir, AgentsHome) {
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path().join("agents"));
    (dir, home)
}

fn door(host: &str) -> Endpoint<'_> {
    Endpoint {
        host,
        port: 1,
        gateway: None,
    }
}

fn gateway(capabilities: &[Capability], scopes: &[&str]) -> Endpoint<'static> {
    let grant = Grant {
        capabilities: capabilities.to_vec(),
        scopes: scopes.iter().map(|s| s.parse().unwrap()).collect(),
    };
    Endpoint {
        host: "h",
        port: 443,
        gateway: Some(("/gateway", grant)),
    }
}

fn rows(home: &AgentsHome) -> Vec<Entry> {
    let text = std::fs::read_to_string(home.remote_audit_jsonl()).unwrap();
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

// AC3 + AC4: a pairing lands in a 0600 store that keeps only the
// secret's hash; a used, expired or revoked pairing is refused with its
// reason; a loose store file is refused outright. The end-to-end leg
// is tests/remote_door.rs.
#[test]
fn used_expired_and_revoked_pairings_are_refused() {
    let (_dir, home) = home();
    let gen = super::super::channel::generate_keypair;
    let offer = parse_offer(&new_offer(&home, door("h"), 600, 1_000).unwrap().url).unwrap();
    let (a, b, c) = (gen().unwrap(), gen().unwrap(), gen().unwrap());
    let run = |k: &Keypair, claim: &[u8], now| {
        with_store(&home, |s| authorize(s, &k.public, claim, now)).unwrap()
    };
    assert!(run(&a, &offer.claim("a"), 1_100).is_ok());
    assert!(paths::is_file_mode_0600(&home.remote_devices_json()));
    assert!(paths::is_file_mode_0600(&home.remote_daemon_key()));
    assert!(paths::is_dir_mode_0700(&home.remote_dir()));
    let on_disk = std::fs::read_to_string(home.remote_devices_json()).unwrap();
    assert!(!on_disk.contains(&URL_SAFE_NO_PAD.encode(offer.secret)));
    assert_eq!(
        run(&b, &offer.claim("b"), 1_100),
        Err(Refusal::OfferUsed {
            device: device_id(&b.public)
        })
    );
    let late = parse_offer(&new_offer(&home, door("h"), 600, 2_000).unwrap().url).unwrap();
    assert_eq!(
        run(&c, &late.claim("c"), 2_600),
        Err(Refusal::OfferExpired {
            device: device_id(&c.public)
        })
    );
    assert_eq!(
        run(&c, b"", 2_600),
        Err(Refusal::UnknownDevice {
            device: device_id(&c.public)
        })
    );
    assert!(revoke(&home, &device_id(&a.public), 3_000).unwrap());
    assert_eq!(
        run(&a, b"", 3_100),
        Err(Refusal::Revoked {
            device: device_id(&a.public)
        })
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let loose = std::fs::Permissions::from_mode(0o644);
        std::fs::set_permissions(home.remote_devices_json(), loose).unwrap();
        assert!(matches!(
            with_store(&home, |_| ()),
            Err(PairError::LooseFile(_))
        ));
    }
}

// A store the door wrote loads with no capability and is not rewritten by
// the read. The same key gains a grant only from a live gateway offer, and
// a spent one leaves it alone.
#[test]
fn a_door_paired_device_gains_the_gateway_only_by_pairing_again() {
    let (_dir, home) = home();
    let phone = super::super::channel::generate_keypair().unwrap();
    let id = device_id(&phone.public);
    ensure_dir(&home).unwrap();
    let legacy = format!(
        r#"{{"devices":[{{"id":"{id}","name":"phone","public_key":"{}","paired_at":5}}],"offers":[]}}"#,
        STANDARD.encode(phone.public)
    );
    write_private(&home.remote_devices_json(), legacy.as_bytes()).unwrap();

    let old = with_store(&home, |s| s.devices.first().cloned())
        .unwrap()
        .unwrap();
    assert!(old.capabilities.is_empty());
    assert_eq!(old.scopes, [Scope::All]);
    assert_eq!(old.transport, Transport::Door);
    assert_eq!(old.last_seen_at, None);
    let on_disk = std::fs::read_to_string(home.remote_devices_json()).unwrap();
    assert_eq!(on_disk, legacy);
    assert_eq!(
        decide(
            &old,
            Capability::Observe,
            &Target::MuxSession("main".into())
        ),
        Err(GrantRefusal::Lacks(Capability::Observe))
    );

    let at = gateway(&[Capability::Observe], &["project:fno"]);
    let ticket = new_offer(&home, at, 600, now_unix()).unwrap();
    let offer = parse_offer(&ticket.url).unwrap();
    assert_eq!((offer.port, offer.path.as_str()), (443, "/gateway"));
    let claim = offer.claim("ignored");
    prepare(&home, &phone.public, &claim).unwrap();
    assert!(record_code(&home, &ticket.offer, &id, 0, "123456").unwrap());
    assert!(confirm(&home, &ticket.offer, &id, "123456").unwrap());
    let paired = admit(&home, Transport::Gateway, &phone.public, &claim).unwrap();
    assert_eq!(paired.capabilities, [Capability::Observe]);
    assert_eq!(paired.scopes, [Scope::Project("fno".into())]);
    assert_eq!(paired.transport, Transport::Gateway);
    assert_eq!((paired.name.as_str(), paired.paired_at), ("phone", 5));
    // The spent claim still opens a session, with the grant unchanged.
    assert_eq!(
        admit(&home, Transport::Gateway, &phone.public, &claim),
        Ok(paired)
    );

    assert!(revoke(&home, &id, now_unix()).unwrap());
    assert!(live_device(&home, &id, now_unix()).is_none());
    assert!(admit(&home, Transport::Gateway, &phone.public, b"").is_err());
    let trail = rows(&home);
    let acts: Vec<_> = trail
        .iter()
        .map(|r| (r.action.as_str(), r.result))
        .collect();
    use audit::Outcome::{Ok as Done, Refused};
    assert_eq!(
        acts,
        [
            ("offer", Done),
            ("pair", Done),
            ("revoke", Done),
            ("handshake", Refused)
        ]
    );
    assert!(paths::is_file_mode_0600(&home.remote_audit_jsonl()));
}

// A scope covers what it names and nothing beside it: a chat with no
// registry row, a mux session under a project scope and every machine-wide
// read are outside.
#[test]
fn a_scope_covers_only_what_it_names() {
    let chat = |place| Target::Chat {
        key: "claude/x".into(),
        place,
    };
    let here = chat(Some(Place {
        project_root: "/code/fno".into(),
        project_id: Some("fno".into()),
        folder: "/code/fno/crates".into(),
        session: Some("main".into()),
    }));
    let main = Target::MuxSession("main".into());
    let fleet = Target::Machine("the fleet");
    let cases: [(&str, [bool; 4]); 8] = [
        // here, main, an unplaced chat, the fleet
        ("*", [true, true, true, true]),
        ("project:fno", [true, false, false, false]),
        ("project:/code/fno", [true, false, false, false]),
        ("project:other", [false, false, false, false]),
        ("folder:/code/fno", [true, false, false, false]),
        ("folder:/code/fn", [false, false, false, false]),
        ("session:main", [true, true, false, false]),
        ("session:work", [false, false, false, false]),
    ];
    for (scope, want) in cases {
        let device = Device {
            id: "d".into(),
            name: "d".into(),
            public_key: String::new(),
            capabilities: vec![Capability::Observe],
            scopes: vec![scope.parse().unwrap()],
            transport: Transport::Gateway,
            confirmed: false,
            paired_at: 0,
            last_seen_at: None,
            revoked_at: None,
        };
        let got = [&here, &main, &chat(None), &fleet]
            .map(|t| decide(&device, Capability::Observe, t).is_ok());
        assert_eq!(got, want, "{scope}");
    }
    for bad in ["", "fno", "project:", "folder:rel/path", "host:x"] {
        assert!(bad.parse::<Scope>().is_err(), "{bad:?}");
    }
}

#[test]
fn pairing_door_refuses_gateway_offer_without_consuming_it() {
    let (_dir, home) = home();
    let key = super::super::channel::generate_keypair().unwrap();
    let now = now_unix();
    let ticket = new_offer(&home, gateway(&[Capability::Observe], &["*"]), 600, now).unwrap();
    let offer = parse_offer(&ticket.url).unwrap();
    assert!(admit(&home, Transport::Door, &key.public, &offer.claim("phone")).is_err());
    with_store(&home, |store| {
        assert!(store.devices.is_empty());
        assert!(store.offers.first().unwrap().used_at.is_none());
    })
    .unwrap();
    assert!(rows(&home)
        .iter()
        .any(|row| row.result == audit::Outcome::Refused));
}

#[test]
fn pairing_legacy_grant_is_limited_to_observe() {
    let (_dir, home) = home();
    let key = super::super::channel::generate_keypair().unwrap();
    let now = now_unix();
    let ticket = new_offer(
        &home,
        gateway(&[Capability::Observe, Capability::Terminal], &["*"]),
        600,
        now,
    )
    .unwrap();
    let offer = parse_offer(&ticket.url).unwrap();
    with_store(&home, |store| {
        authorize(store, &key.public, &offer.claim("phone"), now)
    })
    .unwrap()
    .unwrap();
    let admitted = admit(&home, Transport::Gateway, &key.public, b"").unwrap();
    assert_eq!(admitted.capabilities, vec![Capability::Observe]);
    assert_eq!(
        live_device(&home, &admitted.id, now).unwrap().capabilities,
        vec![Capability::Observe]
    );
}

#[test]
fn pairing_pending_requires_matching_owner_confirmation() {
    let (_dir, home) = home();
    let key = super::super::channel::generate_keypair().unwrap();
    let ticket = new_offer(
        &home,
        gateway(&[Capability::Observe, Capability::Terminal], &["*"]),
        600,
        now_unix(),
    )
    .unwrap();
    let offer = parse_offer(&ticket.url).unwrap();
    let id = device_id(&key.public);
    assert!(matches!(
        prepare(&home, &key.public, &offer.claim("phone")).unwrap(),
        Admission::Pending { attempt: 0, .. }
    ));
    assert!(live_device(&home, &id, now_unix()).is_none());
    assert!(record_code(&home, &ticket.offer, &id, 0, "123456").unwrap());
    assert!(!confirm(&home, &ticket.offer, &id, "000000").unwrap());
    assert!(confirm(&home, &ticket.offer, &id, "123456").unwrap());
    let dev = live_device(&home, &id, now_unix()).unwrap();
    assert_eq!(
        dev.capabilities,
        vec![Capability::Observe, Capability::Terminal]
    );
}

#[test]
fn pairing_owner_refusal_leaves_no_device() {
    let (_dir, home) = home();
    let key = super::super::channel::generate_keypair().unwrap();
    let ticket = new_offer(
        &home,
        gateway(&[Capability::Observe], &["*"]),
        600,
        now_unix(),
    )
    .unwrap();
    let offer = parse_offer(&ticket.url).unwrap();
    prepare(&home, &key.public, &offer.claim("phone")).unwrap();
    assert!(refuse(&home, &ticket.offer).unwrap());
    assert!(!refuse(&home, &ticket.offer).unwrap());
    assert!(live_device(&home, &device_id(&key.public), now_unix()).is_none());
}

#[test]
fn pairing_first_key_holds_offer_and_third_reconnect_closes_it() {
    let (_dir, home) = home();
    let key = super::super::channel::generate_keypair().unwrap();
    let other = super::super::channel::generate_keypair().unwrap();
    let ticket = new_offer(
        &home,
        gateway(&[Capability::Observe], &["*"]),
        600,
        now_unix(),
    )
    .unwrap();
    let offer = parse_offer(&ticket.url).unwrap();
    let claim = offer.claim("phone");
    prepare(&home, &key.public, &claim).unwrap();
    assert!(prepare(&home, &other.public, &claim).is_err());
    for attempt in 1..3 {
        assert!(
            matches!(prepare(&home, &key.public, &claim).unwrap(), Admission::Pending { attempt: actual, .. } if actual == attempt)
        );
    }
    assert!(prepare(&home, &key.public, &claim).is_err());
    assert!(!record_code(&home, &ticket.offer, &device_id(&key.public), 2, "123456").unwrap());
}

#[test]
fn pairing_wider_grant_waits_for_owner() {
    let (_dir, home) = home();
    let key = super::super::channel::generate_keypair().unwrap();
    let id = device_id(&key.public);
    for capabilities in [
        vec![Capability::Observe],
        vec![Capability::Observe, Capability::Terminal],
    ] {
        let ticket = new_offer(&home, gateway(&capabilities, &["*"]), 600, now_unix()).unwrap();
        let offer = parse_offer(&ticket.url).unwrap();
        prepare(&home, &key.public, &offer.claim("phone")).unwrap();
        if capabilities.len() > 1 {
            assert_eq!(
                live_device(&home, &id, now_unix()).unwrap().capabilities,
                vec![Capability::Observe]
            );
        }
        assert!(record_code(&home, &ticket.offer, &id, 0, "123456").unwrap());
        assert!(confirm(&home, &ticket.offer, &id, "123456").unwrap());
        assert_eq!(
            live_device(&home, &id, now_unix()).unwrap().capabilities,
            capabilities
        );
    }
}

#[test]
fn pairing_expiry_cannot_confirm_or_write_device() {
    let (_dir, home) = home();
    let key = super::super::channel::generate_keypair().unwrap();
    let ticket = new_offer(
        &home,
        gateway(&[Capability::Observe], &["*"]),
        600,
        now_unix(),
    )
    .unwrap();
    let offer = parse_offer(&ticket.url).unwrap();
    let id = device_id(&key.public);
    prepare(&home, &key.public, &offer.claim("phone")).unwrap();
    record_code(&home, &ticket.offer, &id, 0, "123456").unwrap();
    with_store(&home, |s| s.offers.first_mut().unwrap().expires_at = 0).unwrap();
    assert!(!confirm(&home, &ticket.offer, &id, "123456").unwrap());
    assert!(live_device(&home, &id, now_unix()).is_none());
}
