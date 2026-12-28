//! Process-owned resources for one spawned VMM child.
//!
//! A `VmmProcess` is retained until the child has actually been observed or
//! reaped. Its disk session and output ingress cannot disappear independently.

#[path = "session_activity.rs"]
mod session_activity;

use crate::vm_output::{EvidenceReader, VmOutputBatch, VmOutputIngress};
use anyhow::{Context, Result, bail};
use portwyn_disk_lease::DiskSession;
use rustix::net::sockopt;
use std::{
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::{Child, ExitStatus},
};

unsafe extern "C" {
    fn kill(process_id: i32, signal: i32) -> i32;
}

const SIGTERM: i32 = 15;
#[cfg(target_os = "macos")]
const SIGUSR2: i32 = 31;
#[cfg(not(target_os = "macos"))]
const SIGUSR2: i32 = 12;

/// What the VMM can print while the app is stopped. A pipe holds 64 KiB, and
/// a full one stops the VMM too.
const OUTPUT_ROOM: usize = 4 * 1024 * 1024;

/// The app's ends of the VMM's stdout and stderr.
pub(crate) struct OutputSockets {
    stdout: UnixStream,
    stderr: UnixStream,
}

impl OutputSockets {
    /// The caller must drop `command` after the start: it holds the other ends.
    pub(crate) fn configure(command: &mut std::process::Command) -> Result<Self> {
        let (stdout, child_stdout) = output_socket()?;
        let (stderr, child_stderr) = output_socket()?;
        command.stdout(child_stdout).stderr(child_stderr);
        Ok(Self { stdout, stderr })
    }

    pub(crate) fn attach(self, child: &mut Child) {
        child.stdout = Some(OwnedFd::from(self.stdout).into());
        child.stderr = Some(OwnedFd::from(self.stderr).into());
    }
}

fn output_socket() -> Result<(UnixStream, OwnedFd)> {
    let (ours, child) = UnixStream::pair().context("could not open the VMM's output")?;
    // One that stays small still works.
    if let Err(error) = sockopt::set_socket_recv_buffer_size(&ours, OUTPUT_ROOM)
        .and_then(|()| sockopt::set_socket_send_buffer_size(&child, OUTPUT_ROOM))
    {
        eprintln!("could not enlarge the VMM's output: {error}");
    }
    Ok((ours, child.into()))
}

/// Private command transport, independent of the disk lease on child stdin.
/// The directory is mode 0700; descriptors stay CLOEXEC in the parent. Accept
/// lazily so guest startup never blocks the native UI thread.
#[derive(Debug)]
pub(crate) struct WindowCommandPipe {
    _directory: tempfile::TempDir,
    listener: std::os::unix::net::UnixListener,
    stream: Option<std::os::unix::net::UnixStream>,
    /// The rest of a command that only partly fitted in the pipe.
    unsent: Vec<u8>,
}

impl WindowCommandPipe {
    pub(crate) fn configure(command: &mut std::process::Command) -> Result<Self> {
        // macOS sockaddr_un is short; the default per-user temp path can fill it.
        let directory = tempfile::Builder::new()
            .prefix("portwyn-wc-")
            .tempdir_in("/tmp")?;
        let path = directory.path().join("commands");
        let listener = std::os::unix::net::UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        command.env("PORTWYN_HOST_WINDOW_CONTROL_SOCKET", &path);
        Ok(Self {
            _directory: directory,
            listener,
            stream: None,
            unsent: Vec::new(),
        })
    }

    fn writer(&mut self) -> Result<&mut std::os::unix::net::UnixStream> {
        if self.stream.is_none() {
            let (stream, _) = self
                .listener
                .accept()
                .context("Window controls aren’t ready yet. Try again in a moment.")?;
            stream.set_nonblocking(true)?;
            self.stream = Some(stream);
        }
        self.stream
            .as_mut()
            .context("Window controls aren’t available right now.")
    }

    fn send(&mut self, command: &[u8]) -> Result<()> {
        self.writer()?;
        let stream = self.stream.as_mut().context("window pipe missing")?;
        let result = send_line(stream, &mut self.unsent, command);
        if let Err(error) = result {
            if error.kind() != std::io::ErrorKind::WouldBlock {
                self.stream = None;
                self.unsent.clear();
                return Err(error).context(
                    "Window controls disconnected. Restart the Portwyn desktop to reconnect.",
                );
            }
            return Err(error).context("Window controls are busy. Try again in a moment.");
        }
        Ok(())
    }

    /// Never carries an unfinished line over to another connection.
    fn flush_pending(&mut self) -> Result<()> {
        let Some(stream) = self.stream.as_mut().filter(|_| !self.unsent.is_empty()) else {
            return Ok(());
        };
        match drain_tail(stream, &mut self.unsent) {
            Ok(_) => Ok(()),
            Err(error) => {
                self.stream = None;
                self.unsent.clear();
                Err(error).context("Window controls disconnected before the last action was sent. Restart the Portwyn desktop, then try again.")
            }
        }
    }
}

fn write_some(stream: &mut impl std::io::Write, bytes: &[u8]) -> std::io::Result<usize> {
    loop {
        match stream.write(bytes) {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

/// One nonblocking write per drain. A later command may not overtake this one.
fn drain_tail(stream: &mut impl std::io::Write, tail: &mut Vec<u8>) -> std::io::Result<bool> {
    if !tail.is_empty() {
        match write_some(stream, tail) {
            Ok(n) => {
                tail.drain(..n);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
            Err(e) => return Err(e),
        }
    }
    Ok(tail.is_empty())
}

/// A short write *accepts* the command and owns its remaining bytes. A request
/// rejected as busy contributed no bytes and can be retried without a duplicate.
fn send_line(
    stream: &mut impl std::io::Write,
    tail: &mut Vec<u8>,
    line: &[u8],
) -> std::io::Result<()> {
    // Only the lifecycle poll drains an accepted tail, so a failure is always
    // reported to the player, even if the next request comes from a timer.
    if !tail.is_empty() {
        return Err(std::io::ErrorKind::WouldBlock.into());
    }
    let sent = write_some(stream, line)?;
    tail.extend_from_slice(&line[sent..]);
    Ok(())
}

#[cfg(test)]
mod window_command_tests {
    use super::*;
    use portwyn_disk_lease::DiskAccess;
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    #[test]
    fn a_partial_action_is_accepted_once_and_retries_stay_in_order() {
        struct Writer {
            room: usize,
            wire: Vec<u8>,
        }
        impl std::io::Write for Writer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let n = bytes.len().min(self.room);
                if n == 0 {
                    return Err(std::io::ErrorKind::WouldBlock.into());
                }
                self.room -= n;
                self.wire.extend_from_slice(&bytes[..n]);
                Ok(n)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut writer = Writer {
            room: 2,
            wire: Vec::new(),
        };
        let mut tail = Vec::new();
        // The host now records exactly one successful dispatch for this action.
        send_line(&mut writer, &mut tail, b"one\n").unwrap();
        assert_eq!(tail, b"e\n");
        assert_eq!(
            send_line(&mut writer, &mut tail, b"two\n")
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert_eq!(tail, b"e\n");
        assert!(!drain_tail(&mut writer, &mut tail).unwrap());
        writer.room = 1;
        assert!(!drain_tail(&mut writer, &mut tail).unwrap());
        writer.room = 1;
        assert!(drain_tail(&mut writer, &mut tail).unwrap()); // No second click needed.
        assert_eq!(writer.wire, b"one\n");
        // Busy with no bytes accepted: no deferred action to surprise the player.
        assert!(send_line(&mut writer, &mut tail, b"two\n").is_err());
        assert!(tail.is_empty());
        writer.room = 16;
        send_line(&mut writer, &mut tail, b"two\n").unwrap();
        assert_eq!(writer.wire, b"one\ntwo\n");
    }

    #[test]
    fn a_disconnected_partial_action_is_reported_once_and_never_replayed() {
        let mut command = Command::new("unused");
        let mut pipe = WindowCommandPipe::configure(&mut command).unwrap();
        let path = pipe.listener.local_addr().unwrap();
        let peer = UnixStream::connect(path.as_pathname().unwrap()).unwrap();
        pipe.writer().unwrap();
        pipe.unsent.extend_from_slice(b"tail\n");
        drop(peer);
        assert!(
            pipe.flush_pending()
                .unwrap_err()
                .to_string()
                .contains("before the last action")
        );
        assert!(pipe.unsent.is_empty());
        assert!(pipe.stream.is_none());
        pipe.flush_pending().unwrap();
        let mut new_peer = UnixStream::connect(path.as_pathname().unwrap()).unwrap();
        pipe.send(b"new\n").unwrap();
        let mut bytes = [0; 4];
        new_peer.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"new\n");
    }

    #[test]
    fn a_full_pipe_never_joins_two_commands() {
        let (mut app, mut vmm) = std::os::unix::net::UnixStream::pair().unwrap();
        app.set_write_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let mut unsent = Vec::new();
        let line = [&[b'a'; 4000][..], b"\n"].concat();
        let mut whole = 0;
        while send_line(&mut app, &mut unsent, &line).is_ok() {
            whole += 1;
        }
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            vmm.read_to_string(&mut text).unwrap();
            text
        });
        while !drain_tail(&mut app, &mut unsent).unwrap() {}
        while send_line(&mut app, &mut unsent, b"next\n").is_err() {}
        while !drain_tail(&mut app, &mut unsent).unwrap() {}
        drop(app);
        let text = reader.join().unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), whole + 1);
        assert_eq!(lines.last(), Some(&"next"));
        assert!(lines[..whole].iter().all(|l| l.len() == 4000));
    }

    #[test]
    fn persistent_disk_lease_and_window_command_pipe_survive_spawn_together() {
        for lease_first in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let disk = directory.path().join("persistent.ext4");
            std::fs::write(&disk, b"test disk").unwrap();
            let session = DiskSession::acquire(&disk, DiskAccess::ReadOnly).unwrap();
            let mut command = Command::new("/usr/bin/python3");
            command
                .args([
                    "-c",
                    r"
import os, socket, sys
assert os.environ['PORTWYN_DISK_LEASE_FD'] == '0'
assert os.fstat(0).st_ino > 0
s = socket.socket(socket.AF_UNIX)
s.connect(os.environ['PORTWYN_HOST_WINDOW_CONTROL_SOCKET'])
with s.makefile('rb') as source:
    sys.stdout.buffer.write(source.readline())
",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped());
            let inheritance = session.prepare_child_inheritance().unwrap();
            let pipe = if lease_first {
                inheritance.configure_command(&mut command);
                WindowCommandPipe::configure(&mut command).unwrap()
            } else {
                let pipe = WindowCommandPipe::configure(&mut command).unwrap();
                inheritance.configure_command(&mut command);
                pipe
            };
            let child = command.spawn().unwrap();
            drop(command);
            let mut process = VmmProcess::new(child, Some(session));
            process.set_window_commands(pipe);
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if process
                    .window_request(&portwyn_protocol::WindowRequest::List)
                    .is_ok()
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "child command pipe never connected"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            let mut output = String::new();
            process
                .child
                .stdout
                .take()
                .unwrap()
                .read_to_string(&mut output)
                .unwrap();
            assert!(process.child.wait().unwrap().success());
            let received: portwyn_protocol::WindowRequest = serde_json::from_str(&output).unwrap();
            assert!(matches!(received, portwyn_protocol::WindowRequest::List));
            assert!(DiskSession::acquire(&disk, DiskAccess::ReadOnly).is_err());
        }
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub(crate) enum TerminationFault {
    Kill,
    Wait,
}

#[derive(Debug)]
pub(crate) struct VmmProcess {
    child: Child,
    _activity: session_activity::SessionActivity,
    window_commands: Option<WindowCommandPipe>,
    disk_session: Option<DiskSession>,
    output: Option<VmOutputIngress>,
    developer_access: Option<DeveloperAccessFile>,
    #[cfg(test)]
    termination_fault: Option<TerminationFault>,
}

impl VmmProcess {
    pub(crate) fn window_request(
        &mut self,
        request: &portwyn_protocol::WindowRequest,
    ) -> Result<()> {
        let pipe = self
            .window_commands
            .as_mut()
            .context("Window controls aren’t available right now.")?;
        let mut bytes = serde_json::to_vec(request)?;
        anyhow::ensure!(bytes.len() <= 4096, "Window request exceeds limit");
        bytes.push(b'\n');
        pipe.send(&bytes)
    }
    pub(crate) fn flush_window_command(&mut self) -> Result<()> {
        if let Some(pipe) = &mut self.window_commands {
            pipe.flush_pending()?;
        }
        Ok(())
    }

    pub(crate) fn new(child: Child, disk_session: Option<DiskSession>) -> Self {
        Self {
            child,
            _activity: session_activity::SessionActivity::begin(),
            window_commands: None,
            disk_session,
            output: None,
            developer_access: None,
            #[cfg(test)]
            termination_fault: None,
        }
    }

    pub(crate) fn set_window_commands(&mut self, pipe: WindowCommandPipe) {
        self.window_commands = Some(pipe);
    }

    pub(crate) fn publish_developer_access(
        &mut self,
        publish: impl FnOnce(u32) -> Result<Option<std::path::PathBuf>>,
    ) -> Result<()> {
        self.developer_access = publish(self.child.id())?.map(DeveloperAccessFile);
        Ok(())
    }

    pub(crate) fn start_output_capture(
        &mut self,
        log: Option<crate::session_log::SessionLog>,
    ) -> Result<()> {
        if self.child.stdout.is_none() || self.child.stderr.is_none() {
            bail!("VMM child output pipes were not captured");
        }
        let stdout = self
            .child
            .stdout
            .take()
            .context("VMM child stdout was not captured")?;
        let stderr = self
            .child
            .stderr
            .take()
            .context("VMM child stderr was not captured")?;
        let stdout = EvidenceReader::from_environment(stdout, "PORTWYN_VM_STDOUT_EVIDENCE")?;
        let stderr = EvidenceReader::from_environment(stderr, "PORTWYN_VM_STDERR_EVIDENCE")?;
        self.output = Some(VmOutputIngress::with_log(stdout, stderr, log));
        Ok(())
    }

    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    pub(crate) fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    pub(crate) fn request_graceful_stop(&self) -> Result<i32> {
        let process_id: i32 = self
            .child
            .id()
            .try_into()
            .context("VMM process ID does not fit the host signal API")?;
        // SAFETY: process_id comes from the live child this object owns. The
        // VMM handles SIGTERM as a guest-shutdown request, not the forced kill.
        if unsafe { kill(process_id, SIGTERM) } != 0 {
            return Err(anyhow::Error::from(std::io::Error::last_os_error()));
        }
        Ok(process_id)
    }

    pub(crate) fn request_storage_resume(&self) -> Result<()> {
        let process_id = i32::try_from(self.child.id())?;
        // SAFETY: PID belongs to the child retained by this controller. Direct
        // VMM installs SIGUSR2 before it can emit a storage pause report.
        if unsafe { kill(process_id, SIGUSR2) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }

    pub(crate) fn force_terminate(&mut self) -> Result<ExitStatus> {
        #[cfg(test)]
        let fault = self.termination_fault.take();
        if let Some(status) = self
            .child
            .try_wait()
            .context("could not observe VMM process before force-stop")?
        {
            return Ok(status);
        }
        #[cfg(test)]
        if matches!(fault, Some(TerminationFault::Kill)) {
            bail!("injected kill failure");
        }
        self.child
            .kill()
            .context("could not terminate VMM process")?;
        #[cfg(test)]
        if matches!(fault, Some(TerminationFault::Wait)) {
            bail!("injected wait failure");
        }
        self.child
            .wait()
            .context("could not reap terminated VMM process")
    }

    #[cfg(test)]
    pub(crate) fn inject_termination_fault(&mut self, fault: TerminationFault) {
        self.termination_fault = Some(fault);
    }

    pub(crate) fn try_take_window_reports(&self) -> Vec<crate::vm_output::VmLogLine> {
        self.output
            .as_ref()
            .map(VmOutputIngress::try_take_window_reports)
            .unwrap_or_default()
    }

    pub(crate) fn drain_output(&self) -> VmOutputBatch {
        self.output
            .as_ref()
            .map(VmOutputIngress::drain_batch_bounded)
            .unwrap_or_default()
    }

    pub(crate) fn drain_output_after_exit(&mut self) -> VmOutputBatch {
        self.output
            .as_mut()
            .map(VmOutputIngress::drain_batch_after_process_exit)
            .unwrap_or_default()
    }

    /// The VMM exited without ever opening its disk (see
    /// [`VmOutputIngress::vmm_never_opened_disk`]). Call after the final drain.
    pub(crate) fn vmm_never_opened_disk(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(VmOutputIngress::vmm_never_opened_disk)
    }

    pub(crate) fn has_disk_session(&self) -> bool {
        self.disk_session.is_some()
    }

    pub(crate) fn finish_clean(self) -> Result<()> {
        if let Some(session) = self.disk_session {
            session.finish_clean()?;
        }
        Ok(())
    }

    pub(crate) fn finish_uncertain(self) {
        if let Some(session) = self.disk_session {
            session.finish_uncertain();
        }
    }
}

#[derive(Debug)]
struct DeveloperAccessFile(std::path::PathBuf);

impl Drop for DeveloperAccessFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Read,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    #[test]
    fn a_vmm_can_print_while_the_app_is_stopped() {
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                "head -c 2000000 /dev/zero; head -c 2000000 /dev/zero >&2",
            ])
            .stdin(Stdio::null());
        let output = OutputSockets::configure(&mut command).unwrap();
        let mut child = command.spawn().unwrap();
        drop(command);
        output.attach(&mut child);
        let deadline = Instant::now() + Duration::from_secs(20);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("the VMM waited for the app to read");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(status.success());
        // What it said before it ended is still there, and then the end.
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        child.stdout.unwrap().read_to_end(&mut stdout).unwrap();
        child.stderr.unwrap().read_to_end(&mut stderr).unwrap();
        assert_eq!((stdout.len(), stderr.len()), (2_000_000, 2_000_000));
    }
}
