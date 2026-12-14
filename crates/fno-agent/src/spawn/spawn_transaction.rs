//! The spawn-attempt id every worker birth row carries.

/// A spawn-attempt id: `sp-` plus 16 hex chars from the OS CSPRNG.
pub fn allocate_spawn_id() -> String {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("OS CSPRNG unavailable");
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("sp-{hex}")
}
