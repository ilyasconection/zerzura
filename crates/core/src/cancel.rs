use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::{Error, Result};

/// Tells running work to end. Clones share the same state, and it never goes back.
#[derive(Clone, Default)]
pub struct Cancel(Arc<(Mutex<bool>, Condvar)>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        *self.0.0.lock().unwrap() = true;
        self.0.1.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        *self.0.0.lock().unwrap()
    }

    /// Call this before every action that reaches the desktop.
    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() { Err(Error::stopped()) } else { Ok(()) }
    }

    /// Waits, and returns at once with an error when cancelled meanwhile.
    pub fn sleep(&self, time: Duration) -> Result<()> {
        let guard = self.0.0.lock().unwrap();
        let (cancelled, _) = self.0.1.wait_timeout_while(guard, time, |cancelled| !*cancelled).unwrap();
        if *cancelled { Err(Error::stopped()) } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_wait_ends_as_soon_as_it_is_cancelled() {
        let cancel = Cancel::new();
        let other = cancel.clone();
        let started = Instant::now();
        let waiting = std::thread::spawn(move || other.sleep(Duration::from_secs(20)));
        std::thread::sleep(Duration::from_millis(20));
        cancel.cancel();
        assert_eq!(waiting.join().unwrap(), Err(Error::stopped()));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(cancel.check().is_err());
    }
}
