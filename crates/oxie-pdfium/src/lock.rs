//! The lock around PDFium. Whoever waits for it lends its urgency to the thread that holds it, so
//! a page read on the side cannot keep the page on the screen waiting. Threads get it in turn:
//! one that reads page after page would otherwise take it again before another wakes up.

use std::cell::UnsafeCell;
use std::marker::PhantomData;
use std::mem::MaybeUninit;

const PTHREAD_MUTEX_POLICY_FAIRSHARE_NP: libc::c_int = 1;

unsafe extern "C" {
    fn pthread_mutexattr_setpolicy_np(attr: *mut libc::pthread_mutexattr_t, policy: libc::c_int) -> libc::c_int;
}

pub struct ApiLock(Box<UnsafeCell<libc::pthread_mutex_t>>);

// SAFETY: The system's lock is made to be used from several threads, and stays in one place.
unsafe impl Send for ApiLock {}
unsafe impl Sync for ApiLock {}

/// Holds the lock until it is dropped, which has to happen on the same thread.
pub struct ApiGuard<'a>(&'a ApiLock, PhantomData<*const ()>);

impl ApiLock {
    pub fn new() -> Self {
        let lock = Self(Box::new(UnsafeCell::new(libc::PTHREAD_MUTEX_INITIALIZER)));
        let mut attr = MaybeUninit::uninit();
        // SAFETY: The attributes are set up before they are used, and nobody has the lock yet.
        let made = unsafe {
            libc::pthread_mutexattr_init(attr.as_mut_ptr());
            pthread_mutexattr_setpolicy_np(attr.as_mut_ptr(), PTHREAD_MUTEX_POLICY_FAIRSHARE_NP);
            let made = libc::pthread_mutex_init(lock.0.get(), attr.as_ptr());
            libc::pthread_mutexattr_destroy(attr.as_mut_ptr());
            made
        };
        assert_eq!(made, 0, "the lock around PDFium");
        lock
    }

    #[must_use]
    pub fn lock(&self) -> ApiGuard<'_> {
        // SAFETY: The lock lives as long as `self`.
        let taken = unsafe { libc::pthread_mutex_lock(self.0.get()) };
        assert_eq!(taken, 0, "the lock around PDFium");
        ApiGuard(self, PhantomData)
    }
}

impl Drop for ApiGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: This thread took the lock, as the guard cannot be sent to another one.
        unsafe { libc::pthread_mutex_unlock(self.0.0.get()) };
    }
}

impl Drop for ApiLock {
    fn drop(&mut self) {
        // SAFETY: Guards borrow the lock, so nobody has it any more.
        unsafe { libc::pthread_mutex_destroy(self.0.get()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_at_a_time() {
        struct Count(ApiLock, UnsafeCell<u32>);
        unsafe impl Sync for Count {}
        let count = Count(ApiLock::new(), UnsafeCell::new(0));
        let count = &count;
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(move || {
                    for _ in 0..10_000 {
                        let _guard = count.0.lock();
                        unsafe { *count.1.get() += 1 };
                    }
                });
            }
        });
        assert_eq!(unsafe { *count.1.get() }, 40_000);
    }
}
