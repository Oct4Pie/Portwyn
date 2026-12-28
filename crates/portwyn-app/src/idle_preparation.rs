//! Tells Linux when it may prepare the games' own shaders in the background,
//! for which shader compiler, and what each game's cache holds
//! (`guest/runtime/portwyn-prepared-shaders`).
use crate::prepared_shaders::{Codegen, RuntimeIdentity, input};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const PERIOD: Duration = Duration::from_secs(60);
/// Linux ignores a word from before it started, and the first one can be.
const STARTING: Duration = Duration::from_secs(20);
const BATTERY_PERCENT: u8 = 50;
const FREE_BYTES: u64 = 10 * 1024 * 1024 * 1024;
/// Half of what the driver keeps per game: 1 GiB of converted stages, 3 GiB of
/// Metal archives, 1 GiB of source libraries. It removes nothing before that.
const STAGE_BYTES: u64 = 512 * 1024 * 1024;
const ARCHIVE_BYTES: u64 = 1536 * 1024 * 1024;
const SOURCE_BYTES: u64 = 512 * 1024 * 1024;

/// One per start of Linux.
#[derive(Default)]
pub(crate) struct Publisher {
    started: Option<Instant>,
    last: Option<Instant>,
}

impl Publisher {
    /// Linux stops when this word is five minutes old.
    pub(crate) fn publish(&mut self, root: &Path, runtime: &RuntimeIdentity, codegen: &Codegen) {
        let started = *self.started.get_or_insert_with(Instant::now);
        if started.elapsed() >= STARTING && self.last.is_some_and(|last| last.elapsed() < PERIOD) {
            return;
        }
        self.last = Some(Instant::now());
        let Some(driver) = driver(codegen) else {
            return;
        };
        let value = serde_json::json!({
            "schema_version": 1,
            "checked": SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs()),
            "allowed": enough_power(&power()) && cool() && enough_space(root),
            "driver": driver,
            "shaders": runtime.shader,
            "caches": caches(root),
        });
        if let Err(error) = crate::telemetry_store::atomic_json_with_durability(
            &input(root).join("idle.json"),
            &value,
            false,
        ) {
            eprintln!("Background shaders: {error:#}");
        }
    }
}

/// Everything on the Mac that makes a compiled shader useless to a game when
/// it changes. macOS and the Mac model are part of the driver's cache keys.
fn driver(codegen: &Codegen) -> Option<&'static str> {
    static DRIVER: OnceLock<Option<String>> = OnceLock::new();
    DRIVER
        .get_or_init(|| {
            let system = crate::community_insights::sysctl("kern.osversion")?;
            let model = crate::community_insights::sysctl("hw.model")?;
            Some(driver_identity(codegen, &system, &model))
        })
        .as_deref()
}

fn driver_identity(codegen: &Codegen, system: &str, model: &str) -> String {
    let parts = [
        codegen.codegen_identity.as_str(),
        codegen.converter_sha256.as_str(),
        system,
        model,
    ];
    format!("{:x}", Sha256::digest(parts.join("\n")))
}

/// One game's shader cache. A launch may skip its replay only while both are
/// what they were after the replay that found everything there.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
struct Cache {
    /// Changes when a folder is removed and made again, when Portwyn takes back
    /// downloaded shaders, or when the driver learns options that change keys.
    made: String,
    /// Changes when a shader is added.
    holds: String,
}

/// Leaves out a game whose cache is large enough for the driver to remove
/// shaders, or that can't be read.
fn caches(root: &Path) -> BTreeMap<String, Cache> {
    let machine = root.join("machines/default");
    let folders = machine.join("shader-caches");
    let shared = shared_inputs(root, &machine);
    let names: Vec<String> = fs::read_dir(folders.join("metal"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names
        .iter()
        .filter(|name| {
            name.len() == 20
                && name.starts_with("app-")
                // The driver takes the largest of these, so which one can change.
                && !names.iter().any(|other| other.starts_with(&format!("{name}-")))
        })
        .take(200)
        .filter_map(|name| Some((name.clone(), cache(&folders, name, &shared)?)))
        .collect()
}

fn shared_inputs(root: &Path, machine: &Path) -> Sha256 {
    let mut hash = Sha256::new();
    let settings = crate::vm_service::guest_settings_dir(&machine.join("root.ext4"));
    for name in [
        crate::cold_compilation::POLICY_FILE,
        crate::cold_compilation::GPL_POLICY_FILE,
    ] {
        hash.update(fs::read(settings.join(name)).unwrap_or_default());
        hash.update([0]);
    }
    let mut installed: Vec<_> = files(&crate::prepared_shaders::cache(root), ".air");
    installed.sort();
    for (name, path) in installed {
        hash.update(name);
        hash.update(identity(&path).unwrap_or_default());
    }
    hash
}

fn cache(folders: &Path, name: &str, shared: &Sha256) -> Option<Cache> {
    let stages = folders.join("mesa").join(name).join("mesa_shader_cache");
    let metal = folders.join("metal").join(name);
    // Mesa counts its files at the start of the index.
    let mut size = [0; 8];
    fs::File::open(stages.join("index"))
        .ok()?
        .read_exact(&mut size)
        .ok()?;
    let size = u64::from_le_bytes(size);

    let mut made = shared.clone();
    made.update(identity(stages.parent()?)?);
    made.update(identity(&stages)?);
    made.update(identity(&metal)?);
    made.update(identity(&folders.join("vkr").join(name)).unwrap_or_default());
    made.update(fs::read(metal.join("msc-observed-emulation")).unwrap_or_default());

    let mut archives = Vec::new();
    let (mut archive_bytes, mut source_bytes) = (0, 0);
    let mut devices = files(&metal, "");
    devices.retain(|(name, _)| name.starts_with("device-"));
    devices.sort();
    for (_, device) in devices {
        made.update(identity(&device)?);
        for (name, path) in files(&device, "") {
            if name == "source-libraries-v2" {
                source_bytes += crate::storage_retention::tree_bytes(&path).ok()?;
                continue;
            }
            let bytes = fs::symlink_metadata(&path).ok()?.len();
            archive_bytes += bytes;
            // Every use rewrites `.used` and `.lock`.
            if name.contains(".metalarc") && path.extension().is_none_or(|kind| kind != "used") {
                archives.push((name, bytes));
            }
        }
    }
    if size >= STAGE_BYTES || archive_bytes >= ARCHIVE_BYTES || source_bytes >= SOURCE_BYTES {
        return None;
    }
    archives.sort();
    Some(Cache {
        made: short(made),
        holds: short(Sha256::new().chain_update(format!("{size} {archives:?}"))),
    })
}

fn files(folder: &Path, suffix: &str) -> Vec<(String, PathBuf)> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .filter(|(name, _)| name.ends_with(suffix))
        .collect()
}

/// A folder made again gets another inode and birth time; a rewritten file
/// another inode.
fn identity(path: &Path) -> Option<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).ok()?;
    let born = metadata.created().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(format!("{}:{}:{};", metadata.dev(), metadata.ino(), born.as_nanos()).into_bytes())
}

fn short(hash: Sha256) -> String {
    let mut text = format!("{:x}", hash.finalize());
    text.truncate(32);
    text
}

fn power() -> String {
    Command::new("/usr/bin/pmset")
        .args(["-g", "batt"])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default()
}

/// `pmset -g batt`: plugged in, or at least half full.
fn enough_power(report: &str) -> bool {
    report.contains("'AC Power'")
        || report
            .split_once('%')
            .and_then(|(before, _)| before.rsplit(char::is_whitespace).next()?.parse().ok())
            .is_some_and(|percent: u8| percent >= BATTERY_PERCENT)
}

fn cool() -> bool {
    use objc2_foundation::{NSProcessInfo, NSProcessInfoThermalState as Heat};
    let info = NSProcessInfo::processInfo();
    !info.isLowPowerModeEnabled() && [Heat::Nominal, Heat::Fair].contains(&info.thermalState())
}

fn enough_space(root: &Path) -> bool {
    crate::storage_capacity::available_bytes(root).is_ok_and(|bytes| bytes >= FREE_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_work_needs_mains_or_half_a_battery() {
        let battery = |percent: u8| {
            format!(
                "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t{percent}%; discharging; 3:10 remaining present: true\n"
            )
        };
        assert!(enough_power("Now drawing from 'AC Power'\n"));
        assert!(enough_power(
            "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t9%; charging; present: true\n"
        ));
        assert!(enough_power(&battery(50)) && enough_power(&battery(100)));
        assert!(!enough_power(&battery(49)) && !enough_power(&battery(7)));
        assert!(!enough_power(""));
    }

    #[test]
    fn a_new_compiler_or_macos_is_a_new_driver() {
        let codegen = |identity: &str| Codegen {
            codegen_identity: identity.into(),
            converter_sha256: "c".into(),
        };
        let now = driver_identity(&codegen("a"), "26A1", "Mac16,1");
        assert_eq!(now.len(), 64);
        assert_eq!(now, driver_identity(&codegen("a"), "26A1", "Mac16,1"));
        assert_ne!(now, driver_identity(&codegen("b"), "26A1", "Mac16,1"));
        assert_ne!(now, driver_identity(&codegen("a"), "26A2", "Mac16,1"));
        assert_ne!(now, driver_identity(&codegen("a"), "26A1", "Mac16,2"));
    }

    #[test]
    fn a_removed_or_full_cache_is_not_the_one_that_was_prepared() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let name = "app-0123456789abcdef";
        let folders = root.join("machines/default/shader-caches");
        let stages = folders.join("mesa").join(name).join("mesa_shader_cache");
        let metal = folders.join("metal").join(name);
        let device = metal.join("device-1");
        let index = |bytes: u64| {
            let mut data = bytes.to_le_bytes().to_vec();
            data.resize(64, 0);
            fs::write(stages.join("index"), data).unwrap();
        };
        let fill = || {
            fs::create_dir_all(&stages).unwrap();
            fs::create_dir_all(&device).unwrap();
            index(4096);
            fs::write(device.join("1.metalarc"), "a").unwrap();
        };
        let state = || caches(root).remove(name);
        assert_eq!(state(), None);
        fill();
        let first = state().unwrap();

        // Using it changes nothing.
        fs::write(device.join("1.metalarc.used"), "now").unwrap();
        fs::write(device.join(".lock"), "").unwrap();
        assert_eq!(state().unwrap(), first);

        // New shaders: still the same cache.
        index(8192);
        let more = state().unwrap();
        assert_eq!(more.made, first.made);
        assert_ne!(more.holds, first.holds);
        fs::write(device.join("2.metalarc"), "b").unwrap();
        assert_ne!(state().unwrap().holds, more.holds);

        // Options that change the keys.
        fs::write(metal.join("msc-observed-emulation"), "1").unwrap();
        let learned = state().unwrap();
        assert_ne!(learned.made, first.made);
        // Downloaded shaders taken back or replaced.
        let records = crate::prepared_shaders::cache(root);
        fs::create_dir_all(&records).unwrap();
        fs::write(records.join("570-dxvk.air"), "{}").unwrap();
        assert_ne!(state().unwrap().made, learned.made);

        // Large enough for the driver to remove shaders.
        index(STAGE_BYTES);
        assert_eq!(state(), None);
        index(8192);
        let archive = fs::File::create(device.join("3.metalarc")).unwrap();
        archive.set_len(ARCHIVE_BYTES).unwrap();
        assert_eq!(state(), None);
        archive.set_len(1).unwrap();
        let kept = state().unwrap();

        // Trimmed, then played again.
        let machine = root.join("machines/default");
        for kind in ["mesa", "metal"] {
            fs::create_dir_all(folders.join(kind).join("app-ffffffffffffffff")).unwrap();
        }
        let later = SystemTime::now() + Duration::from_secs(60);
        fs::File::open(folders.join("mesa/app-ffffffffffffffff"))
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert_eq!(
            crate::shader_cache_limit::trim(&machine, root, 0).unwrap(),
            [name]
        );
        assert_eq!(state(), None);
        fill();
        assert_ne!(state().unwrap().made, kept.made);

        // An older per-setting folder may be the one the driver picks.
        fs::create_dir(
            folders
                .join("metal")
                .join(format!("{name}-fast-1-draw-0-gpl-0")),
        )
        .unwrap();
        assert_eq!(state(), None);
    }

    #[test]
    fn linux_hears_often_while_it_starts_then_once_a_minute() {
        let root = tempfile::tempdir().unwrap();
        let codegen = Codegen {
            codegen_identity: "a".into(),
            converter_sha256: "c".into(),
        };
        let runtime = RuntimeIdentity {
            package_sha256: "p".into(),
            shader: [("dxvk-kosmickrisp".to_owned(), "d".to_owned())].into(),
        };
        let file = input(root.path()).join("idle.json");
        let mut publisher = Publisher::default();
        publisher.publish(root.path(), &runtime, &codegen);
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["shaders"]["dxvk-kosmickrisp"], "d");
        assert_eq!(value["driver"].as_str().unwrap().len(), 64);
        assert_eq!(value["caches"], serde_json::json!({}));
        assert!(value["allowed"].is_boolean() && value["checked"].as_u64().unwrap() > 0);
        std::fs::remove_file(&file).unwrap();
        publisher.publish(root.path(), &runtime, &codegen);
        assert!(file.exists());
        std::fs::remove_file(&file).unwrap();
        publisher.started = Instant::now().checked_sub(STARTING);
        publisher.publish(root.path(), &runtime, &codegen);
        assert!(!file.exists());
    }
}
