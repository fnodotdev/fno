//! Source choices for the agent launcher composer.

/// The source selected in the composer's unified source picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Source {
    PullRequest(PullRequest),
    Branch(String),
    Node { id: String, title: String },
}

/// A pull request candidate, retaining its repository identity so fork heads
/// with the same branch name remain distinct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PullRequest {
    pub number: u64,
    pub title: String,
    pub head_ref: String,
    pub head_oid: String,
    pub head_repository: String,
    pub cross_repository: bool,
}

/// A result row's occupancy. Occupied choices remain visible but cannot be
/// activated; the label identifies the live launch using the resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Occupancy {
    Available,
    InUse { agent: String },
}

impl Occupancy {
    pub(crate) fn selectable(&self) -> bool {
        matches!(self, Self::Available)
    }
}

/// Loading and failure are distinct so an empty result is never mistaken for
/// a failed lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Lookup<T> {
    Loading,
    Ready(Vec<T>),
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::Occupancy;

    #[test]
    fn occupied_result_cannot_be_selected() {
        assert!(!Occupancy::InUse {
            agent: "worker".into()
        }
        .selectable());
        assert!(Occupancy::Available.selectable());
    }
}
