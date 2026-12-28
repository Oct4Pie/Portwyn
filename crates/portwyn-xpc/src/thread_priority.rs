//! The class of the VMM's frame and sound threads.

#[cfg(target_os = "macos")]
pub(crate) const USER_INTERACTIVE: u32 = 0x21;

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
    #[cfg(test)]
    fn qos_class_self() -> u32;
}

/// For a thread every frame and key press passes, also when every core is
/// busy. It must sleep between them.
pub(crate) fn raise() {
    // SAFETY: it only changes the calling thread.
    #[cfg(target_os = "macos")]
    unsafe {
        pthread_set_qos_class_self_np(USER_INTERACTIVE, 0);
    }
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn current() -> u32 {
    // SAFETY: no preconditions.
    unsafe { qos_class_self() }
}
