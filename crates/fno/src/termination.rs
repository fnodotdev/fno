//! Termination vocabulary for contract consumers.
//!
//! Re-exported from `fno-proto`, the one home `fno-agent` also uses, so a consumer that links only this crate
//! (fnh pins it with `default-features = false`) can name loop terminals
//! without a stringly-typed copy of the wire string.

pub use fno_proto::termination::TerminationReason;
