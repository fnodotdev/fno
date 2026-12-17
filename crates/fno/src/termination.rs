//! Termination vocabulary for contract consumers.
//!
//! Re-exported from the runtime so a consumer that links only this crate
//! (fnh pins it with `default-features = false`) can name loop terminals
//! without a stringly-typed copy of the wire string.

pub use fno_agent::gate::loopcheck::TerminationReason;
