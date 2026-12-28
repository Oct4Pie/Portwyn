//! Install a verified update in place. The new app is copied next to the
//! installed one, checked against the running app's Developer ID team and
//! notarization, then swapped in with one atomic rename once Portwyn has shut
//! down. The old copy stays beside it until the new version has launched.
use crate::app_updates::run;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    ffi::CString,
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// Where the installed app, the staged update and the old copy live. All
/// three share one folder, so the swap is a single rename on one volume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placement {
    pub installed: PathBuf,
    pub staged: PathBuf,
    pub previous: PathBuf,
}

/// Why Portwyn can't replace itself; the player then drags the new copy over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manual {
    NotABundle,
    Translocated,
    ReadOnly,
    NoPermission,
    Unsigned,
}

/// Decide whether `installed` can be replaced where it is.
///
/// # Errors
/// Returns the reason the player must install the update by hand.
pub fn placement(installed: &Path) -> std::result::Result<Placement, Manual> {
    let name = installed.file_name().ok_or(Manual::NotABundle)?;
    let parent = installed.parent().ok_or(Manual::NotABundle)?;
    if installed.extension().is_none_or(|ext| ext != "app") || !installed.is_absolute() {
        return Err(Manual::NotABundle);
    }
    // Gatekeeper runs quarantined apps from a randomized read-only copy.
    if installed
        .components()
        .any(|part| part.as_os_str() == "AppTranslocation")
    {
        return Err(Manual::Translocated);
    }
    if read_only(installed) {
        return Err(Manual::ReadOnly);
    }
    let metadata = fs::symlink_metadata(installed).map_err(|_| Manual::NotABundle)?;
    // The old copy is deleted later, which needs every file to be ours.
    if !metadata.is_dir()
        || metadata.uid() != rustix::process::getuid().as_raw()
        || !writable(parent)
        || !writable(installed)
    {
        return Err(Manual::NoPermission);
    }
    let stem = Path::new(name)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(Placement {
        installed: installed.to_owned(),
        staged: parent.join(format!(".{stem}-update.app")),
        previous: parent.join(format!(".{stem}-previous.app")),
    })
}

fn c_path(path: &Path) -> Option<CString> {
    CString::new(path.as_os_str().as_bytes()).ok()
}

fn writable(path: &Path) -> bool {
    c_path(path).is_some_and(|path| {
        // SAFETY: a valid NUL-terminated path; access only reads it.
        unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
    })
}

fn read_only(path: &Path) -> bool {
    let Some(path) = c_path(path) else {
        return true;
    };
    // SAFETY: statfs writes only into the zeroed struct it is given.
    unsafe {
        let mut stats: libc::statfs = std::mem::zeroed();
        libc::statfs(path.as_ptr(), &raw mut stats) != 0
            || stats.f_flags & u32::try_from(libc::MNT_RDONLY).unwrap_or(1) != 0
    }
}

/// The Developer ID team that signed `app`; None when it is unsigned or
/// ad-hoc signed, as local builds are.
#[must_use]
pub fn team_identifier(app: &Path) -> Option<String> {
    let output = Command::new("/usr/bin/codesign")
        .args(["-d", "--verbose=2"])
        .arg(app)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    parse_team(&String::from_utf8_lossy(&output.stderr))
}

fn parse_team(text: &str) -> Option<String> {
    let team = text
        .lines()
        .find_map(|line| line.strip_prefix("TeamIdentifier="))?
        .trim();
    (team.len() == 10 && team.bytes().all(|c| c.is_ascii_alphanumeric())).then(|| team.to_owned())
}

/// A Developer ID application signature from `team` for `bundle_id`.
fn requirement(team: &str, bundle_id: &str) -> String {
    format!(
        "=anchor apple generic and identifier \"{bundle_id}\" \
         and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
         and certificate leaf[subject.OU] = \"{team}\""
    )
}

/// Gatekeeper's verdict. A notarized app says so; with assessments turned
/// off, a stapled ticket is the remaining evidence.
fn notarized(spctl: &str, stapled: bool) -> bool {
    let accepted = spctl
        .lines()
        .any(|line| line.trim_end().ends_with(": accepted"));
    if accepted && spctl.contains("source=Notarized Developer ID") {
        return true;
    }
    let disabled =
        spctl.contains("assessments disabled") || spctl.contains("override=security disabled");
    disabled && stapled
}

fn check_notarized(app: &Path) -> Result<()> {
    let output = Command::new("/usr/sbin/spctl")
        .args(["--assess", "--type", "execute", "--verbose=2"])
        .arg(app)
        .stdin(Stdio::null())
        .output()
        .context("couldn't run spctl")?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stapled = app.join("Contents/CodeResources").is_file();
    ensure!(
        notarized(&text, stapled),
        "update is not notarized: {}",
        text.trim()
    );
    Ok(())
}

/// Check a copied app before it may replace the installed one.
///
/// # Errors
/// Returns an error when the signature, team, notarization or version differ.
pub fn verify_app(app: &Path, team: &str, bundle_id: &str, version: &str) -> Result<()> {
    let status = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(format!("-R={}", requirement(team, bundle_id)))
        .arg(app)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .context("couldn't run codesign")?;
    ensure!(
        status.success(),
        "update is not signed by the same developer"
    );
    check_notarized(app)?;
    let found =
        crate::app_version::from_config(&app.join("Contents/Resources/config/app-updates.json"));
    ensure!(
        found.as_deref() == Some(version),
        "update reports version {found:?}, expected {version}"
    );
    Ok(())
}

/// Detaches the image on every path out of `stage`.
struct Mount(PathBuf);

impl Drop for Mount {
    fn drop(&mut self) {
        let _ = Command::new("/usr/bin/hdiutil")
            .args(["detach", "-force", "-quiet"])
            .arg(&self.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Copy the app out of a verified disk image to `placement.staged` and check
/// the copy, which is exactly what will run.
///
/// # Errors
/// Returns an error when the image can't be read or the copy fails a check;
/// a rejected copy is removed.
pub fn stage(
    dmg: &Path,
    work: &Path,
    placement: &Placement,
    team: &str,
    bundle_id: &str,
    version: &str,
) -> Result<()> {
    let mount_point = tempfile::Builder::new().prefix("mount-").tempdir_in(work)?;
    // Detach even when the attach is cut short.
    let mount = Mount(mount_point.path().to_owned());
    let mut attach = Command::new("/usr/bin/hdiutil");
    attach
        .args([
            "attach",
            "-nobrowse",
            "-noautoopen",
            "-readonly",
            "-quiet",
            "-mountpoint",
        ])
        .arg(mount_point.path())
        .arg(dmg)
        .stdin(Stdio::null());
    let status = run(&mut attach).context("couldn't run hdiutil")?;
    ensure!(status.success(), "couldn't open the update image");
    let source = mount.0.join("Portwyn.app");
    let metadata = fs::symlink_metadata(&source).context("the update image has no Portwyn")?;
    ensure!(metadata.is_dir(), "the update image has no Portwyn");
    remove(&placement.staged)?;
    let status = run(Command::new("/usr/bin/ditto")
        .arg(&source)
        .arg(&placement.staged)
        .stdin(Stdio::null()));
    drop(mount);
    if !status.is_ok_and(|status| status.success()) {
        remove(&placement.staged)?;
        bail!("couldn't copy the update next to Portwyn");
    }
    if let Err(error) = verify_app(&placement.staged, team, bundle_id, version) {
        remove(&placement.staged)?;
        return Err(error);
    }
    // Last: a copy without this record is unfinished.
    let record = Installed {
        version: version.to_owned(),
        placement: placement.clone(),
    };
    let pending = tempfile::NamedTempFile::new_in(work)?;
    serde_json::to_writer(pending.as_file(), &record)?;
    pending.as_file().sync_all()?;
    pending.persist(ready(work))?;
    Ok(())
}

/// Names a finished copy that waits for the player's answer.
fn ready(work: &Path) -> PathBuf {
    work.join("ready.json")
}

/// The version of a finished copy left by an earlier launch, when it is newer
/// than this one. Check it with `verify_app` before use. Anything else staged
/// is removed.
///
/// # Errors
/// Returns an error when an unusable copy can't be removed.
pub fn waiting(work: &Path, placement: &Placement, running: &str) -> Result<Option<String>> {
    let version = |text: &str| portwyn_core::updates::release_tag(&format!("v{text}")).ok();
    let record = fs::read(ready(work))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Installed>(&bytes).ok())
        .filter(|record| {
            record.placement == *placement
                && placement.staged.is_dir()
                && version(&record.version)
                    .zip(version(running))
                    .is_some_and(|(new, old)| new.0 > old.0)
        });
    if record.is_none() {
        discard(work, placement)?;
    }
    Ok(record.map(|record| record.version))
}

/// Recover a waiting update only if it still fits the saved channel and running version.
/// A restored copy must still pass the same signing checks as a fresh download.
///
/// # Errors
/// Returns a settings, staging or cleanup error.
pub fn waiting_selected(
    work: &Path,
    placement: &Placement,
    running: &str,
) -> Result<Option<String>> {
    let Some(target) = waiting(work, placement, running)? else {
        return Ok(None);
    };
    if !saved_channel_allows(work, running, &target)? {
        discard(work, placement)?;
        return Ok(None);
    }
    Ok(Some(target))
}

fn saved_channel_allows(work: &Path, running: &str, target: &str) -> Result<bool> {
    let support = work.parent().context("update folder has no parent")?;
    let prefs = portwyn_core::PreferencesStore::new(support.to_owned())?.load_app()?;
    Ok(prefs.updates.admits_version(running, target))
}

/// Remove a staged copy and its record.
///
/// # Errors
/// Returns an error when either can't be removed.
pub fn discard(work: &Path, placement: &Placement) -> Result<()> {
    remove(&ready(work))?;
    remove(&placement.staged)
}

/// Detach images left mounted by a launch that ended while unpacking.
pub fn clear_mounts(work: &Path) {
    for entry in fs::read_dir(work).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with("mount-")
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            drop(Mount(entry.path()));
            // Never delete through a mount that stayed.
            let _ = fs::remove_dir(entry.path());
        }
    }
}

fn remove(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path)?,
        Ok(_) => fs::remove_file(path)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

/// Written before the swap. The new app clears it once it has launched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Installed {
    pub version: String,
    pub placement: Placement,
}

fn marker(updates: &Path) -> PathBuf {
    updates.join("installed.json")
}

/// Swap the staged app into place with one atomic rename and keep the old
/// copy beside it. Call only after Portwyn has shut Linux down.
///
/// # Errors
/// Returns an error when the swap fails; the installed app is then unchanged.
pub fn swap(updates: &Path, placement: &Placement, version: &str) -> Result<()> {
    let (Some(previous), Some(installed)) =
        (c_path(&placement.previous), c_path(&placement.installed))
    else {
        bail!("invalid app path");
    };
    // Make the exchange the last fallible step. A full disk must never leave
    // the new version installed without its recovery record or previous copy.
    let record = Installed {
        version: version.to_owned(),
        placement: placement.clone(),
    };
    let pending = tempfile::NamedTempFile::new_in(updates)?;
    serde_json::to_writer(pending.as_file(), &record)?;
    pending.as_file().sync_all()?;
    let path = marker(updates);
    remove(&placement.previous)?;
    pending.persist(&path)?;
    let _ = fs::remove_file(ready(updates));
    if let Err(error) = fs::rename(&placement.staged, &placement.previous) {
        let _ = fs::remove_file(&path);
        return Err(error).context("couldn't prepare the update for exchange");
    }
    // SAFETY: two valid NUL-terminated paths on one volume.
    if unsafe { libc::renamex_np(previous.as_ptr(), installed.as_ptr(), libc::RENAME_SWAP) } != 0 {
        let error = std::io::Error::last_os_error();
        let _ = fs::remove_file(&path);
        fs::rename(&placement.previous, &placement.staged)
            .context("couldn't move the failed update back to staging")?;
        return Err(error).context("couldn't swap in the update");
    }
    Ok(())
}

/// Install only if the currently saved preference still admits this verified copy.
/// A channel change after staging also cancels an earlier install-on-quit decision.
/// Returns false after discarding an ineligible copy; unreadable settings never install.
///
/// # Errors
/// Returns a settings, staging or swap error without starting a relaunch.
pub fn swap_selected(
    work: &Path,
    placement: &Placement,
    running: &str,
    target: &str,
) -> Result<bool> {
    if !saved_channel_allows(work, running, target)? {
        discard(work, placement)?;
        return Ok(false);
    }
    swap(work, placement, target)?;
    Ok(true)
}

/// Called by every launch: once the version an install wrote is running, the
/// old copy and a staged copy nobody installed are no longer needed.
pub fn launched(updates: &Path, running: &str) {
    let path = marker(updates);
    if let Some(record) = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Installed>(&bytes).ok())
    {
        if record.version != running {
            return;
        }
        let _ = fs::remove_file(&path);
        if let Err(error) = remove(&record.placement.previous) {
            eprintln!("Portwyn couldn't remove its previous copy: {error:#}");
        }
    }
}

/// Waits for `pid` to exit, opens the new app, and puts the old copy back if
/// the new one hasn't launched within two minutes.
const RELAUNCH: &str = r#"
pid=$1 app=$2 previous=$3 marker=$4
i=0
while kill -0 "$pid" 2>/dev/null; do
  sleep 0.2; i=$((i + 1)); test "$i" -lt 1500 || exit 1
done
/usr/bin/open "$app"
i=0
while test -e "$marker" && test "$i" -lt 120; do sleep 1; i=$((i + 1)); done
test -e "$marker" || exit 0
# Look at executable paths only. With arguments included, grep finds itself.
running=$(/bin/ps -ww -axo comm=) || exit 1
printf '%s\n' "$running" | /usr/bin/grep -F "$app/Contents/MacOS/" >/dev/null && exit 0
test -e "$marker" || exit 0
test -d "$previous" || exit 1
failed="$app.failed.$$"
test ! -e "$failed" || exit 1
/bin/mv "$app" "$failed" || exit 1
if ! /bin/mv "$previous" "$app"; then
  /bin/mv "$failed" "$app"
  exit 1
fi
/bin/rm -rf "$failed"
/bin/rm -f "$marker"
/usr/bin/open "$app"
"#;

/// Start the relaunch helper; it outlives this process.
///
/// # Errors
/// Returns an error when the helper can't be started.
pub fn relaunch(updates: &Path, placement: &Placement) -> Result<()> {
    Command::new("/bin/sh")
        .arg("-c")
        .arg(RELAUNCH)
        .arg("portwyn-relaunch")
        .arg(std::process::id().to_string())
        .arg(&placement.installed)
        .arg(&placement.previous)
        .arg(marker(updates))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("couldn't start the relaunch helper")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrowed_channel_cancels_a_staged_install_on_quit_including_after_restart() {
        use portwyn_core::{AppPreferences, PreferencesStore, updates::UpdateChannel};
        let temp = tempfile::tempdir().unwrap();
        let support = temp.path();
        let work = support.join("app-updates");
        let place = Placement {
            installed: support.join("Portwyn.app"),
            staged: support.join("stage.app"),
            previous: support.join("previous.app"),
        };
        for path in [&work, &place.installed, &place.staged] {
            fs::create_dir(path).unwrap();
        }
        fs::write(place.installed.join("original"), b"original").unwrap();
        let store = PreferencesStore::new(support.to_owned()).unwrap();
        let mut prefs = AppPreferences::default();
        prefs.updates.channel = UpdateChannel::Alpha;
        prefs.updates.channel_chosen = true;
        store.save_app(&prefs).unwrap();
        let target = "1.1.0-alpha.2";
        let running = "1.0.0";
        let saved = Installed {
            version: target.into(),
            placement: place.clone(),
        };
        fs::write(ready(&work), serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(
            waiting(&work, &place, running).unwrap().as_deref(),
            Some(target)
        );
        prefs.updates.channel = UpdateChannel::Stable;
        store.save_app(&prefs).unwrap();
        assert!(waiting_selected(&work, &place, running).unwrap().is_none());
        assert!(!ready(&work).exists() && !place.staged.exists());
        // Another instance may have staged this alpha while our own app was open.
        fs::create_dir(&place.staged).unwrap();
        fs::write(ready(&work), serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(!swap_selected(&work, &place, running, target).unwrap());
        assert!(place.installed.join("original").is_file());
        assert!(!ready(&work).exists() && !place.staged.exists() && !place.previous.exists());
        fs::create_dir(&place.staged).unwrap();
        fs::write(place.staged.join("improved"), b"next").unwrap();
        fs::write(store.app_preferences_path(), "[").unwrap();
        assert!(swap_selected(&work, &place, running, "1.1.0").is_err());
        assert!(place.installed.join("original").is_file());
        store.save_app(&prefs).unwrap();
        assert!(swap_selected(&work, &place, running, "1.1.0").unwrap());
        assert!(place.installed.join("improved").is_file());
        assert!(place.previous.join("original").is_file());
    }

    #[test]
    fn reads_the_team_from_codesign() {
        let text = "Executable=/Applications/Portwyn.app/Contents/MacOS/Portwyn\n\
                    Authority=Developer ID Application: Someone (ABCDE12345)\n\
                    TeamIdentifier=ABCDE12345\n";
        assert_eq!(parse_team(text).as_deref(), Some("ABCDE12345"));
        assert_eq!(parse_team("TeamIdentifier=not set\n"), None);
        assert_eq!(parse_team("Signature=adhoc\n"), None);
    }

    #[test]
    fn a_finished_copy_waits_for_the_next_launch_and_a_partial_one_goes() {
        let folder = tempfile::tempdir().unwrap();
        let work = folder.path();
        let placement = Placement {
            installed: work.join("Portwyn.app"),
            staged: work.join(".Portwyn-update.app"),
            previous: work.join(".Portwyn-previous.app"),
        };
        let stage = |version: &str| {
            fs::create_dir_all(&placement.staged).unwrap();
            let record = Installed {
                version: version.into(),
                placement: placement.clone(),
            };
            fs::write(ready(work), serde_json::to_vec(&record).unwrap()).unwrap();
        };
        stage("0.2.0-alpha.2");
        assert_eq!(
            waiting(work, &placement, "0.2.0-alpha.1").unwrap(),
            Some("0.2.0-alpha.2".into())
        );
        assert!(placement.staged.exists());
        // Already installed by hand.
        assert_eq!(waiting(work, &placement, "0.2.0-alpha.2").unwrap(), None);
        assert!(!placement.staged.exists() && !ready(work).exists());
        fs::create_dir(&placement.staged).unwrap();
        assert_eq!(waiting(work, &placement, "0.2.0-alpha.1").unwrap(), None);
        assert!(!placement.staged.exists());
    }

    #[test]
    fn requires_notarization_unless_assessments_are_off() {
        let notarized_app = "/x/Portwyn.app: accepted\nsource=Notarized Developer ID\norigin=Developer ID Application: Someone (ABCDE12345)\n";
        assert!(notarized(notarized_app, false));
        let signed_only = "/x/Portwyn.app: accepted\nsource=Developer ID\n";
        assert!(!notarized(signed_only, true));
        assert!(!notarized(
            "/x/Portwyn.app: rejected\nsource=Unnotarized Developer ID\n",
            true
        ));
        let disabled = "/x/Portwyn.app: accepted\nsource=assessments disabled\n";
        assert!(notarized(disabled, true));
        assert!(!notarized(disabled, false));
    }

    #[test]
    fn requirement_names_team_and_bundle() {
        let text = requirement("ABCDE12345", "app.portwyn.vm");
        assert!(text.contains("identifier \"app.portwyn.vm\""));
        assert!(text.contains("certificate leaf[subject.OU] = \"ABCDE12345\""));
        assert!(text.starts_with("=anchor apple generic"));
    }

    #[test]
    fn placement_refuses_what_it_cannot_replace() {
        assert_eq!(
            placement(Path::new(
                "/private/var/folders/x/AppTranslocation/ABC/d/Portwyn.app"
            )),
            Err(Manual::Translocated)
        );
        assert_eq!(
            placement(Path::new("relative/Portwyn.app")),
            Err(Manual::NotABundle)
        );
        assert_eq!(
            placement(Path::new("/tmp/Portwyn")),
            Err(Manual::NotABundle)
        );
        let directory = tempfile::tempdir().unwrap();
        let app = directory.path().join("Portwyn.app");
        fs::create_dir(&app).unwrap();
        let found = placement(&app).unwrap();
        assert_eq!(found.staged, directory.path().join(".Portwyn-update.app"));
        assert_eq!(
            found.previous,
            directory.path().join(".Portwyn-previous.app")
        );
    }

    #[test]
    fn unavailable_install_record_keeps_the_running_copy_in_place() {
        let directory = tempfile::tempdir().unwrap();
        let updates = directory.path().join("updates");
        fs::create_dir_all(marker(&updates)).unwrap();
        let app = directory.path().join("Portwyn.app");
        fs::create_dir(&app).unwrap();
        fs::write(app.join("old"), b"").unwrap();
        let place = placement(&app).unwrap();
        fs::create_dir(&place.staged).unwrap();
        fs::write(place.staged.join("new"), b"").unwrap();
        assert!(swap(&updates, &place, "0.2.0-alpha.5").is_err());
        assert!(app.join("old").exists());
        assert!(place.staged.join("new").exists());
        assert!(!place.previous.exists());
    }

    #[test]
    fn failed_swap_leaves_no_install_record_or_false_previous_copy() {
        let directory = tempfile::tempdir().unwrap();
        let updates = directory.path().join("updates");
        fs::create_dir(&updates).unwrap();
        let app = directory.path().join("Portwyn.app");
        fs::create_dir(&app).unwrap();
        let place = placement(&app).unwrap();
        fs::create_dir(&place.staged).unwrap();
        fs::write(place.staged.join("new"), b"").unwrap();
        fs::rename(&app, directory.path().join("Moved.app")).unwrap();
        assert!(swap(&updates, &place, "0.2.0-alpha.5").is_err());
        assert!(place.staged.join("new").exists());
        assert!(!place.previous.exists());
        assert!(!marker(&updates).exists());
    }

    #[test]
    fn relaunch_restores_the_old_app_only_if_it_is_available() {
        // Run the real rollback code against temporary directories. Skip
        // Launch Services and advance the launch timeout immediately.
        let script = RELAUNCH
            .replace("/usr/bin/open", ":")
            .replace("-lt 120", "-lt 0");
        for can_restore in [true, false] {
            let directory = tempfile::tempdir().unwrap();
            let app = directory.path().join("Portwyn Test.app");
            let previous = directory.path().join(".Portwyn Test-previous.app");
            let record = marker(directory.path());
            fs::create_dir(&app).unwrap();
            fs::write(app.join("new"), b"").unwrap();
            fs::write(&record, b"pending").unwrap();
            if can_restore {
                fs::create_dir(&previous).unwrap();
                fs::write(previous.join("old"), b"").unwrap();
            }
            let status = Command::new("/bin/sh")
                .args(["-c", &script, "portwyn-test", "999999"])
                .arg(&app)
                .arg(&previous)
                .arg(&record)
                .status()
                .unwrap();
            assert_eq!(app.join("old").exists(), can_restore);
            assert_eq!(app.join("new").exists(), !can_restore);
            assert_eq!(status.success(), can_restore);
            assert_eq!(record.exists(), !can_restore);
        }
    }

    #[test]
    fn swap_keeps_the_old_copy_until_the_new_version_launches() {
        let directory = tempfile::tempdir().unwrap();
        let updates = directory.path().join("updates");
        fs::create_dir(&updates).unwrap();
        let app = directory.path().join("Portwyn.app");
        fs::create_dir_all(app.join("Contents")).unwrap();
        fs::write(app.join("Contents/old"), b"").unwrap();
        let place = placement(&app).unwrap();
        fs::create_dir_all(place.staged.join("Contents")).unwrap();
        fs::write(place.staged.join("Contents/new"), b"").unwrap();
        swap(&updates, &place, "0.2.0-alpha.5").unwrap();
        assert!(app.join("Contents/new").exists());
        assert!(place.previous.join("Contents/old").exists());
        assert!(!place.staged.exists());
        launched(&updates, "0.2.0-alpha.4");
        assert!(place.previous.exists(), "an older build keeps the copy");
        launched(&updates, "0.2.0-alpha.5");
        assert!(!place.previous.exists());
        assert!(!marker(&updates).exists());
    }
}
