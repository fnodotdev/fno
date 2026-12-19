use super::*;

/// A tagged law reads its tag. A law with no entry, or a value outside
/// the two words, reads untagged, so nothing is judged by default.
#[test]
fn a_law_reads_its_tag_and_nothing_else_is_judged() {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
    // No file is named: nothing is judged.
    let law = "d-03c304bb";
    assert_eq!(Tags::read(dir.path()).get(law), Tag::Untagged);
    let file = dir.path().join("judge-tags.toml");
    std::fs::write(
        &file,
        "d-03c304bb = \"behavioural\"\nd-2d9ee096 = \"state\"\nd-bad00001 = \"behaviour\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join(".fno/config.toml"),
        format!("[fnod.judge]\ntags_file = \"{}\"\n", file.display()),
    )
    .unwrap();
    let tags = Tags::read(dir.path());
    let cases = [
        ("d-03c304bb", Tag::Behavioural),
        ("d-2d9ee096", Tag::State),
        ("d-bad00001", Tag::Untagged),
        ("d-absent01", Tag::Untagged),
    ];
    for (id, tag) in cases {
        assert_eq!(tags.get(id), tag, "{id}");
    }
    // A damaged file tags nothing, which fails toward never judged.
    std::fs::write(&file, "d-03c304bb = \n").unwrap();
    assert_eq!(Tags::read(dir.path()).get(law), Tag::Untagged);
}
