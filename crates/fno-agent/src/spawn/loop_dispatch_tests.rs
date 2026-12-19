use super::{pick_would_undo_a_route, retry_etxtbsy};

fn pair(k: &str, v: &str) -> (String, String) {
    (k.to_string(), v.to_string())
}

#[test]
fn retry_etxtbsy_gives_up_after_max_retries() {
    // Persistent ETXTBSY surfaces after the bounded retry budget (1 initial
    // + 5 retries = 6 calls) rather than spinning forever.
    let mut calls = 0u32;
    let r: std::io::Result<u8> = retry_etxtbsy(|| {
        calls += 1;
        Err(std::io::Error::from_raw_os_error(libc::ETXTBSY))
    });
    assert_eq!(r.unwrap_err().raw_os_error(), Some(libc::ETXTBSY));
    assert_eq!(calls, 6, "1 initial attempt + MAX_RETRIES(5)");
}

// A GLM/zai loop pins ANTHROPIC_BASE_URL + ANTHROPIC_AUTH_TOKEN. The pick
// would scrub both and pin a claude config dir, silently moving the run to a
// different provider mid-flight while claiming only to have picked an
// account.
#[test]
fn a_pick_that_would_scrub_a_pinned_route_is_declined() {
    let picked = vec![
        pair("ANTHROPIC_BASE_URL", ""),
        pair("ANTHROPIC_AUTH_TOKEN", ""),
        pair("CLAUDE_CONFIG_DIR", "/alt"),
    ];
    let routed = vec![
        pair(
            "ANTHROPIC_BASE_URL",
            "https://open.bigmodel.cn/api/anthropic",
        ),
        pair("OUTPUT_FILE", "/tmp/out"),
    ];
    assert!(pick_would_undo_a_route(&picked, &routed));
}

// AC12-CON: one call site, all harnesses. A picker call inside any driver
// lib would be a second copy of one decision - the shape this wiring exists
// to avoid.
#[test]
fn no_driver_lib_calls_the_picker_itself() {
    let lib_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/lib");
    let mut checked = 0;
    for entry in std::fs::read_dir(&lib_dir).expect("scripts/lib is readable") {
        let path = entry.expect("dir entry").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if !name.starts_with("driver-") || !name.ends_with(".sh") {
            continue;
        }
        let body = std::fs::read_to_string(&path).expect("driver lib is readable");
        assert!(
            !body.contains("providers pick"),
            "{name} calls the picker itself; the loop dispatcher is the one call site"
        );
        checked += 1;
    }
    // Positive control: a glob that stops matching would otherwise pass
    // vacuously and report coverage it does not have.
    assert!(checked >= 4, "expected the driver libs, scanned {checked}");
}
