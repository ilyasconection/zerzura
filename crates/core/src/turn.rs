//! One screen, several sessions: a session uses it for one whole series of steps, then the next one may.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::{Cancel, Result, lock};

/// How soon a waiting session notices that its call was cancelled.
const LOOK_AGAIN: Duration = Duration::from_millis(20);

#[derive(Default)]
struct Queue {
    /// In order of arrival. The first one has the screen.
    tickets: VecDeque<u64>,
    next: u64,
    /// Who had the screen last.
    last: Option<String>,
}

#[derive(Clone, Default)]
pub struct Turns(Arc<(Mutex<Queue>, Condvar)>);

/// The screen belongs to the holder until this is dropped.
pub struct Turn {
    turns: Turns,
    ticket: u64,
    others: bool,
    /// Who had the screen before.
    before: Option<String>,
}

impl Turns {
    /// Waits for the screen. First come, first served.
    pub fn take(&self, session: &str, cancel: &Cancel) -> Result<Turn> {
        let (queue, changed) = &*self.0;
        let mut q = lock(queue);
        let ticket = q.next;
        q.next += 1;
        q.tickets.push_back(ticket);
        // Dropping it on the way out leaves the queue, also when cancelled.
        let mut turn = Turn { turns: self.clone(), ticket, others: false, before: None };
        loop {
            if let Err(stopped) = cancel.check() {
                drop(q);
                return Err(stopped);
            }
            if q.tickets.front() == Some(&ticket) {
                turn.others = q.last.as_deref().is_some_and(|last| last != session);
                turn.before = q.last.replace(session.to_owned());
                return Ok(turn);
            }
            q = changed.wait_timeout(q, LOOK_AGAIN).unwrap_or_else(|poisoned| poisoned.into_inner()).0;
        }
    }

    /// Whether this session was the last one to use the screen, or nobody was.
    pub fn was_last(&self, session: &str) -> bool {
        lock(&self.0.0).last.as_deref().is_none_or(|last| last == session)
    }
}

impl Turn {
    /// Whether another session had the screen just before, so another window may be in front.
    pub fn follows_another(&self) -> bool {
        self.others
    }

    /// For a turn in which nothing was done, so the screen is still as the one before left it.
    pub fn give_back(mut self) {
        lock(&self.turns.0.0).last = self.before.take();
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let (queue, changed) = &*self.turns.0;
        lock(queue).tickets.retain(|ticket| *ticket != self.ticket);
        changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::thread;
    use std::time::Instant;

    #[test]
    fn many_sessions_never_mix_their_steps() {
        let turns = Turns::default();
        let steps = Mutex::new(Vec::new());
        let start = Barrier::new(12);
        thread::scope(|scope| {
            for session in 0..12 {
                let (turns, steps, start) = (&turns, &steps, &start);
                scope.spawn(move || {
                    start.wait();
                    for round in 0..15 {
                        let _turn = turns.take(&session.to_string(), &Cancel::new()).unwrap();
                        for step in 0..4 {
                            steps.lock().unwrap().push((session, round, step));
                            thread::yield_now();
                        }
                    }
                });
            }
        });
        let steps = steps.into_inner().unwrap();
        assert_eq!(steps.len(), 12 * 15 * 4);
        for turn in steps.chunks(4) {
            let (session, round, _) = turn[0];
            assert_eq!(turn, [0, 1, 2, 3].map(|step| (session, round, step)));
        }
    }

    #[test]
    fn who_comes_first_is_served_first() {
        let turns = Turns::default();
        let served = Mutex::new(Vec::new());
        let first = turns.take("first", &Cancel::new()).unwrap();
        thread::scope(|scope| {
            for n in 0..6 {
                let (waiting, served) = (turns.clone(), &served);
                scope.spawn(move || {
                    let _turn = waiting.take(&n.to_string(), &Cancel::new()).unwrap();
                    served.lock().unwrap().push(n);
                });
                while lock(&turns.0.0).tickets.len() < n + 2 {
                    thread::yield_now();
                }
            }
            drop(first);
        });
        assert_eq!(served.into_inner().unwrap(), [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_waiting_session_can_be_cancelled_and_leaves_the_queue() {
        let turns = Turns::default();
        let held = turns.take("a", &Cancel::new()).unwrap();
        let cancel = Cancel::new();
        let (waiting, stop) = (turns.clone(), cancel.clone());
        let started = Instant::now();
        let waiter = thread::spawn(move || waiting.take("b", &stop).err());
        thread::sleep(Duration::from_millis(30));
        cancel.cancel();
        assert_eq!(waiter.join().unwrap(), Some(crate::Error::stopped()));
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(held);
        assert!(!turns.take("a", &Cancel::new()).unwrap().follows_another(), "a cancelled wait is not a use of the screen");
    }

    #[test]
    fn a_session_learns_that_another_one_was_in_between() {
        let turns = Turns::default();
        let take = |session| turns.take(session, &Cancel::new()).unwrap().follows_another();
        assert!(!take("a"));
        assert!(!take("a"));
        assert!(take("b"));
        assert!(!turns.was_last("a"));
        assert!(take("a"));
        assert!(turns.was_last("a"));
    }

    #[test]
    fn a_turn_that_was_not_used_leaves_no_trace() {
        let turns = Turns::default();
        let take = |session| turns.take(session, &Cancel::new()).unwrap();
        take("a").give_back();
        assert!(!take("b").follows_another());
        take("a").give_back();
        assert!(turns.was_last("b"));
        assert!(!take("b").follows_another());
        assert!(take("a").follows_another());
    }

    #[test]
    fn the_screen_is_free_again_after_a_panic() {
        let turns = Turns::default();
        let other = turns.clone();
        let _ = thread::spawn(move || {
            let _turn = other.take("a", &Cancel::new()).unwrap();
            std::panic::resume_unwind(Box::new("test"));
        })
        .join();
        assert!(turns.take("b", &Cancel::new()).is_ok());
    }
}
