use super::*;

fn home() -> (tempfile::TempDir, AgentsHome) {
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path().join("agents"));
    (dir, home)
}

// AC3 + AC4: a pairing lands in a 0600 store that keeps only the
// secret's hash; a used, expired or revoked pairing is refused with its
// reason; a loose store file is refused outright. The end-to-end leg
// is tests/remote_door.rs.
#[test]
fn used_expired_and_revoked_pairings_are_refused() {
    let (_dir, home) = home();
    let gen = super::super::channel::generate_keypair;
    let offer = parse_offer(&new_offer(&home, "h", 1, 600, 1_000).unwrap().url).unwrap();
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
    let late = parse_offer(&new_offer(&home, "h", 1, 600, 2_000).unwrap().url).unwrap();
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
