//! A ticket lets a browser do one thing here without the panel. Whoever has it can do that, so it is random, and
//! only its hash is kept.

use crate::settings::random;
use respaldo_protocol::sha256_hex;
use std::{collections::HashMap, sync::Mutex, time::Duration};
use tokio::time::Instant;

pub struct Tickets<T> {
    /// How long a ticket works after its last use.
    patience: Duration,
    given: Mutex<HashMap<String, (T, Instant)>>,
}

impl<T: Clone> Tickets<T> {
    pub fn new(patience: Duration) -> Self {
        Self { patience, given: Default::default() }
    }

    pub fn give(&self, what: T) -> String {
        let ticket = random();
        let mut given = self.given.lock().expect("tickets");
        given.retain(|_, (_, used)| used.elapsed() < self.patience);
        given.insert(sha256_hex(ticket.as_bytes()), (what, Instant::now()));
        ticket
    }

    pub fn show(&self, ticket: &str) -> Option<T> {
        let mut given = self.given.lock().expect("tickets");
        let (what, used) = given.get_mut(&sha256_hex(ticket.as_bytes()))?;
        if used.elapsed() >= self.patience {
            return None;
        }
        *used = Instant::now();
        Some(what.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_ticket_works_until_nobody_uses_it() {
        let tickets = Tickets::new(Duration::from_secs(60));
        let (used, forgotten) = (tickets.give(1), tickets.give(2));
        assert_eq!(tickets.show("something else"), None);
        for _ in 0..3 {
            tokio::time::advance(Duration::from_secs(59)).await;
            assert_eq!(tickets.show(&used), Some(1));
        }
        assert_eq!(tickets.show(&forgotten), None);
        tokio::time::advance(Duration::from_secs(60)).await;
        assert_eq!(tickets.show(&used), None);
    }
}
