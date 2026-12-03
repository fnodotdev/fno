use super::*;

/// A swap drops the old rows before it parses, and an answer that lands
/// mid-swap waits on the lock: it reads the old rows or the new ones,
/// never an empty history.
#[test]
fn an_answer_during_a_swap_never_reads_an_empty_history() {
    let rows = |n: usize| {
        (0..n)
            .map(|i| FeedItem {
                ts: format!("2026-09-01T10:00:{i:02}Z"),
                ..Default::default()
            })
            .collect::<Vec<_>>()
    };
    let held = Arc::new(RwLock::new(Arc::new(Held {
        items: rows(3),
        stamp: 1,
    })));
    let writer = {
        let held = Arc::clone(&held);
        std::thread::spawn(move || {
            swap_in(&held, 2, || {
                std::thread::sleep(Duration::from_millis(300));
                Some(rows(5))
            });
        })
    };
    let mut seen = std::collections::BTreeSet::new();
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_millis(600) {
        let cur = match held.read() {
            Ok(slot) => Arc::clone(&slot),
            Err(poisoned) => Arc::clone(&poisoned.into_inner()),
        };
        seen.insert(cur.items.len());
        std::thread::sleep(Duration::from_millis(5));
    }
    writer.join().expect("the swap thread finishes");
    assert!(!seen.contains(&0), "an empty history was read: {seen:?}");
    assert!(seen.contains(&5), "the new rows landed: {seen:?}");
}

/// One request in, one answer out carrying its id, and the end of
/// input ends the reader: the panel's close is the reader's exit.
#[test]
fn serve_answers_each_line_and_exits_when_input_ends() {
    let item = |ts: &str, kind: &str| FeedItem {
        ts: ts.into(),
        kind: kind.into(),
        ..Default::default()
    };
    let held = RwLock::new(Arc::new(Held {
        items: vec![
            item("2026-09-01T10:00:00Z", "node_created"),
            item("2026-09-01T11:00:00Z", "question_asked"),
        ],
        stamp: 7,
    }));
    let mut view = serve::ViewSpec::of(&fno_proto::feed::table::TableView::default());
    view.filters
        .insert("kind".into(), vec!["question_asked".into()]);
    let req = serve::Request {
        id: 3,
        view,
        slots: true,
        rows: 10,
        ..Default::default()
    };
    let input = format!(
        "{}\n",
        serde_json::to_string(&req).expect("a request serializes")
    );
    let mut out = Vec::new();
    let code = serve_lines(input.as_bytes(), &mut out, &held);
    assert_eq!(code, 0, "the end of input is a clean exit");
    let text = String::from_utf8(out).expect("answers are utf-8");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1, "one answer per request: {text}");
    let answer: serve::Answer =
        serde_json::from_str(lines.first().copied().unwrap_or_default()).expect("an answer parses");
    assert_eq!((answer.id, answer.stamp, answer.total), (3, 7, 2));
    assert_eq!(
        answer.matched, 1,
        "the kind filter keeps the question row only"
    );
    assert_eq!(
        answer.items.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
        vec![1],
        "the window's rows ride with the slots"
    );
}
