//! Reuse the desktop UID for the two periodic queries. Each query still
//! opens the current display file or connects to the current compositor.
//! Commands that can change the desktop stay in one-shot processes.

use anyhow::{Result, bail, ensure};
use portwyn_core::GuestDisplayReport;
use portwyn_protocol::{WindowReport, WindowRequest};
use std::{
    io::{self, Read, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::Path,
    process::Child,
    time::{Duration, Instant},
};

const DISPLAY: u8 = b'D';
const WINDOWS: u8 = b'W';
const MAX_REPLY: usize = 1024 * 1024;

/// Let PID 1 check both children without starting sleep five times a second.
/// Only the supervisor decides whether to recover or shut down.
#[cfg(target_os = "linux")]
pub(super) fn wait_desktop(children: &[u32]) -> Result<()> {
    use rustix::{
        event::{PollFd, PollFlags, Timespec, poll},
        process::{Pid, PidfdFlags, pidfd_open},
    };
    let child_fds = children
        .iter()
        .map(|&pid| -> Result<_> {
            let Some(pid) = Pid::from_raw(i32::try_from(pid)?) else {
                bail!("invalid desktop PID");
            };
            Ok(pidfd_open(pid, PidfdFlags::empty())?)
        })
        .collect::<Result<Vec<_>>>()?;
    let mut events: Vec<_> = child_fds
        .iter()
        .map(|fd| PollFd::new(fd, PollFlags::IN))
        .collect();
    let interval = Timespec {
        tv_sec: 0,
        tv_nsec: 200_000_000,
    };
    // Return at least every two seconds so PID 1 can reap unrelated exits.
    for _ in 0..10 {
        if Path::new("/run/portwyn/control.shutdown").exists()
            || !Path::new("/run/user/1000/portwyn-desktop.ready").is_file()
            || poll(&mut events, Some(&interval))? != 0
        {
            break;
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct DesktopPolls(Option<Worker>);

struct Worker {
    child: Child,
    socket: UnixStream,
}

impl Worker {
    fn start() -> Result<Self> {
        ensure!(cfg!(target_os = "linux"), "desktop helpers require Linux");
        let (socket, peer) = UnixStream::pair()?;
        let child = super::desktop_command(std::env::current_exe()?, &["desktop-polls"], None)
            .stdin(OwnedFd::from(peer.try_clone()?))
            .stdout(OwnedFd::from(peer))
            .spawn()?;
        Ok(Self { child, socket })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // A stopped helper may still be inside a desktop socket read.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl DesktopPolls {
    fn query<T>(
        &mut self,
        command: u8,
        seconds: u64,
        decode: impl FnOnce(&[u8]) -> serde_json::Result<T>,
    ) -> Result<T> {
        // Return the helper to the session only after a complete, valid
        // response. A timeout or broken stream cannot poison the next poll.
        let mut worker = match self.0.take() {
            Some(worker) => worker,
            None => Worker::start()?,
        };
        let bytes = exchange(&mut worker.socket, command, Duration::from_secs(seconds))?;
        let result = decode(&bytes)?;
        self.0 = Some(worker);
        Ok(result)
    }

    pub(super) fn display_report(&mut self) -> Option<Box<GuestDisplayReport>> {
        let mut report = self
            .query(DISPLAY, 2, |bytes| {
                serde_json::from_slice::<Option<Box<GuestDisplayReport>>>(bytes)
            })
            .ok()
            .flatten()
            .filter(|report| report.is_valid())?;
        // Only the parent can read the kernel's 0400 status files. Never
        // take the pacing flag or a sysfs path from the desktop user.
        set_kernel_pacing(&mut report, Path::new("/sys/module/virtio_gpu/parameters"));
        Some(report)
    }

    pub(super) fn window_control(
        &mut self,
        request: &WindowRequest,
    ) -> Result<WindowReport, String> {
        if *request != WindowRequest::List {
            return super::window_command(request);
        }
        self.query(WINDOWS, 7, |bytes| {
            serde_json::from_slice::<Result<WindowReport, String>>(bytes)
        })
        .map_err(|error| format!("Guest window control unavailable: {error:#}"))?
    }
}

fn set_kernel_pacing(report: &mut GuestDisplayReport, parameters: &Path) {
    let enabled = std::fs::read_to_string(parameters.join("portwyn_refresh"))
        .is_ok_and(|value| value.trim() == "Y");
    report.flip_pacing = enabled
        && match std::fs::read_to_string(parameters.join("portwyn_scanout_release")) {
            Ok(value) => value.trim() == "N",
            // Older kernels have the timer but no scanout override.
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        };
}

fn exchange(socket: &mut UnixStream, command: u8, timeout: Duration) -> Result<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    socket.set_write_timeout(Some(timeout))?;
    socket.write_all(&[command])?;
    let mut read = |mut buf: &mut [u8]| -> io::Result<()> {
        while !buf.is_empty() {
            // A peer that writes a few bytes at a time gets one deadline
            // for the entire frame, including the length prefix.
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            socket.set_read_timeout(Some(left))?;
            let n = socket.read(buf)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf = &mut buf[n..];
        }
        Ok(())
    };
    let mut header = [0; 4];
    read(&mut header)?;
    let length = u32::from_be_bytes(header) as usize;
    ensure!(length <= MAX_REPLY, "desktop report too large");
    let mut bytes = vec![0; length];
    read(&mut bytes)?;
    Ok(bytes)
}

pub(super) fn serve(mut input: impl Read, mut output: impl Write) -> Result<()> {
    let mut command = [0];
    while input.read(&mut command)? != 0 {
        let bytes = match command[0] {
            DISPLAY => serde_json::to_vec(&super::read_display_report(Path::new(
                "/run/user/1000/portwyn-app-frames.json",
            )))?,
            WINDOWS => serde_json::to_vec(&super::user_window_control(&WindowRequest::List))?,
            _ => bail!("unknown desktop poll"),
        };
        ensure!(bytes.len() <= MAX_REPLY, "desktop report too large");
        output.write_all(&u32::try_from(bytes.len())?.to_be_bytes())?;
        output.write_all(&bytes)?;
        output.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_overrides_desktop_pacing_with_kernel_status() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        let mut report = GuestDisplayReport {
            compositor_pid: 40,
            sample_ms: 500,
            width: 1280,
            height: 720,
            refresh_millihz: 120_000,
            flip_pacing: true,
            focus_generation: 1,
            app_name: "Skyhaven".into(),
            buffer_commits: 7,
        };
        set_kernel_pacing(&mut report, dir);
        assert!(!report.flip_pacing);
        let timer = dir.join("portwyn_refresh");
        std::fs::write(&timer, "Y\n").unwrap();
        set_kernel_pacing(&mut report, dir);
        assert!(report.flip_pacing);
        let release = dir.join("portwyn_scanout_release");
        for (value, expected) in [("Y\n", false), ("N\n", true), ("?", false)] {
            std::fs::write(&release, value).unwrap();
            set_kernel_pacing(&mut report, dir);
            assert_eq!(report.flip_pacing, expected);
        }
        std::fs::write(timer, "N\n").unwrap();
        std::fs::write(release, "N\n").unwrap();
        set_kernel_pacing(&mut report, dir);
        assert!(!report.flip_pacing);
    }

    #[test]
    fn one_connection_returns_a_fresh_reply_per_poll() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let helper = std::thread::spawn(move || {
            for (expected, reply) in [(DISPLAY, "null"), (WINDOWS, "{}"), (DISPLAY, "123")] {
                let mut byte = [0];
                server.read_exact(&mut byte).unwrap();
                assert_eq!(byte, [expected]);
                let length = u32::try_from(reply.len()).unwrap();
                server.write_all(&length.to_be_bytes()).unwrap();
                server.write_all(reply.as_bytes()).unwrap();
            }
            // Like the real helper, wait for the parent to close the session.
            assert_eq!(server.read(&mut [0]).unwrap(), 0);
        });
        let mut poll = |kind| exchange(&mut client, kind, Duration::from_secs(1)).unwrap();
        assert_eq!(poll(DISPLAY), b"null");
        assert_eq!(poll(WINDOWS), b"{}");
        assert_eq!(poll(DISPLAY), b"123");
        drop(client);
        helper.join().unwrap();
    }

    #[test]
    fn rejects_bad_lengths_partial_frames_and_unresponsive_peers() {
        for frame in [&[0xff; 4][..], &[0, 0], &[0, 0, 0, 2, 1]] {
            let (mut client, mut server) = UnixStream::pair().unwrap();
            server.write_all(frame).unwrap();
            server.shutdown(std::net::Shutdown::Write).unwrap();
            assert!(exchange(&mut client, DISPLAY, Duration::from_secs(1)).is_err());
        }
        let (mut client, _server) = UnixStream::pair().unwrap();
        let error = exchange(&mut client, DISPLAY, Duration::from_millis(20)).unwrap_err();
        assert!(matches!(
            error.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        ));
    }

    #[test]
    fn helper_accepts_clean_eof_but_only_known_queries() {
        assert!(serve(io::empty(), io::sink()).is_ok());
        assert!(serve(&b"?"[..], io::sink()).is_err());
    }
}
