use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use portwyn_core::{
    RuntimeCapabilities, STEAM_LIBRARY_REPORT_SCHEMA_VERSION, SteamClientEvidence,
    SteamInstalledTitle, SteamLibraryReport, beneath,
};
use portwyn_protocol::{
    AgentFeature, MAC_MEMORY_LEASE, MacMemory, Message, PROTOCOL_VERSION, RemoteError, Request,
    RequestCommand, Response, ResponseBody, ResponsePayload, read_message, write_message,
};
use std::{
    ffi::OsStr,
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

mod clipboard_image;
mod desktop_polls;

const MAX_CLIPBOARD_TEXT_BYTES: usize = 64 * 1024;

#[cfg(target_os = "linux")]
fn set_gamepads(pads: &portwyn_protocol::GamepadSnapshot) -> Result<(), String> {
    let send = || -> Result<()> {
        use std::os::unix::net::UnixStream;
        anyhow::ensure!(
            portwyn_protocol::valid_gamepads(pads),
            "invalid controller state"
        );
        let mut stream = UnixStream::connect("/run/portwyn/gamepads.sock")?;
        stream.set_read_timeout(Some(std::time::Duration::from_millis(100)))?;
        stream.set_write_timeout(Some(std::time::Duration::from_millis(100)))?;
        stream.write_all(&serde_json::to_vec(pads)?)?;
        stream.shutdown(std::net::Shutdown::Write)?;
        let mut reply = String::new();
        stream.take(1024).read_to_string(&mut reply)?;
        anyhow::ensure!(reply == "ok", "controller bridge: {reply}");
        Ok(())
    };
    send().map_err(|error| format!("{error:#}"))
}

#[cfg(not(target_os = "linux"))]
fn set_gamepads(_: &portwyn_protocol::GamepadSnapshot) -> Result<(), String> {
    Err("controller forwarding requires Linux".into())
}

#[cfg(target_os = "linux")]
fn user_window_control(
    request: &portwyn_protocol::WindowRequest,
) -> Result<portwyn_protocol::WindowReport, String> {
    use std::os::unix::net::UnixStream;
    let run = || -> Result<portwyn_protocol::WindowReport> {
        let mut stream = UnixStream::connect("/run/user/1000/portwyn-windows.sock")?;
        stream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(std::time::Duration::from_secs(1)))?;
        let mut bytes = serde_json::to_vec(request)?;
        anyhow::ensure!(bytes.len() <= 4096, "window request too large");
        bytes.push(b'\n');
        stream.write_all(&bytes)?;
        stream.shutdown(std::net::Shutdown::Write)?;
        let mut bytes = Vec::new();
        stream.take(512 * 1024 + 1).read_to_end(&mut bytes)?;
        anyhow::ensure!(bytes.len() <= 512 * 1024, "window report too large");
        Ok(serde_json::from_slice(&bytes)?)
    };
    let result = run();
    let restart_limit = std::fs::symlink_metadata("/run/user/1000/portwyn-desktop.restart-limit")
        .is_ok_and(|metadata| metadata.is_file());
    match result {
        Ok(mut report) => {
            // Only the agent's Steam inventory code supplies this field.
            report.steam_library = None;
            report.desktop_restart_limit_reached = restart_limit;
            Ok(report)
        }
        Err(error) if restart_limit => Ok(portwyn_protocol::WindowReport {
            desktop_restart_limit_reached: true,
            message: format!("Guest window control unavailable: {error:#}"),
            error: true,
            ..Default::default()
        }),
        Err(error) => Err(format!("Guest window control unavailable: {error:#}")),
    }
}

#[cfg(not(target_os = "linux"))]
fn user_window_control(
    _: &portwyn_protocol::WindowRequest,
) -> Result<portwyn_protocol::WindowReport, String> {
    Err("Window control requires the Linux desktop".into())
}

fn read_display_report(path: &Path) -> Option<Box<portwyn_core::GuestDisplayReport>> {
    let file = open_user_file(path).ok()?;
    if file.metadata().ok()?.modified().ok()?.elapsed().ok()? > std::time::Duration::from_secs(2) {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 4096 {
        return None;
    }
    let report: portwyn_core::GuestDisplayReport = serde_json::from_slice(&bytes).ok()?;
    report.is_valid().then(|| Box::new(report))
}

fn window_command(
    request: &portwyn_protocol::WindowRequest,
) -> Result<portwyn_protocol::WindowReport, String> {
    let run = || -> Result<_> {
        let input = serde_json::to_vec(request)?;
        let output = run_user_task("window-control", "7", &[], Some(&input))?;
        serde_json::from_slice::<Result<_, String>>(&output)
            .context("invalid desktop window report")
    };
    run().map_err(|error| format!("Guest window control unavailable: {error:#}"))?
}

fn clipboard_command(output: bool) -> Command {
    clipboard_command_for(Path::new("/run/user/1000/wayland-0").exists(), output)
}

fn clipboard_command_for(wayland: bool, output: bool) -> Command {
    let mut command = if wayland && output {
        desktop_command("wl-paste", &["--no-newline", "--type", "text"], Some("2"))
    } else if wayland {
        desktop_command(
            "wl-copy",
            &["--type", "text/plain;charset=utf-8"],
            Some("2"),
        )
    } else if output {
        desktop_command(
            "xclip",
            &["-selection", "clipboard", "-o", "-t", "UTF8_STRING"],
            Some("2"),
        )
    } else {
        desktop_command(
            "xclip",
            &["-selection", "clipboard", "-i", "-t", "UTF8_STRING"],
            Some("2"),
        )
    };
    if !wayland {
        command
            .env("DISPLAY", ":99")
            .env("XAUTHORITY", "/run/portwyn/x11.auth");
    }
    command
}

fn desktop_command(program: impl AsRef<OsStr>, args: &[&str], seconds: Option<&str>) -> Command {
    // Clipboard polling is not a login. A background selection owner must
    // outlive the command that gave it the clipboard, without a PAM session.
    let mut command = if let Some(seconds) = seconds {
        let mut command = Command::new("/usr/bin/timeout");
        command.args(["-k", "1", seconds, "/usr/bin/setpriv"]);
        command
    } else {
        Command::new("/usr/bin/setpriv")
    };
    command
        .args([
            "--reuid=1000",
            "--regid=1000",
            "--init-groups",
            "--no-new-privs",
            "--",
        ])
        .arg(program)
        .args(args)
        .env("XDG_RUNTIME_DIR", "/run/user/1000")
        .env("WAYLAND_DISPLAY", "wayland-0")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn read_clipboard_text() -> Result<String, String> {
    let mut child = clipboard_command(true)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not start guest clipboard reader: {error}"))?;
    let mut bytes = Vec::new();
    let result = child
        .stdout
        .take()
        .expect("clipboard reader has piped stdout")
        .take((MAX_CLIPBOARD_TEXT_BYTES + 1) as u64)
        .read_to_end(&mut bytes);
    let status = child
        .wait()
        .map_err(|error| format!("could not finish guest clipboard read: {error}"))?;
    result.map_err(|error| format!("could not read guest clipboard: {error}"))?;
    if !status.success() {
        return Err("guest clipboard is unavailable".to_owned());
    }
    if bytes.len() > MAX_CLIPBOARD_TEXT_BYTES {
        return Err("guest clipboard text exceeds 64 KiB".to_owned());
    }
    String::from_utf8(bytes).map_err(|_| "guest clipboard is not UTF-8 text".to_owned())
}

fn write_clipboard_text(text: &str) -> Result<(), String> {
    if text.len() > MAX_CLIPBOARD_TEXT_BYTES {
        return Err("Mac clipboard text exceeds 64 KiB".to_owned());
    }
    let mut child = clipboard_command(false)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|error| format!("could not start guest clipboard writer: {error}"))?;
    let wrote = child
        .stdin
        .take()
        .expect("clipboard writer has piped stdin")
        .write_all(text.as_bytes());
    let status = child
        .wait()
        .map_err(|error| format!("could not finish guest clipboard write: {error}"))?;
    wrote.map_err(|error| format!("could not send guest clipboard text: {error}"))?;
    if !status.success() {
        return Err("guest clipboard is unavailable".to_owned());
    }
    Ok(())
}

#[derive(Debug, Parser)]
#[command(
    name = "portwyn-agent",
    version,
    about = "Portwyn Linux guest control agent"
)]
struct Cli {
    /// Capability probe executable installed in the guest.
    #[arg(long, default_value = "/usr/local/bin/portwyn-probe")]
    probe: PathBuf,
    /// Pinned runtime manifest installed in the guest.
    #[arg(long, default_value = "/usr/local/share/portwyn/runtime-manifest.toml")]
    manifest: PathBuf,
    /// Steam root owned by the unprivileged desktop account.
    #[arg(long, default_value = "/home/portwyn/.local/share/Steam")]
    steam_root: PathBuf,
    /// PID 1's desktop and seat service. This mode never opens the control channel.
    #[arg(long, hide = true, num_args = 2)]
    wait_desktop: Vec<u32>,
    #[command(subcommand)]
    user_task: Option<UserTask>,
}

#[derive(Debug, Subcommand)]
#[command(hide = true)]
enum UserTask {
    SteamLibrary { steam: PathBuf },
    DesktopPolls,
    WindowControl,
}

trait CapabilitySource {
    fn load(&mut self) -> Result<RuntimeCapabilities, String>;
}

trait SteamLibrarySource {
    fn load(&mut self) -> Result<SteamLibraryReport, String>;
}

// Keep the control channel privileged and open desktop paths only as portwyn.
fn run_user_task(
    task: &str,
    seconds: &str,
    arguments: &[&OsStr],
    input: Option<&[u8]>,
) -> Result<Vec<u8>> {
    anyhow::ensure!(cfg!(target_os = "linux"), "desktop helpers require Linux");
    let mut child = Command::new("/usr/bin/timeout")
        .args([
            "-k",
            "1",
            seconds,
            "/usr/bin/setpriv",
            "--reuid=1000",
            "--regid=1000",
            "--init-groups",
            "--no-new-privs",
            "--",
        ])
        .arg(std::env::current_exe()?)
        .arg(task)
        .args(arguments)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .spawn()?;
    let wrote = input.map_or(Ok(()), |bytes| {
        child.stdin.take().expect("piped stdin").write_all(bytes)
    });
    let output = beneath::read_limited(child.stdout.take().expect("piped stdout"), 1024 * 1024);
    let status = child.wait()?;
    anyhow::ensure!(
        status.success(),
        "desktop {task} helper exited with {status}"
    );
    wrote?;
    output.context("could not read desktop helper output")
}

struct DesktopSteamLibrarySource(PathBuf);

impl SteamLibrarySource for DesktopSteamLibrarySource {
    fn load(&mut self) -> Result<SteamLibraryReport, String> {
        let run = || -> Result<SteamLibraryReport> {
            let output = run_user_task("steam-library", "15", &[self.0.as_os_str()], None)?;
            let mut report: SteamLibraryReport = serde_json::from_slice(&output)?;
            anyhow::ensure!(report.titles.len() <= 2048, "invalid Steam library report");
            report.keep_valid_titles();
            Ok(report)
        };
        run().map_err(|error| format!("{error:#}"))
    }
}

struct CommandCapabilitySource {
    probe: PathBuf,
    manifest: PathBuf,
}

struct FilesystemSteamLibrarySource {
    steam: PathBuf,
    home: PathBuf,
    staged_client: PathBuf,
    icon_share: PathBuf,
}

fn open_user_file(path: &Path) -> io::Result<std::fs::File> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    beneath::open_file(beneath::open_root(parent)?, name)
}

fn read_user_text(path: &Path, limit: u64) -> io::Result<String> {
    String::from_utf8(beneath::read_limited(open_user_file(path)?, limit)?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

impl FilesystemSteamLibrarySource {
    const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
    const MAX_TITLES: usize = 2048;

    fn export_title_icon(&self, title: &SteamInstalledTitle) {
        let share = &self.icon_share;
        if !share.parent().is_some_and(Path::is_dir) {
            return;
        }
        let Some(appid) = portwyn_core::title_id::steam_app_id(&title.title_id) else {
            return;
        };
        for size in [32, 48, 64, 128, 256] {
            let source = self.home.join(format!(
                ".local/share/icons/hicolor/{size}x{size}/apps/steam_icon_{appid}.png"
            ));
            let Ok(file) = open_user_file(&source) else {
                continue;
            };
            let Ok(bytes) = beneath::read_limited(file, 1024 * 1024) else {
                continue;
            };
            if let Err(error) = write_icon(share, appid, &bytes) {
                eprintln!("Steam title icon: {error}");
            }
            return;
        }
        for extension in ["png", "jpg"] {
            let source = self
                .steam
                .join(format!("appcache/librarycache/{appid}_icon.{extension}"));
            let Ok(file) = open_user_file(&source) else {
                continue;
            };
            let Ok(metadata) = file.metadata() else {
                continue;
            };
            if metadata.len() > 1024 * 1024 {
                continue;
            }
            if extension == "jpg"
                && std::fs::symlink_metadata(share.join(format!("steam-{appid}.png"))).is_ok_and(
                    |existing| {
                        existing.is_file()
                            && existing
                                .modified()
                                .ok()
                                .zip(metadata.modified().ok())
                                .is_some_and(|(target, source)| target >= source)
                    },
                )
            {
                return;
            }
            let result = if extension == "png" {
                beneath::read_limited(file, 1024 * 1024)
            } else {
                rasterize_icon(file)
            };
            if let Err(error) = result.and_then(|bytes| write_icon(share, appid, &bytes)) {
                eprintln!("Steam title icon: {error}");
            }
            return;
        }
    }

    fn staged_client_present(&self) -> bool {
        self.staged_client.join("steamrtarm64/steam").is_file()
    }

    fn steamapps_directories(&self) -> Result<Vec<PathBuf>, String> {
        let home = std::fs::canonicalize(&self.home)
            .map_err(|error| format!("could not resolve guest home: {error}"))?;
        let primary = self.steam.join("steamapps");
        let mut directories = Vec::new();
        add_steamapps_directory(&mut directories, &primary, &home);
        let library_folders = primary.join("libraryfolders.vdf");
        let source = match read_user_text(&library_folders, 1024 * 1024) {
            Ok(source) => source,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(directories),
            Err(error) => {
                eprintln!("could not read the list of Steam libraries: {error}");
                return Ok(directories);
            }
        };
        for path in vdf_values(&source, "path") {
            if directories.len() >= 64 {
                eprintln!("Steam library folders cut at 64");
                break;
            }
            let candidate = PathBuf::from(path).join("steamapps");
            add_steamapps_directory(&mut directories, &candidate, &home);
        }
        Ok(directories)
    }
}

fn write_icon(share: &Path, appid: u32, bytes: &[u8]) -> io::Result<()> {
    std::fs::create_dir_all(share)?;
    let mut temporary = tempfile::NamedTempFile::new_in(share)?;
    temporary.write_all(bytes)?;
    temporary.persist(share.join(format!("steam-{appid}.png")))?;
    Ok(())
}

fn rasterize_icon(source: std::fs::File) -> io::Result<Vec<u8>> {
    let output = Command::new("/usr/bin/timeout")
        .args([
            "--foreground",
            "-k",
            "1",
            "2",
            "/usr/local/bin/portwyn-app-identity",
            "--icon-png",
            "/proc/self/fd/0",
        ])
        .stdin(source)
        .stderr(Stdio::null())
        .output()?;
    if output.status.success() && output.stdout.len() <= portwyn_protocol::MAX_APP_ICON_BYTES {
        return Ok(output.stdout);
    }
    Err(io::Error::other("could not rasterize Steam icon"))
}

impl SteamLibrarySource for FilesystemSteamLibrarySource {
    fn load(&mut self) -> Result<SteamLibraryReport, String> {
        let client = self.steam.join("steamrtarm64/steam");
        if !client.is_file() {
            return Ok(SteamLibraryReport {
                schema_version: STEAM_LIBRARY_REPORT_SCHEMA_VERSION,
                client: if self.staged_client_present() {
                    SteamClientEvidence::Staged
                } else {
                    SteamClientEvidence::NotInstalled
                },
                titles: Vec::new(),
                installed_bytes: 0,
            });
        }
        let recorded_account_count =
            match read_user_text(&self.steam.join("config/loginusers.vdf"), 1024 * 1024) {
                Ok(source) => {
                    u16::try_from(vdf_values(&source, "AccountName").len()).unwrap_or(u16::MAX)
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
                // Steam writes this file at the first sign-in.
                Err(error) => {
                    eprintln!("could not read the Steam accounts: {error}");
                    1
                }
            };
        let mut titles: Vec<SteamInstalledTitle> = Vec::new();
        let mut unreadable = None;
        'libraries: for steamapps in self.steamapps_directories()? {
            let entries = match std::fs::read_dir(&steamapps) {
                Ok(entries) => entries,
                Err(error) => {
                    eprintln!("could not read a Steam library: {error}");
                    unreadable = Some(error);
                    continue;
                }
            };
            for entry in entries {
                if titles.len() == Self::MAX_TITLES {
                    eprintln!("Steam library list cut at {} titles", Self::MAX_TITLES);
                    break 'libraries;
                }
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        eprintln!("could not read all of a Steam library: {error}");
                        unreadable = Some(error);
                        break;
                    }
                };
                let file_name = entry.file_name();
                let Some(file_name) = file_name.to_str() else {
                    continue;
                };
                if !file_name.starts_with("appmanifest_")
                    || !Path::new(file_name)
                        .extension()
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("acf"))
                {
                    continue;
                }
                let Ok(source) = read_user_text(&entry.path(), Self::MAX_MANIFEST_BYTES) else {
                    continue;
                };
                if is_steam_compatibility_package(&steamapps, &source) {
                    continue;
                }
                if let Some(title) = parse_installed_title(&source)
                    && !titles
                        .iter()
                        .any(|existing| existing.title_id == title.title_id)
                {
                    self.export_title_icon(&title);
                    titles.push(title);
                }
            }
        }
        // An empty list would say that nothing is installed.
        if let Some(error) = unreadable.filter(|_| titles.is_empty()) {
            return Err(format!("could not read the Steam library: {error}"));
        }
        titles.sort_by(|left, right| left.title_id.cmp(&right.title_id));
        let installed_bytes = titles
            .iter()
            .try_fold(0_u64, |total, title| {
                total.checked_add(title.installed_bytes)
            })
            .ok_or_else(|| "Steam installed size overflowed u64".to_owned())?;
        Ok(SteamLibraryReport {
            schema_version: STEAM_LIBRARY_REPORT_SCHEMA_VERSION,
            client: SteamClientEvidence::Installed {
                recorded_account_count,
            },
            titles,
            installed_bytes,
        })
    }
}

fn add_steamapps_directory(directories: &mut Vec<PathBuf>, path: &Path, _home: &Path) {
    let Ok(path) = std::fs::canonicalize(path) else {
        return;
    };
    if path.is_dir() && !directories.contains(&path) {
        directories.push(path);
    }
}

fn parse_installed_title(source: &str) -> Option<SteamInstalledTitle> {
    let app_id = vdf_values(source, "appid").into_iter().next()?;
    let numeric_id = app_id.parse::<u32>().ok()?;
    if numeric_id == 0 || numeric_id.to_string() != app_id {
        return None;
    }
    let packages: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>> =
        serde_json::from_str(include_str!("../../../config/steam-runtime-packages.json"))
            .expect("bundled Steam tool IDs are valid JSON");
    if packages.values().any(|group| group.contains_key(&app_id)) {
        return None;
    }
    let display_name = vdf_values(source, "name")
        .into_iter()
        .next()
        .map(|name| truncate_text(&name.replace(char::is_control, " "), 256))
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| format!("Steam app {app_id}"));
    let installed_bytes = vdf_values(source, "SizeOnDisk")
        .into_iter()
        .next()
        .and_then(|size| size.parse().ok())
        .unwrap_or(0);
    let installation_state = steam_installation_state(source);
    let progress = if installation_state == portwyn_core::AppInstallationState::Downloading {
        steam_install_progress(source)
    } else {
        None
    };
    Some(SteamInstalledTitle {
        title_id: portwyn_core::title_key::TitleKey::steam(numeric_id)?.title_id(),
        display_name,
        installed_bytes,
        installation_state,
        progress,
    })
}

fn steam_install_progress(source: &str) -> Option<portwyn_core::SteamInstallProgress> {
    use portwyn_core::SteamInstallProgress::{Downloading, Installing};

    let bytes = |key| vdf_values(source, key).first()?.parse::<u64>().ok();
    let percent =
        |done: u64, total: u64| u8::try_from(u128::from(done) * 100 / u128::from(total)).ok();
    // Installation can overlap the download. Show one phase at a time.
    if let Some(total) = bytes("BytesToDownload").filter(|&n| n > 0) {
        let done = bytes("BytesDownloaded")?;
        if done < total {
            return percent(done, total).map(Downloading);
        }
        if done > total {
            return None;
        }
    }
    let total = bytes("BytesToStage")?;
    let done = bytes("BytesStaged")?;
    if done >= total {
        return None;
    }
    percent(done, total).map(Installing)
}

fn is_steam_compatibility_package(steamapps: &Path, source: &str) -> bool {
    let Some(directory) = vdf_values(source, "installdir").into_iter().next() else {
        return false;
    };
    if directory.is_empty()
        || matches!(directory.as_str(), "." | "..")
        || directory.contains(['/', '\\'])
    {
        return false;
    }
    let install = steamapps.join("common").join(directory);
    ["toolmanifest.vdf", "compatibilitytool.vdf"]
        .iter()
        .any(|name| {
            std::fs::symlink_metadata(install.join(name)).is_ok_and(|metadata| metadata.is_file())
        })
}

fn steam_installation_state(source: &str) -> portwyn_core::AppInstallationState {
    use portwyn_core::AppInstallationState;
    let flags = vdf_values(source, "StateFlags")
        .first()
        .and_then(|value| value.parse::<u32>().ok());
    match flags {
        // Running is compatible with fully installed; update bits are not.
        Some(4 | 68) => AppInstallationState::Installed,
        Some(flags) if flags & ((1 << 8) | (1 << 10) | (0x1f << 19)) != 0 => {
            AppInstallationState::Downloading
        }
        Some(flags) if flags & ((1 << 1) | (1 << 9)) != 0 => AppInstallationState::NeedsUpdate,
        Some(flags) if flags & (1 | (1 << 5) | (1 << 7) | (1 << 11)) != 0 => {
            AppInstallationState::Missing
        }
        _ => AppInstallationState::Unknown,
    }
}

fn vdf_values(source: &str, wanted_key: &str) -> Vec<String> {
    source
        .lines()
        .filter_map(|line| {
            let values = quoted_fields(line);
            (values.first().is_some_and(|key| key == wanted_key))
                .then(|| values.get(1).cloned())
                .flatten()
        })
        .collect()
}

fn quoted_fields(line: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut value = String::new();
    let mut in_quote = false;
    let mut escaped = false;
    for character in line.chars() {
        if !in_quote {
            if character == '"' {
                in_quote = true;
                value.clear();
            }
            continue;
        }
        if escaped {
            value.push(character);
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == '"' {
            values.push(value.clone());
            in_quote = false;
        } else {
            value.push(character);
        }
    }
    values
}

fn truncate_text(value: &str, maximum_bytes: usize) -> String {
    value
        .char_indices()
        .take_while(|(index, character)| *index + character.len_utf8() <= maximum_bytes)
        .map(|(_, character)| character)
        .collect()
}

impl CapabilitySource for CommandCapabilitySource {
    fn load(&mut self) -> Result<RuntimeCapabilities, String> {
        let output = Command::new(&self.probe)
            .arg("--manifest")
            .arg(&self.manifest)
            .arg("--format")
            .arg("json")
            .output()
            .map_err(|error| format!("cannot execute {}: {error}", self.probe.display()))?;
        if !output.status.success() {
            return Err(format!(
                "capability probe exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        serde_json::from_slice(&output.stdout)
            .map_err(|error| format!("capability probe returned invalid JSON: {error}"))
    }
}

/// Only the request number and watcher state survive a text read. Never
/// cache selection contents here or replay them after a watcher restart.
struct WatchedRead {
    id: u64,
    generation: u64,
    expires: std::time::Instant,
}

impl WatchedRead {
    fn matches(&self, since: Option<u64>, generation: Option<u64>) -> bool {
        since == Some(self.id)
            && generation == Some(self.generation)
            && std::time::Instant::now() < self.expires
    }
}

#[derive(Default)]
#[allow(clippy::struct_excessive_bools)] // Independent negotiated flags.
struct AgentSession {
    handshake_complete: bool,
    polls: desktop_polls::DesktopPolls,
    gamepads_enabled: bool,
    capabilities: Option<RuntimeCapabilities>,
    shutdown_requested: bool,
    images_enabled: bool,
    images: clipboard_image::ClipboardImages,
    last_read: Option<WatchedRead>,
    clock_enabled: bool,
    mac_memory_enabled: bool,
}

impl AgentSession {
    fn clipboard_text(&mut self, id: u64, since: Option<u64>) -> ResponseBody {
        // Snapshot before reading so a concurrent copy forces another read.
        let generation = if self.images_enabled && Path::new("/run/user/1000/wayland-0").exists() {
            self.images.watched_generation()
        } else {
            None
        };
        if self
            .last_read
            .as_ref()
            .is_some_and(|r| r.matches(since, generation))
        {
            return success(ResponsePayload::ClipboardUnchanged);
        }
        self.last_read = None;
        if self.images_enabled
            && let Some(image) = self.images.current()
        {
            return success(ResponsePayload::ClipboardText {
                text: String::new(),
                image: Some(image),
            });
        }
        let result = read_clipboard_text();
        // An empty selection also makes wl-paste fail. Retry periodically
        // even without an event, sooner for a potentially transient failure.
        self.last_read = generation.map(|generation| WatchedRead {
            id,
            generation,
            expires: std::time::Instant::now()
                + std::time::Duration::from_secs(if result.is_ok() { 5 } else { 2 }),
        });
        match result {
            Ok(text) => success(ResponsePayload::ClipboardText { text, image: None }),
            Err(message) => error("clipboard-read-failed", message, true),
        }
    }

    #[allow(clippy::too_many_lines)] // One dispatcher keeps negotiated commands and handshake guards together.
    fn handle(
        &mut self,
        request: &Request,
        source: &mut impl CapabilitySource,
        libraries: &mut impl SteamLibrarySource,
    ) -> Response {
        let id = request.id;
        let body = match &request.command {
            RequestCommand::Hello {
                host_version: _,
                minimum_protocol,
                maximum_protocol,
                requested_features,
                gamepad_forwarding,
                clipboard_images,
                clock,
                mac_memory,
            } => {
                if minimum_protocol > maximum_protocol
                    || !(*minimum_protocol..=*maximum_protocol).contains(&PROTOCOL_VERSION)
                {
                    error(
                        "incompatible-protocol",
                        format!(
                            "host accepts protocol {minimum_protocol}..={maximum_protocol}; agent requires {PROTOCOL_VERSION}"
                        ),
                        false,
                    )
                } else {
                    self.handshake_complete = true;
                    self.last_read = None;
                    let mut features = vec![
                        AgentFeature::WindowControl,
                        AgentFeature::SteamLibrary,
                        AgentFeature::ClipboardText,
                        AgentFeature::DisplayReport,
                    ];
                    if requested_features.contains(&AgentFeature::WindowOverview) {
                        features.push(AgentFeature::WindowOverview);
                    }
                    self.images_enabled = *clipboard_images;
                    if self.images_enabled {
                        self.images.start();
                        features.push(AgentFeature::ClipboardImage);
                    }
                    self.clock_enabled = *clock;
                    if self.clock_enabled {
                        features.push(AgentFeature::Clock);
                    }
                    self.mac_memory_enabled = *mac_memory;
                    if self.mac_memory_enabled {
                        features.push(AgentFeature::MacMemory);
                    }
                    self.gamepads_enabled =
                        *gamepad_forwarding && Path::new("/run/portwyn/gamepads.sock").exists();
                    if self.gamepads_enabled {
                        features.push(AgentFeature::Gamepads);
                    }
                    success(ResponsePayload::Hello {
                        agent_version: env!("CARGO_PKG_VERSION").to_owned(),
                        protocol_version: PROTOCOL_VERSION,
                        features,
                    })
                }
            }
            RequestCommand::SetGamepads { pads } => {
                if !self.handshake_complete {
                    error(
                        "handshake-required",
                        "send hello before controller input".into(),
                        false,
                    )
                } else if !self.gamepads_enabled {
                    error(
                        "unsupported-feature",
                        "controller forwarding was not negotiated".into(),
                        false,
                    )
                } else {
                    match set_gamepads(pads) {
                        Ok(()) => success(ResponsePayload::GamepadsSet),
                        Err(message) => error("gamepads-unavailable", message, true),
                    }
                }
            }
            RequestCommand::WindowControl { .. } if !self.handshake_complete => error(
                "handshake-required",
                "send hello before managing windows".into(),
                false,
            ),
            RequestCommand::WindowControl {
                request: portwyn_protocol::WindowRequest::RefreshLibrary,
            } => match libraries.load() {
                Ok(library) => {
                    let mut report =
                        window_command(&portwyn_protocol::WindowRequest::RefreshLibrary)
                            .unwrap_or_default();
                    report.library_refresh_supported = true;
                    report.steam_library = Some(Box::new(library));
                    report.message = "Library refreshed.".into();
                    success(ResponsePayload::WindowControl {
                        report: Box::new(report),
                    })
                }
                Err(message) => error("steam-library-failed", message, true),
            },
            RequestCommand::WindowControl { request } => match self.polls.window_control(request) {
                Ok(mut report) => {
                    report.library_refresh_supported = true;
                    success(ResponsePayload::WindowControl {
                        report: Box::new(report),
                    })
                }
                Err(message) => error("window-control-unavailable", message, true),
            },
            RequestCommand::GetCapabilities if !self.handshake_complete => error(
                "handshake-required",
                "send hello before requesting guest capabilities".to_owned(),
                false,
            ),
            RequestCommand::GetCapabilities => {
                let capabilities = match self.capabilities.clone() {
                    Some(capabilities) => Ok(capabilities),
                    None => source.load().inspect(|capabilities| {
                        self.capabilities = Some(capabilities.clone());
                    }),
                };
                match capabilities {
                    Ok(capabilities) => success(ResponsePayload::Capabilities {
                        capabilities: Box::new(capabilities),
                    }),
                    Err(message) => error("probe-failed", message, true),
                }
            }
            RequestCommand::GetSteamLibrary if !self.handshake_complete => error(
                "handshake-required",
                "send hello before requesting Steam library state".to_owned(),
                false,
            ),
            RequestCommand::GetSteamLibrary => match libraries.load() {
                Ok(library) => success(ResponsePayload::SteamLibrary {
                    library: Box::new(library),
                }),
                Err(message) => error("steam-library-failed", message, true),
            },
            RequestCommand::GetClipboardText { .. } if !self.handshake_complete => error(
                "handshake-required",
                "send hello before requesting guest clipboard".to_owned(),
                false,
            ),
            RequestCommand::GetClipboardText { unchanged_since } => {
                self.clipboard_text(id, *unchanged_since)
            }
            RequestCommand::GetClipboardImage { .. } | RequestCommand::SetClipboardImage { .. }
                if !self.handshake_complete || !self.images_enabled =>
            {
                error(
                    "handshake-required",
                    "ask for clipboard images in hello first".to_owned(),
                    false,
                )
            }
            RequestCommand::GetClipboardImage { sha256, offset } => {
                match self.images.chunk(sha256, *offset) {
                    Ok(data) => success(ResponsePayload::ClipboardImageChunk { data }),
                    Err(message) => error("clipboard-read-failed", message, true),
                }
            }
            RequestCommand::SetClipboardImage {
                sha256,
                total,
                offset,
                data,
            } => match self.images.receive(sha256, *total, *offset, data) {
                Ok(complete) => success(ResponsePayload::ClipboardImageSet { complete }),
                Err(message) => error("clipboard-write-failed", message, true),
            },
            RequestCommand::GetDisplayReport if !self.handshake_complete => error(
                "handshake-required",
                "send hello before requesting display telemetry".into(),
                false,
            ),
            RequestCommand::GetDisplayReport => success(ResponsePayload::DisplayReport {
                report: self.polls.display_report(),
            }),
            RequestCommand::SetClipboardText { .. } if !self.handshake_complete => error(
                "handshake-required",
                "send hello before setting guest clipboard".to_owned(),
                false,
            ),
            RequestCommand::SetClipboardText { text } => match write_clipboard_text(text) {
                Ok(()) => success(ResponsePayload::ClipboardTextSet),
                Err(message) => error("clipboard-write-failed", message, true),
            },
            RequestCommand::Shutdown if !self.handshake_complete => error(
                "handshake-required",
                "send hello before requesting guest shutdown".to_owned(),
                false,
            ),
            RequestCommand::Shutdown => {
                self.shutdown_requested = true;
                success(ResponsePayload::ShutdownAccepted)
            }
            RequestCommand::Ping { nonce } => success(ResponsePayload::Pong { nonce: *nonce }),
            RequestCommand::SetClock { .. } if !self.clock_enabled => error(
                "unsupported-feature",
                "clock sync was not negotiated".into(),
                false,
            ),
            RequestCommand::SetClock { unix_ms } => match set_clock(*unix_ms) {
                Ok(stepped_ms) => success(ResponsePayload::ClockSet { stepped_ms }),
                Err(message) => error("clock-set-failed", message, true),
            },
            RequestCommand::SetMacMemory { .. } if !self.mac_memory_enabled => error(
                "unsupported-feature",
                "the Mac's memory level was not negotiated".into(),
                false,
            ),
            RequestCommand::SetMacMemory { level } => {
                match note_mac_memory(Path::new(MAC_MEMORY), *level) {
                    Ok(()) => success(ResponsePayload::MacMemorySet),
                    Err(problem) => error(
                        "mac-memory-failed",
                        format!("could not write {MAC_MEMORY}: {problem}"),
                        true,
                    ),
                }
            }
        };
        Response { id, body }
    }
}

fn serve_user_task(task: UserTask) -> Result<()> {
    anyhow::ensure!(
        rustix::process::getuid().as_raw() == 1000 && rustix::process::geteuid().as_raw() == 1000,
        "desktop helpers must run as uid 1000"
    );
    let stdout = io::stdout().lock();
    match task {
        UserTask::SteamLibrary { steam } => {
            ensure_absolute(&steam, "steam root")?;
            let report = FilesystemSteamLibrarySource {
                steam,
                home: PathBuf::from("/home/portwyn"),
                staged_client: PathBuf::from("/opt/portwyn/steam-client"),
                icon_share: PathBuf::from("/mnt/mac/Shared/PortwynLogs/title-icons"),
            }
            .load()
            .map_err(anyhow::Error::msg)?;
            serde_json::to_writer(stdout, &report)?;
        }
        UserTask::DesktopPolls => desktop_polls::serve(io::stdin().lock(), stdout)?,
        UserTask::WindowControl => {
            let input = beneath::read_limited(io::stdin().lock(), 4096)?;
            let request = serde_json::from_slice(&input)?;
            serde_json::to_writer(stdout, &user_window_control(&request))?;
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    if !cfg!(target_os = "linux") {
        bail!("portwyn-agent must run inside the Linux guest");
    }

    let cli = Cli::parse();
    #[cfg(target_os = "linux")]
    if !cli.wait_desktop.is_empty() {
        return desktop_polls::wait_desktop(&cli.wait_desktop);
    }
    if let Some(task) = cli.user_task {
        return serve_user_task(task);
    }
    ensure_absolute(&cli.probe, "probe")?;
    ensure_absolute(&cli.manifest, "manifest")?;
    ensure_absolute(&cli.steam_root, "steam root")?;

    let mut source = CommandCapabilitySource {
        probe: cli.probe,
        manifest: cli.manifest,
    };
    let mut session = AgentSession::default();
    let mut libraries = DesktopSteamLibrarySource(cli.steam_root);
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = BufWriter::new(stdout.lock());

    serve(
        &mut reader,
        &mut writer,
        &mut session,
        &mut source,
        &mut libraries,
    )?;
    if session.shutdown_requested {
        if runtime_init_owns_shutdown(&std::fs::read_to_string("/proc/cmdline")?) {
            // PID 1 owns the desktop process group and the only safe root
            // remount sequence. Ask it to end the session; it will flush and
            // power off after Openbox/Xorg have actually stopped.
            std::fs::create_dir_all("/run/portwyn")
                .context("failed to create runtime control directory")?;
            let status = Command::new("/bin/touch")
                .arg("/run/portwyn/control.shutdown")
                .status()
                .context("failed to record guest shutdown request for runtime init")?;
            if !status.success() {
                bail!("runtime-init shutdown request exited with {status}");
            }
            return Ok(());
        }
        // The production Debian guest has no init supervisor or
        // `/sbin/poweroff`; its runtime entrypoint already uses BusyBox for the
        // final, guest-local PSCI poweroff. The bootstrap Alpine image carries
        // the same BusyBox applet, so this is the one portable guest shutdown
        // contract rather than a distro-specific fallback. Remount root
        // read-only before PSCI poweroff: a successful process exit is not
        // enough if it leaves the player's Steam disk needing recovery.
        let sync_status = Command::new("/bin/busybox")
            .arg("sync")
            .status()
            .context("failed to sync guest state before poweroff")?;
        if !sync_status.success() {
            bail!("guest sync exited with {sync_status}");
        }
        // Debian's util-linux mount helper preserves the existing root mount
        // source correctly here. BusyBox resolves it as `/dev/vda` and rejects
        // the live root as busy, despite accepting the same command syntax.
        let remount_status = Command::new("/bin/mount")
            .args(["-o", "remount,ro", "/"])
            .status()
            .context("failed to remount guest root read-only before poweroff")?;
        if !remount_status.success() {
            bail!("guest root remount exited with {remount_status}");
        }
        let status = Command::new("/bin/busybox")
            .args(["poweroff", "-f"])
            .status()
            .context("failed to execute BusyBox guest poweroff")?;
        if !status.success() {
            bail!("BusyBox guest poweroff exited with {status}");
        }
    }
    Ok(())
}

/// Whether runtime PID 1 owns the live processes and the durable root teardown.
/// The control agent must never remount a root filesystem beneath an active
/// desktop or Proton process tree.
fn runtime_init_owns_shutdown(command_line: &str) -> bool {
    command_line.contains("portwyn.linux_shell=1")
        || command_line.contains("portwyn.runtime_control=1")
}

fn serve(
    reader: &mut impl Read,
    writer: &mut impl Write,
    session: &mut AgentSession,
    source: &mut impl CapabilitySource,
    libraries: &mut impl SteamLibrarySource,
) -> Result<()> {
    while let Some(message) = read_message(reader).context("failed to read host request")? {
        let Message::Request(request) = message else {
            bail!("guest agent received a response from the host");
        };
        let response = Message::Response(session.handle(&request, source, libraries));
        write_message(writer, &response).context("failed to write guest response")?;
        if session.shutdown_requested {
            break;
        }
    }
    Ok(())
}

fn ensure_absolute(path: &Path, name: &str) -> Result<()> {
    if !path.is_absolute() {
        bail!("{name} path must be absolute: {}", path.display());
    }
    Ok(())
}

/// Milliseconds the guest clock must move to match the Mac's, or 0 when it
/// is within `CLOCK_TOLERANCE_MS`.
fn clock_step(guest_unix_ms: u64, host_unix_ms: u64) -> i64 {
    let delta = i128::from(host_unix_ms) - i128::from(guest_unix_ms);
    if delta.unsigned_abs() <= u128::from(portwyn_protocol::CLOCK_TOLERANCE_MS) {
        0
    } else {
        i64::try_from(delta).unwrap_or(if delta < 0 { i64::MIN } else { i64::MAX })
    }
}

/// Step the guest's wall clock to the Mac's after a sleep. Monotonic clocks
/// are untouched, so timers and frame pacing don't jump.
fn set_clock(host_unix_ms: u64) -> Result<i64, String> {
    // 2020-01-01 to 2200-01-01: anything else is a bad request, not a time.
    const VALID: std::ops::Range<u64> = 1_577_836_800_000..7_258_118_400_000;
    if !VALID.contains(&host_unix_ms) {
        return Err(format!("{host_unix_ms} is not a plausible time"));
    }
    let guest = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        });
    let step = clock_step(guest, host_unix_ms);
    if step != 0 {
        let time = rustix::time::Timespec {
            tv_sec: i64::try_from(host_unix_ms / 1000).map_err(|error| error.to_string())?,
            tv_nsec: i64::try_from(host_unix_ms % 1000 * 1_000_000)
                .map_err(|error| error.to_string())?,
        };
        rustix::time::clock_settime(rustix::time::ClockId::Realtime, time)
            .map_err(|error| format!("could not set the clock: {error}"))?;
    }
    Ok(step)
}

/// Read by `portwyn-memory-guard`: the level and the `CLOCK_MONOTONIC` second it
/// runs out. No file means the Mac has enough memory.
const MAC_MEMORY: &str = "/run/portwyn/mac-memory";

fn note_mac_memory(path: &Path, level: MacMemory) -> std::io::Result<()> {
    let level = match level {
        MacMemory::Normal => {
            return match std::fs::remove_file(path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        MacMemory::Warning => "warning",
        MacMemory::Critical => "critical",
    };
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic).tv_sec;
    let until = now + i64::try_from(MAC_MEMORY_LEASE.as_secs()).unwrap_or(0);
    let new = path.with_extension("new");
    std::fs::write(&new, format!("{level} {until}\n"))?;
    std::fs::rename(&new, path)
}

fn success(payload: ResponsePayload) -> ResponseBody {
    ResponseBody::Success { payload }
}

fn error(code: &str, message: String, retryable: bool) -> ResponseBody {
    ResponseBody::Error {
        error: RemoteError {
            code: code.to_owned(),
            message,
            retryable,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skipping_a_read_requires_an_ack_live_watcher_and_fresh_generation() {
        let mut read = WatchedRead {
            id: 30,
            generation: 7,
            expires: std::time::Instant::now() + std::time::Duration::from_secs(5),
        };
        assert!(read.matches(Some(30), Some(7)));
        assert!(!read.matches(None, Some(7)));
        assert!(!read.matches(Some(29), Some(7)));
        assert!(!read.matches(Some(30), None));
        assert!(!read.matches(Some(30), Some(8)));
        read.expires = std::time::Instant::now();
        assert!(!read.matches(Some(30), Some(7)));
    }

    #[test]
    fn clipboard_writer_uses_desktop_uid_without_a_login_session() {
        let command = clipboard_command_for(true, false);
        assert_eq!(command.get_program(), "/usr/bin/timeout");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                "-k",
                "1",
                "2",
                "/usr/bin/setpriv",
                "--reuid=1000",
                "--regid=1000",
                "--init-groups",
                "--no-new-privs",
                "--",
                "wl-copy",
                "--type",
                "text/plain;charset=utf-8",
            ],
        );
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == "WAYLAND_DISPLAY"
                    && value == Some(OsStr::new("wayland-0")))
        );
    }
    use std::{collections::BTreeMap, io::Cursor};
    use tempfile::tempdir;

    struct FakeSource {
        calls: usize,
    }

    impl CapabilitySource for FakeSource {
        fn load(&mut self) -> Result<RuntimeCapabilities, String> {
            self.calls += 1;
            Ok(RuntimeCapabilities {
                schema_version: 1,
                runtime_bundle: Some("test".to_owned()),
                guest: None,
                backends: BTreeMap::new(),
            })
        }
    }

    #[derive(Default)]
    struct FakeLibrarySource {
        calls: usize,
    }

    impl SteamLibrarySource for FakeLibrarySource {
        fn load(&mut self) -> Result<SteamLibraryReport, String> {
            self.calls += 1;
            Ok(SteamLibraryReport::unavailable())
        }
    }

    fn request(id: u64, command: RequestCommand) -> Request {
        Request { id, command }
    }

    #[test]
    fn library_lifecycle_refresh_requires_handshake_and_reads_a_new_inventory() {
        let mut session = AgentSession::default();
        let mut source = FakeSource { calls: 0 };
        let mut libraries = FakeLibrarySource::default();
        let command = || {
            request(
                7,
                RequestCommand::WindowControl {
                    request: portwyn_protocol::WindowRequest::RefreshLibrary,
                },
            )
        };
        let response = session.handle(&command(), &mut source, &mut libraries);
        assert!(matches!(response.body, ResponseBody::Error { .. }));
        assert_eq!(libraries.calls, 0);
        session.handshake_complete = true;
        for expected_calls in [1, 2] {
            let response = session.handle(&command(), &mut source, &mut libraries);
            let ResponseBody::Success {
                payload: ResponsePayload::WindowControl { report },
            } = response.body
            else {
                panic!("expected refreshed inventory");
            };
            assert!(report.library_refresh_supported);
            assert_eq!(
                report.steam_library.as_deref(),
                Some(&SteamLibraryReport::unavailable())
            );
            assert_eq!(libraries.calls, expected_calls);
        }
    }

    fn write_manifest(path: &Path, app_id: &str, name: &str, size: &str) {
        std::fs::write(
            path,
            format!(
                "\"AppState\"\n{{\n  \"appid\" \"{app_id}\"\n  \"name\" \"{name}\"\n  \"StateFlags\" \"4\"\n  \"SizeOnDisk\" \"{size}\"\n}}\n"
            ),
        )
        .unwrap();
    }

    #[test]
    fn steam_progress_separates_download_and_staging_and_expires_when_ready() {
        use portwyn_core::SteamInstallProgress::{Downloading, Installing};
        let read = |flags, done: &str, total: &str, staged: &str| {
            let source = format!(
                "\"appid\" \"42\"\n\"StateFlags\" \"{flags}\"\n\"BytesDownloaded\" \"{done}\"\n\
                 \"BytesToDownload\" \"{total}\"\n\"BytesStaged\" \"{staged}\"\n\"BytesToStage\" \"200\""
            );
            parse_installed_title(&source).unwrap().active_progress()
        };
        assert_eq!(read(260, "2", "3", "33"), Some(Downloading(66)));
        assert_eq!(read(260, "0", "3", "33"), Some(Downloading(0)));
        assert_eq!(read(260, "3", "3", "33"), Some(Installing(16)));
        assert_eq!(read(260, "0", "0", "199"), Some(Installing(99)));
        assert_eq!(read(260, "3", "3", "200"), None);
        assert_eq!(read(260, "4", "3", "32"), None);
        assert_eq!(read(260, "oops", "3", "32"), None);
        assert_eq!(read(4, "2", "3", "33"), None);
        let half = (u64::MAX / 2).to_string();
        assert_eq!(
            read(260, &half, &u64::MAX.to_string(), "33"),
            Some(Downloading(49))
        );
    }

    #[test]
    fn installed_state_handles_updates_running_and_missing_flags() {
        use portwyn_core::AppInstallationState;
        for (flags, expected) in [
            ("4", AppInstallationState::Installed),
            ("68", AppInstallationState::Installed),
            ("6", AppInstallationState::NeedsUpdate),
            ("516", AppInstallationState::NeedsUpdate),
            ("1048580", AppInstallationState::Downloading),
            ("260", AppInstallationState::Downloading),
            ("1", AppInstallationState::Missing),
            ("36", AppInstallationState::Missing),
            ("0", AppInstallationState::Unknown),
            ("broken", AppInstallationState::Unknown),
        ] {
            let source = format!("\"appid\" \"231250\"\n\"StateFlags\" \"{flags}\"\n");
            assert_eq!(
                parse_installed_title(&source).unwrap().installation_state,
                expected
            );
        }
        assert_eq!(
            parse_installed_title("\"appid\" \"231250\"")
                .unwrap()
                .installation_state,
            AppInstallationState::Unknown
        );
        for appid in [
            "228980",
            "4427310",
            "4628740",
            "3127680",
            "0",
            "00480",
            "4294967296",
        ] {
            assert!(
                parse_installed_title(&format!("\"appid\" \"{appid}\"\n\"StateFlags\" \"4\"\n"))
                    .is_none()
            );
        }
        // Steam marks this playable benchmark Tool too; it is not a runtime package.
        assert!(parse_installed_title("\"appid\" \"3132990\"\n\"StateFlags\" \"4\"\n").is_some());
    }

    #[test]
    fn compatibility_manifests_hide_future_runtime_packages_without_name_guesses() {
        let directory = tempdir().unwrap();
        let steamapps = directory.path();
        let install = steamapps.join("common/Future Runtime");
        std::fs::create_dir_all(&install).unwrap();
        let source = "\"installdir\" \"Future Runtime\"";
        assert!(!is_steam_compatibility_package(steamapps, source));
        std::fs::write(install.join("toolmanifest.vdf"), "metadata").unwrap();
        assert!(is_steam_compatibility_package(steamapps, source));
        assert!(!is_steam_compatibility_package(
            steamapps,
            "\"installdir\" \"../Future Runtime\""
        ));
        assert!(!is_steam_compatibility_package(
            steamapps,
            "\"installdir\" \"..\\\\Future Runtime\""
        ));
    }

    #[test]
    fn reports_only_bounded_guest_observed_library_data() {
        let temporary = tempdir().unwrap();
        let home = temporary.path().join("home");
        let steam = home.join(".local/share/Steam");
        let primary = steam.join("steamapps");
        let second_library = temporary.path().join("external/SteamLibrary");
        std::fs::create_dir_all(steam.join("steamrtarm64")).unwrap();
        std::fs::create_dir_all(steam.join("config")).unwrap();
        std::fs::create_dir_all(&primary).unwrap();
        std::fs::create_dir_all(second_library.join("steamapps")).unwrap();
        std::fs::write(steam.join("steamrtarm64/steam"), "client").unwrap();
        std::fs::write(
            steam.join("config/loginusers.vdf"),
            "\"AccountName\" \"first\"\n\"AccountName\" \"second\"\n",
        )
        .unwrap();
        std::fs::write(
            primary.join("libraryfolders.vdf"),
            format!("\"path\" \"{}\"\n", second_library.display()),
        )
        .unwrap();
        write_manifest(
            &primary.join("appmanifest_480.acf"),
            "480",
            "Spacewar",
            "100",
        );
        write_manifest(
            &second_library.join("steamapps/appmanifest_570.acf"),
            "570",
            "Rivergate",
            "200",
        );
        let mut source = FilesystemSteamLibrarySource {
            steam,
            home,
            staged_client: temporary.path().join("no-staged-client"),
            icon_share: temporary.path().join("no-logs/title-icons"),
        };

        assert_eq!(
            source.load().unwrap(),
            SteamLibraryReport {
                schema_version: STEAM_LIBRARY_REPORT_SCHEMA_VERSION,
                client: SteamClientEvidence::Installed {
                    recorded_account_count: 2,
                },
                titles: vec![
                    SteamInstalledTitle {
                        title_id: "steam-480".to_owned(),
                        display_name: "Spacewar".to_owned(),
                        installed_bytes: 100,
                        installation_state: portwyn_core::AppInstallationState::Installed,
                        progress: None,
                    },
                    SteamInstalledTitle {
                        title_id: "steam-570".to_owned(),
                        display_name: "Rivergate".to_owned(),
                        installed_bytes: 200,
                        installation_state: portwyn_core::AppInstallationState::Installed,
                        progress: None,
                    },
                ],
                installed_bytes: 300,
            }
        );
    }

    #[test]
    fn steam_icon_export_replaces_destination_symlinks_and_refuses_source_symlinks() {
        use std::{fs, os::unix::fs::symlink};

        let temporary = tempdir().unwrap();
        let root = temporary.path();
        let home = root.join("home");
        let icons = home.join(".local/share/icons/hicolor/32x32/apps");
        let share = root.join("PortwynLogs/title-icons");
        fs::create_dir_all(&icons).unwrap();
        fs::create_dir_all(&share).unwrap();
        let source = FilesystemSteamLibrarySource {
            steam: home.join(".local/share/Steam"),
            home,
            staged_client: root.join("staged"),
            icon_share: share.clone(),
        };
        let mut title =
            super::parse_installed_title("\"appid\" \"480\"\n\"name\" \"Spacewar\"\n").unwrap();
        let outside = root.join("outside");
        fs::write(&outside, b"untouched").unwrap();
        let input = icons.join("steam_icon_480.png");
        let output = share.join("steam-480.png");
        symlink(&outside, &input).unwrap();
        symlink(&outside, &output).unwrap();
        source.export_title_icon(&title);
        assert!(fs::symlink_metadata(&output).unwrap().is_symlink());
        fs::remove_file(&input).unwrap();
        fs::write(input, b"icon").unwrap();
        source.export_title_icon(&title);
        assert!(!fs::symlink_metadata(&output).unwrap().is_symlink());
        assert_eq!(fs::read(output).unwrap(), b"icon");
        assert_eq!(fs::read(outside).unwrap(), b"untouched");

        for id in [
            "steam-0",
            "steam-0480",
            "steam-480/../../escape",
            "steam-4294967296",
        ] {
            title.title_id = id.to_owned();
            source.export_title_icon(&title);
        }
        assert_eq!(fs::read_dir(&share).unwrap().count(), 1);
    }

    #[test]
    fn desktop_reads_reject_links_fifos_and_oversized_files() {
        use std::{fs, os::unix::fs::symlink};

        let temporary = tempdir().unwrap();
        let report = temporary.path().join("frame-report");
        let account = temporary.path().join("loginusers.vdf");
        fs::write(&account, b"12345").unwrap();
        assert_eq!(
            super::read_user_text(&account, 4).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        symlink(&account, &report).unwrap();
        assert!(super::read_user_text(&report, 5).is_err());
        assert!(super::read_display_report(&report).is_none());
        fs::remove_file(&report).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&report)
                .status()
                .unwrap()
                .success()
        );
        assert!(super::read_user_text(&report, 5).is_err());
        assert!(super::read_display_report(&report).is_none());
    }

    #[test]
    fn a_large_library_is_cut_instead_of_refused() {
        let temporary = tempdir().unwrap();
        let home = temporary.path().join("home");
        let steam = home.join(".local/share/Steam");
        let steamapps = steam.join("steamapps");
        std::fs::create_dir_all(steam.join("steamrtarm64")).unwrap();
        std::fs::create_dir_all(&steamapps).unwrap();
        std::fs::write(steam.join("steamrtarm64/steam"), "client").unwrap();
        for id in 5_000_000..5_002_049 {
            write_manifest(
                &steamapps.join(format!("appmanifest_{id}.acf")),
                &id.to_string(),
                "Game",
                "1",
            );
        }
        let mut source = FilesystemSteamLibrarySource {
            steam,
            home,
            staged_client: temporary.path().join("no-staged-client"),
            icon_share: temporary.path().join("no-logs/title-icons"),
        };
        let started = std::time::Instant::now();
        assert_eq!(source.load().unwrap().titles.len(), 2048);
        eprintln!("2048 titles read in {:?}", started.elapsed());
    }

    #[test]
    fn an_unreadable_folder_hides_only_its_own_games() {
        use std::os::unix::fs::PermissionsExt;
        let temporary = tempdir().unwrap();
        let home = temporary.path().join("home");
        let steam = home.join(".local/share/Steam");
        let (first, second) = (steam.join("steamapps"), home.join("games/steamapps"));
        for directory in [&first, &second, &steam.join("steamrtarm64")] {
            std::fs::create_dir_all(directory).unwrap();
        }
        std::fs::write(steam.join("steamrtarm64/steam"), "client").unwrap();
        std::fs::write(
            first.join("libraryfolders.vdf"),
            format!("\"path\" \"{}\"", home.join("games").display()),
        )
        .unwrap();
        write_manifest(&first.join("appmanifest_5000001.acf"), "5000001", "A", "1");
        write_manifest(&second.join("appmanifest_5000002.acf"), "5000002", "B", "1");
        // Not a file, so it can't be read.
        std::fs::create_dir_all(steam.join("config/loginusers.vdf")).unwrap();
        let mut source = FilesystemSteamLibrarySource {
            steam,
            home,
            staged_client: temporary.path().join("no-staged-client"),
            icon_share: temporary.path().join("no-logs/title-icons"),
        };
        let mode = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let mut titles = || source.load().map(|report| report.titles.len());
        assert_eq!(titles(), Ok(2));
        mode(&second, 0);
        assert_eq!(titles(), Ok(1));
        mode(&first, 0);
        assert!(titles().is_err(), "an unreadable library isn't empty");
        mode(&first, 0o700);
        mode(&second, 0o700);
    }

    #[test]
    fn missing_client_is_not_reported_as_a_signed_in_empty_library() {
        let temporary = tempdir().unwrap();
        let home = temporary.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let mut source = FilesystemSteamLibrarySource {
            steam: home.join(".local/share/Steam"),
            home,
            staged_client: temporary.path().join("no-staged-client"),
            icon_share: temporary.path().join("no-logs/title-icons"),
        };
        assert_eq!(source.load().unwrap(), SteamLibraryReport::unavailable());
    }

    #[test]
    fn staged_client_is_distinct_from_an_absent_client() {
        let temporary = tempdir().unwrap();
        let home = temporary.path().join("home");
        let staged = temporary.path().join("steam-client");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(staged.join("steamrtarm64")).unwrap();
        std::fs::write(staged.join("steamrtarm64/steam"), "client").unwrap();
        let mut source = FilesystemSteamLibrarySource {
            steam: home.join(".local/share/Steam"),
            home,
            staged_client: staged,
            icon_share: temporary.path().join("no-logs/title-icons"),
        };
        assert_eq!(
            source.load().unwrap(),
            SteamLibraryReport {
                schema_version: STEAM_LIBRARY_REPORT_SCHEMA_VERSION,
                client: SteamClientEvidence::Staged,
                titles: Vec::new(),
                installed_bytes: 0,
            }
        );
    }

    #[test]
    fn runtime_entrypoint_owns_shutdown_for_desktop_and_game_sessions() {
        assert!(runtime_init_owns_shutdown(
            "console=ttyAMA0 portwyn.linux_shell=1 portwyn.control=1"
        ));
        assert!(runtime_init_owns_shutdown(
            "console=ttyAMA0 portwyn.proton_game=1 portwyn.runtime_control=1"
        ));
        assert!(!runtime_init_owns_shutdown(
            "console=ttyAMA0 portwyn.control=1"
        ));
    }

    #[test]
    fn clock_steps_only_beyond_the_tolerance() {
        assert_eq!(clock_step(10_000, 10_000), 0);
        assert_eq!(clock_step(10_000, 11_000), 0);
        assert_eq!(clock_step(11_000, 10_000), 0);
        // After an hour of Mac sleep the guest is an hour behind.
        assert_eq!(clock_step(1_000, 3_601_000), 3_600_000);
        assert_eq!(clock_step(5_000, 3_000), -2_000);
        assert_eq!(clock_step(0, u64::MAX), i64::MAX);
    }

    #[test]
    fn set_clock_needs_negotiation_and_a_plausible_time() {
        let mut source = FakeSource { calls: 0 };
        let mut libraries = FakeLibrarySource::default();
        let hello = |clock| RequestCommand::Hello {
            host_version: "test-host".to_owned(),
            minimum_protocol: PROTOCOL_VERSION,
            maximum_protocol: PROTOCOL_VERSION,
            gamepad_forwarding: false,
            clipboard_images: false,
            clock,
            mac_memory: false,
            requested_features: vec![],
        };
        let now = u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap();
        let set = |unix_ms| request(2, RequestCommand::SetClock { unix_ms });

        let mut old_host = AgentSession::default();
        let response = old_host.handle(&request(1, hello(false)), &mut source, &mut libraries);
        let ResponseBody::Success {
            payload: ResponsePayload::Hello { features, .. },
        } = response.body
        else {
            panic!("expected hello");
        };
        assert!(!features.contains(&AgentFeature::Clock));
        let ResponseBody::Error { error } =
            old_host.handle(&set(now), &mut source, &mut libraries).body
        else {
            panic!("expected an error");
        };
        assert_eq!(error.code, "unsupported-feature");

        let mut session = AgentSession::default();
        let response = session.handle(&request(1, hello(true)), &mut source, &mut libraries);
        assert!(matches!(
            response.body,
            ResponseBody::Success { payload: ResponsePayload::Hello { ref features, .. } }
                if features.contains(&AgentFeature::Clock)
        ));
        // Already in step: nothing to set, so no privilege is needed.
        assert_eq!(
            session.handle(&set(now), &mut source, &mut libraries).body,
            ResponseBody::Success {
                payload: ResponsePayload::ClockSet { stepped_ms: 0 }
            }
        );
        let ResponseBody::Error { error } =
            session.handle(&set(5), &mut source, &mut libraries).body
        else {
            panic!("expected an error");
        };
        assert_eq!(error.code, "clock-set-failed");
    }

    #[test]
    fn the_macs_memory_level_is_kept_with_the_time_it_runs_out() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mac-memory");
        note_mac_memory(&path, MacMemory::Normal).unwrap();
        assert!(!path.exists());
        let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic).tv_sec;
        note_mac_memory(&path, MacMemory::Critical).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let until: i64 = text
            .strip_prefix("critical ")
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!((now + 30..now + 35).contains(&until), "{text}");
        note_mac_memory(&path, MacMemory::Warning).unwrap();
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .starts_with("warning ")
        );
        note_mac_memory(&path, MacMemory::Normal).unwrap();
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
        // The Mac's older VMM never asks.
        let set = RequestCommand::SetMacMemory {
            level: MacMemory::Warning,
        };
        let ResponseBody::Error { error } = AgentSession::default()
            .handle(
                &request(2, set),
                &mut FakeSource { calls: 0 },
                &mut FakeLibrarySource::default(),
            )
            .body
        else {
            panic!("expected an error");
        };
        assert_eq!(error.code, "unsupported-feature");
    }

    #[test]
    fn requires_handshake_before_probe() {
        let mut session = AgentSession::default();
        let mut source = FakeSource { calls: 0 };
        let mut libraries = FakeLibrarySource::default();
        let response = session.handle(
            &request(1, RequestCommand::GetCapabilities),
            &mut source,
            &mut libraries,
        );
        let ResponseBody::Error { error } = response.body else {
            panic!("expected an error response");
        };
        assert_eq!(error.code, "handshake-required");
        assert_eq!(source.calls, 0);
    }

    #[test]
    fn negotiates_and_caches_capabilities() {
        let mut session = AgentSession::default();
        let mut source = FakeSource { calls: 0 };
        let mut libraries = FakeLibrarySource::default();
        let hello = RequestCommand::Hello {
            host_version: "test-host".to_owned(),
            minimum_protocol: PROTOCOL_VERSION,
            maximum_protocol: PROTOCOL_VERSION,
            gamepad_forwarding: false,
            clipboard_images: false,
            clock: false,
            mac_memory: false,
            requested_features: vec![],
        };
        let response = session.handle(&request(1, hello), &mut source, &mut libraries);
        assert!(matches!(response.body, ResponseBody::Success { .. }));

        for id in [2, 3] {
            let response = session.handle(
                &request(id, RequestCommand::GetCapabilities),
                &mut source,
                &mut libraries,
            );
            assert!(matches!(response.body, ResponseBody::Success { .. }));
        }
        assert_eq!(source.calls, 1);
    }

    #[test]
    fn overview_feature_is_never_sent_to_an_unaware_host() {
        for wants_overview in [false, true] {
            let mut session = AgentSession::default();
            let mut source = FakeSource { calls: 0 };
            let mut libraries = FakeLibrarySource::default();
            let response = session.handle(
                &request(
                    1,
                    RequestCommand::Hello {
                        host_version: "test-host".into(),
                        minimum_protocol: PROTOCOL_VERSION,
                        maximum_protocol: PROTOCOL_VERSION,
                        gamepad_forwarding: false,
                        clipboard_images: false,
                        clock: false,
                        mac_memory: false,
                        requested_features: if wants_overview {
                            vec![AgentFeature::WindowOverview]
                        } else {
                            vec![]
                        },
                    },
                ),
                &mut source,
                &mut libraries,
            );
            let ResponseBody::Success {
                payload: ResponsePayload::Hello { features, .. },
            } = response.body
            else {
                panic!("expected a hello response");
            };
            assert!(features.contains(&AgentFeature::WindowControl));
            assert!(!features.contains(&AgentFeature::Gamepads));
            assert_eq!(
                features.contains(&AgentFeature::WindowOverview),
                wants_overview
            );
        }
    }

    #[test]
    fn gamepad_input_requires_handshake_and_explicit_opt_in() {
        let mut session = AgentSession::default();
        let mut source = FakeSource { calls: 0 };
        let mut libraries = FakeLibrarySource::default();
        let input = request(99, RequestCommand::SetGamepads { pads: [None; 4] });
        let response = session.handle(&input, &mut source, &mut libraries);
        assert!(
            matches!(response.body, ResponseBody::Error { error } if error.code == "handshake-required")
        );
        session.handshake_complete = true;
        let response = session.handle(&input, &mut source, &mut libraries);
        assert!(
            matches!(response.body, ResponseBody::Error { error } if error.code == "unsupported-feature")
        );
    }

    #[test]
    fn rejects_incompatible_protocol_ranges() {
        let mut session = AgentSession::default();
        let mut source = FakeSource { calls: 0 };
        let mut libraries = FakeLibrarySource::default();
        let response = session.handle(
            &request(
                1,
                RequestCommand::Hello {
                    host_version: "future".to_owned(),
                    minimum_protocol: PROTOCOL_VERSION + 1,
                    maximum_protocol: PROTOCOL_VERSION + 3,
                    gamepad_forwarding: false,
                    clipboard_images: false,
                    clock: false,
                    mac_memory: false,
                    requested_features: vec![],
                },
            ),
            &mut source,
            &mut libraries,
        );
        let ResponseBody::Error { error } = response.body else {
            panic!("expected an error response");
        };
        assert_eq!(error.code, "incompatible-protocol");
    }

    #[test]
    fn ping_does_not_require_a_handshake() {
        let mut session = AgentSession::default();
        let mut source = FakeSource { calls: 0 };
        let mut libraries = FakeLibrarySource::default();
        let response = session.handle(
            &request(7, RequestCommand::Ping { nonce: 99 }),
            &mut source,
            &mut libraries,
        );
        assert!(matches!(
            response.body,
            ResponseBody::Success {
                payload: ResponsePayload::Pong { nonce: 99 }
            }
        ));
    }

    #[test]
    fn shutdown_requires_handshake_and_sets_session_state() {
        let mut session = AgentSession::default();
        let mut source = FakeSource { calls: 0 };
        let mut libraries = FakeLibrarySource::default();
        let response = session.handle(
            &request(1, RequestCommand::Shutdown),
            &mut source,
            &mut libraries,
        );
        assert!(matches!(response.body, ResponseBody::Error { .. }));
        assert!(!session.shutdown_requested);

        let hello = RequestCommand::Hello {
            host_version: "test-host".to_owned(),
            minimum_protocol: PROTOCOL_VERSION,
            maximum_protocol: PROTOCOL_VERSION,
            gamepad_forwarding: false,
            clipboard_images: false,
            clock: false,
            mac_memory: false,
            requested_features: vec![],
        };
        session.handle(&request(2, hello), &mut source, &mut libraries);
        let response = session.handle(
            &request(3, RequestCommand::Shutdown),
            &mut source,
            &mut libraries,
        );
        assert!(matches!(
            response.body,
            ResponseBody::Success {
                payload: ResponsePayload::ShutdownAccepted
            }
        ));
        assert!(session.shutdown_requested);
    }

    #[test]
    fn serves_a_framed_session_end_to_end() {
        let mut input = Vec::new();
        for request in [
            request(
                1,
                RequestCommand::Hello {
                    host_version: "test-host".to_owned(),
                    minimum_protocol: PROTOCOL_VERSION,
                    maximum_protocol: PROTOCOL_VERSION,
                    gamepad_forwarding: false,
                    clipboard_images: false,
                    clock: false,
                    mac_memory: false,
                    requested_features: vec![],
                },
            ),
            request(2, RequestCommand::GetCapabilities),
            request(3, RequestCommand::Ping { nonce: 88 }),
        ] {
            write_message(&mut input, &Message::Request(request)).unwrap();
        }

        let mut output = Vec::new();
        let mut session = AgentSession::default();
        let mut source = FakeSource { calls: 0 };
        let mut libraries = FakeLibrarySource::default();
        serve(
            &mut Cursor::new(input),
            &mut output,
            &mut session,
            &mut source,
            &mut libraries,
        )
        .unwrap();

        let mut responses = Cursor::new(output);
        for expected_id in [1, 2, 3] {
            let Some(Message::Response(response)) = read_message(&mut responses).unwrap() else {
                panic!("expected response {expected_id}");
            };
            assert_eq!(response.id, expected_id);
            assert!(matches!(response.body, ResponseBody::Success { .. }));
        }
        assert!(read_message(&mut responses).unwrap().is_none());
        assert_eq!(source.calls, 1);
    }
    #[test]
    fn display_samples_require_fresh_bounded_data() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("display.json");
        let sample = r#"{"compositor_pid":40,"sample_ms":500,"width":1280,"height":720,"refresh_millihz":120000,"focus_generation":1,"app_name":"Skyhaven","buffer_commits":7}"#;
        std::fs::write(&path, sample).unwrap();
        assert!(super::read_display_report(&path).is_some());
        std::fs::File::open(&path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3))
            .unwrap();
        assert!(super::read_display_report(&path).is_none());
        std::fs::write(&path, "x".repeat(4097)).unwrap();
        assert!(super::read_display_report(&path).is_none());
    }
}
