//! The owner lease. Moved out of server.rs under the shrink-only rule.

use super::OwnerLease;

impl OwnerLease {
    /// The lease from the spawner's env, when complete.
    pub(super) fn from_env() -> Option<Self> {
        Self::from_vars(|name| std::env::var(name).ok())
    }

    /// An explicit sandbox owner wins. Otherwise a server a test owns
    /// (FNO_E2E set) binds to that test's `FNO_TEST_OWNER_*` identity; without
    /// FNO_E2E the test owner is ignored, so no real server ever exits for it.
    fn from_vars(get: impl Fn(&str) -> Option<String>) -> Option<Self> {
        if get("FNO_OWNER_PID").is_some() {
            let session = get("FNO_OWNER_SESSION").filter(|value| {
                !value.is_empty()
                    && value.len() <= 128
                    && value.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
                    })
            })?;
            return Self::parse(get("FNO_OWNER_PID"), get("FNO_OWNER_BIRTH"), session);
        }
        get("FNO_E2E")?;
        Self::parse(
            get("FNO_TEST_OWNER_PID"),
            get("FNO_TEST_OWNER_BIRTH"),
            "test-owner".to_string(),
        )
    }

    fn parse(pid: Option<String>, birth: Option<String>, session: String) -> Option<Self> {
        let pid = pid?.parse::<u32>().ok()?;
        let birth = birth?.parse::<u64>().ok().filter(|birth| *birth > 0)?;
        (pid > 1).then_some(Self {
            pid,
            birth,
            session,
        })
    }

    /// The spawner still lives: the pid exists with the same birth.
    pub(super) fn alive(&self) -> bool {
        crate::proto::pid_start_time(self.pid) == Some(self.birth)
    }
}

#[cfg(test)]
mod tests {
    use super::OwnerLease;
    use std::collections::HashMap;

    fn lease(vars: &[(&str, &str)]) -> Option<OwnerLease> {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        OwnerLease::from_vars(|name| map.get(name).cloned())
    }

    #[test]
    fn a_test_owner_binds_only_a_server_a_test_owns() {
        let owner = [
            ("FNO_TEST_OWNER_PID", "4242"),
            ("FNO_TEST_OWNER_BIRTH", "7"),
        ];
        let with_e2e = [owner.as_slice(), &[("FNO_E2E", "1")]].concat();
        let owned = lease(&with_e2e).expect("e2e server binds");
        assert_eq!(
            (owned.pid, owned.birth, owned.session.as_str()),
            (4242, 7, "test-owner")
        );
        assert!(
            lease(&owner).is_none(),
            "a real server that inherits a stray test owner ignores it"
        );
        assert!(lease(&[("FNO_E2E", "1")]).is_none());
    }

    #[test]
    fn an_explicit_sandbox_owner_wins_and_stays_strict() {
        let both = [
            ("FNO_OWNER_PID", "11"),
            ("FNO_OWNER_BIRTH", "5"),
            ("FNO_OWNER_SESSION", "sb"),
            ("FNO_TEST_OWNER_PID", "4242"),
            ("FNO_TEST_OWNER_BIRTH", "7"),
            ("FNO_E2E", "1"),
        ];
        assert_eq!(lease(&both).map(|l| l.pid), Some(11));
        let no_session: Vec<_> = both
            .iter()
            .copied()
            .filter(|(k, _)| *k != "FNO_OWNER_SESSION")
            .collect();
        assert!(
            lease(&no_session).is_none(),
            "an incomplete sandbox owner never falls back to the test owner"
        );
    }
}
