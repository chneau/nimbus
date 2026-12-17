use std::ptr::NonNull;

#[cfg(doc)]
use crate::AndroidApp;

pub struct AndroidAppWaker {
    looper: NonNull<ndk_sys::ALooper>,
}

impl Clone for AndroidAppWaker {
    fn clone(&self) -> Self {
        unsafe { ndk_sys::ALooper_acquire(self.looper.as_ptr()) }
        Self {
            looper: self.looper,
        }
    }
}

impl Drop for AndroidAppWaker {
    fn drop(&mut self) {
        unsafe { ndk_sys::ALooper_release(self.looper.as_ptr()) }
    }
}

unsafe impl Send for AndroidAppWaker {}
unsafe impl Sync for AndroidAppWaker {}

impl AndroidAppWaker {

    pub(crate) unsafe fn new(looper: *mut ndk_sys::ALooper) -> Self {
        assert!(!looper.is_null(), "looper pointer must not be null");
        unsafe {

            ndk_sys::ALooper_acquire(looper);
            AndroidAppWaker {
                looper: NonNull::new_unchecked(looper),
            }
        }
    }

    pub fn wake(&self) {
        unsafe {
            ndk_sys::ALooper_wake(self.looper.as_ptr());
        }
    }
}
