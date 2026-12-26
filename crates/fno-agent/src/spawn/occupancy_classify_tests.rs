use super::*;

fn proc(ppid: u32, cmd: &str) -> Proc {
    Proc {
        ppid,
        argv: cmd.split_whitespace().map(str::to_string).collect(),
    }
}

#[test]
fn each_rule_names_its_hit_and_fails_closed() {
    let mut procs = BTreeMap::new();
    procs.insert(10, proc(1, "/x/fno agent internal runtime worker --pane"));
    procs.insert(11, proc(10, "node child.js"));
    procs.insert(20, proc(1, "/usr/bin/claude bg-spare"));
    procs.insert(21, proc(1, "/usr/bin/claude --bg-pty-host"));
    procs.insert(
        30,
        proc(
            1,
            "/bin/zsh -c source /h/.claude/shell-snapshots/s.sh && ls",
        ),
    );
    procs.insert(
        31,
        proc(99, "/bin/zsh -c source /h/.claude/shell-snapshots/s.sh"),
    );
    procs.insert(40, proc(1, "vim notes.md"));
    let keepers = BTreeMap::from([(10, ("reap".to_string(), "socket dead".to_string()))]);
    let jobs = BTreeMap::from([(20, "j1".to_string())]);
    let state = |job: &str| (job == "j1").then(|| ("done".to_string(), Some(9000.0)));
    let inputs = Inputs {
        procs: &procs,
        keepers: Some(&keepers),
        job_of_pid: Some(&jobs),
        job_state: &state,
        home: "/h",
    };
    let rows: Vec<String> = classify(&[10, 11, 20, 21, 30, 31, 40, 50], &inputs)
        .iter()
        .map(Hit::row)
        .collect();
    assert_eq!(
        rows[0],
        "10\tinert\tterminate\t-\tsocket dead\t/x/fno agent internal runtime worker --pane"
    );
    assert_eq!(
        rows[1],
        "11\tinert\tterminate\t-\tchild of 10: socket dead\tnode child.js"
    );
    assert!(
        rows[2].starts_with("20\tinert\tretire\tj1\tclaude job j1 done, transcript silent 9000s"),
        "{}",
        rows[2]
    );
    assert!(
        rows[3].starts_with("21\tholds\tkeep\t-\tclaude session: no rv socket join"),
        "{}",
        rows[3]
    );
    assert!(
        rows[4].starts_with("30\tinert\tterminate\t-\tclaude tool shell"),
        "{}",
        rows[4]
    );
    assert!(
        rows[5].starts_with("31\tholds\tkeep\t-\tunclassified: zsh"),
        "{}",
        rows[5]
    );
    assert!(
        rows[6].starts_with("40\tholds\tkeep\t-\tunclassified: vim"),
        "{}",
        rows[6]
    );
    assert_eq!(rows[7], "50\tholds\tkeep\t-\tno ps row\t");
    let blind = Inputs {
        keepers: None,
        job_of_pid: None,
        ..inputs
    };
    let rows: Vec<String> = classify(&[10, 20], &blind).iter().map(Hit::row).collect();
    assert!(rows[0].contains("holds\tkeep\t-\tkeeper lane unreadable"));
    assert!(rows[1].contains("holds\tkeep\t-\tclaude session: rv socket map unreadable"));
}
