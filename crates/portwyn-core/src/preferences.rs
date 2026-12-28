use crate::{GraphicsApiFamily, GraphicsCatalogue};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use thiserror::Error;

const FRAME_LIMIT: &str = "frame-rate-limit";
const REFRESH_COMMENT: &str = "# Display refresh: ";
const CHANNEL_COMMENT: &str = "# Explicit update channel: ";

fn chosen_channel(source: &str) -> Option<&str> {
    source
        .lines()
        .take_while(|line| line.starts_with('#'))
        .find_map(|line| line.strip_prefix(CHANNEL_COMMENT))
}
/// What older versions use where this one has Automatic.
const AUTOMATIC_SAVED_HZ: u16 = 60;

fn refresh_comment(source: &str) -> Option<&str> {
    source.lines().next()?.strip_prefix(REFRESH_COMMENT)
}

/// The refresh choice and the values older versions see for it.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SavedRefresh {
    choice: String,
    refresh_hz: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit: Option<String>,
}

impl SavedRefresh {
    fn of(source: &str) -> Option<Self> {
        let choice = refresh_comment(source)?.to_owned();
        let table: toml::Table = toml::from_str(source).ok()?;
        Some(Self {
            choice,
            refresh_hz: table.get("display")?.get("refresh_hz")?.as_integer()?,
            limit: table
                .get("graphics")
                .and_then(|graphics| graphics.get("option_values"))
                .and_then(|values| values.get(FRAME_LIMIT))
                .map(ToString::to_string),
        })
    }
}

#[allow(clippy::ref_option, clippy::trivially_copy_pass_by_ref)] // Serde's signature.
fn refresh_for_file<S: serde::Serializer>(
    refresh: &Option<u16>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_u16(refresh.unwrap_or(AUTOMATIC_SAVED_HZ))
}

/// Versioned global defaults owned by `Portwyn > Settings…`.
///
/// Per-title choices live in [`TitlePreferences`] so changing an app default
/// never mutates a game's prefix, cache namespace, or recorded result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppPreferences {
    pub schema_version: u32,
    #[serde(default)]
    pub vm: VmPreferences,
    #[serde(default)]
    pub display: DisplayPreferences,
    #[serde(default)]
    pub graphics: GraphicsPreferences,
    #[serde(default)]
    pub updates: crate::updates::UpdatePreferences,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_cleanup_declined: bool,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            schema_version: 2,
            vm: VmPreferences::default(),
            display: DisplayPreferences::default(),
            graphics: GraphicsPreferences::default(),
            updates: crate::updates::UpdatePreferences::default(),
            legacy_cleanup_declined: false,
        }
    }
}

impl AppPreferences {
    /// Parse global preferences from TOML.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed or unsupported stored preferences.
    pub fn from_toml(source: &str) -> Result<Self, PreferencesError> {
        Self::from_table(toml::from_str(source)?)?.migrated(source)
    }

    fn from_table(mut table: toml::Table) -> Result<Self, toml::de::Error> {
        // Never used, but older versions accepted it.
        if let Some(display) = table.get_mut("display").and_then(toml::Value::as_table_mut) {
            display.remove("display_id");
        }
        table.try_into()
    }

    /// Restore choices recorded as comments so older versions can read the same file.
    fn migrated(mut self, source: &str) -> Result<Self, PreferencesError> {
        let refresh = refresh_comment(source);
        self.updates.channel_chosen = chosen_channel(source) == Some(self.updates.channel.name());
        let preferences = &mut self;
        if preferences.schema_version == 1 {
            let catalogue = GraphicsCatalogue::from_toml(include_str!(
                "../../../config/graphics-catalogue-product.toml"
            ))
            .map_err(|error| PreferencesError::MigrationCatalogue(error.to_string()))?;
            if let Some(id) = preferences.graphics.legacy_stack.take()
                && !retired_stack(&id)
            {
                let stack = catalogue
                    .stacks
                    .iter()
                    .find(|stack| stack.id == id)
                    .ok_or_else(|| PreferencesError::UnknownStack(id.clone()))?;
                for api in &stack.requirements.api_families {
                    if stack.api_blockers.contains_key(api) {
                        continue;
                    }
                    preferences
                        .graphics
                        .api_stacks
                        .entry(*api)
                        .or_insert_with(|| id.clone());
                }
            }
            preferences.schema_version = 2;
        }
        for (api, id) in &mut preferences.graphics.api_stacks {
            if retired_stack(id) {
                default_stack(*api).clone_into(id);
            }
        }
        preferences.graphics.option_values.remove(RETIRED_OPTION);
        preferences.read_refresh(refresh);
        preferences.validate()?;
        Ok(self)
    }

    /// The file's text. Older versions refuse unknown keys and values, so the
    /// refresh choice is also a comment: `refresh_hz` stays a rate they accept
    /// and the default limit is left out. A file they save has no comment and
    /// is read as theirs.
    ///
    /// # Errors
    /// Returns a serialization error.
    pub fn to_toml(&self) -> Result<String, PreferencesError> {
        let mut saved = self.clone();
        let limit = &mut saved.graphics.option_values;
        if limit.get(FRAME_LIMIT) == Some(&GraphicsOptionValue::Choice("auto".to_owned())) {
            limit.remove(FRAME_LIMIT);
        }
        let choice = self
            .display
            .fixed_refresh_hz
            .map_or_else(|| "automatic".to_owned(), |hz| hz.to_string());
        let channel = if self.updates.channel_chosen {
            format!("{CHANNEL_COMMENT}{}\n", self.updates.channel.name())
        } else {
            String::new()
        };
        Ok(format!(
            "{REFRESH_COMMENT}{choice}\n{channel}{}",
            toml::to_string_pretty(&saved)?
        ))
    }

    /// Tell a file from this version from an older one, where 60 Hz was the
    /// default and the rate was also the games' limit.
    fn read_refresh(&mut self, refresh: Option<&str>) {
        let Some(saved) = self.display.fixed_refresh_hz else {
            return;
        };
        match refresh {
            Some("automatic") if saved == AUTOMATIC_SAVED_HZ => {
                self.display.fixed_refresh_hz = None;
                return;
            }
            Some(hz) if hz.parse() == Ok(saved) => return,
            _ => {}
        }
        let limit = &mut self.graphics.option_values;
        let display = GraphicsOptionValue::Choice("display".to_owned());
        if saved == 60 {
            self.display.fixed_refresh_hz = None;
            if limit.get(FRAME_LIMIT) == Some(&display) {
                limit.remove(FRAME_LIMIT);
            }
        } else {
            // 144 was a timer preset, never a rate Linux had.
            self.display.fixed_refresh_hz = Some(if saved == 144 { 120 } else { saved });
            if saved > 60 {
                limit.entry(FRAME_LIMIT.to_owned()).or_insert(display);
            }
        }
        crate::eprintln!(
            "PORTWYN_DISPLAY_PREFERENCE_MIGRATED:refresh {saved} -> {:?}",
            self.display.fixed_refresh_hz
        );
    }

    /// Validate settings which do not need the installed graphics catalogue.
    ///
    /// # Errors
    ///
    /// Returns the first invalid global setting.
    pub fn validate(&self) -> Result<(), PreferencesError> {
        if self.schema_version != 2 {
            return Err(PreferencesError::UnsupportedAppSchema(self.schema_version));
        }
        if self.graphics.legacy_stack.is_some() {
            return Err(PreferencesError::LegacyStackInSchemaTwo);
        }
        self.vm.validate()?;
        self.display.validate()?;
        Ok(())
    }

    /// Screen-only resolution for callers without a host resource policy. The native
    /// player resolves Automatic at startup using both the screen and memory headroom.
    #[must_use]
    pub fn for_screen(&self, backing_scale_factor: f64) -> Self {
        Self {
            display: self.display.for_screen(backing_scale_factor),
            ..self.clone()
        }
    }
}

/// VM defaults. Disk mutation is not a preference: the VM service owns
/// active-disk safety and exposes clone/resize actions separately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)] // Independent boot-time device and developer switches.
pub struct VmPreferences {
    pub cpus: u8,
    pub memory_mib: u32,
    /// Graphics memory games may use, in MiB; 0 means Automatic. Linux RAM
    /// and graphics memory share the Mac's unified memory, so Settings sizes
    /// both from one budget; the guest receives the effective value as the
    /// kernel argument `portwyn.graphics_memory_mib`. Automatic isn't written,
    /// so an older Portwyn still reads a file that never chose a size.
    #[serde(default, skip_serializing_if = "is_automatic_graphics_memory")]
    pub graphics_memory_mib: u32,
    pub networking: bool,
    /// Let the guest reach devices on the Mac's local network (LAN games,
    /// local servers). Off by default; the Mac's loopback, cloud metadata
    /// and reserved addresses stay blocked either way. See
    /// `crate::guest_network`.
    #[serde(default)]
    pub local_network: bool,
    #[serde(default)]
    pub developer_ssh: bool,
    #[serde(default)]
    pub developer_console: bool,
    pub audio: bool,
    pub input: bool,
    /// Both directions by default, like other Mac virtual machines.
    #[serde(default = "clipboard_default")]
    pub clipboard: ClipboardSharing,
    #[serde(default)]
    pub fex_cache_policy: FexCachePolicy,
    /// Mac folders passed through to the guest with virtio-fs. The guest
    /// sees each one at `/mnt/mac/Shared/<name>`; nothing is copied.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_folders: Vec<SharedFolder>,
    /// Turn on Proton's game logging (Wine exceptions and DLL loads, DXVK,
    /// VKD3D and FEX) for every program started inside Linux. Off by default:
    /// verbose logs can slow a game noticeably. One game can be run with
    /// diagnostics instead when reproducing a problem.
    #[serde(default)]
    pub game_logs: GameLogs,
    /// Size of the Linux disk in GiB. Portwyn only grows it, while the VM is
    /// off; the file is sparse, so unused space costs nothing on the Mac.
    #[serde(default = "default_disk_gib")]
    pub disk_gib: u32,
    /// Open Steam when the desktop starts. Written only when off, so an
    /// older Portwyn still reads a file that never changed it.
    #[serde(
        default = "start_steam_default",
        skip_serializing_if = "is_start_steam_default"
    )]
    pub start_steam: bool,
    /// Show guest tray icons (Steam, Heroic and others) in the Mac menu bar.
    /// Written only when off.
    #[serde(default = "enabled", skip_serializing_if = "is_enabled")]
    pub menu_bar_icons: bool,
}

/// `graphics_memory_mib` value meaning "size it from the Mac's RAM".
pub const AUTOMATIC_GRAPHICS_MEMORY: u32 = 0;
/// Smallest and largest explicit graphics memory sizes, in MiB.
pub const MIN_GRAPHICS_MEMORY_MIB: u32 = 512;
pub const MAX_GRAPHICS_MEMORY_MIB: u32 = 1 << 20;

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference.
const fn is_automatic_graphics_memory(value: &u32) -> bool {
    *value == AUTOMATIC_GRAPHICS_MEMORY
}

/// Disks are created at 32 GiB and a fresh preference keeps that size;
/// players grow it in Settings when their library needs the room.
pub const DEFAULT_DISK_GIB: u32 = 32;
/// The smallest disk: the size every runtime image is built at.
pub const MIN_DISK_GIB: u32 = 32;
/// The largest disk Portwyn makes. Settings also caps it at the Mac's drive size.
pub const MAX_DISK_GIB: u32 = 4096;

const fn default_disk_gib() -> u32 {
    DEFAULT_DISK_GIB
}

const fn start_steam_default() -> bool {
    true
}

const fn clipboard_default() -> ClipboardSharing {
    ClipboardSharing::Bidirectional
}

const fn enabled() -> bool {
    true
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference.
const fn is_enabled(value: &bool) -> bool {
    *value
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference.
const fn is_start_steam_default(value: &bool) -> bool {
    *value
}

/// How much Proton logs for programs started inside Linux.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GameLogs {
    /// `PROTON_LOG=-fex`: Wine exceptions, DLL loads and debug strings, plus
    /// DXVK and VKD3D logs; FEX's expensive per-fault debug output stays off.
    Verbose,
    /// Skip verbose Wine/translator logs; bounded native crash records remain.
    #[default]
    Minimal,
}

impl Default for VmPreferences {
    fn default() -> Self {
        Self {
            cpus: 4,
            memory_mib: 8192,
            graphics_memory_mib: AUTOMATIC_GRAPHICS_MEMORY,
            networking: true,
            local_network: false,
            developer_ssh: false,
            developer_console: false,
            audio: true,
            input: true,
            clipboard: ClipboardSharing::Bidirectional,
            fex_cache_policy: FexCachePolicy::Off,
            shared_folders: Vec::new(),
            game_logs: GameLogs::Minimal,
            disk_gib: DEFAULT_DISK_GIB,
            start_steam: true,
            menu_bar_icons: true,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LiveSharedFolders {
    #[serde(default)]
    shared_folders: Vec<SharedFolder>,
}

/// The virtio-fs tag of the one device that carries every share. The guest
/// mounts each tag at `/mnt/mac/<tag>`, so shares live beneath this.
pub const SHARED_FOLDERS_TAG: &str = "Shared";
/// Where the guest sees the shares.
pub const SHARED_FOLDERS_GUEST_ROOT: &str = "/mnt/mac/Shared";

/// The share Portwyn adds itself so guest logs land on the Mac as they are
/// written. Users cannot name a folder this.
pub const GAME_LOGS_SHARE: &str = "PortwynLogs";

/// Launch control records have a separate quota from optional diagnostics.
pub const CONTROL_SHARE: &str = "PortwynControl";

/// The read-only share Portwyn adds itself to hand Settings that apply without
/// a restart (per-API graphics routes) to a running guest. Users cannot name
/// a folder this.
pub const SETTINGS_SHARE: &str = "PortwynSettings";

/// Pinned redistributable downloads shared by all prefixes of this machine.
pub const DEPENDENCIES_SHARE: &str = "PortwynDependencies";
/// Curated recordings and replay requests are never writable by the guest.
pub const PREPARED_SHADERS_SHARE: &str = "PortwynPreparedShaders";

/// Whether `name` is one of the shares Portwyn serves itself.
#[must_use]
pub fn is_reserved_share_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(GAME_LOGS_SHARE)
        || name.eq_ignore_ascii_case(CONTROL_SHARE)
        || name.eq_ignore_ascii_case(SETTINGS_SHARE)
        || name.eq_ignore_ascii_case(DEPENDENCIES_SHARE)
        || name.eq_ignore_ascii_case(PREPARED_SHADERS_SHARE)
}

/// The most folders a user shares (Portwyn's own shares are extra).
pub const MAX_SHARED_FOLDERS: usize = 8;

/// One Mac folder shared with the guest.
///
/// `name` is the virtio-fs tag and the guest mount directory name, so it is
/// limited to a portable file-name alphabet and the 36 bytes a tag can hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedFolder {
    pub name: String,
    pub path: PathBuf,
    #[serde(default)]
    pub read_only: bool,
}

/// Aggregate storage policy for an app-owned share. These are conservative
/// defaults, not a limit on user-selected folders or measured optimal sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedFolderStorageLimits {
    pub bytes: u64,
    pub entries: usize,
    pub reserve: u64,
}

impl SharedFolder {
    /// Aggregate apparent bytes, directory entries and remaining host space.
    #[must_use]
    pub fn storage_limits(name: &str) -> Option<SharedFolderStorageLimits> {
        let (bytes, entries) = if name.eq_ignore_ascii_case(GAME_LOGS_SHARE) {
            (256 * 1024 * 1024, 4_096)
        } else if name.eq_ignore_ascii_case(CONTROL_SHARE) {
            (32 * 1024 * 1024, 16_384)
        } else if name.eq_ignore_ascii_case(DEPENDENCIES_SHARE) {
            (16 << 30, 32_768)
        } else {
            return None;
        };
        // Stop where Linux disk writes pause and Portwyn says the Mac is almost
        // out of space. A larger reserve failed game launches (their route log
        // is written here) on a Mac with 9 GB free while the disk still ran.
        Some(SharedFolderStorageLimits {
            bytes,
            entries,
            reserve: crate::DISK_SPACE_RESERVE_BYTES,
        })
    }

    /// File-size policy for the app-owned diagnostic share. Keep this product
    /// policy outside the VMM; ordinary user shares have no imposed limit.
    #[must_use]
    pub fn file_size_limit(name: &str) -> Option<u64> {
        name.eq_ignore_ascii_case(GAME_LOGS_SHARE)
            .then_some(64 * 1024 * 1024)
    }

    /// The guest directory this folder appears at.
    #[must_use]
    pub fn guest_path(&self) -> String {
        format!("{SHARED_FOLDERS_GUEST_ROOT}/{}", self.name)
    }

    /// Derive a valid share name from a folder's file name, falling back to
    /// `shared` and adding a numeric suffix until it is unique among `taken`.
    #[must_use]
    pub fn suggested_name(path: &Path, taken: &[SharedFolder]) -> String {
        let mut base: String = path
            .file_name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default()
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
                    character
                } else {
                    '-'
                }
            })
            .collect::<String>()
            .trim_start_matches(['.', '-'])
            .to_owned();
        base.truncate(28);
        if base.is_empty() {
            "shared".clone_into(&mut base);
        }
        let in_use = |candidate: &str| {
            is_reserved_share_name(candidate)
                || taken
                    .iter()
                    .any(|folder| folder.name.eq_ignore_ascii_case(candidate))
        };
        if !in_use(&base) {
            return base;
        }
        // One of the first `taken.len() + 3` suffixes is always free (the
        // three reserved share names can take three more).
        (2..=taken.len() + 5)
            .map(|suffix| format!("{base}-{suffix}"))
            .find(|candidate| !in_use(candidate))
            .unwrap_or(base)
    }

    /// Write the live share list a running VM watches. The VMM rereads the
    /// file when it changes, so Settings edits reach the guest without a
    /// restart. The file is replaced atomically.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid list or a failed write.
    pub fn write_live_list(path: &Path, folders: &[SharedFolder]) -> Result<(), PreferencesError> {
        Self::validate_entries(folders)?;
        let parent = path
            .parent()
            .ok_or_else(|| PreferencesError::RelativeSharedFolder(path.to_owned()))?;
        let source = toml::to_string_pretty(&LiveSharedFolders {
            shared_folders: folders.to_vec(),
        })?;
        let mut temporary = NamedTempFile::new_in(parent)?;
        temporary.write_all(source.as_bytes())?;
        // A power cut after the rename must not leave an empty file.
        temporary.as_file().sync_all()?;
        temporary.persist(path).map_err(|error| error.error)?;
        Ok(())
    }

    /// Parse a live share list written by [`SharedFolder::write_live_list`].
    ///
    /// # Errors
    ///
    /// Returns an error for malformed TOML or an invalid list.
    pub fn parse_live_list(source: &str) -> Result<Vec<SharedFolder>, PreferencesError> {
        let list: LiveSharedFolders = toml::from_str(source)?;
        Self::validate_entries(&list.shared_folders)?;
        Ok(list.shared_folders)
    }

    fn validate_name(name: &str) -> Result<(), PreferencesError> {
        let valid = !name.is_empty()
            && name.len() <= 36
            && !name.starts_with('.')
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
        if valid {
            Ok(())
        } else {
            Err(PreferencesError::InvalidSharedFolderName(name.to_owned()))
        }
    }

    /// Validate a list of shares independently of whether the folders exist
    /// right now; a missing folder is reported when a VM starts.
    ///
    /// # Errors
    ///
    /// Returns the first invalid name, duplicate, relative path, or an
    /// over-long list.
    pub fn validate_all(folders: &[SharedFolder]) -> Result<(), PreferencesError> {
        if folders.len() > MAX_SHARED_FOLDERS {
            return Err(PreferencesError::TooManySharedFolders(folders.len()));
        }
        if let Some(folder) = folders
            .iter()
            .find(|folder| is_reserved_share_name(&folder.name))
        {
            return Err(PreferencesError::ReservedSharedFolderName(
                folder.name.clone(),
            ));
        }
        Self::validate_entries(folders)
    }

    /// Validate names, paths and uniqueness of a list the VMM serves, which
    /// may include Portwyn's own log share on top of the player's folders.
    ///
    /// # Errors
    ///
    /// Returns the first invalid name, duplicate, or relative path.
    pub fn validate_entries(folders: &[SharedFolder]) -> Result<(), PreferencesError> {
        for (index, folder) in folders.iter().enumerate() {
            Self::validate_name(&folder.name)?;
            if !folder.path.is_absolute() {
                return Err(PreferencesError::RelativeSharedFolder(folder.path.clone()));
            }
            if folders[..index]
                .iter()
                .any(|earlier| earlier.name.eq_ignore_ascii_case(&folder.name))
            {
                return Err(PreferencesError::DuplicateSharedFolder(folder.name.clone()));
            }
        }
        Ok(())
    }
}

/// Which way plain text may cross the Mac/Linux clipboard boundary.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClipboardSharing {
    #[default]
    Off,
    MacToLinux,
    LinuxToMac,
    Bidirectional,
}

impl ClipboardSharing {
    #[must_use]
    pub const fn allows_mac_to_linux(self) -> bool {
        matches!(self, Self::MacToLinux | Self::Bidirectional)
    }

    #[must_use]
    pub const fn allows_linux_to_mac(self) -> bool {
        matches!(self, Self::LinuxToMac | Self::Bidirectional)
    }

    #[must_use]
    pub const fn cli_value(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::MacToLinux => "mac-to-linux",
            Self::LinuxToMac => "linux-to-mac",
            Self::Bidirectional => "bidirectional",
        }
    }
}

/// FEX JIT-cache policy for a VM start.
///
/// `Persistent`: per-title cache on the Linux disk. `EphemeralBounded`:
/// 256 MiB tmpfs diagnostic. Off is the default; the older saved value
/// `disabled` reads as `Off`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FexCachePolicy {
    Persistent,
    #[default]
    #[serde(alias = "disabled")]
    Off,
    EphemeralBounded,
}

impl FexCachePolicy {
    #[must_use]
    pub const fn kernel_value(self) -> &'static str {
        match self {
            Self::Persistent => "persistent",
            Self::Off => "disabled",
            Self::EphemeralBounded => "ephemeral-bounded",
        }
    }
}

impl VmPreferences {
    fn validate(&self) -> Result<(), PreferencesError> {
        if !(1..=64).contains(&self.cpus) {
            return Err(PreferencesError::InvalidCpuCount(self.cpus));
        }
        if self.memory_mib < 1024 {
            return Err(PreferencesError::InvalidMemory(self.memory_mib));
        }
        if self.graphics_memory_mib != AUTOMATIC_GRAPHICS_MEMORY
            && !(MIN_GRAPHICS_MEMORY_MIB..=MAX_GRAPHICS_MEMORY_MIB)
                .contains(&self.graphics_memory_mib)
        {
            return Err(PreferencesError::InvalidGraphicsMemory(
                self.graphics_memory_mib,
            ));
        }
        if !(MIN_DISK_GIB..=MAX_DISK_GIB).contains(&self.disk_gib) {
            return Err(PreferencesError::InvalidDiskSize(self.disk_gib));
        }
        SharedFolder::validate_all(&self.shared_folders)
    }
}

/// Display defaults, independent from a game's graphics stack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayPreferences {
    pub fullscreen: bool,
    pub width: u16,
    pub height: u16,
    /// Interface scale. `None` is Automatic, decided for the screen at each
    /// VM start ([`Self::for_screen`]). Older files always wrote a value, so
    /// only a missing key means Automatic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retina_scale: Option<RetinaScale>,
    /// Refresh rate the player chose. `None` is Automatic: the Mac
    /// display's rate. See [`AppPreferences::to_toml`] for the file.
    #[serde(default, rename = "refresh_hz", serialize_with = "refresh_for_file")]
    pub fixed_refresh_hz: Option<u16>,
    pub resize_policy: ResizePolicy,
    #[serde(default, skip_serializing_if = "AppWindowMode::is_off")]
    pub app_windows: AppWindowMode,
}

impl Default for DisplayPreferences {
    fn default() -> Self {
        Self {
            fullscreen: false,
            width: 1280,
            height: 720,
            retina_scale: None,
            fixed_refresh_hz: None,
            resize_policy: ResizePolicy::FollowWindow,
            app_windows: AppWindowMode::Off,
        }
    }
}

/// What Automatic means now. Set when Linux starts, so the rate doesn't
/// change under a running game.
static AUTOMATIC_REFRESH_HZ: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(60);

impl DisplayPreferences {
    /// Decide Automatic for a display. Linux runs at 60 or 120 Hz.
    pub fn set_automatic_refresh(display_hz: Option<f64>, low_power: bool) {
        AUTOMATIC_REFRESH_HZ.store(
            Self::automatic_refresh(display_hz, low_power),
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    fn automatic_refresh(display_hz: Option<f64>, low_power: bool) -> u16 {
        if !low_power && display_hz.is_some_and(|hz| hz >= 119.0) {
            120
        } else {
            60
        }
    }

    #[must_use]
    pub fn refresh_hz(&self) -> u16 {
        self.fixed_refresh_hz
            .unwrap_or_else(|| AUTOMATIC_REFRESH_HZ.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Validate a display request before it reaches a VM or presentation
    /// service.
    ///
    /// # Errors
    ///
    /// Returns the first invalid display field. Keeping this public lets each
    /// launch adapter reject bad input without reimplementing Settings rules.
    pub fn validate(&self) -> Result<(), PreferencesError> {
        if self.width == 0 || self.height == 0 || self.width > 16_384 || self.height > 16_384 {
            return Err(PreferencesError::InvalidResolution {
                width: self.width,
                height: self.height,
            });
        }
        if self
            .fixed_refresh_hz
            .is_some_and(|hz| ![30, 60, 120].contains(&hz))
        {
            return Err(PreferencesError::InvalidRefreshRate);
        }
        Ok(())
    }

    /// Return the initial macOS content size for this guest display.
    ///
    /// `width` and `height` are guest pixels. Retina presentation keeps that
    /// pixel resolution while using two guest pixels per `AppKit` point; standard
    /// presentation uses one. The presentation service may scale subsequent
    /// guest scanouts as the player resizes a follow-window view, but it must not
    /// reinterpret this ratio itself.
    #[must_use]
    pub fn initial_content_size_points(&self) -> DisplayPointSize {
        let scale = self.pixels_per_point();
        DisplayPointSize {
            width: f64::from(self.width) / scale,
            height: f64::from(self.height) / scale,
        }
    }

    /// Guest pixels per point. Automatic counts as Standard until
    /// [`Self::for_screen`] decides it; launches always decide it first.
    #[must_use]
    pub fn pixels_per_point(&self) -> f64 {
        self.retina_scale.map_or(1.0, RetinaScale::pixels_per_point)
    }

    /// Explicit scale or native backing-scale default, before any host resource policy.
    #[must_use]
    pub fn effective_retina_scale(&self, backing_scale_factor: f64) -> RetinaScale {
        self.retina_scale
            .unwrap_or_else(|| RetinaScale::for_backing_scale(backing_scale_factor))
    }

    /// This display with Automatic decided for a screen.
    #[must_use]
    pub fn for_screen(&self, backing_scale_factor: f64) -> Self {
        Self {
            retina_scale: Some(self.effective_retina_scale(backing_scale_factor)),
            ..self.clone()
        }
    }
}

/// Initial native-window geometry derived from a guest display preference.
///
/// This is point-based: `DisplayPreferences` retains the guest pixel dimensions
/// that belong in configuration identity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayPointSize {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RetinaScale {
    Standard,
    Retina,
}

impl RetinaScale {
    /// The screen-native choice, before considering memory headroom.
    #[must_use]
    pub fn for_backing_scale(backing_scale_factor: f64) -> Self {
        if backing_scale_factor >= 2.0 {
            Self::Retina
        } else {
            Self::Standard
        }
    }

    #[must_use]
    pub const fn pixels_per_point(self) -> f64 {
        match self {
            Self::Standard => 1.0,
            Self::Retina => 2.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResizePolicy {
    Fixed,
    FollowWindow,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppWindowMode {
    #[default]
    Off,
    DragOut,
    Always,
}

impl AppWindowMode {
    #[must_use]
    pub const fn is_off(&self) -> bool {
        matches!(self, Self::Off)
    }

    #[must_use]
    pub const fn guest_value(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::DragOut => "drag-out",
            Self::Always => "always",
        }
    }
}

/// Independent API policies and a separately qualified desktop profile.
/// Missing policies remain automatic in the evidence-aware resolver; manual
/// adapters may use only defaults declared for the requested API.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphicsPreferences {
    /// Read only during schema-v1 migration. Never written to schema v2.
    #[serde(default, rename = "stack", skip_serializing)]
    legacy_stack: Option<String>,
    /// Materialized existing title override for a single launch. This never
    /// becomes an app setting or changes the saved API policies.
    #[serde(skip)]
    pub launch_override: Option<String>,
    #[serde(default)]
    pub api_stacks: BTreeMap<GraphicsApiFamily, String>,
    #[serde(default)]
    pub desktop: DesktopProfile,
    #[serde(default)]
    pub objective: SelectionObjective,
    /// Optional objective override per API family. Stored schema v1 remains
    /// backward compatible because absence preserves the global objective.
    #[serde(default)]
    pub api_objectives: BTreeMap<GraphicsApiFamily, SelectionObjective>,
    #[serde(default)]
    pub option_values: BTreeMap<String, GraphicsOptionValue>,
}

/// Desktop choices have their own qualification gates, independent of games.
/// desktop compatibility policy requires an explicit legacy choice until Zink glamor is qualified.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DesktopProfile {
    #[default]
    Unselected,
    VirglCgl,
    // Desktops saved on the removed ANGLE renderer move here.
    #[serde(alias = "virgl-angle")]
    ZinkVenusKosmickrisp,
}

/// Never did anything, but older versions saved it.
const RETIRED_OPTION: &str = "graphics-debug";

/// `VirGL` on ANGLE and gfxstream were removed; saved choices may still name them.
fn retired_stack(id: &str) -> bool {
    id == "wined3d-gl" || id.contains("gfxstream")
}

/// The route a new install uses for `api`.
fn default_stack(api: GraphicsApiFamily) -> &'static str {
    match api {
        GraphicsApiFamily::OpenGl => "wined3d-zink-kosmickrisp",
        GraphicsApiFamily::Vulkan => "venus-kosmickrisp",
        GraphicsApiFamily::D3d12 => "vkd3d-proton-kosmickrisp",
        GraphicsApiFamily::D3d8
        | GraphicsApiFamily::D3d9
        | GraphicsApiFamily::D3d10
        | GraphicsApiFamily::D3d11 => "dxvk-kosmickrisp",
    }
}

impl GraphicsPreferences {
    #[must_use]
    pub fn stack_for_api(&self, api: GraphicsApiFamily) -> Option<&str> {
        self.api_stacks
            .get(&api)
            .or_else(|| {
                matches!(
                    api,
                    GraphicsApiFamily::D3d8 | GraphicsApiFamily::D3d9 | GraphicsApiFamily::D3d10
                )
                .then(|| self.api_stacks.get(&GraphicsApiFamily::D3d11))
                .flatten()
            })
            .map(String::as_str)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SelectionObjective {
    Performance,
    #[default]
    Balanced,
    Compatibility,
}

/// A title stores only explicit differences from global defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TitlePreferences {
    pub schema_version: u32,
    pub title_id: String,
    #[serde(default)]
    pub graphics: TitleGraphicsOverrides,
}

impl TitlePreferences {
    /// Parse a per-title preference record from TOML.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed, unsupported, or unnamed title records.
    pub fn from_toml(source: &str) -> Result<Self, PreferencesError> {
        let mut preferences: Self = toml::from_str(source)?;
        // Without an override the title follows the app.
        let graphics = &mut preferences.graphics;
        graphics.stack.take_if(|id| retired_stack(id));
        graphics.api_stacks.retain(|_, id| !retired_stack(id));
        graphics
            .acknowledged_routes
            .retain(|_, id| !retired_stack(id));
        graphics.option_values.remove(RETIRED_OPTION);
        preferences.validate()?;
        Ok(preferences)
    }

    /// Validate settings independent from the selected stack catalogue.
    ///
    /// # Errors
    ///
    /// Returns an error when the record cannot be associated with a title.
    pub fn validate(&self) -> Result<(), PreferencesError> {
        if self.schema_version != 1 {
            return Err(PreferencesError::UnsupportedTitleSchema(
                self.schema_version,
            ));
        }
        if self.title_id.trim().is_empty() {
            return Err(PreferencesError::EmptyTitleId);
        }
        if self
            .graphics
            .cold_draws
            .is_some_and(|policy| policy.wait_ms > 100)
        {
            return Err(PreferencesError::InvalidOptionValue(
                "cold-scene-effects".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)] // Independent switches persisted for each title.
pub struct TitleGraphicsOverrides {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_full_speed_in_background: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub faster_shader_preparation: Option<bool>,
    #[serde(default)]
    pub background_shaders: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_shader_mode: Option<BackgroundShaderMode>,
    /// Developer compute-at-load switch. None keeps DXVK's Auto behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compute_at_load: Option<bool>,
    #[serde(default)]
    pub cold_draws: Option<ColdDrawPolicy>,
    #[serde(default)]
    pub stack: Option<String>,
    /// Absent APIs continue to follow the app. Keys and stack IDs use the
    /// same catalogue contract as global Settings.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub api_stacks: BTreeMap<GraphicsApiFamily, String>,
    /// A remembered warning answer is tied to the selected API route.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub acknowledged_routes: BTreeMap<GraphicsApiFamily, String>,
    #[serde(default)]
    pub option_values: BTreeMap<String, GraphicsOptionValue>,
    /// Overrides the catalogue's Venus present-wait policy for this title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub present_wait: Option<bool>,
    /// Diagnostic: VKD3D-Proton present timing lines in the Proton log.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub present_trace: bool,
    /// Applies only while Interface scale is Retina (2×). Absent follows the
    /// title default; explicit Standard must persist for titles defaulting to Full.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retina_resolution: Option<RetinaResolution>,
    /// Render scale for a game, independent of the desktop interface scale.
    #[serde(default, skip_serializing_if = "Upscaling::is_off")]
    pub upscaling: Upscaling,
    /// Opt-in for the per-game Home interpolation comparison.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub frame_generation: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Upscaling {
    #[default]
    Off,
    Quality,
    Balanced,
    Performance,
}

impl Upscaling {
    #[must_use]
    pub const fn is_off(&self) -> bool {
        matches!(self, Self::Off)
    }
}

impl TitleGraphicsOverrides {
    #[must_use]
    pub fn shader_preparation(&self) -> BackgroundShaderMode {
        self.background_shader_mode
            .unwrap_or(if self.background_shaders {
                BackgroundShaderMode::On
            } else {
                BackgroundShaderMode::Off
            })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackgroundShaderMode {
    #[default]
    Off,
    On,
    Auto,
}

impl BackgroundShaderMode {
    #[must_use]
    pub const fn driver_value(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "on",
            Self::Auto => "auto",
        }
    }
}

/// A Windows game's render size when Interface scale is Retina (2×).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RetinaResolution {
    /// The game sees the Standard-size desktop and Wine doubles it.
    #[default]
    Standard,
    /// The game sees every pixel: sharper, about four times the GPU work.
    Full,
}

/// Explicit Warframe-only experiment. No app-wide preference can enable it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColdDrawMode {
    #[default]
    Off,
    SkipUntilReady,
    Bounded,
}

impl ColdDrawMode {
    #[must_use]
    pub const fn driver_value(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::SkipUntilReady => "skip-until-ready",
            Self::Bounded => "bounded",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ColdDrawPolicy {
    pub mode: ColdDrawMode,
    pub wait_ms: u8,
    pub repeated_targets_only: bool,
    pub skip_occlusion: bool,
}

impl Default for ColdDrawPolicy {
    fn default() -> Self {
        Self {
            mode: ColdDrawMode::Off,
            wait_ms: 10,
            repeated_targets_only: false,
            skip_occlusion: false,
        }
    }
}

/// Optional title-local objective policy stored independently from the title's
/// stack/options record. This keeps the existing `TitleGraphicsOverrides`
/// source contract stable for the native app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TitleSelectionPreferences {
    pub schema_version: u32,
    pub title_id: String,
    #[serde(default)]
    pub objective: Option<SelectionObjective>,
    #[serde(default)]
    pub api_objectives: BTreeMap<GraphicsApiFamily, SelectionObjective>,
}

impl TitleSelectionPreferences {
    /// Parse a title-local selection policy from TOML.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed input, an unsupported schema version,
    /// or a record without a usable title identifier.
    pub fn from_toml(source: &str) -> Result<Self, PreferencesError> {
        let preferences: Self = toml::from_str(source)?;
        preferences.validate()?;
        Ok(preferences)
    }

    /// Validate title-selection policy invariants independent from a catalogue.
    ///
    /// # Errors
    ///
    /// Returns an error for an unsupported schema version or empty title ID.
    pub fn validate(&self) -> Result<(), PreferencesError> {
        if self.schema_version != 1 {
            return Err(PreferencesError::UnsupportedTitleSelectionSchema(
                self.schema_version,
            ));
        }
        if self.title_id.trim().is_empty() {
            return Err(PreferencesError::EmptyTitleId);
        }
        Ok(())
    }
}

/// A value whose type is constrained by the shared graphics catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GraphicsOptionValue {
    Boolean(bool),
    Integer(u32),
    Choice(String),
}

/// The effective named stack and settings after global and title preferences
/// have been merged for legacy/manual-stack consumers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedGraphicsPreferences {
    pub stack: String,
    pub objective: SelectionObjective,
    pub option_values: BTreeMap<String, GraphicsOptionValue>,
}

/// Selection policy for the qualification-aware resolver. Unlike
/// `ResolvedGraphicsPreferences`, an absent stack remains absent: that means
/// automatic objective-driven selection rather than "pick the catalogue
/// default". Option values are explicit overrides only; defaults are applied
/// after a concrete stack has been selected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedGraphicsPolicy {
    pub explicit_stack: Option<String>,
    pub objective: SelectionObjective,
    pub option_overrides: BTreeMap<String, GraphicsOptionValue>,
}

/// Merge Settings defaults with one title's explicit graphics override.
///
/// # Errors
///
/// Returns an error if a stored stack or option does not exist, or if a value
/// is outside the catalogue. Options the stack doesn't list are left out.
pub fn resolve_graphics_preferences(
    catalogue: &GraphicsCatalogue,
    app: &AppPreferences,
    title: Option<&TitlePreferences>,
) -> Result<ResolvedGraphicsPreferences, PreferencesError> {
    resolve_graphics_preferences_for_api(catalogue, app, title, None)
}

/// Merge legacy/manual-stack preferences while applying the app's per-API
/// objective override. Title-local objective policy is stored separately and
/// consumed by [`resolve_graphics_policy_for_api`].
///
/// # Errors
///
/// Returns an error when app/title preferences are invalid, the resolved stack
/// is unknown, or an option override is unknown or wrongly typed.
pub fn resolve_graphics_preferences_for_api(
    catalogue: &GraphicsCatalogue,
    app: &AppPreferences,
    title: Option<&TitlePreferences>,
    api: Option<GraphicsApiFamily>,
) -> Result<ResolvedGraphicsPreferences, PreferencesError> {
    app.validate()?;
    if let Some(title) = title {
        title.validate()?;
    }
    let requested_api = api.unwrap_or(GraphicsApiFamily::D3d11);
    let stack = title
        .and_then(|value| {
            value
                .graphics
                .api_stacks
                .get(&requested_api)
                .map(String::as_str)
        })
        .or_else(|| title.and_then(|value| value.graphics.stack.as_deref()))
        .or(app.graphics.launch_override.as_deref())
        .or_else(|| {
            app.graphics
                .stack_for_api(api.unwrap_or(GraphicsApiFamily::D3d11))
        })
        .or_else(|| {
            catalogue
                .default_api_stacks
                .get(&requested_api)
                .map(String::as_str)
        })
        .or_else(|| api.is_none().then_some(catalogue.default_stack.as_str()))
        .ok_or(PreferencesError::NoDefaultForApi(requested_api))?;
    let stack_definition = catalogue
        .stacks
        .iter()
        .find(|candidate| candidate.id == stack)
        .ok_or_else(|| PreferencesError::UnknownStack(stack.to_owned()))?;
    if let Some(api) = api
        && (!stack_definition.requirements.api_families.contains(&api)
            || stack_definition.api_blockers.contains_key(&api))
    {
        return Err(PreferencesError::UnsupportedApi {
            stack: stack.to_owned(),
            api,
        });
    }

    let mut option_values = BTreeMap::new();
    for option_name in &stack_definition.options {
        let option = catalogue
            .options
            .get(option_name)
            .ok_or_else(|| PreferencesError::UnknownCatalogueOption(option_name.clone()))?;
        option_values.insert(option_name.clone(), option.default_value());
    }
    merge_option_values(
        &mut option_values,
        &app.graphics.option_values,
        stack_definition,
        catalogue,
    )?;
    if let Some(title) = title {
        merge_option_values(
            &mut option_values,
            &title.graphics.option_values,
            stack_definition,
            catalogue,
        )?;
    }

    let objective = api
        .and_then(|api| app.graphics.api_objectives.get(&api).copied())
        .unwrap_or(app.graphics.objective);

    Ok(ResolvedGraphicsPreferences {
        stack: stack.to_owned(),
        objective,
        option_values,
    })
}

/// Preserve automatic selection while merging global/per-API/per-title policy.
///
/// # Errors
///
/// Rejects unknown explicit stacks and invalid option overrides. When no stack
/// is explicit, support for each overridden option is checked later against
/// each candidate stack as a hard eligibility requirement.
pub fn resolve_graphics_policy_for_api(
    catalogue: &GraphicsCatalogue,
    app: &AppPreferences,
    title: Option<&TitlePreferences>,
    title_selection: Option<&TitleSelectionPreferences>,
    api: Option<GraphicsApiFamily>,
) -> Result<ResolvedGraphicsPolicy, PreferencesError> {
    app.validate()?;
    if let Some(title) = title {
        title.validate()?;
    }
    if let Some(title_selection) = title_selection {
        title_selection.validate()?;
        if let Some(title) = title
            && title.title_id != title_selection.title_id
        {
            return Err(PreferencesError::MismatchedTitlePolicy {
                preferences: title.title_id.clone(),
                selection: title_selection.title_id.clone(),
            });
        }
    }

    let explicit_stack = title
        .and_then(|value| value.graphics.stack.clone())
        .or_else(|| app.graphics.launch_override.clone())
        .or_else(|| {
            app.graphics
                .stack_for_api(api.unwrap_or(GraphicsApiFamily::D3d11))
                .map(str::to_owned)
        });
    let stack_definition = if let Some(stack) = explicit_stack.as_deref() {
        Some(
            catalogue
                .stacks
                .iter()
                .find(|candidate| candidate.id == stack)
                .ok_or_else(|| PreferencesError::UnknownStack(stack.to_owned()))?,
        )
    } else {
        None
    };

    let mut option_overrides = BTreeMap::new();
    merge_policy_option_values(
        &mut option_overrides,
        &app.graphics.option_values,
        stack_definition,
        catalogue,
    )?;
    if let Some(title) = title {
        merge_policy_option_values(
            &mut option_overrides,
            &title.graphics.option_values,
            stack_definition,
            catalogue,
        )?;
    }

    let objective = title_selection
        .and_then(|value| {
            api.and_then(|api| value.api_objectives.get(&api).copied())
                .or(value.objective)
        })
        .or_else(|| api.and_then(|api| app.graphics.api_objectives.get(&api).copied()))
        .unwrap_or(app.graphics.objective);

    Ok(ResolvedGraphicsPolicy {
        explicit_stack,
        objective,
        option_overrides,
    })
}

fn merge_option_values(
    target: &mut BTreeMap<String, GraphicsOptionValue>,
    overrides: &BTreeMap<String, GraphicsOptionValue>,
    stack: &crate::GraphicsStack,
    catalogue: &GraphicsCatalogue,
) -> Result<(), PreferencesError> {
    for (name, value) in overrides {
        let option = catalogue.options.get(name).ok_or_else(|| {
            PreferencesError::UnsupportedStackOption {
                stack: stack.id.clone(),
                option: name.clone(),
            }
        })?;
        match (option, value) {
            (
                crate::GraphicsOption::Integer { values, .. },
                GraphicsOptionValue::Integer(value),
            ) if values.contains(value) => {}
            (crate::GraphicsOption::Boolean { .. }, GraphicsOptionValue::Boolean(_)) => {}
            (crate::GraphicsOption::Choice { values, .. }, GraphicsOptionValue::Choice(value))
                if values.contains(value) => {}
            _ => return Err(PreferencesError::InvalidOptionValue(name.clone())),
        }
        // A choice saved for another stack stays saved and has no effect here.
        if stack.options.contains(name) {
            target.insert(name.clone(), value.clone());
        }
    }
    Ok(())
}

fn merge_policy_option_values(
    target: &mut BTreeMap<String, GraphicsOptionValue>,
    overrides: &BTreeMap<String, GraphicsOptionValue>,
    stack: Option<&crate::GraphicsStack>,
    catalogue: &GraphicsCatalogue,
) -> Result<(), PreferencesError> {
    for (name, value) in overrides {
        if let Some(stack) = stack
            && !stack.options.contains(name)
        {
            return Err(PreferencesError::UnsupportedStackOption {
                stack: stack.id.clone(),
                option: name.clone(),
            });
        }
        let option = catalogue
            .options
            .get(name)
            .ok_or_else(|| PreferencesError::UnknownCatalogueOption(name.clone()))?;
        match (option, value) {
            (
                crate::GraphicsOption::Integer { values, .. },
                GraphicsOptionValue::Integer(value),
            ) if values.contains(value) => {}
            (crate::GraphicsOption::Boolean { .. }, GraphicsOptionValue::Boolean(_)) => {}
            (crate::GraphicsOption::Choice { values, .. }, GraphicsOptionValue::Choice(value))
                if values.contains(value) => {}
            _ => return Err(PreferencesError::InvalidOptionValue(name.clone())),
        }
        target.insert(name.clone(), value.clone());
    }
    Ok(())
}

#[derive(Debug, Error)]
pub enum PreferencesError {
    #[error(
        "no default launch stack is qualified for API {0:?}; select an eligible complete tuple"
    )]
    NoDefaultForApi(GraphicsApiFamily),
    #[error("could not read the catalogue for preferences migration: {0}")]
    MigrationCatalogue(String),
    #[error("schema 2 stores graphics.api_stacks; the single graphics.stack belongs to schema 1")]
    LegacyStackInSchemaTwo,
    #[error("invalid preferences TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("app preferences schema {0} is unsupported; expected 2 (or 1 for migration)")]
    UnsupportedAppSchema(u32),
    #[error("graphics stack {stack:?} does not support API {api:?}")]
    UnsupportedApi {
        stack: String,
        api: GraphicsApiFamily,
    },
    #[error("graphics stack {0:?} has no implemented launch path")]
    UnimplementedStack(String),
    #[error("title preferences schema {0} is unsupported; expected 1")]
    UnsupportedTitleSchema(u32),
    #[error("title selection preferences schema {0} is unsupported; expected 1")]
    UnsupportedTitleSelectionSchema(u32),
    #[error("{0} CPU cores isn’t supported. Choose 1 to 64 cores.")]
    InvalidCpuCount(u8),
    #[error("Portwyn needs at least 1 GB of memory.")]
    InvalidMemory(u32),
    #[error("That graphics memory size isn’t supported. Choose a size in Settings.")]
    InvalidGraphicsMemory(u32),
    #[error("That disk size isn’t supported. Choose a size in Settings.")]
    InvalidDiskSize(u32),
    #[error(
        "shared folder name {0:?} must be 1-36 letters, digits, '-', '_' or '.', not starting with '.'"
    )]
    InvalidSharedFolderName(String),
    #[error("{0:?} is reserved for Portwyn’s own folders; choose another name")]
    ReservedSharedFolderName(String),
    #[error("two shared folders are named {0:?}; names must be unique")]
    DuplicateSharedFolder(String),
    #[error("{0} shared folders requested; at most 8 are supported")]
    TooManySharedFolders(usize),
    #[error("shared folder path must be absolute: {0}")]
    RelativeSharedFolder(PathBuf),
    #[error("invalid display resolution {width}x{height}")]
    InvalidResolution { width: u16, height: u16 },
    #[error("Choose a refresh rate of 30, 60 or 120 Hz.")]
    InvalidRefreshRate,
    #[error("title preferences must have a non-empty title ID")]
    EmptyTitleId,
    #[error(
        "title stack/options record {preferences:?} and selection record {selection:?} name different titles"
    )]
    MismatchedTitlePolicy {
        preferences: String,
        selection: String,
    },
    #[error("graphics stack {0:?} is not in the shared catalogue")]
    UnknownStack(String),
    #[error("graphics option {0:?} is not in the shared catalogue")]
    UnknownCatalogueOption(String),
    #[error("stack {stack:?} does not support option {option:?}")]
    UnsupportedStackOption { stack: String, option: String },
    #[error("graphics option {0:?} has a value outside its catalogue definition")]
    InvalidOptionValue(String),
    #[error("preference-store root must be an absolute path: {0}")]
    RelativeStoreRoot(PathBuf),
    #[error("title ID {0:?} is unsafe for a preference-store path")]
    UnsafeTitleId(String),
    #[error("failed to read or write preferences: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to serialize preferences TOML: {0}")]
    SerializeToml(#[from] toml::ser::Error),
}

/// Validate all configured API policies before starting a VM. Neutral `VirGL`,
/// Neptune and CPU paths do not constrain its Vulkan driver. The launch stack
/// (including a title override) participates in the same conflict check.
///
/// # Errors
/// Rejects unknown, unimplemented, API-incompatible or conflicting stacks.
pub fn resolve_session_host_vulkan_lane(
    catalogue: &GraphicsCatalogue,
    app: &AppPreferences,
    launch_stack: &crate::GraphicsStack,
) -> Result<String, PreferencesError> {
    app.validate()?;
    if !catalogue.stacks.iter().any(|stack| stack == launch_stack) {
        return Err(PreferencesError::UnknownStack(launch_stack.id.clone()));
    }
    if !launch_stack.launchable {
        return Err(PreferencesError::UnimplementedStack(
            launch_stack.id.clone(),
        ));
    }
    let mut driver: Option<(&str, &str)> = (app.graphics.desktop
        == DesktopProfile::ZinkVenusKosmickrisp)
        .then_some(("Zink desktop", "kosmickrisp"));
    for (api, id) in &app.graphics.api_stacks {
        let stack = catalogue
            .stacks
            .iter()
            .find(|stack| &stack.id == id)
            .ok_or_else(|| PreferencesError::UnknownStack(id.clone()))?;
        if !stack.launchable {
            return Err(PreferencesError::UnimplementedStack(id.clone()));
        }
        if !stack.requirements.api_families.contains(api) || stack.api_blockers.contains_key(api) {
            return Err(PreferencesError::UnsupportedApi {
                stack: id.clone(),
                api: *api,
            });
        }
    }
    // A Vulkan choice routes only Vulkan programs; it never moves the
    // session's driver, which D3D routes and the desktop use.
    for stack in app
        .graphics
        .api_stacks
        .iter()
        .filter(|(api, _)| **api != GraphicsApiFamily::Vulkan)
        .filter_map(|(_, id)| catalogue.stacks.iter().find(|stack| &stack.id == id))
        .chain(std::iter::once(launch_stack))
    {
        if stack.transport != "venus" {
            continue;
        }
        // each guest process names its own host driver,
        // so other lanes coexist; the first Venus choice sets the session's.
        if driver.is_none() {
            driver = Some((&stack.id, &stack.host_vulkan_lane));
        }
    }
    Ok(driver.map_or_else(
        || launch_stack.host_vulkan_lane.clone(),
        |(_, lane)| lane.to_owned(),
    ))
}

/// App-owned persistence paths under `Application Support/Portwyn`.
///
/// The native controller supplies the absolute Application Support path. This
/// type never knows the player's home directory and never touches game disks,
/// prefixes, saves, or caches when an override is removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreferencesStore {
    root: PathBuf,
}

impl PreferencesStore {
    /// Construct a store rooted at the app's absolute mutable-state directory.
    ///
    /// # Errors
    ///
    /// Rejects a relative root so callers cannot accidentally write settings
    /// beside a bundle or into an arbitrary current working directory.
    pub fn new(root: PathBuf) -> Result<Self, PreferencesError> {
        if !root.is_absolute() {
            return Err(PreferencesError::RelativeStoreRoot(root));
        }
        Ok(Self { root })
    }

    #[must_use]
    pub fn app_preferences_path(&self) -> PathBuf {
        self.root.join("preferences.toml")
    }

    /// Load global preferences, returning schema defaults on first launch.
    ///
    /// # Errors
    ///
    /// Returns an error for an unreadable or invalid existing record.
    pub fn load_app(&self) -> Result<AppPreferences, PreferencesError> {
        self.load_app_with(|_| ())
            .map(|(preferences, ())| preferences)
    }

    /// [`Self::load_app`], with a chance to correct the parsed file first.
    /// Every load of `preferences.toml` goes through here: the refresh choice
    /// isn't in the parsed values. Returns what `correct` returned.
    ///
    /// # Errors
    ///
    /// Returns an error for an unreadable or invalid existing record.
    pub fn load_app_with<T: Default>(
        &self,
        correct: impl FnOnce(&mut toml::Table) -> T,
    ) -> Result<(AppPreferences, T), PreferencesError> {
        let source = match fs::read_to_string(self.app_preferences_path()) {
            Ok(source) => self.with_refresh_choice(source),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok((AppPreferences::default(), T::default()));
            }
            Err(error) => return Err(error.into()),
        };
        let mut document: toml::Table = toml::from_str(&source)?;
        let corrected = correct(&mut document);
        let preferences = AppPreferences::from_table(document)?;
        Ok((preferences.migrated(&source)?, corrected))
    }

    /// Atomically replace global preferences after schema validation.
    ///
    /// # Errors
    ///
    /// Returns an error without replacing the prior record if validation or
    /// temporary-file persistence fails.
    pub fn save_app(&self, preferences: &AppPreferences) -> Result<(), PreferencesError> {
        preferences.validate()?;
        let text = preferences.to_toml()?;
        if let Some(record) = SavedRefresh::of(&text)
            && let Err(error) = Self::write_toml(&self.refresh_choice_path(), &record)
        {
            crate::eprintln!("PORTWYN_DISPLAY_CHOICE_NOT_SAVED:{error}");
        }
        Self::write_text(&self.app_preferences_path(), &text)
    }

    fn refresh_choice_path(&self) -> PathBuf {
        self.root.join("display-refresh.toml")
    }

    /// An older version saves without the refresh comment. Put it back when
    /// the rate and limit are still what this version wrote.
    fn with_refresh_choice(&self, source: String) -> String {
        if refresh_comment(&source).is_some() {
            return source;
        }
        let Some(record) = fs::read_to_string(self.refresh_choice_path())
            .ok()
            .and_then(|text| toml::from_str::<SavedRefresh>(&text).ok())
        else {
            return source;
        };
        let with_comment = format!("{REFRESH_COMMENT}{}\n{source}", record.choice);
        if SavedRefresh::of(&with_comment) == Some(record) {
            with_comment
        } else {
            source
        }
    }

    /// Record the cleanup choice without saving in-progress resource edits.
    ///
    /// # Errors
    /// Returns a read, parse or atomic write error.
    pub fn save_legacy_cleanup_decline(&self) -> Result<(), PreferencesError> {
        let path = self.app_preferences_path();
        let source = match fs::read_to_string(&path) {
            Ok(source) => source,
            // Same as no file plus the flag; in-memory edits stay unsaved.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return self.save_app(&AppPreferences {
                    legacy_cleanup_declined: true,
                    ..AppPreferences::default()
                });
            }
            Err(error) => return Err(error.into()),
        };
        let mut document: toml::Table = toml::from_str(&source)?;
        document.insert("legacy_cleanup_declined".into(), toml::Value::Boolean(true));
        let mut text = toml::to_string_pretty(&document)?;
        if let Some(channel) = chosen_channel(&source) {
            text.insert_str(0, &format!("{CHANNEL_COMMENT}{channel}\n"));
        }
        if let Some(choice) = refresh_comment(&source) {
            text.insert_str(0, &format!("{REFRESH_COMMENT}{choice}\n"));
        }
        Self::write_text(&path, &text)
    }

    /// Load a title's explicit override, if it has one.
    ///
    /// # Errors
    ///
    /// Returns an error for an unsafe title ID or invalid existing record.
    pub fn load_title(&self, title_id: &str) -> Result<Option<TitlePreferences>, PreferencesError> {
        let path = self.title_preferences_path(title_id)?;
        match fs::read_to_string(&path) {
            Ok(source) => Ok(Some(TitlePreferences::from_toml(&source)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Load a title-local objective policy when one exists.
    ///
    /// # Errors
    ///
    /// Returns an error for an unsafe title ID, unreadable record, or invalid
    /// selection-policy TOML.
    pub fn load_title_selection(
        &self,
        title_id: &str,
    ) -> Result<Option<TitleSelectionPreferences>, PreferencesError> {
        let path = self.title_selection_preferences_path(title_id)?;
        match fs::read_to_string(&path) {
            Ok(source) => Ok(Some(TitleSelectionPreferences::from_toml(&source)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Atomically persist a title-only override.
    ///
    /// # Errors
    ///
    /// Returns an error without replacing the prior record if validation or
    /// temporary-file persistence fails.
    pub fn save_title(&self, preferences: &TitlePreferences) -> Result<(), PreferencesError> {
        preferences.validate()?;
        let path = self.title_preferences_path(&preferences.title_id)?;
        Self::write_toml(&path, preferences)
    }

    /// Atomically persist a title-local objective policy.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid record or failed filesystem write.
    pub fn save_title_selection(
        &self,
        preferences: &TitleSelectionPreferences,
    ) -> Result<(), PreferencesError> {
        preferences.validate()?;
        let path = self.title_selection_preferences_path(&preferences.title_id)?;
        Self::write_toml(&path, preferences)
    }

    /// Revert a title to global defaults by removing its settings record only.
    ///
    /// This never deletes a game disk, prefix, save, shader cache, or result.
    ///
    /// # Errors
    ///
    /// Returns an I/O error other than a missing record.
    pub fn remove_title(&self, title_id: &str) -> Result<(), PreferencesError> {
        remove_if_exists(&self.title_preferences_path(title_id)?)?;
        remove_if_exists(&self.title_selection_preferences_path(title_id)?)
    }

    /// Directory containing title-local preference records, one folder per
    /// title named by [`crate::title_key::file_name_for`]; read names back
    /// with [`crate::title_key::title_id_from_file_name`].
    #[must_use]
    pub fn titles_directory(&self) -> PathBuf {
        self.root.join("games")
    }

    /// The path of one title's preference record.
    ///
    /// # Errors
    /// Rejects a title ID that cannot safely name a directory.
    pub fn title_preferences_path(&self, title_id: &str) -> Result<PathBuf, PreferencesError> {
        if !crate::title_id::valid_title_id(title_id) {
            return Err(PreferencesError::UnsafeTitleId(title_id.to_owned()));
        }
        Ok(self
            .titles_directory()
            .join(crate::title_key::file_name_for(title_id))
            .join("preferences.toml"))
    }

    fn title_selection_preferences_path(
        &self,
        title_id: &str,
    ) -> Result<PathBuf, PreferencesError> {
        let preferences = self.title_preferences_path(title_id)?;
        Ok(preferences.with_file_name("graphics-selection.toml"))
    }

    fn write_toml<T: Serialize>(path: &Path, value: &T) -> Result<(), PreferencesError> {
        Self::write_text(path, &toml::to_string_pretty(value)?)
    }

    fn write_text(path: &Path, source: &str) -> Result<(), PreferencesError> {
        let parent = path
            .parent()
            .expect("preference paths always have a parent");
        fs::create_dir_all(parent)?;
        let mut temporary = NamedTempFile::new_in(parent)?;
        temporary.write_all(source.as_bytes())?;
        // A power cut after the rename must not leave an empty file.
        temporary.as_file().sync_all()?;
        temporary.persist(path).map_err(|error| error.error)?;
        Ok(())
    }
}

fn remove_if_exists(path: &Path) -> Result<(), PreferencesError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn share(name: &str, path: &str) -> SharedFolder {
        SharedFolder {
            name: name.to_owned(),
            path: PathBuf::from(path),
            read_only: false,
        }
    }

    #[test]
    fn saved_disabled_fex_cache_reads_as_the_off_default() {
        #[derive(Deserialize, Serialize)]
        struct Holder {
            policy: FexCachePolicy,
        }
        let read = |value: &str| {
            toml::from_str::<Holder>(&format!("policy = \"{value}\""))
                .unwrap()
                .policy
        };
        assert_eq!(read("disabled"), FexCachePolicy::Off);
        assert_eq!(read("persistent"), FexCachePolicy::Persistent);
        assert_eq!(read("off"), FexCachePolicy::Off);
        assert_eq!(read("ephemeral-bounded"), FexCachePolicy::EphemeralBounded);
        let saved = toml::to_string(&Holder {
            policy: FexCachePolicy::Off,
        })
        .unwrap();
        assert_eq!(
            read(
                saved
                    .trim()
                    .trim_start_matches("policy = ")
                    .trim_matches('"')
            ),
            FexCachePolicy::Off
        );
        assert_eq!(FexCachePolicy::default(), FexCachePolicy::Off);
        assert_eq!(FexCachePolicy::Off.kernel_value(), "disabled");
    }

    #[test]
    fn internal_shares_stop_writing_where_linux_disk_writes_pause() {
        for name in [GAME_LOGS_SHARE, CONTROL_SHARE, DEPENDENCIES_SHARE] {
            assert_eq!(
                SharedFolder::storage_limits(name).unwrap().reserve,
                crate::DISK_SPACE_RESERVE_BYTES,
                "{name}"
            );
        }
    }

    #[test]
    fn launch_control_has_its_own_reserved_quota() {
        assert!(is_reserved_share_name("portwyncontrol"));
        let control = SharedFolder::storage_limits(CONTROL_SHARE).unwrap();
        let logs = SharedFolder::storage_limits(GAME_LOGS_SHARE).unwrap();
        assert_eq!(control.bytes, 32 * 1024 * 1024);
        assert_eq!(logs.bytes, 256 * 1024 * 1024);
        assert_eq!(SharedFolder::file_size_limit(CONTROL_SHARE), None);
    }

    #[test]
    fn only_the_reserved_log_share_has_a_file_size_cap() {
        assert_eq!(
            SharedFolder::file_size_limit(GAME_LOGS_SHARE),
            Some(64 * 1024 * 1024)
        );
        assert_eq!(
            SharedFolder::file_size_limit("portwynlogs"),
            SharedFolder::file_size_limit(GAME_LOGS_SHARE)
        );
        assert_eq!(SharedFolder::file_size_limit("Games"), None);
    }

    #[test]
    fn shared_folders_round_trip_and_stay_absent_when_empty() {
        let mut app = AppPreferences::default();
        let source = toml::to_string_pretty(&app).unwrap();
        assert!(!source.contains("shared_folders"));
        app.vm.shared_folders = vec![SharedFolder {
            read_only: true,
            ..share("PortwynTestGames", "/example/PortwynTestGames")
        }];
        let source = toml::to_string_pretty(&app).unwrap();
        assert_eq!(AppPreferences::from_toml(&source).unwrap(), app);
    }

    #[test]
    fn disk_size_defaults_for_old_files_and_rejects_out_of_range_values() {
        let mut app = AppPreferences::default();
        let source = toml::to_string_pretty(&app)
            .unwrap()
            .replace(&format!("disk_gib = {DEFAULT_DISK_GIB}\n"), "");
        assert!(!source.contains("disk_gib"));
        assert_eq!(
            AppPreferences::from_toml(&source).unwrap().vm.disk_gib,
            DEFAULT_DISK_GIB
        );
        for bad in [0, 16, 31, 4097] {
            app.vm.disk_gib = bad;
            assert!(
                matches!(app.validate(), Err(PreferencesError::InvalidDiskSize(size)) if size == bad),
                "{bad}"
            );
        }
        app.vm.disk_gib = MIN_DISK_GIB;
        app.validate().unwrap();
    }

    #[test]
    fn live_share_list_round_trips_through_its_file() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("shared-folders.toml");
        let folders = vec![share("games", "/example/Games")];
        SharedFolder::write_live_list(&path, &folders).unwrap();
        let source = fs::read_to_string(&path).unwrap();
        assert_eq!(SharedFolder::parse_live_list(&source).unwrap(), folders);
        SharedFolder::write_live_list(&path, &[]).unwrap();
        assert!(
            SharedFolder::parse_live_list(&fs::read_to_string(&path).unwrap())
                .unwrap()
                .is_empty()
        );
        assert!(SharedFolder::parse_live_list("shared_folders = 3").is_err());
        assert_eq!(folders[0].guest_path(), "/mnt/mac/Shared/games");
    }

    #[test]
    fn shared_folders_reject_bad_names_duplicates_and_relative_paths() {
        for bad in ["", ".hidden", "a/b", "with space", &"x".repeat(37)] {
            assert!(matches!(
                SharedFolder::validate_all(&[share(bad, "/tmp")]),
                Err(PreferencesError::InvalidSharedFolderName(_))
            ));
        }
        assert!(matches!(
            SharedFolder::validate_all(&[share("games", "/a"), share("Games", "/b")]),
            Err(PreferencesError::DuplicateSharedFolder(_))
        ));
        assert!(matches!(
            SharedFolder::validate_all(&[share("games", "relative")]),
            Err(PreferencesError::RelativeSharedFolder(_))
        ));
        let many: Vec<_> = (0..=MAX_SHARED_FOLDERS)
            .map(|index| share(&format!("s{index}"), "/tmp"))
            .collect();
        assert!(matches!(
            SharedFolder::validate_all(&many),
            Err(PreferencesError::TooManySharedFolders(9))
        ));
    }

    #[test]
    fn portwyn_share_names_are_reserved() {
        assert!(matches!(
            SharedFolder::validate_all(&[share("portwyndependencies", "/deps")]),
            Err(PreferencesError::ReservedSharedFolderName(_))
        ));
        assert!(matches!(
            SharedFolder::validate_all(&[share("portwynlogs", "/a")]),
            Err(PreferencesError::ReservedSharedFolderName(_))
        ));
        // The served list may carry it on top of eight user folders.
        let mut served: Vec<_> = (0..MAX_SHARED_FOLDERS)
            .map(|index| share(&format!("s{index}"), "/tmp"))
            .collect();
        served.push(share(GAME_LOGS_SHARE, "/logs"));
        assert!(SharedFolder::validate_entries(&served).is_ok());
        assert_eq!(
            SharedFolder::suggested_name(Path::new("/x/PortwynLogs"), &[]),
            "PortwynLogs-2"
        );
        assert!(matches!(
            SharedFolder::validate_all(&[share("portwynsettings", "/a")]),
            Err(PreferencesError::ReservedSharedFolderName(_))
        ));
        assert_eq!(
            SharedFolder::suggested_name(Path::new("/x/PortwynSettings"), &[]),
            "PortwynSettings-2"
        );
    }

    #[test]
    fn suggested_share_names_are_valid_and_unique() {
        let taken = [share("Downloads", "/a")];
        assert_eq!(
            SharedFolder::suggested_name(Path::new("/example/Downloads"), &taken),
            "Downloads-2"
        );
        assert_eq!(
            SharedFolder::suggested_name(Path::new("/example/My Games!"), &taken),
            "My-Games-"
        );
        assert_eq!(SharedFolder::suggested_name(Path::new("/"), &[]), "shared");
        let name = SharedFolder::suggested_name(Path::new(&format!("/{}", "a".repeat(80))), &[]);
        assert!(SharedFolder::validate_all(&[share(&name, "/a")]).is_ok());
    }

    #[test]
    fn schema_one_migrates_only_declared_apis_and_keeps_desktop_separate() {
        let app =
            AppPreferences::from_toml("schema_version = 1\n[graphics]\nstack = 'dxmt'\n").unwrap();
        assert_eq!(app.schema_version, 2);
        assert_eq!(
            app.graphics.api_stacks,
            BTreeMap::from([(GraphicsApiFamily::D3d11, "dxmt".to_owned())])
        );
        assert_eq!(app.graphics.desktop, DesktopProfile::Unselected);
        assert!(app.graphics.legacy_stack.is_none());
        let serialized = toml::to_string(&app).unwrap();
        assert!(!serialized.contains("\nstack ="));
        assert_eq!(AppPreferences::from_toml(&serialized).unwrap(), app);
        assert!(
            AppPreferences::from_toml("schema_version = 1\n[graphics]\nstack = 'missing'\n")
                .is_err()
        );
    }

    #[test]
    fn api_policy_never_treats_d3d11_as_legacy_api_support() {
        let mut app = AppPreferences::default();
        app.graphics
            .api_stacks
            .insert(GraphicsApiFamily::D3d11, "dxmt".to_owned());
        assert!(matches!(
            resolve_graphics_preferences_for_api(
                &catalogue(),
                &app,
                None,
                Some(GraphicsApiFamily::D3d9)
            ),
            Err(PreferencesError::UnsupportedApi { .. })
        ));
        assert_eq!(
            resolve_graphics_preferences_for_api(
                &catalogue(),
                &app,
                None,
                Some(GraphicsApiFamily::D3d11)
            )
            .unwrap()
            .stack,
            "dxmt"
        );
    }

    #[test]
    fn native_api_never_borrows_the_d3d11_default() {
        assert_eq!(
            resolve_graphics_preferences_for_api(
                &catalogue(),
                &AppPreferences::default(),
                None,
                Some(GraphicsApiFamily::Vulkan)
            )
            .unwrap()
            .stack,
            "venus-kosmickrisp"
        );
        assert!(matches!(
            resolve_graphics_preferences_for_api(
                &catalogue(),
                &AppPreferences::default(),
                None,
                Some(GraphicsApiFamily::D3d12)
            ),
            Err(PreferencesError::NoDefaultForApi(_))
        ));
    }

    #[test]
    fn opengl_has_its_own_zink_default() {
        let app = AppPreferences::default();
        assert_eq!(app.graphics.desktop, DesktopProfile::Unselected);
        assert_eq!(
            resolve_graphics_preferences_for_api(
                &catalogue(),
                &app,
                None,
                Some(GraphicsApiFamily::OpenGl)
            )
            .unwrap()
            .stack,
            "wined3d-zink-kosmickrisp"
        );
    }

    #[test]
    fn saved_angle_and_gfxstream_choices_move_to_the_defaults() {
        let catalogue = catalogue();
        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        fs::write(
            store.app_preferences_path(),
            "schema_version = 2\n[graphics]\ndesktop = 'virgl-angle'\n\
             [graphics.api_stacks]\nopen-gl = 'wined3d-gl'\nd3d9 = 'wined3d-gl'\n\
             vulkan = 'vulkan-gfxstream-moltenvk'\nd3d11 = 'dxmt'\n",
        )
        .unwrap();
        let app = store.load_app().unwrap();
        assert_eq!(app.graphics.desktop, DesktopProfile::ZinkVenusKosmickrisp);
        for (api, expected) in [
            (GraphicsApiFamily::OpenGl, "wined3d-zink-kosmickrisp"),
            (GraphicsApiFamily::D3d9, "dxvk-kosmickrisp"),
            (GraphicsApiFamily::Vulkan, "venus-kosmickrisp"),
            (GraphicsApiFamily::D3d11, "dxmt"),
        ] {
            assert_eq!(app.graphics.stack_for_api(api), Some(expected));
            resolve_graphics_preferences_for_api(&catalogue, &app, None, Some(api)).unwrap();
        }
        store.save_app(&app).unwrap();
        let written = fs::read_to_string(store.app_preferences_path()).unwrap();
        assert!(!written.contains("angle") && !written.contains("wined3d-gl"));
        assert_eq!(store.load_app().unwrap(), app);

        let first_schema =
            AppPreferences::from_toml("schema_version = 1\n[graphics]\nstack = 'wined3d-gl'\n")
                .unwrap();
        assert!(first_schema.graphics.api_stacks.is_empty());

        let cgl = AppPreferences::from_toml(
            "schema_version = 2\n[graphics]\ndesktop = 'virgl-cgl'\n\
             [graphics.api_stacks]\nopen-gl = 'virgl-cgl'\n",
        )
        .unwrap();
        assert_eq!(cgl.graphics.desktop, DesktopProfile::VirglCgl);
        assert_eq!(
            cgl.graphics.stack_for_api(GraphicsApiFamily::OpenGl),
            Some("virgl-cgl")
        );
    }

    #[test]
    fn a_title_saved_on_angle_follows_the_app() {
        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let path = store.title_preferences_path("steam-10").unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "schema_version = 1\ntitle_id = 'steam-10'\n[graphics]\nstack = 'wined3d-gl'\n\
             [graphics.api_stacks]\nopen-gl = 'wined3d-gl'\nd3d11 = 'dxmt'\n\
             [graphics.acknowledged_routes]\nopen-gl = 'wined3d-gl'\nd3d11 = 'dxmt'\n",
        )
        .unwrap();
        let title = store.load_title("steam-10").unwrap().unwrap();
        assert_eq!(title.graphics.stack, None);
        let kept = BTreeMap::from([(GraphicsApiFamily::D3d11, "dxmt".to_owned())]);
        assert_eq!(title.graphics.api_stacks, kept);
        assert_eq!(title.graphics.acknowledged_routes, kept);
        assert_eq!(
            resolve_graphics_preferences_for_api(
                &catalogue(),
                &AppPreferences::default(),
                Some(&title),
                Some(GraphicsApiFamily::OpenGl)
            )
            .unwrap()
            .stack,
            "wined3d-zink-kosmickrisp"
        );
    }

    #[test]
    fn session_driver_follows_first_venus_choice_and_allows_other_lanes() {
        let catalogue = catalogue();
        let find = |id: &str| {
            catalogue
                .stacks
                .iter()
                .find(|stack| stack.id == id)
                .unwrap()
        };
        let mut app = AppPreferences::default();
        app.graphics.api_stacks.insert(
            GraphicsApiFamily::D3d12,
            "wine-vkd3d-kosmickrisp".to_owned(),
        );
        assert_eq!(
            resolve_session_host_vulkan_lane(&catalogue, &app, find("dxvk-moltenvk")).unwrap(),
            "kosmickrisp"
        );
        assert_eq!(
            resolve_session_host_vulkan_lane(&catalogue, &app, find("dxmt")).unwrap(),
            "kosmickrisp"
        );
        app.graphics
            .api_stacks
            .insert(GraphicsApiFamily::OpenGl, "dxmt".to_owned());
        assert!(matches!(
            resolve_session_host_vulkan_lane(&catalogue, &app, find("dxmt")),
            Err(PreferencesError::UnsupportedApi { .. })
        ));
    }

    #[test]
    fn clipboard_defaults_to_both_directions_and_keeps_directions_distinct() {
        let original = AppPreferences::default();
        assert_eq!(original.vm.clipboard, ClipboardSharing::Bidirectional);
        let mut legacy = toml::to_string(&original).unwrap();
        legacy = legacy.replace("clipboard = \"bidirectional\"\n", "");
        assert!(!legacy.contains("clipboard ="));
        assert_eq!(
            AppPreferences::from_toml(&legacy).unwrap().vm.clipboard,
            ClipboardSharing::Bidirectional
        );
        assert!(ClipboardSharing::MacToLinux.allows_mac_to_linux());
        assert!(!ClipboardSharing::MacToLinux.allows_linux_to_mac());
        assert!(!ClipboardSharing::LinuxToMac.allows_mac_to_linux());
        assert!(ClipboardSharing::LinuxToMac.allows_linux_to_mac());
        assert!(ClipboardSharing::Bidirectional.allows_mac_to_linux());
        assert!(ClipboardSharing::Bidirectional.allows_linux_to_mac());
    }

    #[test]
    fn menu_bar_icons_default_on_and_only_off_is_written() {
        let original = AppPreferences::default();
        assert!(original.vm.menu_bar_icons);
        let written = toml::to_string(&original).unwrap();
        assert!(!written.contains("menu_bar_icons"));
        let mut off = original;
        off.vm.menu_bar_icons = false;
        let written = toml::to_string(&off).unwrap();
        assert!(written.contains("menu_bar_icons = false"));
        assert!(
            !AppPreferences::from_toml(&written)
                .unwrap()
                .vm
                .menu_bar_icons
        );
    }

    #[test]
    fn steam_starts_by_default_and_only_off_is_written() {
        let original = AppPreferences::default();
        assert!(original.vm.start_steam);
        let written = toml::to_string(&original).unwrap();
        assert!(!written.contains("start_steam"));
        assert!(AppPreferences::from_toml(&written).unwrap().vm.start_steam);
        let mut off = original;
        off.vm.start_steam = false;
        let written = toml::to_string(&off).unwrap();
        assert!(written.contains("start_steam = false"));
        assert!(!AppPreferences::from_toml(&written).unwrap().vm.start_steam);
    }

    fn catalogue() -> GraphicsCatalogue {
        GraphicsCatalogue::from_toml(include_str!("../../../config/graphics-catalogue.toml"))
            .unwrap()
    }

    #[test]
    fn title_override_wins_without_changing_the_app_default() {
        let mut app = AppPreferences::default();
        app.graphics
            .api_stacks
            .insert(GraphicsApiFamily::D3d11, "dxvk-moltenvk".to_owned());
        app.graphics
            .option_values
            .insert("drawable-count".to_owned(), GraphicsOptionValue::Integer(2));
        let title = TitlePreferences {
            schema_version: 1,
            title_id: "steam-123".to_owned(),
            graphics: TitleGraphicsOverrides {
                keep_full_speed_in_background: false,
                stack: Some("dxmt".to_owned()),
                api_stacks: BTreeMap::new(),
                acknowledged_routes: BTreeMap::new(),
                present_wait: None,
                present_trace: false,
                retina_resolution: None,
                upscaling: Upscaling::Off,
                frame_generation: false,
                cold_draws: None,
                background_shaders: false,
                background_shader_mode: None,
                compute_at_load: None,
                faster_shader_preparation: None,
                option_values: BTreeMap::from([(
                    "d3d12-feature-level-12".to_owned(),
                    GraphicsOptionValue::Boolean(false),
                )]),
            },
        };
        let resolved = resolve_graphics_preferences(&catalogue(), &app, Some(&title)).unwrap();
        assert_eq!(resolved.stack, "dxmt");
        assert_eq!(
            resolved.option_values["drawable-count"],
            GraphicsOptionValue::Integer(2)
        );
        assert_eq!(
            resolved.option_values["d3d12-feature-level-12"],
            GraphicsOptionValue::Boolean(false)
        );
        assert_eq!(
            app.graphics.stack_for_api(GraphicsApiFamily::D3d11),
            Some("dxvk-moltenvk")
        );
    }

    #[test]
    fn rejects_unknown_or_wrongly_typed_graphics_settings() {
        let mut app = AppPreferences::default();
        app.graphics.option_values.insert(
            "drawable-count".to_owned(),
            GraphicsOptionValue::Boolean(true),
        );
        assert!(matches!(
            resolve_graphics_preferences(&catalogue(), &app, None),
            Err(PreferencesError::InvalidOptionValue(name)) if name == "drawable-count"
        ));
        app.graphics.option_values.clear();
        app.graphics
            .option_values
            .insert("imaginary".to_owned(), GraphicsOptionValue::Integer(1));
        assert!(matches!(
            resolve_graphics_preferences(&catalogue(), &app, None),
            Err(PreferencesError::UnsupportedStackOption { option, .. }) if option == "imaginary"
        ));
    }

    #[test]
    fn a_choice_the_stack_does_not_offer_is_ignored_but_still_checked() {
        let mut catalogue = catalogue();
        let mut app = AppPreferences::default();
        let stack = resolve_graphics_preferences(&catalogue, &app, None)
            .unwrap()
            .stack;
        for candidate in &mut catalogue.stacks {
            if candidate.id == stack {
                candidate.options.retain(|id| id != "drawable-count");
            }
        }
        let options = &mut app.graphics.option_values;
        options.insert("drawable-count".into(), GraphicsOptionValue::Integer(2));
        let resolved = resolve_graphics_preferences(&catalogue, &app, None).unwrap();
        assert!(!resolved.option_values.contains_key("drawable-count"));
        let options = &mut app.graphics.option_values;
        options.insert("drawable-count".into(), GraphicsOptionValue::Integer(99));
        assert!(resolve_graphics_preferences(&catalogue, &app, None).is_err());
    }

    #[test]
    fn display_settings_are_explicit_and_validated() {
        let mut app = AppPreferences::default();
        app.display.width = 0;
        assert!(matches!(
            app.validate(),
            Err(PreferencesError::InvalidResolution { .. })
        ));
    }

    #[test]
    fn retina_scale_changes_window_points_not_guest_resolution() {
        let mut display = DisplayPreferences {
            width: 1920,
            height: 1080,
            retina_scale: Some(RetinaScale::Retina),
            ..DisplayPreferences::default()
        };
        assert_eq!(
            display.initial_content_size_points(),
            DisplayPointSize {
                width: 960.0,
                height: 540.0,
            }
        );
        display.retina_scale = Some(RetinaScale::Standard);
        assert_eq!(
            display.initial_content_size_points(),
            DisplayPointSize {
                width: 1920.0,
                height: 1080.0,
            }
        );
    }

    #[test]
    fn automatic_interface_scale_follows_the_screen_and_explicit_choices_do_not() {
        let cases = [
            (None, 1.0, RetinaScale::Standard),
            (None, 2.0, RetinaScale::Retina),
            (None, 3.0, RetinaScale::Retina),
            (Some(RetinaScale::Standard), 1.0, RetinaScale::Standard),
            (Some(RetinaScale::Standard), 2.0, RetinaScale::Standard),
            (Some(RetinaScale::Retina), 1.0, RetinaScale::Retina),
            (Some(RetinaScale::Retina), 2.0, RetinaScale::Retina),
        ];
        for (stored, screen, expected) in cases {
            let app = AppPreferences {
                display: DisplayPreferences {
                    retina_scale: stored,
                    ..DisplayPreferences::default()
                },
                ..AppPreferences::default()
            };
            assert_eq!(
                app.display.effective_retina_scale(screen),
                expected,
                "{stored:?} on a {screen}x screen"
            );
            let started = app.for_screen(screen);
            assert_eq!(started.display.retina_scale, Some(expected));
            assert_eq!(started.vm, app.vm);
            assert_eq!(started.graphics, app.graphics);
        }
        assert_eq!(DisplayPreferences::default().retina_scale, None);
    }

    #[test]
    fn a_missing_interface_scale_key_is_automatic_and_stored_values_stay() {
        let explicit = AppPreferences {
            display: DisplayPreferences {
                retina_scale: Some(RetinaScale::Standard),
                ..DisplayPreferences::default()
            },
            ..AppPreferences::default()
        };
        let written = toml::to_string(&explicit).unwrap();
        assert!(written.contains("retina_scale = \"standard\"\n"));
        // A file from before Automatic always has the key; one without it
        // never chose.
        let missing = written.replace("retina_scale = \"standard\"\n", "");
        assert_eq!(
            AppPreferences::from_toml(&missing)
                .unwrap()
                .display
                .retina_scale,
            None
        );
        for (value, scale) in [
            ("standard", RetinaScale::Standard),
            ("retina", RetinaScale::Retina),
        ] {
            let stored = written.replace(
                "retina_scale = \"standard\"",
                &format!("retina_scale = \"{value}\""),
            );
            assert_eq!(
                AppPreferences::from_toml(&stored)
                    .unwrap()
                    .display
                    .retina_scale,
                Some(scale)
            );
        }
        assert!(
            AppPreferences::from_toml(&written.replace("\"standard\"", "\"automatic\"")).is_err()
        );

        let temporary = tempdir().unwrap();
        let store = PreferencesStore::new(temporary.path().to_path_buf()).unwrap();
        store.save_app(&AppPreferences::default()).unwrap();
        let saved = fs::read_to_string(store.app_preferences_path()).unwrap();
        assert!(!saved.contains("retina_scale"), "{saved}");
        assert_eq!(store.load_app().unwrap().display.retina_scale, None);
        store.save_app(&explicit).unwrap();
        assert_eq!(
            store.load_app().unwrap().display.retina_scale,
            Some(RetinaScale::Standard)
        );
    }

    #[test]
    fn store_persists_app_and_title_separately_and_reverts_without_game_state_loss() {
        let temporary = tempdir().unwrap();
        let store = PreferencesStore::new(temporary.path().to_path_buf()).unwrap();
        let mut app = AppPreferences::default();
        app.display.width = 1920;
        store.save_app(&app).unwrap();
        assert_eq!(store.load_app().unwrap(), app);

        let title = TitlePreferences {
            schema_version: 1,
            title_id: "steam-480".to_owned(),
            graphics: TitleGraphicsOverrides {
                keep_full_speed_in_background: true,
                stack: Some("dxmt".to_owned()),
                api_stacks: BTreeMap::new(),
                acknowledged_routes: BTreeMap::new(),
                present_wait: None,
                present_trace: false,
                retina_resolution: Some(RetinaResolution::Full),
                upscaling: Upscaling::Quality,
                frame_generation: true,
                cold_draws: None,
                background_shaders: false,
                background_shader_mode: None,
                compute_at_load: None,
                faster_shader_preparation: None,
                option_values: BTreeMap::new(),
            },
        };
        store.save_title(&title).unwrap();
        assert!(
            fs::read_to_string(store.title_preferences_path("steam-480").unwrap())
                .unwrap()
                .contains("retina_resolution = \"full\"")
        );
        let game_marker = temporary.path().join("games/steam-480/runtime.ext4");
        fs::write(&game_marker, "must stay").unwrap();
        assert_eq!(store.load_title("steam-480").unwrap(), Some(title));
        store.remove_title("steam-480").unwrap();
        assert_eq!(store.load_title("steam-480").unwrap(), None);
        assert_eq!(fs::read_to_string(game_marker).unwrap(), "must stay");
    }

    #[test]
    fn retina_resolution_round_trips_absence_and_both_explicit_choices() {
        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut title = TitlePreferences {
            schema_version: 1,
            title_id: "steam-1443440".into(),
            graphics: TitleGraphicsOverrides::default(),
        };
        for selection in [
            None,
            Some(RetinaResolution::Standard),
            Some(RetinaResolution::Full),
        ] {
            title.graphics.retina_resolution = selection;
            store.save_title(&title).unwrap();
            assert_eq!(
                store.load_title(&title.title_id).unwrap(),
                Some(title.clone())
            );
            let text =
                fs::read_to_string(store.title_preferences_path(&title.title_id).unwrap()).unwrap();
            match selection {
                None => assert!(!text.contains("retina_resolution")),
                Some(RetinaResolution::Standard) => {
                    assert!(text.contains("retina_resolution = \"standard\""));
                }
                Some(RetinaResolution::Full) => {
                    assert!(text.contains("retina_resolution = \"full\""));
                }
            }
        }
    }

    #[test]
    fn title_objective_overrides_per_api_then_global_objective() {
        let mut app = AppPreferences::default();
        app.graphics.objective = SelectionObjective::Balanced;
        app.graphics
            .api_objectives
            .insert(GraphicsApiFamily::D3d11, SelectionObjective::Performance);
        assert_eq!(
            resolve_graphics_preferences_for_api(
                &catalogue(),
                &app,
                None,
                Some(GraphicsApiFamily::D3d11),
            )
            .unwrap()
            .objective,
            SelectionObjective::Performance
        );
        let mut title_selection = TitleSelectionPreferences {
            schema_version: 1,
            title_id: "steam-objective".to_owned(),
            objective: Some(SelectionObjective::Compatibility),
            api_objectives: BTreeMap::new(),
        };
        assert_eq!(
            resolve_graphics_policy_for_api(
                &catalogue(),
                &app,
                None,
                Some(&title_selection),
                Some(GraphicsApiFamily::D3d11),
            )
            .unwrap()
            .objective,
            SelectionObjective::Compatibility
        );
        title_selection
            .api_objectives
            .insert(GraphicsApiFamily::D3d11, SelectionObjective::Balanced);
        assert_eq!(
            resolve_graphics_policy_for_api(
                &catalogue(),
                &app,
                None,
                Some(&title_selection),
                Some(GraphicsApiFamily::D3d11),
            )
            .unwrap()
            .objective,
            SelectionObjective::Balanced
        );
    }

    #[test]
    fn qualification_policy_preserves_automatic_selection_until_stack_is_explicit() {
        let mut app = AppPreferences::default();
        app.graphics.objective = SelectionObjective::Balanced;
        app.graphics
            .api_objectives
            .insert(GraphicsApiFamily::D3d11, SelectionObjective::Performance);
        app.graphics.option_values.insert(
            "d3d12-feature-level-12".to_owned(),
            GraphicsOptionValue::Boolean(false),
        );

        let automatic = resolve_graphics_policy_for_api(
            &catalogue(),
            &app,
            None,
            None,
            Some(GraphicsApiFamily::D3d11),
        )
        .unwrap();
        assert_eq!(automatic.explicit_stack, None);
        assert_eq!(automatic.objective, SelectionObjective::Performance);
        assert_eq!(
            automatic.option_overrides["d3d12-feature-level-12"],
            GraphicsOptionValue::Boolean(false)
        );

        app.graphics
            .api_stacks
            .insert(GraphicsApiFamily::D3d11, "dxmt".to_owned());
        let explicit = resolve_graphics_policy_for_api(
            &catalogue(),
            &app,
            None,
            None,
            Some(GraphicsApiFamily::D3d11),
        )
        .unwrap();
        assert_eq!(explicit.explicit_stack.as_deref(), Some("dxmt"));
    }

    #[test]
    fn title_selection_policy_persists_separately_and_reverts_with_title_preferences() {
        let temporary = tempdir().unwrap();
        let store = PreferencesStore::new(temporary.path().to_path_buf()).unwrap();
        let selection = TitleSelectionPreferences {
            schema_version: 1,
            title_id: "steam-730".to_owned(),
            objective: Some(SelectionObjective::Compatibility),
            api_objectives: BTreeMap::from([(
                GraphicsApiFamily::D3d11,
                SelectionObjective::Performance,
            )]),
        };
        store.save_title_selection(&selection).unwrap();
        assert_eq!(
            store.load_title_selection("steam-730").unwrap(),
            Some(selection)
        );
        store.remove_title("steam-730").unwrap();
        assert_eq!(store.load_title_selection("steam-730").unwrap(), None);
    }

    #[test]
    fn store_rejects_relative_roots_and_unsafe_title_identifiers() {
        assert!(matches!(
            PreferencesStore::new(PathBuf::from("relative")),
            Err(PreferencesError::RelativeStoreRoot(_))
        ));
        let temporary = tempdir().unwrap();
        let store = PreferencesStore::new(temporary.path().to_path_buf()).unwrap();
        for id in [
            "",
            ".",
            "..",
            "/",
            "../other",
            "steam-0",
            "steam-0480",
            "steam-4294967296",
            &format!("exe-{}", "a".repeat(65)),
            &format!("discovery-{}", "a".repeat(64)),
        ] {
            assert!(
                matches!(
                    store.title_preferences_path(id),
                    Err(PreferencesError::UnsafeTitleId(_))
                ),
                "{id:?}"
            );
        }
        for id in ["steam-4294967295", &format!("exe-{}", "a".repeat(64))] {
            assert!(store.title_preferences_path(id).is_ok(), "{id}");
        }
    }

    #[test]
    fn cleanup_decline_without_a_file_saves_only_defaults_and_the_flag() {
        let temporary = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(temporary.path().to_owned()).unwrap();
        store.save_legacy_cleanup_decline().unwrap();
        let expected = AppPreferences {
            legacy_cleanup_declined: true,
            ..AppPreferences::default()
        };
        assert_eq!(store.load_app().unwrap(), expected);
    }

    #[test]
    fn title_folders_keep_case_variants_apart_on_case_insensitive_volumes() {
        let temporary = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(temporary.path().to_owned()).unwrap();
        assert_eq!(
            store.title_preferences_path("steam-570").unwrap(),
            store.titles_directory().join("steam-570/preferences.toml")
        );
        assert_eq!(
            store.title_preferences_path("epic-Sugar").unwrap(),
            store
                .titles_directory()
                .join("epic-+sugar/preferences.toml")
        );
        for id in ["epic-Sugar", "epic-sugar"] {
            let title = TitlePreferences {
                schema_version: 1,
                title_id: id.to_owned(),
                graphics: TitleGraphicsOverrides {
                    present_trace: id == "epic-Sugar",
                    ..TitleGraphicsOverrides::default()
                },
            };
            store.save_title(&title).unwrap();
        }
        for id in ["epic-Sugar", "epic-sugar"] {
            let title = store.load_title(id).unwrap().unwrap();
            assert_eq!(title.title_id, id);
            assert_eq!(title.graphics.present_trace, id == "epic-Sugar");
        }
    }

    /// A file from before Automatic: a rate and no comment.
    fn with_saved_refresh(preferences: &AppPreferences, hz: u16) -> String {
        let mut old = preferences.clone();
        old.display.fixed_refresh_hz = Some(hz);
        toml::to_string(&old).unwrap()
    }

    #[allow(clippy::unnecessary_wraps)] // Compared with map lookups.
    fn limit(value: &str) -> Option<GraphicsOptionValue> {
        Some(GraphicsOptionValue::Choice(value.into()))
    }

    fn with_limit(value: Option<GraphicsOptionValue>) -> AppPreferences {
        let mut preferences = AppPreferences::default();
        if let Some(value) = value {
            preferences
                .graphics
                .option_values
                .insert(FRAME_LIMIT.into(), value);
        }
        preferences
    }

    #[test]
    fn a_saved_refresh_rate_moves_once_and_games_keep_their_limit() {
        for (saved, before, fixed, kept) in [
            (60, None, None, None),
            (60, limit("display"), None, None),
            (60, limit("fps-30"), None, limit("fps-30")),
            (30, None, Some(30), None),
            (120, None, Some(120), limit("display")),
            (120, limit("fps-60"), Some(120), limit("fps-60")),
        ] {
            let old = with_limit(before);
            let loaded = AppPreferences::from_toml(&with_saved_refresh(&old, saved)).unwrap();
            assert_eq!(loaded.display.fixed_refresh_hz, fixed, "{saved}");
            assert_eq!(
                loaded.graphics.option_values.get(FRAME_LIMIT),
                kept.as_ref()
            );
            let again = AppPreferences::from_toml(&loaded.to_toml().unwrap()).unwrap();
            assert_eq!(again, loaded);
        }
    }

    #[test]
    fn a_retired_option_in_an_older_file_is_dropped() {
        let app = AppPreferences::from_toml(
            "schema_version = 2\n[graphics.option_values]\ngraphics-debug = true\ndrawable-count = 2\n",
        )
        .unwrap();
        assert_eq!(app.graphics.option_values.len(), 1);
        let text = AppPreferences::default().to_toml().unwrap();
        let older = text.replace("[display]\n", "[display]\ndisplay_id = \"1\"\n");
        assert_ne!(older, text);
        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        fs::write(store.app_preferences_path(), &older).unwrap();
        assert_eq!(store.load_app().unwrap(), AppPreferences::default());
        assert_eq!(
            AppPreferences::from_toml(&older).unwrap(),
            AppPreferences::default()
        );
        assert!(
            AppPreferences::from_toml(&text.replace("[display]\n", "[display]\nother = 1\n"))
                .is_err()
        );
        let title = TitlePreferences::from_toml(
            "schema_version = 1\ntitle_id = \"steam-480\"\n[graphics.option_values]\ngraphics-debug = true\n",
        )
        .unwrap();
        assert!(title.graphics.option_values.is_empty());
        resolve_graphics_preferences(&catalogue(), &app, Some(&title)).unwrap();
    }

    #[test]
    fn older_versions_can_read_every_refresh_and_limit_choice() {
        for refresh in [None, Some(30), Some(60), Some(120)] {
            for choice in [None, Some("auto"), Some("display"), Some("fps-40")] {
                let mut chosen = with_limit(choice.and_then(limit));
                chosen.display.fixed_refresh_hz = refresh;
                let text = chosen.to_toml().unwrap();
                // What an older version allows: these keys, rates and limits.
                let table: toml::Table = toml::from_str(&text).unwrap();
                let display = table["display"].as_table().unwrap();
                assert!(display.keys().all(|key| {
                    [
                        "fullscreen",
                        "width",
                        "height",
                        "retina_scale",
                        "refresh_hz",
                        "resize_policy",
                        "app_windows",
                    ]
                    .contains(&key.as_str())
                }));
                assert_eq!(
                    display["refresh_hz"].as_integer(),
                    Some(i64::from(refresh.unwrap_or(60)))
                );
                assert!(!text.contains("\"auto\""));
                // Opened again without a save by the older version, nothing is lost.
                if choice == Some("auto") {
                    chosen.graphics.option_values.remove(FRAME_LIMIT);
                }
                assert_eq!(AppPreferences::from_toml(&text).unwrap(), chosen);
            }
        }
        // The older version chose another rate, or wrote its own file.
        let text = AppPreferences::default().to_toml().unwrap();
        let edited = text.replace("refresh_hz = 60", "refresh_hz = 120");
        let loaded = AppPreferences::from_toml(&edited).unwrap();
        assert_eq!(loaded.display.fixed_refresh_hz, Some(120));
        assert_eq!(
            loaded.graphics.option_values.get(FRAME_LIMIT),
            limit("display").as_ref()
        );
    }

    #[test]
    fn a_save_by_an_older_version_keeps_the_refresh_and_limit_choices() {
        for refresh in [None, Some(30), Some(60), Some(120)] {
            for choice in [None, Some("display"), Some("fps-40")] {
                let root = tempdir().unwrap();
                let store = PreferencesStore::new(root.path().to_owned()).unwrap();
                let mut chosen = with_limit(choice.and_then(limit));
                chosen.display.fixed_refresh_hz = refresh;
                store.save_app(&chosen).unwrap();
                // The older version changes something else and drops the comment.
                let path = store.app_preferences_path();
                let mut table: toml::Table =
                    toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
                table["vm"]["cpus"] = 6.into();
                fs::write(&path, toml::to_string(&table).unwrap()).unwrap();
                chosen.vm.cpus = 6;
                assert_eq!(store.load_app().unwrap(), chosen);
                // A rate chosen there is that version's choice.
                table["display"]["refresh_hz"] = if refresh == Some(120) { 30 } else { 120 }.into();
                fs::write(&path, toml::to_string(&table).unwrap()).unwrap();
                let loaded = store.load_app().unwrap();
                assert_eq!(
                    loaded.display.fixed_refresh_hz,
                    Some(if refresh == Some(120) { 30 } else { 120 })
                );
            }
        }
    }

    #[test]
    fn declining_the_cleanup_keeps_the_refresh_choice() {
        let root = tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut chosen = AppPreferences::default();
        chosen.display.fixed_refresh_hz = Some(60);
        store.save_app(&chosen).unwrap();
        store.save_legacy_cleanup_decline().unwrap();
        chosen.legacy_cleanup_declined = true;
        assert_eq!(store.load_app().unwrap(), chosen);
    }

    #[test]
    fn automatic_refresh_follows_fast_displays_unless_saving_power() {
        for (display, low_power, expected) in [
            (Some(120.000_6), false, 120),
            (Some(119.88), false, 120),
            (Some(144.0), false, 120),
            (Some(120.0), true, 60),
            (Some(59.94), false, 60),
            (Some(75.0), false, 60),
            (None, false, 60),
        ] {
            assert_eq!(
                DisplayPreferences::automatic_refresh(display, low_power),
                expected
            );
        }
    }

    #[test]
    fn retired_host_only_refresh_does_not_lock_users_out_of_settings() {
        let mut preferences = AppPreferences::default();
        let loaded = AppPreferences::from_toml(&with_saved_refresh(&preferences, 144)).unwrap();
        assert_eq!(loaded.display.fixed_refresh_hz, Some(120));
        preferences.graphics.option_values.insert(
            "frame-rate-limit".into(),
            GraphicsOptionValue::Choice("display".into()),
        );
        preferences.display.fixed_refresh_hz = Some(144);
        assert_eq!(loaded.vm, preferences.vm);
        assert_eq!(loaded.graphics, preferences.graphics);
        assert!(preferences.display.validate().is_err());
    }
}
