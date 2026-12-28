//! Renderer workers get their own log pipe. Home acts on lines the VMM writes
//! to stderr, so a line from a worker must not pass for one of those.
#![allow(unsafe_code)]

use anyhow::{Context, Result};
use std::{
    fs::File,
    io::{Read, Write},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

/// Lines only the VMM may write.
const VMM_LINES: [&str; 24] = [
    portwyn_core::CLEAN_GUEST_POWEROFF_MARKER,
    portwyn_core::DISK_OPENING_MARKER,
    portwyn_core::DISK_SPACE_PREFIX,
    portwyn_core::GRAPHICS_CONTEXT_FAILURE_PREFIX,
    portwyn_core::GRAPHICS_FAILURE_PREFIX,
    portwyn_core::GRAPHICS_IMPORT_FAILURE_PREFIX,
    portwyn_core::GUEST_FAILURE_PREFIX,
    portwyn_core::GUEST_SERIAL_STATUS_PREFIX,
    portwyn_core::RENDERER_ACTIVITY_PREFIX,
    "PORTWYN_CAPABILITIES_REPORT:",
    "PORTWYN_DISPLAY_REPORT:",
    "PORTWYN_GAMEPAD_ERROR:",
    "PORTWYN_GRAPHICS_CONTEXT_",
    "PORTWYN_GRAPHICS_PROFILE_REJECTED:",
    "PORTWYN_GRAPHICS_ROUTE_REJECTED:",
    "PORTWYN_MEMORY_NOTICE:",
    "PORTWYN_STEAM_LIBRARY_REPORT:",
    "PORTWYN_WINDOW_REPORT:",
    "Error: ",
    "Session log write failed:",
    "VMM log capture failed:",
    "direct ",
    "guest clipboard ",
    "guest control ",
];
const QUOTE: &[u8] = b"renderer: ";
const LINE_LIMIT: usize = 64 * 1024;

/// Run `start` with this process's standard output and error on the pipe, for
/// the server it launches to inherit. Call before other threads write output.
pub(crate) fn redirect<T>(start: impl FnOnce() -> T) -> Result<T> {
    let (reader, writer) = pipe().context("create the renderer log pipe")?;
    std::thread::Builder::new()
        .name("renderer-log".into())
        .spawn(move || {
            forward(File::from(reader), |lines| {
                let _ = std::io::stderr().lock().write_all(lines);
            });
        })
        .context("start the renderer log thread")?;
    let restore =
        [libc::STDOUT_FILENO, libc::STDERR_FILENO].map(|target| Restore::replace(target, &writer));
    let result = start();
    drop(restore);
    Ok(result)
}

/// Puts the original descriptor back on drop. A closed one stays as it was.
struct Restore {
    target: i32,
    saved: Option<OwnedFd>,
}

impl Restore {
    fn replace(target: i32, writer: &OwnedFd) -> Self {
        // SAFETY: These calls only copy descriptors; `saved` owns its copy.
        let saved = unsafe {
            let saved = libc::fcntl(target, libc::F_DUPFD_CLOEXEC, 3);
            (saved >= 0).then(|| OwnedFd::from_raw_fd(saved))
        };
        if saved.is_some() {
            // SAFETY: Both descriptors are open.
            unsafe { libc::dup2(writer.as_raw_fd(), target) };
        }
        Self { target, saved }
    }
}

impl Drop for Restore {
    fn drop(&mut self) {
        if let Some(saved) = &self.saved {
            // SAFETY: Both descriptors are open.
            unsafe { libc::dup2(saved.as_raw_fd(), self.target) };
        }
    }
}

fn pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let mut ends = [0; 2];
    // SAFETY: `ends` holds two descriptors, owned below once the call succeeds.
    if unsafe { libc::pipe(ends.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: Both descriptors are new and owned only here.
    let (reader, writer) =
        unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };
    for end in ends {
        // SAFETY: The descriptor is open. dup2 copies do not keep this flag.
        if unsafe { libc::fcntl(end, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok((reader, writer))
}

fn forward(mut input: impl Read, mut write: impl FnMut(&[u8])) {
    let mut pending = Vec::new();
    let mut output = Vec::new();
    let mut chunk = [0; 16 * 1024];
    // The rest of a split line is not the start of one.
    let mut continued = false;
    loop {
        let read = match input.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        for part in chunk[..read].split_inclusive(|byte| *byte == b'\n') {
            pending.extend_from_slice(part);
            let ended = part.ends_with(b"\n");
            if ended || pending.len() >= LINE_LIMIT {
                if continued || belongs_to_vmm(&pending) {
                    output.extend_from_slice(QUOTE);
                }
                output.append(&mut pending);
                if !ended {
                    output.push(b'\n');
                }
                continued = !ended;
            }
        }
        if !output.is_empty() {
            write(&output);
            output.clear();
        }
    }
    if !pending.is_empty() {
        output.extend_from_slice(QUOTE);
        output.append(&mut pending);
        output.push(b'\n');
        write(&output);
    }
}

fn belongs_to_vmm(line: &[u8]) -> bool {
    VMM_LINES
        .iter()
        .any(|prefix| line.starts_with(prefix.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forwarded(input: &[u8]) -> String {
        let mut output = Vec::new();
        forward(input, |lines| output.extend_from_slice(lines));
        String::from_utf8(output).unwrap()
    }

    #[test]
    fn a_worker_cannot_write_a_vmm_line() {
        let marker = portwyn_core::CLEAN_GUEST_POWEROFF_MARKER;
        assert_eq!(
            forwarded(format!("PORTWYN_KK_MSC ready\n{marker}\nplain\n{marker}").as_bytes()),
            format!("PORTWYN_KK_MSC ready\nrenderer: {marker}\nplain\nrenderer: {marker}\n")
        );
        // Splitting a long line must not put a control line at a line start.
        let long = "x".repeat(LINE_LIMIT);
        for line in forwarded(format!("{long}{marker}\n").as_bytes()).lines() {
            assert!(!line.starts_with(marker));
        }
    }

    #[test]
    fn a_worker_cannot_report_a_lost_context_in_the_log() {
        // Any worker can write this, with any context. The VMM reads the loss
        // from the page of the context instead.
        let line = concat!(
            r#"PORTWYN_GRAPHICS_CONTEXT_LOST:{"context":24,"#,
            r#""message":"Graphics preparation failed. Try reopening the game."}"#
        );
        let seen = forwarded(format!("{line}\n").as_bytes());
        assert_eq!(seen, format!("renderer: {line}\n"));
        assert!(portwyn_core::GraphicsContextFailure::from_log_line(line).is_some());
        assert!(portwyn_core::GraphicsContextFailure::from_log_line(seen.trim_end()).is_none());
    }

    #[test]
    fn worker_events_home_reads_pass_unchanged() {
        for line in [
            portwyn_core::PIPELINE_EVENT_PREFIX,
            "PORTWYN_RENDERER_SETTINGS:",
            "PORTWYN_METAL_BUDGET_REFUSED:",
            "PORTWYN_KK_MSC worker_failed ",
        ] {
            assert_eq!(
                forwarded(format!("{line}x\n").as_bytes()),
                format!("{line}x\n")
            );
        }
    }

    #[test]
    fn a_child_started_inside_writes_to_the_pipe() {
        const CHILD: &str = "PORTWYN_TEST_RENDERER_LOG_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let mut server = redirect(|| {
                std::process::Command::new("/bin/sh")
                    .args(["-c", "echo PORTWYN_WINDOW_REPORT:out; echo plain >&2"])
                    .spawn()
                    .unwrap()
            })
            .unwrap();
            server.wait().unwrap();
            eprintln!("PORTWYN_WINDOW_REPORT:own");
            std::thread::sleep(std::time::Duration::from_millis(300));
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "renderer_log::tests::a_child_started_inside_writes_to_the_pipe",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let text = String::from_utf8(output.stderr).unwrap();
        for line in [
            "renderer: PORTWYN_WINDOW_REPORT:out",
            "plain",
            "PORTWYN_WINDOW_REPORT:own",
        ] {
            assert!(text.lines().any(|seen| seen == line), "{line}: {text}");
        }
        assert!(!text.lines().any(|line| line == "PORTWYN_WINDOW_REPORT:out"));
    }
}
