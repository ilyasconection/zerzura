//! Everything Zerzura decides, without a single call to an operating system.
//! What touches the desktop goes through [`platform::Platform`], and what the user
//! sees of Zerzura itself goes through [`presence::Presence`].

use std::sync::{Mutex, MutexGuard, PoisonError};

pub mod admin;
pub mod bridge;
pub mod cancel;
pub mod config;
pub mod consent;
pub mod error;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod files;
pub mod find;
pub mod guard;
pub mod hand;
pub mod in_use;
pub mod install;
pub mod log;
pub mod mode;
pub mod platform;
pub mod presence;
pub mod program;
pub mod recipe;
pub mod record;
pub mod secrets;
pub mod server;
pub mod session;
pub mod settle;
pub mod skills;
pub mod strings;
pub mod style;
pub mod tools;
pub mod turn;
pub mod update;

pub use cancel::Cancel;
pub use error::{Error, ErrorKind, Result};

/// One tool that panicked must not make every later call fail.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
