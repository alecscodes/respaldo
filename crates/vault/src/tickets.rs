//! A ticket lets a browser do one thing here without the panel. Whoever has it can do that, so it is random, and
//! only its hash is kept.

use crate::settings::random;
use respaldo_protocol::{account, sha256_hex};
use std::{collections::HashMap, sync::Mutex, time::Duration};
use tokio::time::Instant;

/// How many an account can have. For another one, that which nobody has used for the longest time goes.
const MOST: usize = 20;

pub struct Tickets<T> {
    /// How long a ticket works after its last use.
    patience: Duration,
    given: Mutex<HashMap<String, Given<T>>>,
}

struct Given<T> {
    account: String,
    what: T,
    used: Instant,
}

impl<T: Clone> Tickets<T> {
    pub fn new(patience: Duration) -> Self {
        Self { patience, given: Default::default() }
    }

    pub fn give(&self, app: &str, what: T) -> String {
        let (ticket, account) = (random(), account(app).unwrap_or_default().to_string());
        let mut given = self.given.lock().expect("tickets");
        given.retain(|_, given| given.used.elapsed() < self.patience);
        let own = given.iter().filter(|(_, given)| given.account == account);
        if own.clone().count() >= MOST {
            let oldest = own.min_by_key(|(_, given)| given.used).map(|(hash, _)| hash.clone());
            given.remove(&oldest.expect("there are some"));
        }
        given.insert(sha256_hex(ticket.as_bytes()), Given { account, what, used: Instant::now() });
        ticket
    }

    pub fn show(&self, ticket: &str) -> Option<T> {
        let mut given = self.given.lock().expect("tickets");
        let given = given.get_mut(&sha256_hex(ticket.as_bytes()))?;
        if given.used.elapsed() >= self.patience {
            return None;
        }
        given.used = Instant::now();
        Some(given.what.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_ticket_works_until_nobody_uses_it() {
        let tickets = Tickets::new(Duration::from_secs(60));
        let (used, forgotten) = (tickets.give("me.site", 1), tickets.give("me.site", 2));
        assert_eq!(tickets.show("something else"), None);
        for _ in 0..3 {
            tokio::time::advance(Duration::from_secs(59)).await;
            assert_eq!(tickets.show(&used), Some(1));
        }
        assert_eq!(tickets.show(&forgotten), None);
        tokio::time::advance(Duration::from_secs(60)).await;
        assert_eq!(tickets.show(&used), None);
    }

    #[tokio::test(start_paused = true)]
    async fn an_account_has_20_tickets_at_most_and_loses_the_one_that_it_uses_least() {
        let tickets = Tickets::new(Duration::from_secs(60));
        let give = async |app: &str| {
            tokio::time::advance(Duration::from_secs(1)).await;
            tickets.give(app, app.to_string())
        };
        let other = give("you.site").await;
        let (used, idle) = (give("me.site").await, give("me.shop").await);
        for _ in 0..18 {
            give("me.site").await;
        }
        assert!(tickets.show(&used).is_some());
        give("me.site").await;
        assert_eq!([&used, &idle, &other].map(|ticket| tickets.show(ticket).is_some()), [true, false, true]);
    }
}
