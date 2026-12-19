use super::*;

/// Every closed range refuses, in v4, mapped and NAT64 forms; a public
/// address and a host-owned public address split as they should; and a
/// closed port or a literal private host refuses before any dial.
#[test]
fn closed_ranges_refuse_and_public_passes() {
    let shut = [
        "127.0.0.1",
        "10.1.2.3",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "100.127.255.255",
        "0.0.0.0",
        "224.0.0.1",
        "255.255.255.255",
        "198.18.0.1",
        "192.0.0.8",
        "240.0.0.1",
        "::1",
        "::",
        "fd00::1",
        "fe80::1",
        "::ffff:127.0.0.1",
        "::ffff:169.254.169.254",
        "64:ff9b::a00:1",
        "64:ff9b:1::101:101",
        "2001:db8::1",
        "ff02::1",
    ];
    for s in shut {
        assert!(closed(s.parse().unwrap(), &[]), "{s} must be closed");
    }
    for s in [
        "1.1.1.1",
        "8.8.8.8",
        "100.128.0.1",
        "2606:4700:4700::1111",
        "64:ff9b::101:101",
    ] {
        assert!(!closed(s.parse().unwrap(), &[]), "{s} must be open");
    }
    let mine: IpAddr = "203.0.114.7".parse().unwrap();
    assert!(closed(mine, &[mine]), "a host-owned address is closed");
    assert!(checked_addrs("1.1.1.1", 22, &[])
        .unwrap_err()
        .0
        .contains("port 22"));
    assert!(checked_addrs("169.254.169.254", 80, &[])
        .unwrap_err()
        .0
        .contains("closed address"));
    assert!(checked_addrs("localhost", 443, &[]).is_err());
    assert!(checked_addrs("a\u{1b}[2J", 443, &[])
        .unwrap_err()
        .0
        .contains("\\u{1b}"));
}
