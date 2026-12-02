//! Locking that survives a panic elsewhere.
//!
//! `Mutex::lock().unwrap()` turns one panic on one thread into a panic on
//! every later thread that touches the same lock, including the threads
//! that stop a recording and finish its bookkeeping. Everything guarded
//! here is either a plain value that is replaced whole (an `Option`, a
//! flag, an `Instant`) or the SQLite store, which keeps itself consistent
//! through its own transactions. So after a poisoning the right move is to
//! take the guard and carry on.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

pub trait LockExt<T> {
    /// Lock, recovering the guard if another thread panicked while holding it.
    fn lock_safe(&self) -> MutexGuard<'_, T>;
}

impl<T> LockExt<T> for Mutex<T> {
    fn lock_safe(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `Condvar::wait_timeout` with the same recovery.
pub fn wait_timeout_safe<'a, T>(
    cvar: &Condvar,
    guard: MutexGuard<'a, T>,
    timeout: Duration,
) -> MutexGuard<'a, T> {
    match cvar.wait_timeout(guard, timeout) {
        Ok((guard, _)) => guard,
        Err(poisoned) => poisoned.into_inner().0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn a_poisoned_lock_is_recovered_with_its_value() {
        let shared = Arc::new(Mutex::new(41));
        let poisoner = shared.clone();
        let _ = std::thread::spawn(move || {
            let mut guard = poisoner.lock().unwrap();
            *guard += 1;
            panic!("poison the lock on purpose");
        })
        .join();
        assert!(shared.lock().is_err(), "the lock should be poisoned");
        assert_eq!(*shared.lock_safe(), 42);
    }

    #[test]
    fn waiting_on_a_poisoned_lock_returns_the_guard() {
        let pair = Arc::new((Mutex::new(false), Condvar::new()));
        let poisoner = pair.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.0.lock().unwrap();
            panic!("poison the lock on purpose");
        })
        .join();
        let guard = pair.0.lock_safe();
        let guard = wait_timeout_safe(&pair.1, guard, Duration::from_millis(10));
        assert!(!*guard);
    }
}
