//! Explicit lock-poison recovery helpers for `std::sync::{Mutex, RwLock}`.

use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Extension trait for `std::sync::Mutex` that recovers the inner guard if poisoned.
pub trait MutexExt<T> {
    /// Acquire the mutex, recovering the inner value if a previous holder panicked.
    fn lock_ignore_poison(&self) -> MutexGuard<'_, T>;
}

impl<T> MutexExt<T> for Mutex<T> {
    #[inline]
    fn lock_ignore_poison(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Extension trait for `std::sync::RwLock` that recovers the inner guard if poisoned.
pub trait RwLockExt<T> {
    /// Acquire a read guard, recovering the inner value if a previous writer panicked.
    fn read_ignore_poison(&self) -> RwLockReadGuard<'_, T>;
    /// Acquire a write guard, recovering the inner value if a previous writer panicked.
    fn write_ignore_poison(&self) -> RwLockWriteGuard<'_, T>;
}

impl<T> RwLockExt<T> for RwLock<T> {
    #[inline]
    fn read_ignore_poison(&self) -> RwLockReadGuard<'_, T> {
        self.read().unwrap_or_else(|e| e.into_inner())
    }

    #[inline]
    fn write_ignore_poison(&self) -> RwLockWriteGuard<'_, T> {
        self.write().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn mutex_recovers_after_poison() {
        let m = Arc::new(Mutex::new(10u32));
        let m2 = Arc::clone(&m);
        let _ = std::thread::spawn(move || {
            let mut guard = m2.lock().unwrap();
            *guard = 42;
            panic!("intentional poison");
        })
        .join();
        assert!(m.is_poisoned());
        assert_eq!(*m.lock_ignore_poison(), 42);
    }

    #[test]
    fn rwlock_recovers_after_poison() {
        let rw = Arc::new(RwLock::new(1u32));
        let rw2 = Arc::clone(&rw);
        let _ = std::thread::spawn(move || {
            let mut guard = rw2.write().unwrap();
            *guard = 99;
            panic!("intentional poison");
        })
        .join();
        assert!(rw.is_poisoned());
        assert_eq!(*rw.read_ignore_poison(), 99);
        *rw.write_ignore_poison() = 100;
        assert_eq!(*rw.read_ignore_poison(), 100);
    }
}
