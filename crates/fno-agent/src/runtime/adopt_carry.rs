//! The adopt upsert's team-carry rule: a synthesized adopt observed nothing
//! about authority, so the merge keeps whatever a spawn, register or grantor
//! path stamped. Dropping it is the registry-restore shape that unpromoted a
//! live fleet - rows stayed, their teams did not, and no team could be
//! granted until a terminal re-stamped it.

use crate::state::RegistryEntry;

/// Fill the incoming row's empty team fields from the row it replaces.
/// One direction only: a synthesized row that DOES carry a team (a manifest
/// adopt) outranks the stale copy it replaces.
pub(crate) fn carry_adopted_team(merged: &mut RegistryEntry, old: &RegistryEntry) {
    if merged.role_level.is_none() {
        merged.role_level = old.role_level;
    }
    if merged.role_scope.is_none() {
        merged.role_scope = old.role_scope.clone();
    }
    if merged.role_grantor.is_none() {
        merged.role_grantor = old.role_grantor.clone();
    }
}

#[cfg(test)]
#[path = "adopt_carry_tests.rs"]
mod tests;
