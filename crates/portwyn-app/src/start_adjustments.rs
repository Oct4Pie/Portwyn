//! Settings that don't fit this Mac start anyway, adjusted, with a warning.
//!
//! A preferences file carried over from a bigger Mac, a shared folder on an
//! unplugged drive or a Memory choice raised past Graphics memory are not
//! reasons to refuse a start. Values Portwyn can't read still block (see
//! `SettingsModel::validate_vm_resources`).

use crate::settings_resources::HostResources;
use crate::storage_capacity::memory_label;
use portwyn_core::{AppPreferences, VmPreferences};
use std::path::Path;

/// What a boot uses instead of the saved settings, and why.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct StartAdjustments {
    pub notices: Vec<String>,
}

impl StartAdjustments {
    /// One line for the Portwyn window, or `None` when nothing changed.
    pub fn notice(&self) -> Option<String> {
        (!self.notices.is_empty()).then(|| self.notices.join("\n"))
    }
}

/// Fit CPU cores and Memory to this Mac's limits and leave out shared
/// folders that aren't there. Graphics memory is fitted later, from the
/// adjusted Memory (`vm_service::boot_graphics_memory_mib`).
pub(crate) fn adjust_for_this_mac(
    preferences: &mut AppPreferences,
    host: Option<HostResources>,
    folder_present: impl Fn(&Path) -> bool,
) -> StartAdjustments {
    let mut adjustments = StartAdjustments::default();
    let vm = &mut preferences.vm;
    if let Some(host) = host {
        let max_cpus = u8::try_from(host.max_cpus()).unwrap_or(u8::MAX);
        if vm.cpus > max_cpus {
            adjustments.notices.push(cpu_notice(vm.cpus, max_cpus));
            vm.cpus = max_cpus;
        }
        let max_memory = host.max_memory_mib().max(1024);
        if vm.memory_mib > max_memory {
            adjustments
                .notices
                .push(memory_notice(vm.memory_mib, max_memory));
            vm.memory_mib = max_memory;
        }
    }
    vm.shared_folders.retain(|folder| {
        let present = folder_present(&folder.path);
        if !present {
            adjustments.notices.push(format!(
                "The shared folder “{}” wasn’t found, so Portwyn started without it.",
                folder.name
            ));
        }
        present
    });
    adjustments
}

fn cpu_notice(saved: u8, used: u8) -> String {
    format!("Portwyn uses {used} CPU cores. {saved} is more than this Mac can spare.")
}

fn memory_notice(saved: u32, used: u32) -> String {
    if used == portwyn_core::MAX_GUEST_MEMORY_MIB {
        return format!(
            "Memory is set to {}. Portwyn can use up to {}, so it uses that.",
            memory_label(saved),
            memory_label(used)
        );
    }
    format!(
        "Portwyn uses {} of memory. {} is more than this Mac can spare.",
        memory_label(used),
        memory_label(saved)
    )
}

/// The Settings warning for CPU and memory choices. `None` for every
/// first-launch default.
pub(crate) fn resource_warning(host: HostResources, vm: &VmPreferences) -> Option<String> {
    let mut lines = Vec::new();
    let max_cpus = u8::try_from(host.max_cpus()).unwrap_or(u8::MAX);
    if vm.cpus > max_cpus {
        lines.push(cpu_notice(vm.cpus, max_cpus));
    }
    let guest = vm.memory_mib.min(host.max_memory_mib().max(1024));
    if vm.memory_mib > guest {
        lines.push(memory_notice(vm.memory_mib, guest));
    }
    let limit = host.graphics_memory_limit_mib(guest);
    let graphics = host.effective_graphics_memory_mib(guest, vm.graphics_memory_mib);
    if !host.memory_pair_fits(guest, vm.graphics_memory_mib) {
        lines.push(format!(
            "Graphics memory is reduced to {} so macOS keeps enough memory.",
            memory_label(limit.max(portwyn_core::MIN_GRAPHICS_MEMORY_MIB))
        ));
    } else if u64::from(guest) + u64::from(graphics) + host.macos_reserve_mib() > host.memory_mib {
        lines.push(
            "This leaves macOS little memory. Your Mac may slow down while games run.".into(),
        );
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use portwyn_core::SharedFolder;

    fn mac(cores: usize, memory_mib: u64) -> HostResources {
        HostResources {
            cores,
            memory_mib,
            gpu_working_set_mib: memory_mib * 2 / 3,
            drive_gib: 228,
            display_pixels: None,
        }
    }

    fn vm(cpus: u8, memory_mib: u32, graphics_memory_mib: u32) -> VmPreferences {
        let mut vm = AppPreferences::default().vm;
        vm.cpus = cpus;
        vm.memory_mib = memory_mib;
        vm.graphics_memory_mib = graphics_memory_mib;
        vm
    }

    #[test]
    fn first_launch_defaults_never_warn() {
        for (cores, memory) in [(8, 8192), (8, 16_384), (10, 24_576), (12, 36_864)] {
            let host = mac(cores, memory);
            let defaults = vm(host.default_cpus(), host.default_memory_mib(), 0);
            assert_eq!(resource_warning(host, &defaults), None, "{memory}");
        }
    }

    #[test]
    fn risky_and_oversized_choices_warn_in_plain_words() {
        let air = mac(8, 8192);
        // 8 GB of Linux memory plus 6 GB of graphics leaves macOS 2 GB.
        assert_eq!(
            resource_warning(mac(8, 16_384), &vm(4, 8192, 6144)).unwrap(),
            "This leaves macOS little memory. Your Mac may slow down while games run."
        );
        // 2 GB of graphics memory, offered on 8 GB Macs before.
        assert_eq!(
            resource_warning(air, &vm(4, 4096, 2048)).unwrap(),
            "Graphics memory is reduced to 1 GB so macOS keeps enough memory."
        );
        // Settings carried over from a 32 GB Mac.
        let warning = resource_warning(air, &vm(8, 16_384, 8192)).unwrap();
        assert!(warning.contains("Portwyn uses 6 CPU cores. 8 is more than this Mac can spare."));
        assert!(
            warning.contains("Portwyn uses 4 GB of memory. 16 GB is more than this Mac can spare.")
        );
        assert!(warning.contains("Graphics memory is reduced to 1 GB"));
    }

    #[test]
    fn a_start_fits_this_mac_and_skips_missing_folders() {
        let mut preferences = AppPreferences::default();
        preferences.vm.cpus = 12;
        preferences.vm.memory_mib = 32_768;
        preferences.vm.shared_folders = vec![
            SharedFolder {
                name: "games".into(),
                path: "/Volumes/Gone/Games".into(),
                read_only: false,
            },
            SharedFolder {
                name: "music".into(),
                path: "/Volumes/Music".into(),
                read_only: true,
            },
        ];
        let adjustments = adjust_for_this_mac(&mut preferences, Some(mac(8, 16_384)), |path| {
            path == std::path::Path::new("/Volumes/Music")
        });
        assert_eq!(
            (preferences.vm.cpus, preferences.vm.memory_mib),
            (6, 12_288)
        );
        assert_eq!(preferences.vm.shared_folders.len(), 1);
        assert_eq!(adjustments.notices.len(), 3);
        assert!(
            adjustments
                .notice()
                .unwrap()
                .contains("The shared folder “games” wasn’t found")
        );

        let mut fits = AppPreferences::default();
        let before = fits.clone();
        assert_eq!(
            adjust_for_this_mac(&mut fits, Some(mac(16, 65_536)), |_| true).notice(),
            None
        );
        assert_eq!(fits, before);
        // Without the Mac's inventory only folders are checked.
        preferences.vm.cpus = 64;
        assert!(
            adjust_for_this_mac(&mut preferences, None, |_| true)
                .notices
                .is_empty()
        );
        assert_eq!(preferences.vm.cpus, 64);
    }
}
