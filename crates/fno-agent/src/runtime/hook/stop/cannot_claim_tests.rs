use super::*;

#[test]
fn gate_blocks_an_unrouted_cannot_report_and_names_the_remedy() {
    let reason = gate("Blocked. Cannot reach the graph store today.\n").expect("gate fires");
    assert!(reason.contains("routes"), "{reason}");
    assert!(reason.contains("verify-footnotes"), "{reason}");
}

#[test]
fn gate_passes_routed_claims_and_plain_reports() {
    // Route language clears the rule.
    assert!(gate("Cannot reach the store: tried the socket, then the reader.\n").is_none());
    // A report with no cannot claim never gates.
    assert!(gate("Shipped: the lint lands as a style note on the mail surface.\n").is_none());
    // A help emission names its class and evidence; the distress router
    // owns that stop.
    assert!(gate("<help class=\"stuck\" reason=\"r\" evidence=\"e\">x</help>").is_none());
    // A fenced log quoting a cannot-shaped line is not a claim.
    assert!(gate("```\nerror: cannot read file\n```\nThe build finished green.\n").is_none());
}
