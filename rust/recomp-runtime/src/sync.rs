//! Synchronization shared by the runtime's threads.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// A queue host threads hand work through (moodycamel's `BlockingConcurrentQueue`, as the
/// C++ uses it: first in, first out, with blocking and timed pops).
pub struct BlockingQueue<T> {
    queue: Mutex<VecDeque<T>>,
    available: Condvar,
}

impl<T> BlockingQueue<T> {
    pub const fn new() -> Self {
        Self {
            queue: Mutex::new(VecDeque::new()),
            available: Condvar::new(),
        }
    }

    pub fn push(&self, item: T) {
        lock(&self.queue).push_back(item);
        self.available.notify_one();
    }

    pub fn is_empty(&self) -> bool {
        lock(&self.queue).is_empty()
    }

    pub fn try_pop(&self) -> Option<T> {
        lock(&self.queue).pop_front()
    }

    pub fn pop(&self) -> T {
        let mut queue = self
            .available
            .wait_while(lock(&self.queue), |queue| queue.is_empty())
            .unwrap_or_else(|e| e.into_inner());
        queue.pop_front().expect("woken with an item")
    }

    /// Waits up to `timeout` for an item; a zero timeout only looks.
    pub fn pop_timeout(&self, timeout: Duration) -> Option<T> {
        let (mut queue, _) = self
            .available
            .wait_timeout_while(lock(&self.queue), timeout, |queue| queue.is_empty())
            .unwrap_or_else(|e| e.into_inner());
        queue.pop_front()
    }
}

impl<T> Default for BlockingQueue<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// A counting semaphore (moodycamel's `LightweightSemaphore`, as the C++ uses it).
#[derive(Default)]
pub struct Semaphore {
    count: Mutex<u64>,
    available: Condvar,
}

impl Semaphore {
    pub const fn new() -> Self {
        Self {
            count: Mutex::new(0),
            available: Condvar::new(),
        }
    }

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
