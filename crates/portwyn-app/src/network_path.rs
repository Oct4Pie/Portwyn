//! What macOS says about the network, for background fetches that can wait.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Network {
    Open,
    /// Expensive (a phone's hotspot) or in Low Data Mode.
    Metered,
    Missing,
}

/// The newest path. `Open` until macOS has reported one.
#[cfg(any(test, not(target_os = "macos")))]
pub(crate) fn current() -> Network {
    Network::Open
}

#[cfg(all(target_os = "macos", not(test)))]
pub(crate) use monitor::current;

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
mod monitor {
    use super::Network;
    use block2::{Block, RcBlock};
    use objc2::runtime::AnyObject;
    use std::sync::Once;
    use std::sync::atomic::{AtomicU8, Ordering};

    #[link(name = "Network", kind = "framework")]
    unsafe extern "C" {
        fn nw_path_monitor_create() -> *mut AnyObject;
        fn nw_path_monitor_set_queue(monitor: *mut AnyObject, queue: *mut AnyObject);
        fn nw_path_monitor_set_update_handler(
            monitor: *mut AnyObject,
            handler: &Block<dyn Fn(*mut AnyObject)>,
        );
        fn nw_path_monitor_start(monitor: *mut AnyObject);
        fn nw_path_get_status(path: *mut AnyObject) -> i32;
        fn nw_path_is_expensive(path: *mut AnyObject) -> bool;
        fn nw_path_is_constrained(path: *mut AnyObject) -> bool;
        fn dispatch_get_global_queue(identifier: isize, flags: usize) -> *mut AnyObject;
    }

    const QOS_CLASS_UTILITY: isize = 0x11;
    /// `nw_path_status_unsatisfied`.
    const UNSATISFIED: i32 = 2;

    static NEWEST: AtomicU8 = AtomicU8::new(0);

    pub(crate) fn current() -> Network {
        static START: Once = Once::new();
        START.call_once(start);
        match NEWEST.load(Ordering::Relaxed) {
            1 => Network::Metered,
            2 => Network::Missing,
            _ => Network::Open,
        }
    }

    fn start() {
        let handler = RcBlock::new(|path: *mut AnyObject| {
            // SAFETY: macOS passes a live path for the length of the call.
            let newest = unsafe {
                if nw_path_get_status(path) == UNSATISFIED {
                    2
                } else {
                    u8::from(nw_path_is_expensive(path) || nw_path_is_constrained(path))
                }
            };
            NEWEST.store(newest, Ordering::Relaxed);
        });
        // SAFETY: the monitor lives as long as the process, and the functions
        // retain the queue and copy the block.
        unsafe {
            let monitor = nw_path_monitor_create();
            if monitor.is_null() {
                return;
            }
            nw_path_monitor_set_queue(monitor, dispatch_get_global_queue(QOS_CLASS_UTILITY, 0));
            nw_path_monitor_set_update_handler(monitor, &handler);
            nw_path_monitor_start(monitor);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn macos_reports_a_path() {
            NEWEST.store(9, Ordering::Relaxed);
            let _ = current();
            for _ in 0..100 {
                if NEWEST.load(Ordering::Relaxed) != 9 {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("no path reported");
        }
    }
}
