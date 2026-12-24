//! The thread that reads the stream's packets goes ahead of ordinary work on this computer: a
//! reader that waits for a turn lets the socket's buffer and the queue behind it fill up.

/// Raises the calling thread. Best effort: Linux refuses it without the right to.
#[allow(clippy::needless_return)]
pub fn raise() {
    #[cfg(windows)]
    // SAFETY: the pseudo handle is always this thread.
    unsafe {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThread() -> isize;
            fn SetThreadPriority(thread: isize, priority: i32) -> i32;
        }
        SetThreadPriority(GetCurrentThread(), 2); // THREAD_PRIORITY_HIGHEST
    }
    #[cfg(target_os = "macos")]
    // SAFETY: only touches the calling thread's class.
    unsafe {
        unsafe extern "C" {
            fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
        }
        pthread_set_qos_class_self_np(0x21, 0); // QOS_CLASS_USER_INTERACTIVE
    }
    #[cfg(target_os = "linux")]
    // SAFETY: plain values; 0 is the calling thread on Linux.
    unsafe {
        unsafe extern "C" {
            fn setpriority(which: i32, who: u32, priority: i32) -> i32;
        }
        setpriority(0, 0, -10); // PRIO_PROCESS
    }
}

/// Puts the calling thread back among ordinary work.
#[cfg(target_os = "macos")]
pub fn lower() {
    // SAFETY: only touches the calling thread's class.
    unsafe {
        unsafe extern "C" {
            fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
        }
        pthread_set_qos_class_self_np(0x15, 0); // QOS_CLASS_DEFAULT
    }
}
