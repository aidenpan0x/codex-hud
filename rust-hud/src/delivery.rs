//! Nonblocking delivery for one visible connection and generation at a time.
use crate::wire::{Key, Snapshot};

const WRITE_MS: u64 = 100;
const ACK_MS: u64 = 1_000;
const LEASE_MS: u64 = 2_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Healthy,
    Fault,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Writing {
        key: Key,
        deadline: u64,
    },
    AwaitingAck {
        key: Key,
        deadline: u64,
    },
    Fault,
}

/// Use monotonic milliseconds throughout. Offer only while visible, using
/// distinct keys. Reset before hiding or changing connection or generation.
#[derive(Default)]
pub struct Delivery {
    phase: Phase,
    pending: Option<Snapshot>,
    confirmed_at: Option<u64>,
}

impl Delivery {
    /// Hand the returned frame to the writer immediately. Until its ACK,
    /// further offers replace only the pending frame.
    pub fn offer(&mut self, frame: Snapshot, now: u64) -> Option<Snapshot> {
        if self.tick(now) == Health::Fault {
            return None;
        }
        if !matches!(self.phase, Phase::Idle) {
            self.pending = Some(frame);
            return None;
        }
        self.phase = Phase::Writing {
            key: frame.key.clone(),
            deadline: now.saturating_add(WRITE_MS),
        };
        Some(frame)
    }

    /// Report completion of the entire current frame, including its newline.
    pub fn written(&mut self, now: u64) {
        self.tick(now);
        if let Phase::Writing { key, .. } = &self.phase {
            self.phase = Phase::AwaitingAck {
                key: key.clone(),
                deadline: now.saturating_add(ACK_MS),
            };
        }
    }

    /// The first matching ACK releases the writer. Dispatch the returned
    /// frame just as for an immediate offer.
    pub fn ack(&mut self, key: &Key, now: u64) -> Option<Snapshot> {
        self.tick(now);
        if !matches!(&self.phase, Phase::AwaitingAck { key: expected, .. } if expected == key) {
            return None;
        }
        self.confirmed_at = Some(now);
        self.phase = Phase::Idle;
        let next = self.pending.take()?;
        self.offer(next, now)
    }

    /// Schedule tick independently of writer progress. Idle has no timeout.
    pub fn deadline(&self) -> Option<u64> {
        match self.phase {
            Phase::Writing { deadline, .. } | Phase::AwaitingAck { deadline, .. } => Some(deadline),
            Phase::Idle | Phase::Fault => None,
        }
    }

    fn expired(&self, now: u64) -> bool {
        self.deadline().is_some_and(|deadline| now >= deadline)
    }

    pub fn tick(&mut self, now: u64) -> Health {
        if self.expired(now) {
            self.reset();
            self.phase = Phase::Fault;
        }
        if matches!(self.phase, Phase::Fault) {
            Health::Fault
        } else {
            Health::Healthy
        }
    }

    /// A request may run before the timer callback at the same instant.
    pub fn suppress(&self, now: u64) -> bool {
        !self.expired(now)
            && self
                .confirmed_at
                .is_some_and(|at| now.saturating_sub(at) < LEASE_MS)
    }

    /// Cancel the old writer and disregard its callbacks before offering
    /// on a new connection. A transport fault is terminal for the session.
    pub fn reset(&mut self) {
        if !matches!(self.phase, Phase::Fault) {
            *self = Self::default();
        }
    }
}
