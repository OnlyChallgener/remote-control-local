use std::time::Duration;

/// Default time to wait for direct hole-punching on a public relay when the
/// peer advertises a self-hosted relay before redialing over it.
pub const RELAY_UPGRADE_AFTER: Duration = Duration::from_secs(3);

/// Default time to wait on a public relay when only the local mobile device
/// has a self-hosted relay, giving the peer's `keep_loop` time to attach.
pub const UNREACHABLE_AFTER: Duration = Duration::from_secs(10);

/// Policy controlling when a lobby connection stuck on a public relay without a
/// direct path should be closed and redialed over a self-hosted relay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelayUpgradePolicy {
    pub peer_relay_wait: Duration,
    pub own_only_wait: Option<Duration>,
}

impl RelayUpgradePolicy {
    pub const fn desktop() -> Self {
        Self {
            peer_relay_wait: RELAY_UPGRADE_AFTER,
            own_only_wait: None,
        }
    }

    pub const fn mobile() -> Self {
        Self {
            peer_relay_wait: RELAY_UPGRADE_AFTER,
            own_only_wait: Some(UNREACHABLE_AFTER),
        }
    }

    /// Returns `true` when a public-relay-only connection (with no direct path
    /// and cooldown satisfied) has waited long enough to upgrade onto a
    /// self-hosted relay.
    pub fn should_upgrade_public_relay(
        &self,
        peer_has_self_hosted: bool,
        own_has_self_hosted: bool,
        elapsed: Duration,
    ) -> bool {
        if peer_has_self_hosted {
            elapsed >= self.peer_relay_wait
        } else if own_has_self_hosted {
            self.own_only_wait.is_some_and(|wait| elapsed >= wait)
        } else {
            false
        }
    }
}

/// Policy controlling whether network diagnostics / doctor checks include
/// public fallback relays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoctorPolicy {
    pub include_public_relays: bool,
}

impl DoctorPolicy {
    pub const fn desktop(public_relays_enabled: bool) -> Self {
        Self {
            include_public_relays: public_relays_enabled,
        }
    }

    pub const fn mobile() -> Self {
        Self {
            include_public_relays: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_relay_upgrade_requires_peer_self_hosted() {
        let policy = RelayUpgradePolicy::desktop();
        let s2 = Duration::from_secs(2);
        let s3 = Duration::from_secs(3);
        let s10 = Duration::from_secs(10);

        assert!(!policy.should_upgrade_public_relay(true, false, s2));
        assert!(policy.should_upgrade_public_relay(true, false, s3));
        assert!(policy.should_upgrade_public_relay(true, true, s3));

        // Desktop never upgrades on own-only self-hosted relay.
        assert!(!policy.should_upgrade_public_relay(false, true, s10));
        assert!(!policy.should_upgrade_public_relay(false, false, s10));
    }

    #[test]
    fn mobile_relay_upgrade_supports_peer_and_own_only_waits() {
        let policy = RelayUpgradePolicy::mobile();
        let s2 = Duration::from_secs(2);
        let s3 = Duration::from_secs(3);
        let s9 = Duration::from_secs(9);
        let s10 = Duration::from_secs(10);

        assert!(!policy.should_upgrade_public_relay(true, false, s2));
        assert!(policy.should_upgrade_public_relay(true, false, s3));

        assert!(!policy.should_upgrade_public_relay(false, true, s9));
        assert!(policy.should_upgrade_public_relay(false, true, s10));

        assert!(!policy.should_upgrade_public_relay(false, false, s10));
    }

    #[test]
    fn doctor_policy_constructors() {
        assert!(!DoctorPolicy::desktop(false).include_public_relays);
        assert!(DoctorPolicy::desktop(true).include_public_relays);
        assert!(DoctorPolicy::mobile().include_public_relays);
    }
}
