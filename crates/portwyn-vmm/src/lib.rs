//! Typed direct-HVF launch service shared by the CLI and `Portwyn.app`.
//!
//! The caller owns policy, disk selection, preferences, and lifecycle. This
//! crate owns only virtual hardware and the direct native ARM64 VM boundary.

// Replaces `eprintln!` and `println!`, which panic once the app is gone.
#[macro_use]
extern crate portwyn_core;

use anyhow::Result;
#[cfg(not(target_os = "macos"))]
use anyhow::bail;
#[cfg(test)]
use portwyn_core::DisplayPreferences;
pub use portwyn_core::{ControlMode, DirectBootRequest};
#[cfg(unix)]
mod developer_console;
#[cfg(target_os = "macos")]
use portwyn_disk_lease::{DiskAccess, DiskLeaseOwnership, DiskSession};

/// Platform-neutral deadline policy for the native audio output queue.
#[cfg(any(test, target_os = "macos"))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod audio_deadline;
#[cfg(target_os = "macos")]
mod clipboard;
#[cfg(target_os = "macos")]
mod clipboard_image;
#[cfg(any(test, target_os = "macos"))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod clock_sync;
#[cfg(all(target_os = "macos", feature = "venus"))]
mod embedded_app_windows;
#[cfg(target_os = "macos")]
mod embedded_presentation;
#[cfg(all(target_os = "macos", feature = "venus"))]
mod frame_timeline;
#[cfg(target_os = "macos")]
mod guest_failure;
#[cfg(target_os = "macos")]
mod home_sender;
#[cfg(target_os = "macos")]
mod host_timing;
#[cfg(target_os = "macos")]
mod hvf;
/// Platform-neutral bounded input queue used by the virtio-input device.
#[cfg(any(test, target_os = "macos"))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod input_state;
#[cfg(any(test, target_os = "macos"))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod mac_memory;
#[cfg(target_os = "macos")]
mod machine;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod owner_watch;
#[cfg(target_os = "macos")]
mod presentation;
#[cfg(target_os = "macos")]
mod profiling;
#[cfg(all(target_os = "macos", feature = "venus"))]
mod renderer_log;
#[cfg(target_os = "macos")]
mod shutdown;
#[cfg(all(target_os = "macos", feature = "venus"))]
mod virgl;
#[cfg(target_os = "macos")]
mod virtio;

/// Observable outcome of a clean direct-HVF boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootReport {
    pub vcpu_id: u64,
    pub completion: &'static str,
    pub serial_bytes: usize,
}

/// Boot the typed request through the direct Hypervisor.framework backend.
///
/// # Errors
///
/// Returns validation, Hypervisor.framework, device, guest boot, or completion
/// errors. It does not substitute a different VMM or graphics path.
pub fn boot_direct(request: &DirectBootRequest) -> Result<BootReport> {
    request.validate()?;
    #[cfg(target_os = "macos")]
    {
        let mut disk_session = request
            .disk
            .as_deref()
            .map(|disk| {
                let mut session = DiskSession::open(disk, DiskAccess::Writable)?;
                session.activate_mutable()?;
                Ok::<_, anyhow::Error>(session)
            })
            .transpose()?;
        let outcome = hvf::boot(request);
        profiling::flush();
        let report = outcome?;
        if report.clean_disk_poweroff
            && let Some(session) = disk_session.take()
        {
            let owner = std::env::var("PORTWYN_VMM_OWNER_PID").ok();
            finish_disk(
                session,
                owner.as_deref(),
                std::os::unix::process::parent_id(),
            )?;
            eprintln!("{}", portwyn_core::CLEAN_GUEST_POWEROFF_MARKER);
        }
        if let Some(error) = report.failure {
            anyhow::bail!("session failed: {error}");
        }
        Ok(BootReport {
            vcpu_id: report.vcpu_id,
            completion: report.completion,
            serial_bytes: report.serial_bytes,
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = request;
        bail!("the direct Hypervisor.framework backend only runs on macOS")
    }
}

/// After a clean power-off the owner removes the disk's marker. An app that
/// crashed or was force-quit can't, so leave a record for its next start.
#[cfg(target_os = "macos")]
fn finish_disk(session: DiskSession, owner: Option<&str>, parent: u32) -> Result<()> {
    let owner_ended = session.lease_ownership() == DiskLeaseOwnership::Inherited
        && owner
            .and_then(|owner| owner.parse::<u32>().ok())
            .is_some_and(|owner| owner != parent);
    if owner_ended {
        session.record_clean_poweroff()
    } else {
        session.finish_clean()
    }
}

/// Small no-disk Hypervisor.framework readiness report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    pub maximum_vcpus: u32,
    pub ipa_granule_bytes: usize,
    pub memory_bytes: usize,
    pub guest_ram_base: u64,
    pub vcpu_id: u64,
    pub exit_state_available: bool,
}

///
/// # Errors
///
/// Returns an error when the requested allocation or direct
/// `Hypervisor.framework` readiness check fails.
pub fn probe_direct(memory_bytes: usize) -> Result<ProbeReport> {
    #[cfg(target_os = "macos")]
    {
        let report = hvf::probe(memory_bytes)?;
        Ok(ProbeReport {
            maximum_vcpus: report.maximum_vcpus,
            ipa_granule_bytes: report.ipa_granule_bytes,
            memory_bytes: report.memory_bytes,
            guest_ram_base: report.guest_ram_base,
            vcpu_id: report.vcpu_id,
            exit_state_available: report.exit_state_available,
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = memory_bytes;
        bail!("the direct Hypervisor.framework backend only runs on macOS")
    }
}

#[cfg(all(target_os = "macos", feature = "venus"))]
/// Exercise the pinned native renderer without booting a guest.
///
/// # Errors
///
/// Returns an error if the renderer or a queried capset cannot be initialized.
pub fn venus_host_smoke() -> Result<()> {
    virgl::host_smoke()
}

#[cfg(all(target_os = "macos", feature = "venus"))]
/// Exercise the live 4 KiB external mapping lifecycle without booting a guest.
///
/// # Errors
///
/// Returns an error when the external mapping cannot be created, protected,
/// unmapped, or released by `Hypervisor.framework`.
pub fn mapping_probe() -> Result<()> {
    hvf::mapping_probe()
}

/// A diagnostic switch from the environment: on for any value except `0` or
/// empty. The app passes these only from a developer build.
fn trace_switch(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| switch_on(&value))
}

fn switch_on(value: &std::ffi::OsStr) -> bool {
    !value.is_empty() && value != "0"
}

#[cfg(test)]
mod tests {
    #[test]
    fn zero_and_empty_turn_a_trace_off() {
        for (value, on) in [("", false), ("0", false), ("1", true), ("stalls", true)] {
            assert_eq!(super::switch_on(value.as_ref()), on, "{value}");
        }
    }

    use super::*;
    use tempfile::tempdir;

    /// Runs in a child process that inherits the lease, as the VMM does.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_clean_poweroff_is_recorded_only_for_an_owner_that_ended() {
        const DISK: &str = "PORTWYN_TEST_FINISH_DISK";
        if let Some(disk) = std::env::var_os(DISK) {
            let session = DiskSession::open(disk.as_ref(), DiskAccess::Writable).unwrap();
            let owner = std::env::var("PORTWYN_VMM_OWNER_PID").ok();
            finish_disk(
                session,
                owner.as_deref(),
                std::os::unix::process::parent_id(),
            )
            .unwrap();
            return;
        }
        let alive = std::process::id().to_string();
        for (owner, recorded) in [(Some("1"), true), (Some(&*alive), false), (None, false)] {
            let directory = tempdir().unwrap();
            let disk = directory.path().join("runtime.ext4");
            std::fs::write(&disk, "linux").unwrap();
            let mut app = DiskSession::acquire(&disk, DiskAccess::Writable).unwrap();
            app.activate_mutable().unwrap();
            let mut vmm = std::process::Command::new(std::env::current_exe().unwrap());
            vmm.args([
                "--exact",
                "tests::a_clean_poweroff_is_recorded_only_for_an_owner_that_ended",
            ])
            .env(DISK, &disk)
            .env_remove("PORTWYN_VMM_OWNER_PID");
            if let Some(owner) = owner {
                vmm.env("PORTWYN_VMM_OWNER_PID", owner);
            }
            app.prepare_child_inheritance()
                .unwrap()
                .configure_command(&mut vmm);
            assert!(vmm.status().unwrap().success());
            drop((vmm, app));
            assert_eq!(
                portwyn_disk_lease::settle_clean_poweroff(&disk).unwrap(),
                recorded,
                "{owner:?}"
            );
        }
    }

    fn request(root: &std::path::Path) -> DirectBootRequest {
        let kernel = root.join("Image");
        let initrd = root.join("initrd");
        std::fs::write(&kernel, b"kernel").unwrap();
        std::fs::write(&initrd, b"initrd").unwrap();
        DirectBootRequest {
            kernel,
            initrd,
            disk: None,
            control: ControlMode::Disabled,
            gpu: true,
            graphics: true,
            display: Some(DisplayPreferences::default()),
            input: true,
            network: false,
            internet: true,
            local_network: false,
            ssh_port: None,
            console_socket: None,
            audio: true,
            clipboard: portwyn_core::ClipboardSharing::Off,
            shared_folders: Vec::new(),
            shared_folders_file: None,
            command_line: "console=ttyAMA0".to_owned(),
            memory_bytes: 1024 * 1024 * 1024,
            cpus: 4,
            success_marker: "READY".to_owned(),
            wait_for_poweroff: true,
            host_owns_force_stop: false,
        }
    }

    #[test]
    fn request_rejects_conflicting_networks_and_invalid_display_dependencies() {
        let directory = tempdir().unwrap();
        let mut request = request(directory.path());
        request.network = true;
        assert!(
            request
                .validate()
                .unwrap_err()
                .to_string()
                .contains("cannot both")
        );
        request.network = false;
        request.gpu = false;
        assert!(
            request
                .validate()
                .unwrap_err()
                .to_string()
                .contains("requires the virtio GPU")
        );
    }

    #[test]
    fn clipboard_requires_the_interactive_controlled_desktop() {
        let directory = tempdir().unwrap();
        let mut request = request(directory.path());
        request.clipboard = portwyn_core::ClipboardSharing::Bidirectional;
        assert!(
            request
                .validate()
                .unwrap_err()
                .to_string()
                .contains("clipboard sharing")
        );
        request.control = ControlMode::Enabled;
        assert!(request.validate().is_ok());
        request.display = None;
        assert!(
            request
                .validate()
                .unwrap_err()
                .to_string()
                .contains("clipboard sharing")
        );
    }
}
