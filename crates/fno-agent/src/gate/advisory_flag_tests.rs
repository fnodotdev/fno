use super::*;

#[test]
fn advisory_flag_parses_as_explicit_no_pr_intent() {
    let args = parse_args(&["--input".into(), "x-1".into(), "--advisory".into()])
        .unwrap_or_else(|error| panic!("{}", error.message));
    assert!(args.advisory);
    let default_args = parse_args(&["--input".into(), "x-1".into()])
        .unwrap_or_else(|error| panic!("{}", error.message));
    assert!(!default_args.advisory);

    let dir = tempfile::tempdir().unwrap();
    let helper = dir.path().join("hooks/helpers/init-target-state.sh");
    std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
    std::fs::write(
            &helper,
            "#!/bin/bash\nprintf '%s' \"${TARGET_ADVISORY-unset}\" > \"$(dirname \"$0\")/advisory.txt\"\n",
        )
        .unwrap();
    let previous_root = std::env::var_os("CLAUDE_PLUGIN_ROOT");
    let previous_advisory = std::env::var_os("TARGET_ADVISORY");
    std::env::set_var("CLAUDE_PLUGIN_ROOT", dir.path());
    std::env::set_var("TARGET_ADVISORY", "0");
    let explicit_result = run_helper(&args, None, None, false, None);
    let explicit_value =
        std::fs::read_to_string(dir.path().join("hooks/helpers/advisory.txt")).unwrap();
    std::env::set_var("TARGET_ADVISORY", "1");
    let default_result = run_helper(&default_args, None, None, false, None);
    let default_value =
        std::fs::read_to_string(dir.path().join("hooks/helpers/advisory.txt")).unwrap();
    match previous_root {
        Some(root) => std::env::set_var("CLAUDE_PLUGIN_ROOT", root),
        None => std::env::remove_var("CLAUDE_PLUGIN_ROOT"),
    }
    match previous_advisory {
        Some(value) => std::env::set_var("TARGET_ADVISORY", value),
        None => std::env::remove_var("TARGET_ADVISORY"),
    }
    assert_eq!(
        explicit_result.unwrap_or_else(|error| panic!("{}", error.message)),
        0
    );
    assert_eq!(explicit_value, "1");
    assert_eq!(
        default_result.unwrap_or_else(|error| panic!("{}", error.message)),
        0
    );
    assert_eq!(default_value, "");
}
