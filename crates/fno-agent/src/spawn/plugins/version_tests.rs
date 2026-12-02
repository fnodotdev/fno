use super::*;

#[test]
fn orders_and_refuses_as_packaging_does() {
    let ordered = [
        "1.0.dev1",
        "1.0a1",
        "1.0b2",
        "1.0rc1",
        "1.0",
        "1.0.post1",
        "1.1",
        "2!0.1",
    ];
    for pair in ordered.windows(2) {
        assert!(
            Version::parse(pair[0]).unwrap() < Version::parse(pair[1]).unwrap(),
            "{pair:?}"
        );
    }
    assert_eq!(
        Version::parse("1.0.0").unwrap(),
        Version::parse("1.0").unwrap()
    );
    assert_eq!(
        Version::parse("1.0")
            .unwrap()
            .cmp(&Version::parse("v1.0.0").unwrap()),
        Ordering::Equal
    );
    assert!(Version::parse("0.2.0rc1").is_ok());
    for bad in ["", "abc", "1.0-", "1..0", "1.0+", "1.0 beta"] {
        assert_eq!(Version::parse(bad), Err(invalid(bad)), "{bad:?}");
    }
    assert_eq!(in_range("1.1.0", "1.0.0", Some("2.0.0")), Ok(true));
    assert_eq!(in_range("0.4.3", "0.0.1", Some("0.0.2")), Ok(false));
}
