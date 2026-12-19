use std::collections::HashSet;

#[derive(Default)]
enum Owner {
    #[default]
    Vacant,
    Held(u64),
    Lost,
}

/// One authority per session, serialized by its supervisor. IDs are assigned
/// once per accepted control connection. Never reuse IDs or trust peer IDs.
#[derive(Default)]
pub struct SenderGrant {
    candidates: HashSet<u64>,
    owner: Owner,
}

impl SenderGrant {
    /// Register a validated control connection without granting data access.
    pub fn register(&mut self, connection: u64) {
        self.candidates.insert(connection);
    }

    /// Called on the first valid status resource read. Retries are idempotent.
    pub fn claim(&mut self, connection: u64) -> bool {
        if !self.candidates.contains(&connection) {
            return false;
        }
        if matches!(self.owner, Owner::Vacant) {
            self.owner = Owner::Held(connection);
        }
        self.can_send(connection)
    }

    pub fn can_send(&self, connection: u64) -> bool {
        matches!(self.owner, Owner::Held(owner) if owner == connection)
    }

    /// True only on owner loss: stop the panel and invalidate all ACKs.
    /// A different connection must never take over this session.
    pub fn disconnect(&mut self, connection: u64) -> bool {
        self.candidates.remove(&connection);
        if !self.can_send(connection) {
            return false;
        }
        self.owner = Owner::Lost;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_connection_reads_first_and_competitors_lose() {
        let mut grant = SenderGrant::default();
        grant.register(10);
        grant.register(20);
        assert!(!grant.can_send(10) && !grant.can_send(20));
        assert!(!grant.claim(30));
        assert!(grant.claim(20));
        assert!(!grant.claim(10));
        assert!(grant.claim(20));
        assert!(grant.can_send(20) && !grant.can_send(10));
    }

    #[test]
    fn nonowner_exit_preserves_owner_and_disconnect_ends_grant() {
        let mut grant = SenderGrant::default();
        grant.register(1);
        grant.register(2);
        assert!(grant.claim(1));
        assert!(!grant.disconnect(2));
        assert!(grant.can_send(1));
        grant.register(3);
        assert!(grant.disconnect(1));
        assert!(!grant.can_send(1));
        assert!(!grant.claim(1) && !grant.claim(3));
        grant.register(4);
        assert!(!grant.claim(4));
    }

    #[test]
    fn sessions_are_independent_even_with_matching_connection_numbers() {
        let mut a = SenderGrant::default();
        let mut b = SenderGrant::default();
        for grant in [&mut a, &mut b] {
            grant.register(1);
            grant.register(2);
        }
        assert!(a.claim(1));
        assert!(b.claim(2));
        assert!(a.disconnect(1));
        assert!(b.can_send(2));
        assert!(!a.can_send(2));
    }
}
