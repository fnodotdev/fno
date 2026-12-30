use super::*;

#[test]
fn a_machine_key_is_made_once_owner_only_and_a_different_key_for_a_pinned_host_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let path = key_path(dir.path());
    let first = MachineKey::load_or_create(&path).unwrap();
    let again = MachineKey::load_or_create(&path).unwrap();
    assert_eq!(first.public_key(), again.public_key());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let pins = pins_path(dir.path());
    let bytes = b"row bytes";
    let signed = |key: &MachineKey| (key.public_key(), key.sign(bytes));
    let (pk, sig) = signed(&first);
    assert_eq!(
        check(&pins, "imac", Some((&pk, &sig)), bytes),
        Ok(Trust::FirstUse)
    );
    assert_eq!(
        check(&pins, "imac", Some((&pk, &sig)), bytes),
        Ok(Trust::Pinned)
    );
    // Edited bytes after signing never verify.
    let untrusted = |r| matches!(r, Err(Refusal::Untrusted(_)));
    assert!(untrusted(check(
        &pins,
        "imac",
        Some((&pk, &sig)),
        b"edited"
    )));
    // A pinned host's unsigned row refuses; an unpinned host's passes.
    assert!(untrusted(check(&pins, "imac", None, bytes)));
    assert_eq!(check(&pins, "linux1", None, bytes), Ok(Trust::Unsigned));

    // A rotated key refuses, naming the host and both fingerprints,
    // until the user re-pins.
    let rotated = MachineKey::rotate(&path).unwrap();
    let (pk2, sig2) = signed(&rotated);
    let Err(Refusal::Untrusted(error)) = check(&pins, "imac", Some((&pk2, &sig2)), bytes) else {
        panic!("a rotated key must refuse");
    };
    assert!(
        error.contains("imac")
            && error.contains(&fingerprint(&pk))
            && error.contains(&fingerprint(&pk2)),
        "{error}"
    );
    pin(&pins, "imac", &pk2).unwrap();
    assert_eq!(
        check(&pins, "imac", Some((&pk2, &sig2)), bytes),
        Ok(Trust::Pinned)
    );
    // An unreadable pin file is this machine's fault: the row waits.
    std::fs::write(&pins, "not json").unwrap();
    assert!(matches!(
        check(&pins, "imac", Some((&pk2, &sig2)), bytes),
        Err(Refusal::Store(_))
    ));

    // The store token verifies against the key that minted it.
    let token = mint_token(&rotated, "imac", 1);
    let (input, sig) = token.rsplit_once('.').unwrap();
    assert!(verify(&pk2, input.as_bytes(), sig));
}

#[test]
fn a_user_certificate_installs_only_for_this_machine_key_and_proves_the_user() {
    use crate::claims::EnvVarGuard;
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let _home = EnvVarGuard::set(crate::paths::HOME_ENV, dir.path().to_str().unwrap());
    let user_key = MachineKey::load_or_create(&dir.path().join("user.pk8")).unwrap();
    let own_key = own().unwrap().public_key();
    let other = MachineKey::load_or_create(&dir.path().join("other.pk8")).unwrap();
    let argv = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();

    // A certificate for another machine key refuses, naming both keys,
    // and writes nothing.
    let foreign = mint_cert(&user_key, "jason", &other.public_key(), 1);
    assert_eq!(run(&argv(&["cert", foreign.as_str()])), 1);
    assert!(!cert_path(dir.path()).exists());
    let error = install_cert(&cert_path(dir.path()), &foreign, &own_key).unwrap_err();
    assert!(
        error.contains(&fingerprint(&other.public_key())) && error.contains(&fingerprint(&own_key)),
        "{error}"
    );
    // A whole payload with one field edited keeps every key, so only the
    // signature check can refuse it.
    let (payload, sig) = foreign.split_once('.').unwrap();
    let text = String::from_utf8(B64.decode(payload).unwrap()).unwrap();
    let edited = text.replace("\"jason\"", "\"mallory\"");
    assert_ne!(text, edited);
    assert!(read_cert(&format!("{}.{sig}", B64.encode(&edited))).is_none());
    assert!(read_cert(&foreign).is_some());
    assert!(crate::identity::proven_user().is_none());

    // This machine's certificate installs, proves the user, and shows.
    let mine = mint_cert(&user_key, "jason", &own_key, 1);
    assert_eq!(run(&argv(&["cert", mine.as_str()])), 0);
    let proven = crate::identity::proven_user().expect("the installed certificate proves");
    assert_eq!(proven.user, "jason");
    assert_eq!(
        crate::identity::trusted_user_key(),
        Some(user_key.public_key())
    );
    assert_eq!(crate::identity::person(), "jason");
    let shown = cert_line(dir.path(), &own_key);
    assert!(
        shown.contains("jason") && shown.contains(&fingerprint(&user_key.public_key())),
        "{shown}"
    );
}

#[test]
fn only_the_users_pin_and_the_first_read_confirm_a_key() {
    let dir = tempfile::tempdir().unwrap();
    let pins = pins_path(dir.path());
    let key = |name: &str| MachineKey::load_or_create(&dir.path().join(name)).unwrap();
    let (old, first, user) = (key("old"), key("first"), key("user"));
    let mail = |host: &str, key: &MachineKey| {
        let sig = key.sign(b"row");
        check(&pins, host, Some((&key.public_key(), &sig)), b"row")
    };
    // A pin an older build left is confirmed by the first read, once.
    std::fs::write(&pins, format!(r#"{{"old":"{}"}}"#, old.public_key())).unwrap();
    let view = trusted(&pins).unwrap();
    assert!(view.confirmed_host("old") && view.confirmed_key(&old.public_key()));
    assert_eq!(view.unannounced(), ["old"]);
    announced(&pins).unwrap();
    assert!(trusted(&pins).unwrap().unannounced().is_empty());

    // Mail's first use pins and does not confirm, and neither does an older
    // build saving the pins file over it.
    assert_eq!(mail("first", &first), Ok(Trust::FirstUse));
    let saved = std::fs::read(&pins).unwrap();
    std::fs::write(&pins, &saved).unwrap();
    assert!(!trusted(&pins).unwrap().confirmed_host("first"));

    // Writers at once lose nothing and confirm nothing extra.
    let others: Vec<MachineKey> = (0..8).map(|n| key(&format!("k{n}"))).collect();
    std::thread::scope(|scope| {
        for (n, other) in others.iter().enumerate() {
            scope.spawn(move || mail(&format!("h{n}"), other));
        }
        scope.spawn(|| pin(&pins, "user", &user.public_key()).unwrap());
    });
    let view = trusted(&pins).unwrap();
    assert!(view.confirmed_host("user"));
    for n in 0..8 {
        let host = format!("h{n}");
        assert!(
            view.pin_of(&host).is_some() && !view.confirmed_host(&host),
            "{host}"
        );
    }

    forget(&pins, "old").unwrap();
    let view = trusted(&pins).unwrap();
    assert!(view.forgotten("old") && view.pin_of("old").is_none());
    assert!(!view.confirmed_key(&old.public_key()));
    pin(&pins, "old", &old.public_key()).unwrap();
    assert!(!trusted(&pins).unwrap().forgotten("old"));

    // A confirmed file that does not parse is a fault, never made again.
    std::fs::write(confirmed_path(&pins), "not json").unwrap();
    assert!(trusted(&pins).is_err());
    assert_eq!(mail("first", &first), Ok(Trust::Pinned));
}
