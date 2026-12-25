use super::*;

fn row(pid: u32, class: &str, cpu_s: f64) -> Row {
    Row {
        pid,
        class: class.to_string(),
        cpu_ns: (cpu_s * 1e9) as u64,
    }
}

fn sample(t_ms: u64, load: f64, rows: Vec<Row>) -> Sample {
    Sample {
        t_ms,
        load_1m: load,
        rows,
    }
}

#[test]
fn fold_attributes_per_pid_cpu_deltas_to_classes() {
    let samples = vec![
        sample(
            0,
            600.0,
            vec![
                row(101, "fno agent fleet truth", 1.0),
                row(202, "build", 0.0),
            ],
        ),
        sample(
            1000,
            690.0,
            vec![
                row(101, "fno agent fleet truth", 2.25),
                row(202, "build", 5.0),
            ],
        ),
        sample(
            2000,
            700.0,
            vec![
                row(101, "fno agent fleet truth", 3.5),
                row(202, "build", 10.0),
            ],
        ),
    ];
    let s = fold(&samples, 12.0, 2, 1000, 0.0, 0);
    let truth = s
        .classes
        .iter()
        .find(|c| c.class == "fno agent fleet truth")
        .unwrap();
    let build = s.classes.iter().find(|c| c.class == "build").unwrap();
    assert!((truth.cpu_s - 2.5).abs() < 1e-9, "truth {}", truth.cpu_s);
    assert!((build.cpu_s - 10.0).abs() < 1e-9, "build {}", build.cpu_s);
    assert!((s.fno_share - 2.5 / 12.5).abs() < 1e-9);
    assert!((s.machine_cpu_s - 12.5).abs() < 1e-9);
    assert!(s.r_load_fno.is_none(), "one bucket cannot correlate");
    assert_eq!(s.edge, "rising");
}

#[test]
fn births_concurrency_and_life_track_the_window() {
    let samples = vec![
        sample(0, 5.0, vec![row(1, "fno agent fleet truth", 1.0)]),
        sample(
            1000,
            5.0,
            vec![
                row(1, "fno agent fleet truth", 2.0),
                row(2, "fno agent fleet truth", 4.0),
            ],
        ),
        sample(
            2000,
            5.0,
            vec![
                row(1, "fno agent fleet truth", 3.0),
                row(2, "fno agent fleet truth", 5.0),
            ],
        ),
    ];
    let s = fold(&samples, 12.0, 2, 1000, 0.0, 0);
    let c = s.classes.first().unwrap();
    assert_eq!(c.births, 1, "pid 2 was born after sample 0");
    assert_eq!(c.max_concurrent, 2);
    assert!((c.mean_life_s - 1.5).abs() < 1e-9);
    assert!(
        (c.cpu_s - 7.0).abs() < 1e-9,
        "pid1 2.0 window + pid2 5.0 born: {}",
        c.cpu_s
    );
    assert_eq!(s.sampled_births, 1);
    assert!((s.missed_cpu_bound_s - 1.0).abs() < 1e-9);
}

#[test]
fn invalid_window_refuses_with_value_and_range() {
    let e0 = parse_window("0").unwrap_err();
    assert!(e0.contains("10 to 3600"), "{e0}");
    let e = parse_window("abc").unwrap_err();
    assert!(e.contains("abc") && e.contains("10 to 3600"), "{e}");
    assert!(parse_window("3700").is_err());
    assert!(parse_window("5").is_ok(), "1 to 9 runs a smoke window");
}
