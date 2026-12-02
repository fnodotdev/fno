pub const BREVITY_MARKER: &str = "<fno_relay_compression>";
pub const BREVITY_END_MARKER: &str = "</fno_relay_compression>";
pub const BREVITY_INSTRUCTION: &str = "Keep reports and handoffs at 80 words or fewer unless this payload requires a longer artifact or exact output schema. Think fully; write only the requested result, essential reason, and next action. Drop filler, pleasantries, hedges, repeated context, and articles where clear. Fragments work. Keep technical terms, commands, errors, numbers, units, negation, and code blocks exact. Put long detail in durable artifacts when available; return a path or link.";

pub fn enrich_spawn_payload(message: &str) -> String {
    let block = format!("{BREVITY_MARKER}\n{BREVITY_INSTRUCTION}\n{BREVITY_END_MARKER}");
    if message.is_empty() || message.contains(&block) {
        return message.to_owned();
    }
    format!("{message}\n\n{block}")
}

/// The full payload entry: brevity guidance once, then the fleet-law block
/// last, nearest the worker's eye, read for a worker seated at `cwd`. The
/// vec names what was delivered, for the spawn receipt; empty means no
/// active fleet constraint rode the seed.
pub fn finalize_spawn_payload_at(message: &str, cwd: &std::path::Path) -> (String, Vec<String>) {
    let enriched = enrich_spawn_payload(message);
    crate::fleet_law::append_fleet_laws_at(&enriched, cwd)
}

#[cfg(test)]
#[path = "spawn_payload_tests.rs"]
mod tests;
