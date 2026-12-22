use super::*;

#[test]
fn rest_reads_reject_incomplete_data_and_preserve_gate_words() {
    for body in [
        "not json",
        "null",
        "{}",
        r#"{"labels":null}"#,
        r#"{"labels":[{}]}"#,
    ] {
        assert!(labels(body).is_err(), "{body}");
    }
    assert_eq!(labels(r#"{"labels":[]}"#).unwrap(), json!({"labels":[]}));
    assert_eq!(
        labels(r#"{"labels":[{"name":"pr-hold"}]}"#).unwrap(),
        json!({"labels":[{"name":"pr-hold"}]})
    );
    let valid = json!({"head":{"ref":"feature", "sha":"abc"}, "state":"open", "merged":false});
    for field in ["head", "state", "merged"] {
        let mut bad = valid.clone();
        bad.as_object_mut().unwrap().remove(field);
        assert!(head(&bad.to_string()).is_err(), "missing {field}");
    }
    for field in ["ref", "sha"] {
        let mut bad = valid.clone();
        bad["head"].as_object_mut().unwrap().remove(field);
        assert!(head(&bad.to_string()).is_err(), "missing head.{field}");
    }
    for (state, merged, expected) in [
        ("open", false, "OPEN"),
        ("closed", false, "CLOSED"),
        ("closed", true, "MERGED"),
    ] {
        let mut body = valid.clone();
        body["state"] = json!(state);
        body["merged"] = json!(merged);
        assert_eq!(head(&body.to_string()).unwrap()["state"], expected);
    }
    for body in [
        "garbage",
        "{}",
        r#"{"head":{"ref":"","sha":"abc"},"state":"open","merged":false}"#,
    ] {
        assert!(head(body).is_err());
    }
}

#[test]
fn file_projections_keep_every_page_and_rename() {
    let pages = vec![serde_json::from_str::<Vec<File>>(r#"[{"filename":"new.rs","previous_filename":"old.rs","status":"renamed","patch":"diff"}]"#).unwrap(), serde_json::from_str(r#"[{"filename":"binary","status":"modified"}]"#).unwrap()];
    assert_eq!(
        project_files(
            &pages,
            ".[] | (.filename // empty), (.previous_filename // empty)"
        )
        .unwrap(),
        "new.rs\nold.rs\nbinary"
    );
    assert_eq!(
        project_files(&pages, ".[] | select(.patch != null) | {filename, patch}").unwrap(),
        r#"{"filename":"new.rs","patch":"diff"}"#
    );
    let slurp: Vec<Vec<File>> =
        serde_json::from_str(&project_files(&pages, "slurp").unwrap()).unwrap();
    assert_eq!(slurp.len(), 2);
    assert_eq!(slurp[1][0].filename, "binary");
    for bad in [
        "null",
        "{}",
        "[{}]",
        r#"[{"filename":null,"status":"modified"}]"#,
    ] {
        assert!(serde_json::from_str::<Vec<File>>(bad).is_err());
    }
}
