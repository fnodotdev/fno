use super::*;

fn sample(footprint_mb: u64, peak_mb: u64, resident_mb: u64) -> Sample {
    Sample {
        footprint: footprint_mb * MIB,
        peak: peak_mb * MIB,
        resident: resident_mb * MIB,
    }
}

/// AC1 to AC3: on a fresh daemon one arm first fires per tick, and the
/// step row after it names that arm and the first field over the bound.
/// No reading writes nothing and keeps the last one.
#[test]
fn a_step_row_names_the_one_arm_that_first_fired_before_it() {
    assert_eq!(verdict(sample(512, 1024, 1536), BOUND), Verdict::Within);
    assert!(matches!(
        verdict(sample(100, 200, 1537), BOUND),
        Verdict::Over { field: "rss", .. }
    ));

    let arms = ["scrape", "gc", "otlp"];
    // Footprint per tick: startup, quiet, the gc burst, a failed read.
    let readings = [
        Some(sample(100, 100, 100)),
        Some(sample(163, 163, 900)),
        Some(sample(1200, 1745, 1300)),
        None,
        Some(sample(1210, 1745, 1300)),
    ];
    let mut ran = [false; 3];
    let mut memory = Arm::default();
    let mut last_first = None;
    let mut rows = Vec::new();
    for (tick, reading) in readings.into_iter().enumerate() {
        rows.push(step(&mut memory, reading, last_first));
        let mut gate = Warmup::new(tick as u64);
        let mut first_fires = 0;
        for (k, arm) in arms.iter().enumerate() {
            if gate.admit(*arm) && !ran[k] {
                ran[k] = true;
                first_fires += 1;
            }
        }
        assert!(
            first_fires <= 1,
            "tick {tick} first-fired {first_fires} arms"
        );
        assert_eq!(gate.first_fired(), arms.get(tick).copied(), "tick {tick}");
        last_first = gate.first_fired();
    }
    assert!(ran.iter().all(|r| *r), "every arm runs once warm");

    let startup = rows[0].as_ref().expect("startup steps from zero");
    assert!(startup["first_fired"].is_null(), "no arm ran before tick 0");
    assert!(startup["over"].is_null(), "within the bound: no over field");
    assert_eq!(rows[1], None, "63 MiB is no step");
    let burst = rows[2].as_ref().expect("the burst steps");
    assert_eq!(burst["first_fired"], "gc");
    assert_eq!(burst["footprint_mb_before"], 163);
    assert_eq!(burst["footprint_mb"], 1200);
    assert_eq!(burst["peak_mb"], 1745);
    assert_eq!(burst["over"]["field"], "phys_footprint");
    assert_eq!(burst["over"]["limit_mb"], 512);
    assert_eq!(rows[3], None, "no reading writes nothing");
    assert_eq!(rows[4], None, "a failed read keeps the last reading");

    // u32::MAX reaches the kernel as pid -1, which no process holds.
    assert_eq!(read_pid(u32::MAX), None);
    if cfg!(target_os = "macos") {
        let own = read_pid(std::process::id()).expect("own rusage");
        assert!(own.footprint > 0 && own.resident > 0 && own.peak >= own.footprint);
    }
}
