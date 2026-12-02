use super::*;
use crate::claude_vault::ExternalFailure;

/// A probe that reads nothing: every slot read answers absent, so the
/// binding answers UNKNOWN (unbound-principal) and never MISMATCH.
struct AbsentProbe;
impl crate::accounts::binding::SlotProbe for AbsentProbe {
    fn keychain(&self, _service: &str) -> Result<Option<String>, ExternalFailure> {
        Ok(None)
    }
    fn profile(&self, _bearer: &str) -> Result<crate::claude_vault::Principal, ExternalFailure> {
        Err(ExternalFailure::Unavailable)
    }
}

#[test]
fn a_managed_active_overlay_clears_the_config_dir() {
    let tmp = std::env::temp_dir().join(format!("xd13b-overlay-{}", std::process::id()));
    let config_dir = tmp.join(".fno");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
            config_dir.join("config.toml"),
            "[[accounts.records]]\nid = \"xd13b-makers\"\nname = \"x\"\nharness = \"claude\"\nauth = \"managed\"\n",
        )
        .unwrap();
    let providers = tmp.join("providers");
    std::fs::create_dir_all(&providers).unwrap();
    std::fs::write(providers.join(".active-claude"), "xd13b-makers").unwrap();

    let probe = AbsentProbe;
    let no_secret = |_item: &str| -> Option<String> { None };
    let no_env = |_key: &str| -> Option<String> { None };
    let src = Sources {
        slot: &probe,
        secret: &no_secret,
        env_get: &no_env,
    };
    let got = overlay("xd13b-makers", Some(&tmp), Some(&providers), &tmp, &src)
        .expect("the managed-active overlay resolves");
    assert_eq!(got.lane, "managed-active");
    assert_eq!(
        got.env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
        Some("")
    );
    assert_eq!(got.env.len(), 1);

    let _ = std::fs::remove_dir_all(&tmp);
}
