//! When to tell the guest that the Mac is short of memory.
//!
//! Linux then gives its cold file cache back faster (`portwyn-memory-guard`).
//! What it was told runs out after `MAC_MEMORY_LEASE`, so it is repeated for as
//! long as the Mac stays short.

use std::time::{Duration, Instant};

use portwyn_protocol::{MAC_MEMORY_LEASE, MacMemory};

const CHECK: Duration = Duration::from_secs(1);

#[derive(Debug, Default)]
pub(crate) struct MacMemoryWatch {
    checked: Option<Instant>,
    sent: Option<(MacMemory, Instant)>,
}

impl MacMemoryWatch {
    /// The level the guest should be told now.
    pub(crate) fn due(
        &mut self,
        now: Instant,
        level: impl FnOnce() -> MacMemory,
    ) -> Option<MacMemory> {
        if self
            .checked
            .is_some_and(|checked| now.saturating_duration_since(checked) < CHECK)
        {
            return None;
        }
        self.checked = Some(now);
        let level = level();
        let due = match self.sent {
            None => level != MacMemory::Normal,
            Some((sent, at)) => {
                level != sent
                    || (level != MacMemory::Normal
                        && now.saturating_duration_since(at) >= MAC_MEMORY_LEASE / 3)
            }
        };
        due.then(|| {
            self.sent = Some((level, now));
            level
        })
    }
}

/// The level macOS sends its memory pressure notices for. Reading it takes one
/// system call and can't miss a change.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub(crate) fn level() -> MacMemory {
    let mut value = 0_u32;
    let mut size = size_of::<u32>();
    // SAFETY: a fixed name and a writable value of the size given.
    let status = unsafe {
        libc::sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            (&raw mut value).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    match value {
        2 if status == 0 => MacMemory::Warning,
        4 if status == 0 => MacMemory::Critical,
        _ => MacMemory::Normal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_changes_and_repeats_a_shortage() {
        let mut watch = MacMemoryWatch::default();
        let start = Instant::now();
        let mut at = |seconds, level| watch.due(start + Duration::from_secs(seconds), || level);
        assert_eq!(at(0, MacMemory::Normal), None);
        assert_eq!(at(1, MacMemory::Warning), Some(MacMemory::Warning));
        assert_eq!(at(2, MacMemory::Warning), None);
        assert_eq!(at(3, MacMemory::Critical), Some(MacMemory::Critical));
        let repeat = 3 + MAC_MEMORY_LEASE.as_secs() / 3;
        assert_eq!(at(repeat - 1, MacMemory::Critical), None);
        assert_eq!(at(repeat, MacMemory::Critical), Some(MacMemory::Critical));
        assert_eq!(at(repeat + 1, MacMemory::Normal), Some(MacMemory::Normal));
        assert_eq!(at(repeat + 100, MacMemory::Normal), None);
    }

    #[test]
    fn looks_once_a_second() {
        let mut watch = MacMemoryWatch::default();
        let start = Instant::now();
        assert_eq!(watch.due(start, || MacMemory::Normal), None);
        let soon = start + Duration::from_millis(999);
        assert_eq!(watch.due(soon, || unreachable!()), None);
    }
}
