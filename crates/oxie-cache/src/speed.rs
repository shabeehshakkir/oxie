//! Which cores a thread runs on. Apple silicon has fast ones and ones that save energy, and macOS
//! chooses by how urgent a thread says its work is.

use std::os::unix::thread::JoinHandleExt;
use std::ptr::NonNull;
use std::thread::JoinHandle;

use libc::qos_class_t::{QOS_CLASS_BACKGROUND, QOS_CLASS_USER_INITIATED};

#[repr(C)]
struct Override {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn pthread_override_qos_class_start_np(thread: libc::pthread_t, class: libc::qos_class_t, relative: libc::c_int) -> *mut Override;
    fn pthread_override_qos_class_end_np(started: *mut Override) -> libc::c_int;
}

/// Say whether what this thread does next can take its time. Only the background class is kept to
/// the cores that save energy; the others use whichever are free.
pub fn set(unhurried: bool) {
    let class = if unhurried { QOS_CLASS_BACKGROUND } else { QOS_CLASS_USER_INITIATED };
    // SAFETY: This only concerns the calling thread.
    unsafe { libc::pthread_set_qos_class_self_np(class, 0) };
}

/// Keeps another thread fast until it is dropped.
pub struct Push(NonNull<Override>);

// SAFETY: macOS lets any thread end what another one started.
unsafe impl Send for Push {}

pub fn push(thread: &JoinHandle<()>) -> Option<Push> {
    // SAFETY: The handle has not been joined, so the thread is still known.
    NonNull::new(unsafe { pthread_override_qos_class_start_np(thread.as_pthread_t(), QOS_CLASS_USER_INITIATED, 0) }).map(Push)
}

impl Drop for Push {
    fn drop(&mut self) {
        // SAFETY: It was started once and is ended once.
        unsafe { pthread_override_qos_class_end_np(self.0.as_ptr()) };
    }
}
