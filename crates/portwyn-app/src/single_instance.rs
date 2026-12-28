//! One GUI controller per login user, independent of bundle or guest-disk path.
//!
//! The advisory lock is acquired BEFORE opening preferences or preparing a VM.
//! A second launch only queues a fixed activation message. Socket delivery can
//! precede `AppKit` startup; the owning main thread drains it when Home is ready.
//! The kernel releases the lock on exit/crash. Never unlink the lock inode.
//!
//! macOS empties the temporary folder of files older than three days, even
//! ones still locked. The lock that counts is in Application Support; the one
//! beside the socket keeps out older versions of Portwyn.

use anyhow::{Context, Result, bail};
use rustix::fs::{FlockOperation, Mode, OFlags, flock, open};
use std::{
    cell::{Cell, RefCell},
    fs::{self, DirBuilder, File},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt},
        net::UnixDatagram,
    },
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

const ACTIVATE: &[u8] = b"show-main-window-v1";

#[derive(Debug)]
pub enum InstanceLaunch {
    Primary(SingleInstance),
    Activated { pid: u32 },
}

#[derive(Debug)]
pub struct SingleInstance {
    // RAII lifetime, not a PID file, is the source of truth for ownership.
    _locks: [File; 2],
    activation: RefCell<UnixDatagram>,
    socket_path: PathBuf,
    socket_checked: Cell<Instant>,
}

impl SingleInstance {
    /// Acquire the player's GUI lease or activate its existing owner.
    ///
    /// # Errors
    /// Refuses unsafe paths or an unresponsive/incomplete activation endpoint.
    /// No failure path starts a second VM as a fallback.
    #[cfg(target_os = "macos")]
    pub fn acquire() -> Result<InstanceLaunch> {
        let home = std::env::var_os("HOME").context("HOME is required for Application Support")?;
        let support = Path::new(&home).join("Library/Application Support/Portwyn");
        Self::acquire_at(&instance_root()?, &support)
    }

    fn acquire_at(root: &Path, support: &Path) -> Result<InstanceLaunch> {
        create_root(root)?;
        crate::private_storage::private_dir(support)?;
        let mut locks = [open_lock(support)?, open_lock(root)?];
        let socket_path = root.join("activate.sock");
        let sender = UnixDatagram::unbound()?;
        sender.set_nonblocking(true)?;
        let started = Instant::now();
        loop {
            let mut owned = None;
            for lock in &mut locks {
                match flock(&*lock, FlockOperation::NonBlockingLockExclusive) {
                    Ok(()) => {}
                    Err(rustix::io::Errno::WOULDBLOCK) => {
                        owned = Some(lock);
                        break;
                    }
                    Err(error) => return Err(error).context("could not acquire app instance lock"),
                }
            }
            let Some(lock) = owned else {
                return Self::become_primary(locks, socket_path);
            };
            lock.seek(SeekFrom::Start(0))?;
            let mut record = String::new();
            (&*lock).take(32).read_to_string(&mut record)?;
            let pid = record.trim().parse::<u32>().ok().filter(|pid| *pid > 0);
            if let Some(pid) = pid
                && sender.send_to(ACTIVATE, &socket_path).is_ok()
            {
                return Ok(InstanceLaunch::Activated { pid });
            }
            // Long enough for the open copy to replace a deleted socket.
            if started.elapsed() >= Duration::from_secs(3) {
                bail!(crate::player_message::tell(if pid.is_some() {
                    "Portwyn is already open. Click its icon in the Dock."
                } else {
                    "Portwyn is already starting. Wait a moment, then try again."
                }));
            }
            // Hold neither while waiting for the other.
            for lock in &locks {
                let _ = flock(lock, FlockOperation::Unlock);
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    fn become_primary(mut locks: [File; 2], socket_path: PathBuf) -> Result<InstanceLaunch> {
        match fs::symlink_metadata(&socket_path) {
            Ok(metadata) if metadata.file_type().is_socket() => fs::remove_file(&socket_path)?,
            Ok(_) => bail!("refusing to replace a non-socket app activation path"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("could not inspect app activation path"),
        }
        let activation = UnixDatagram::bind(&socket_path)?;
        activation.set_nonblocking(true)?;
        for lock in &mut locks {
            lock.set_len(0)?;
            lock.seek(SeekFrom::Start(0))?;
            writeln!(lock, "{}", std::process::id())?;
        }
        Ok(InstanceLaunch::Primary(Self {
            _locks: locks,
            activation: RefCell::new(activation),
            socket_path,
            socket_checked: Cell::new(Instant::now()),
        }))
    }

    /// Make the socket again after macOS emptied the temporary folder.
    fn restore_socket(&self) -> Result<()> {
        if self.socket_checked.get().elapsed() < Duration::from_secs(1) {
            return Ok(());
        }
        self.socket_checked.set(Instant::now());
        match fs::symlink_metadata(&self.socket_path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Ok(()),
        }
        create_root(self.socket_path.parent().context("socket has no folder")?)?;
        let activation = UnixDatagram::bind(&self.socket_path)?;
        activation.set_nonblocking(true)?;
        self.activation.replace(activation);
        Ok(())
    }

    /// Coalesce pending requests; call only on the UI thread's lifecycle tick.
    ///
    /// # Errors
    /// Reports an unexpected local socket error instead of blocking the UI.
    pub fn take_activation(&self) -> Result<bool> {
        self.restore_socket()?;
        let activation = self.activation.borrow();
        let mut requested = false;
        let mut bytes = [0_u8; 64];
        for _ in 0..32 {
            match activation.recv(&mut bytes) {
                Ok(length) => requested |= &bytes[..length] == ACTIVATE,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error).context("could not read app activation request"),
            }
        }
        Ok(requested)
    }
}

fn create_root(root: &Path) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(root) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error).context("could not create app instance directory"),
    }
    let metadata = fs::symlink_metadata(root)?;
    if !metadata.is_dir()
        || metadata.uid() != rustix::process::getuid().as_raw()
        || metadata.mode() & 0o077 != 0
    {
        bail!("app instance directory must be private and owned by this user");
    }
    Ok(())
}

fn open_lock(folder: &Path) -> Result<File> {
    let fd = open(
        folder.join("owner.lock"),
        OFlags::RDWR | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR,
    )?;
    let lock = File::from(fd);
    let metadata = lock.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != rustix::process::getuid().as_raw()
        || metadata.nlink() != 1
        || metadata.mode() & 0o077 != 0
    {
        bail!("invalid app instance lock file");
    }
    Ok(lock)
}

#[cfg(target_os = "macos")]
fn instance_root() -> Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;

    // Darwin assigns this directory to the login user. TMPDIR can be overridden.
    let mut bytes = [0u8; 1024];
    let length = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            bytes.as_mut_ptr().cast(),
            bytes.len(),
        )
    };
    if !(2..=bytes.len()).contains(&length) {
        bail!("could not find the private app instance directory");
    }
    let parent = Path::new(std::ffi::OsStr::from_bytes(&bytes[..length - 1]));
    let metadata = fs::symlink_metadata(parent)?;
    if !parent.is_absolute()
        || !metadata.is_dir()
        || metadata.uid() != rustix::process::getuid().as_raw()
        || metadata.mode() & 0o077 != 0
    {
        bail!("app instance parent must be private and owned by this user");
    }
    let root = parent.join("portwyn");
    if root.join("activate.sock").as_os_str().as_bytes().len() >= 104 {
        bail!("app activation socket path is too long");
    }
    Ok(root)
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // Remove the socket while we still hold the lock, never after takeover.
        let _ = fs::remove_file(&self.socket_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acquire_at(root: &Path) -> Result<InstanceLaunch> {
        SingleInstance::acquire_at(root, &root.with_file_name("support"))
    }

    #[test]
    fn a_cleaned_temporary_folder_does_not_admit_a_second_copy() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("instance");
        let guard = primary(&root);
        fs::remove_file(root.join("owner.lock")).unwrap();
        assert!(matches!(
            acquire_at(&root).unwrap(),
            InstanceLaunch::Activated { pid } if pid == std::process::id()
        ));
        assert!(guard.take_activation().unwrap());
        // An older version knows only the lock beside the socket.
        drop(guard);
        let old = open_lock(&root).unwrap();
        flock(&old, FlockOperation::NonBlockingLockExclusive).unwrap();
        assert!(acquire_at(&root).is_err());
    }

    #[test]
    fn a_second_launch_reaches_the_open_copy_after_the_folder_was_emptied() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("instance");
        for whole_folder in [false, true] {
            let guard = primary(&root);
            if whole_folder {
                fs::remove_dir_all(&root).unwrap();
            } else {
                fs::remove_file(root.join("activate.sock")).unwrap();
                fs::remove_file(root.join("owner.lock")).unwrap();
            }
            let second = {
                let root = root.clone();
                thread::spawn(move || acquire_at(&root))
            };
            // The idle app looks once a second, give or take 0.2 s.
            let mut activated = false;
            while !activated && !second.is_finished() {
                thread::sleep(Duration::from_millis(1200));
                activated = guard.take_activation().unwrap();
            }
            assert!(matches!(
                second.join().unwrap().unwrap(),
                InstanceLaunch::Activated { pid } if pid == std::process::id()
            ));
            assert!(activated || guard.take_activation().unwrap());
        }
    }

    #[test]
    fn an_open_copy_that_does_not_answer_is_called_open() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("instance");
        let guard = primary(&root);
        fs::remove_file(root.join("activate.sock")).unwrap();
        let error = acquire_at(&root).unwrap_err();
        assert_eq!(
            crate::player_message::player_message(&error),
            Some("Portwyn is already open. Click its icon in the Dock.")
        );
        drop(guard);
    }

    fn primary(root: &Path) -> SingleInstance {
        match acquire_at(root).unwrap() {
            InstanceLaunch::Primary(guard) => guard,
            InstanceLaunch::Activated { .. } => panic!("expected primary owner"),
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn uses_a_darwin_private_directory_that_fits_a_socket_address() {
        use std::os::unix::ffi::OsStrExt;
        let root = instance_root().unwrap();
        assert!(!root.starts_with("/tmp"));
        assert!(root.join("activate.sock").as_os_str().as_bytes().len() < 104);
    }

    #[test]
    fn second_launch_queues_focus_instead_of_becoming_primary() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("instance");
        let guard = primary(&root);
        assert!(!guard.take_activation().unwrap());
        assert!(matches!(acquire_at(&root).unwrap(),
            InstanceLaunch::Activated { pid } if pid == std::process::id()));
        assert!(guard.take_activation().unwrap());
        assert!(!guard.take_activation().unwrap());
    }

    #[test]
    fn activation_survives_ui_not_yet_started_and_clicks_are_coalesced() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("instance");
        let guard = primary(&root);
        for _ in 0..4 {
            assert!(matches!(
                acquire_at(&root).unwrap(),
                InstanceLaunch::Activated { .. }
            ));
        }
        assert!(guard.take_activation().unwrap());
        assert!(!guard.take_activation().unwrap());
    }

    #[test]
    fn release_allows_relaunch_without_removing_lock_inode() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("instance");
        let guard = primary(&root);
        let inode = fs::metadata(root.join("owner.lock")).unwrap().ino();
        drop(guard);
        let _next = primary(&root);
        assert_eq!(fs::metadata(root.join("owner.lock")).unwrap().ino(), inode);
    }

    #[test]
    fn stale_socket_is_recovered_but_non_socket_is_preserved() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("instance");
        drop(primary(&root));
        let stale = UnixDatagram::bind(root.join("activate.sock")).unwrap();
        drop(stale);
        drop(primary(&root));
        fs::write(root.join("activate.sock"), "preserve").unwrap();
        assert!(acquire_at(&root).is_err());
        assert_eq!(
            fs::read_to_string(root.join("activate.sock")).unwrap(),
            "preserve"
        );
    }

    #[test]
    fn arbitrary_datagrams_do_not_trigger_activation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("instance");
        let guard = primary(&root);
        UnixDatagram::unbound()
            .unwrap()
            .send_to(b"not-a-command", root.join("activate.sock"))
            .unwrap();
        assert!(!guard.take_activation().unwrap());
    }
}
