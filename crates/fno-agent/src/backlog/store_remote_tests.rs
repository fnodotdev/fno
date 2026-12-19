use super::*;

#[test]
fn https_defaults_to_port_443_and_other_schemes_still_refuse() {
    let remote = Remote::parse("https://linux1.tailnet.ts.net/", None).unwrap();
    assert_eq!((remote.host(), remote.port), ("linux1.tailnet.ts.net", 443));
    assert!(remote.tls.is_some());
    let plain = Remote::parse("http://linux1", None).unwrap();
    assert_eq!((plain.port, plain.tls.is_none()), (80, true));
    let error = Remote::parse("ftp://linux1", None).unwrap_err();
    assert!(error.contains(KEY) && error.contains("https://"), "{error}");
}

#[test]
fn the_bundled_roots_backfill_when_no_native_cert_parses() {
    let store = root_store(Vec::new());
    assert!(
        !store.is_empty(),
        "the compiled-in Mozilla roots must backfill an empty native store"
    );
    // The native store is trusted first: a real certificate lands in the
    // store on its own, so the bundled roots never shadow a readable one.
    use rustls::pki_types::pem::PemObject;
    let ca = rustls::pki_types::CertificateDer::from_pem_file(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/store_tls/ca.pem"),
    )
    .expect("the test CA fixture parses");
    let native_only = root_store(vec![ca]);
    assert_eq!(native_only.len(), 1);
}

#[test]
fn a_tls_primary_answers_and_an_untrusted_certificate_fails_closed() {
    let primary = test_primary::start_tls();
    let reply = primary.remote.execute("SELECT 1", &[]).unwrap();
    assert_eq!(reply.rows, vec![vec![SqlValue::Integer(1)]]);

    // The same primary, trusted by an empty root store: the handshake
    // fails, the error names the key, and it never reads as an outage
    // (an outage queues mail; a bad certificate must not).
    let untrusted = primary
        .remote
        .clone()
        .with_tls_config(tls_config(rustls::RootCertStore::empty()).unwrap());
    let error = untrusted
        .execute("CREATE TABLE t (x INTEGER)", &[])
        .unwrap_err();
    assert!(
        error.contains(KEY) && error.contains("failed TLS") && !is_unreachable(&error),
        "{error}"
    );
    let tables = primary
        .remote
        .execute("SELECT count(*) FROM sqlite_master WHERE name = 't'", &[])
        .unwrap();
    assert_eq!(tables.rows, vec![vec![SqlValue::Integer(0)]]);
}

#[test]
fn a_reply_timeout_says_the_primary_did_not_answer_and_still_fails_closed() {
    let remote = Remote::parse("http://linux1:18080", None).unwrap();
    let quiet = remote.unreachable(&io_error(std::io::ErrorKind::WouldBlock.into()));
    assert!(
        quiet.contains("did not answer: no reply within 15s"),
        "{quiet}"
    );
    assert!(
        !quiet.contains(UNREACHABLE) && is_unreachable(&quiet),
        "{quiet}"
    );
    // The local-store advice predates the share: a local write today
    // splits the claim store, so the text must never send a reader there.
    assert!(!quiet.contains("local store"), "{quiet}");
    let refused = remote.unreachable("connect 1.2.3.4:18080: refused");
    assert!(
        refused.contains(UNREACHABLE) && is_unreachable(&refused),
        "{refused}"
    );
    assert!(!refused.contains("local store"), "{refused}");
}
