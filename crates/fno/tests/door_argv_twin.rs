use fno::agents_menu::{classify, Agents};
use fno_agent::door_argv::{FNO_ARGVS, MERGE_CLOSE_RECONCILE};
use std::ffi::OsString;

/// Law D3141 (command must exist): every door argv row resolves to a
/// real command. The fno-agent runtime spawns `fno` with a row of
/// [`FNO_ARGVS`] - daemon arms, the check-in reader, the lead loop - and
/// those run for months unwatched, so a rename that drops a word fails
/// this test instead of failing a tick log. agent rows walk this
/// crate's live menu - the surface the org->hq rename broke for
/// team_ledger and the check-in drain. mux rows hold against the
/// generated native tree. Rows on other roots (the merge-close arm's
/// `backlog reconcile`) stay covered end to end by their arm's own
/// tests plus the baseline ratchet, and are asserted here to stay on
/// those roots so an unexpected root change cannot sneak in.
#[test]
fn every_door_argv_row_resolves_to_a_real_command() {
    let tree = include_str!("../../../scripts/ci/native-command-tree.txt");
    for row in FNO_ARGVS {
        let argv: &[&str] = row;
        let Some((root, _)) = argv.split_first() else {
            panic!("door argv row is empty");
        };
        match *root {
            "agent" => {
                // The menu routes on the plural word the front door writes.
                let mut args: Vec<OsString> = argv.iter().map(OsString::from).collect();
                fno::command_names::route_agent_root(&mut args);
                match classify(&args) {
                    Some(Agents::Run(_)) => {}
                    other => panic!(
                        "door argv {argv:?} does not resolve through the agents menu: {other:?}"
                    ),
                }
            }
            "mux" => {
                let words: Vec<&str> = argv
                    .iter()
                    .take_while(|w| !w.starts_with('-'))
                    .copied()
                    .collect();
                let path = words.join(" ");
                assert!(
                        tree.lines()
                            .any(|l| l.starts_with(&path.as_str())
                                && l[path.len()..].starts_with('\t')),
                        "door argv {argv:?} is not a native-tree row: {path}"
                    );
            }
            "backlog" => {
                // The backlog row carries no menu or tree row: hold it
                // to its exact words here, where the baseline ratchet
                // cannot see it.
                assert_eq!(
                    argv, MERGE_CLOSE_RECONCILE,
                    "the merge-close reconcile argv changed; re-check the door it names"
                );
            }
            other => panic!("door argv root {other:?} has no resolver here"),
        }
    }
}
