use super::ps_text;

#[test]
fn ps_text_escapes_a_newline_argv_to_one_line_per_row() {
    let rows = vec![
        super::ProcRow {
            pid: 101,
            ppid: 1,
            state: 'R',
            elapsed_s: 60,
            cpu_pct: 0.0,
            rss_kb: 1024,
            command: "tr -d \"\nmore\"\r".into(),
        },
        super::ProcRow {
            pid: 102,
            ppid: 1,
            state: 'S',
            elapsed_s: 60,
            cpu_pct: 0.0,
            rss_kb: 1024,
            command: "clean argv".into(),
        },
    ];
    let text = ps_text(&rows);
    assert_eq!(text.lines().count(), 3, "header plus one line per row");
    assert!(
        text.contains("101 1 R 01:00 0.0 1024 tr -d \"\\012more\"\\015"),
        "newline and CR carry as the four characters \\012 and \\015: {text}"
    );
}
