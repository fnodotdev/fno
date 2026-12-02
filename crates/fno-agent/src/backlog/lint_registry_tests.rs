use super::*;

/// The scanner reads a Rust `pub struct` body, not a Python class: every
/// `pub <name>:` line declares, doc comments and serde attributes do not,
/// and the bare closing brace ends the scan.
#[test]
fn declared_entry_fields_scans_the_rust_struct() {
    let body = r#"
/// One registry row.
#[derive(Serialize)]
pub struct RegistryEntry {
    pub name: String,
    /// A doc comment never declares.
    #[serde(default)]
    pub aliases: Vec<String>,
    pub cwd: String,
    pub nested: Option<Inner>,
    pub fn_shape_ignored: fn() -> u8,
}

pub struct NotThisOne {
    pub excluded: String,
}
"#;
    let fields = declared_entry_fields(body);
    assert_eq!(
        fields,
        vec![
            "name".to_string(),
            "aliases".to_string(),
            "cwd".to_string(),
            "nested".to_string(),
            "fn_shape_ignored".to_string(),
        ]
    );
}
