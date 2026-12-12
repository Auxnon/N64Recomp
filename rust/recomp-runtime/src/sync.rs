//! Synchronization shared by the runtime's threads.

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// A counting semaphore (moodycamel's `LightweightSemaphore`, as the C++ uses it).
#[derive(Default)]
pub struct Semaphore {
    count: Mutex<u64>,
    available: Condvar,
}

impl Semaphore {
    pub fn signal(&self) {
        *lock(&self.count) += 1;
        self.available.notify_one();
    }

    /// Takes one count, waiting up to `timeout`. Returns whether it got one.
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        let count = lock(&self.count);
        let (mut count, _) = self
            .available
            .wait_timeout_while(count, timeout, |count| *count == 0)
            .unwrap_or_else(|e| e.into_inner());
        if *count == 0 {
            return false;
        }
        *count -= 1;
        true
    }

    pub fn wait(&self) {
        let count = lock(&self.count);
        let mut count = self
            .available
            .wait_while(count, |count| *count == 0)
            .unwrap_or_else(|e| e.into_inner());
        *count -= 1;
    }

    pub fn try_wait(&self) -> bool {
        let mut count = lock(&self.count);
        if *count == 0 {
            return false;
        }
        *count -= 1;
        true
    }
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}
