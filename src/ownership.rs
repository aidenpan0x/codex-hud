use std::collections::HashSet;

#[derive(Default)]
enum Owner {
    #[default]
    Vacant,
    Held(u64),
    Switching {
        previous: u64,
        successors: HashSet<u64>,
    },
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

    /// EOF can race the first read of an already registered replacement.
    /// Freeze the eligible readers so a later registration cannot revive a lost sender.
    pub(crate) fn begin_switch(&mut self, previous: u64, eligible: impl Fn(u64) -> bool) -> bool {
        if !self.can_send(previous) {
            return false;
        }
        let successors: HashSet<_> = self
            .candidates
            .iter()
            .copied()
            .filter(|&id| id > previous && eligible(id))
            .collect();
        if successors.is_empty() {
            return false;
        }
        self.candidates.remove(&previous);
        self.owner = Owner::Switching {
            previous,
            successors,
        };
        true
    }

    pub(crate) fn switching(&self) -> bool {
        matches!(self.owner, Owner::Switching { .. })
    }

    /// The supervisor verified a new reader from the upper pane.
    pub(crate) fn handoff(&mut self, connection: u64) -> Option<u64> {
        let previous = match self.owner {
            Owner::Held(id) => id,
            Owner::Switching {
                previous,
                ref successors,
            } if successors.contains(&connection) => previous,
            _ => return None,
        };
        if connection <= previous || !self.candidates.contains(&connection) {
            return None;
        }
        self.candidates.remove(&previous);
        self.owner = Owner::Held(connection);
        Some(previous)
    }

    /// True only on owner loss: stop the panel and invalidate all ACKs.
    /// No handoff is possible after this final disconnect.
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
    fn eof_only_leaves_room_for_an_already_registered_successor() {
        let mut grant = SenderGrant::default();
        grant.register(1);
        grant.register(2);
        assert!(grant.claim(2));
        assert!(!grant.begin_switch(2, |_| true));
        grant.register(3);
        assert!(!grant.begin_switch(2, |_| false));
        grant.register(4);
        assert!(grant.begin_switch(2, |id| id == 4));
        assert!(grant.switching());
        assert!(!grant.can_send(2));
        assert!(!grant.claim(4));
        grant.register(5);
        assert_eq!(grant.handoff(5), None);
        assert_eq!(grant.handoff(3), None);
        assert_eq!(grant.handoff(1), None);
        assert_eq!(grant.handoff(4), Some(2));
        assert!(!grant.switching());
        assert!(grant.can_send(4));
    }

    #[test]
    fn handoff_requires_a_new_registered_reader_and_a_live_owner() {
        let mut grant = SenderGrant::default();
        for id in 1..=5 {
            grant.register(id);
        }
        assert_eq!(grant.handoff(2), None);
        assert!(grant.claim(2));
        assert_eq!(grant.handoff(1), None);
        assert_eq!(grant.handoff(2), None);
        assert_eq!(grant.handoff(6), None);
        assert_eq!(grant.handoff(3), Some(2));
        assert!(!grant.can_send(2));
        assert!(!grant.disconnect(2));
        assert!(grant.can_send(3));
        assert_eq!(grant.handoff(4), Some(3));
        assert!(grant.disconnect(4));
        assert_eq!(grant.handoff(5), None);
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
