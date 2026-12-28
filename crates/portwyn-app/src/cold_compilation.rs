//! Per-app compilation controls and inherited catalogue defaults.
use crate::settings_model::GraphicsOptionSetting;
use anyhow::{Context, Result, ensure};
use portwyn_core::{
    BackgroundShaderMode, ColdDrawMode, ColdDrawPolicy, PreferencesStore, TitleGraphicsOverrides,
    TitlePreferences,
};
use std::{fs, io::Write, path::Path};

/// Linux can write the policy folder and a game's renderer the caches. Either
/// could leave a link, a file or a locked folder there; the sandbox refuses links.
fn real_folder(folder: &Path) -> Result<()> {
    if fs::symlink_metadata(folder).is_ok_and(|found| !found.is_dir()) {
        fs::remove_file(folder)?;
    }
    crate::private_storage::private_dir(folder)
}

/// Prepare persistent cache roots before starting isolated renderer processes.
///
/// # Errors
/// Returns an error if the machine's cache or policy directories cannot be created.
pub fn environment(disk: &Path) -> Result<[(std::ffi::OsString, std::ffi::OsString); 9]> {
    let settings = crate::vm_service::guest_settings_dir(disk);
    let machine = disk.parent().unwrap_or_else(|| Path::new("."));
    // Not in the log share: a full one must not decide how a game starts.
    let policy = crate::vm_service::guest_control_dir(disk).join("compilation-policies");
    let _ = fs::remove_dir_all(machine.join("game-logs/compilation-policies"));
    let cache = machine.join("shader-caches");
    real_folder(&policy)?;
    for name in ["mesa", "metal", "vkr", "dxmt", "xdg"] {
        real_folder(&cache.join(name))?;
    }
    // The renderer may redirect shader caches per game. All workers must
    // continue accounting against the same file, including during replay.
    let budget = machine.join("renderer-memory-v1");
    prepare_metal_budget(&budget)?;
    Ok([
        ("PORTWYN_KK_DRAW_POLICY_FILE", settings.join(POLICY_FILE)),
        ("PORTWYN_KK_GPL_POLICY_FILE", settings.join(GPL_POLICY_FILE)),
        ("PORTWYN_VKR_COMPILATION_POLICY_DIR", policy),
        ("MESA_SHADER_CACHE_DIR", cache.join("mesa")),
        ("PORTWYN_KK_METAL_CACHE_DIR", cache.join("metal")),
        ("PORTWYN_VKR_CACHE_DIR", cache.join("vkr")),
        ("DXMT_SHADER_CACHE_PATH", cache.join("dxmt")),
        ("XDG_CACHE_HOME", cache.join("xdg")),
        ("PORTWYN_METAL_BUDGET_FILE", budget),
    ]
    .map(|(key, path)| (key.into(), path.into_os_string())))
}

fn prepare_metal_budget(path: &Path) -> Result<()> {
    // One u64 per renderer. Kernel leases make rows from a prior boot inert.
    const BYTES: u64 = 256 * 8;
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "Invalid renderer memory file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(meta.nlink() == 1, "Unexpected renderer memory file link");
    }
    if meta.len() == 0 {
        file.set_len(BYTES)?;
    } else {
        ensure!(meta.len() == BYTES, "Invalid renderer memory file size");
    }
    Ok(())
}

pub const POLICY_FILE: &str = "cold-scene-effects.txt";
pub const GPL_POLICY_FILE: &str = "shader-preparation.txt";
pub const OPTION_IDS: [&str; 6] = [
    "cold-scene-effects",
    "cold-scene-wait",
    "cold-scene-protect",
    "background-shader-preparation",
    "cold-scene-occlusion",
    "faster-shader-preparation",
];
const WAITS: [u8; 8] = [0, 1, 2, 5, 10, 16, 33, 100];

/// The choices of [`settings`] that match what Linux reported at a launch.
#[must_use]
pub fn reported(
    policy: Option<ColdDrawPolicy>,
    background: Option<BackgroundShaderMode>,
    faster: Option<bool>,
) -> crate::launch_settings::Reported {
    let mut out = crate::launch_settings::Reported::new();
    for option in settings(
        None,
        policy.unwrap_or_default(),
        background.unwrap_or_default(),
        faster.unwrap_or_default(),
    ) {
        let known = match option.id.as_str() {
            "background-shader-preparation" => background.is_some(),
            "faster-shader-preparation" => faster.is_some(),
            _ => policy.is_some(),
        };
        if known && let Some(id) = OPTION_IDS.iter().find(|id| **id == option.id) {
            out.insert(id, option.selected_index);
        }
    }
    out
}

pub fn settings(
    title: Option<&str>,
    policy: ColdDrawPolicy,
    background: BackgroundShaderMode,
    faster: bool,
) -> Vec<GraphicsOptionSetting> {
    let row = |id: &str, label: &str, description: &str, values: Vec<String>, selected_index| {
        GraphicsOptionSetting {
            id: id.into(),
            label: label.into(),
            description: description.into(),
            values,
            selected_index,
            supported: title.is_some(),
            restart_required: false,
        }
    };
    vec![
        row(
            OPTION_IDS[5],
            "Faster shader preparation",
            "Prepare effects in the background. Applies when the app next starts.",
            ["On", "Off"].map(str::to_owned).to_vec(),
            usize::from(!faster),
        ),
        row(
            OPTION_IDS[3],
            "Extra shader preparation",
            "Can add pauses. Normally leave Off.",
            ["Off", "On", "Auto"].map(str::to_owned).to_vec(),
            match background {
                BackgroundShaderMode::Off => 0,
                BackgroundShaderMode::On => 1,
                BackgroundShaderMode::Auto => 2,
            },
        ),
        row(
            OPTION_IDS[0],
            "Cold-scene effects",
            "Effects may be briefly missing.",
            ["Off", "Skip until ready", "Wait briefly, then skip"]
                .map(str::to_owned)
                .to_vec(),
            match policy.mode {
                ColdDrawMode::Off => 0,
                ColdDrawMode::SkipUntilReady => 1,
                ColdDrawMode::Bounded => 2,
            },
        ),
        row(
            OPTION_IDS[1],
            "Wait limit",
            "Only applies when waiting briefly before skipping.",
            WAITS.iter().map(|n| format!("{n} ms")).collect(),
            WAITS.iter().position(|n| *n == policy.wait_ms).unwrap_or(4),
        ),
        row(
            OPTION_IDS[2],
            "Protect one-off effects",
            "Wait for effects whose targets haven’t appeared in two frames.",
            ["Off", "On"].map(str::to_owned).to_vec(),
            usize::from(policy.repeated_targets_only),
        ),
        row(
            OPTION_IDS[4],
            "Skip visibility-tested effects",
            "Reduce cold-scene pauses. Objects may briefly disappear while effects prepare.",
            ["Off", "On"].map(str::to_owned).to_vec(),
            usize::from(policy.skip_occlusion),
        ),
    ]
}

/// # Errors
/// Rejects invalid values and damaged preferences before saving.
pub fn save(store: &PreferencesStore, title_id: &str, option: &str, index: usize) -> Result<()> {
    let mut title = store.load_title(title_id)?.unwrap_or(TitlePreferences {
        schema_version: 1,
        title_id: title_id.into(),
        graphics: TitleGraphicsOverrides::default(),
    });
    ensure!(
        title.title_id == title_id,
        "title preference identity mismatch"
    );
    let catalogue = crate::bundle_resources::product_catalogue()?;
    let mut policy = effective_policy(&catalogue, Some(title_id), &title.graphics);
    match option {
        "faster-shader-preparation" if index <= 1 => {
            title.graphics.faster_shader_preparation = Some(index == 0);
        }
        "background-shader-preparation" if index <= 2 => {
            title.graphics.background_shaders = index != 0;
            title.graphics.background_shader_mode = Some(match index {
                1 => BackgroundShaderMode::On,
                2 => BackgroundShaderMode::Auto,
                _ => BackgroundShaderMode::Off,
            });
        }
        "cold-scene-effects" => {
            policy.mode = match index {
                0 => ColdDrawMode::Off,
                1 => ColdDrawMode::SkipUntilReady,
                2 => ColdDrawMode::Bounded,
                _ => anyhow::bail!("Choose a cold-scene effects option."),
            }
        }
        "cold-scene-wait" => {
            policy.wait_ms = *WAITS.get(index).context("Choose a wait limit.")?;
        }
        "cold-scene-protect" if index <= 1 => {
            policy.repeated_targets_only = index == 1;
        }
        "cold-scene-occlusion" if index <= 1 => {
            policy.skip_occlusion = index == 1;
        }
        _ => anyhow::bail!("Choose a cold-scene effects option."),
    }
    if option.starts_with("cold-scene-") {
        title.graphics.cold_draws = Some(policy);
    }
    store.save_title(&title)?;
    Ok(())
}

#[must_use]
pub fn effective_policy(
    catalogue: &portwyn_core::GraphicsCatalogue,
    title_id: Option<&str>,
    graphics: &TitleGraphicsOverrides,
) -> ColdDrawPolicy {
    graphics.cold_draws.unwrap_or_else(|| {
        let mut policy = catalogue.compilation_defaults.cold_draws;
        if title_id == Some("steam-230410") {
            policy.skip_occlusion = catalogue.compilation_defaults.warframe_skip_occlusion;
        }
        policy
    })
}

/// Publish a data-only policy consumed at the next Warframe device creation.
/// # Errors
/// Returns preference, validation or atomic-publication failures.
pub fn publish(root: &Path, disk: &Path) -> Result<()> {
    let store = PreferencesStore::new(root.to_owned())?;
    // The game's own launch reports a damaged file.
    let title = store.load_title("steam-230410").unwrap_or_else(|error| {
        eprintln!("PORTWYN_TITLE_SETTINGS_IGNORED:steam-230410:{error}");
        None
    });
    let catalogue = crate::bundle_resources::product_catalogue()?;
    let policy = effective_policy(
        &catalogue,
        Some("steam-230410"),
        &title
            .as_ref()
            .map(|t| t.graphics.clone())
            .unwrap_or_default(),
    );
    let background = title
        .map(|t| t.graphics.shader_preparation())
        .unwrap_or_default();
    let dir = crate::vm_service::guest_settings_dir(disk);
    fs::create_dir_all(&dir)?;
    let mut contents = Vec::new();
    writeln!(
        contents,
        "* {} {} {} 0",
        catalogue
            .compilation_defaults
            .cold_draws
            .mode
            .driver_value(),
        catalogue.compilation_defaults.cold_draws.wait_ms,
        if catalogue
            .compilation_defaults
            .cold_draws
            .repeated_targets_only
        {
            2
        } else {
            0
        }
    )?;
    writeln!(
        contents,
        "Warframe.x64.exe {} {} {} {}",
        policy.mode.driver_value(),
        policy.wait_ms,
        if policy.repeated_targets_only { 2 } else { 0 },
        u8::from(policy.skip_occlusion)
    )?;
    crate::title_routes::publish_file(&dir, POLICY_FILE, &contents, 0o600)?;
    contents.clear();
    writeln!(
        contents,
        "Warframe.x64.exe {}",
        if background == BackgroundShaderMode::Off {
            "off"
        } else {
            "on"
        }
    )?;
    crate::title_routes::publish_file(&dir, GPL_POLICY_FILE, &contents, 0o600)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn catalogue() -> portwyn_core::GraphicsCatalogue {
        portwyn_core::GraphicsCatalogue::from_toml(include_str!(
            "../../../config/graphics-catalogue-product.toml"
        ))
        .unwrap()
    }
    #[test]
    fn app_controls_are_independent_and_reset_to_catalogue_defaults() {
        let temp = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(temp.path().to_owned()).unwrap();
        let cat = catalogue();
        assert!(cat.compilation_defaults.faster_shader_preparation);
        for id in ["steam-231250", "steam-480"] {
            let rows = settings(
                Some(id),
                effective_policy(&cat, Some(id), &TitleGraphicsOverrides::default()),
                BackgroundShaderMode::Off,
                true,
            );
            assert!(rows.iter().all(|r| r.supported));
            assert_eq!(rows[0].label, "Faster shader preparation");
            save(&store, id, "faster-shader-preparation", 1).unwrap();
            let title = store.load_title(id).unwrap().unwrap();
            assert_eq!(title.graphics.faster_shader_preparation, Some(false));
            assert_eq!(
                effective_policy(&cat, Some(id), &title.graphics).mode,
                ColdDrawMode::SkipUntilReady
            );
            save(&store, id, "cold-scene-effects", 0).unwrap();
            let title = store.load_title(id).unwrap().unwrap();
            assert_eq!(title.graphics.cold_draws.unwrap().mode, ColdDrawMode::Off);
            assert_eq!(title.graphics.faster_shader_preparation, Some(false));
            assert!(save(&store, id, "faster-shader-preparation", 2).is_err());
            store.remove_title(id).unwrap();
            assert_eq!(
                effective_policy(&cat, Some(id), &TitleGraphicsOverrides::default()).mode,
                ColdDrawMode::SkipUntilReady
            );
        }
    }
    #[test]
    fn refresh_replaces_only_stale_compilation_files() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let disk = root.path().join("machines/default/runtime.ext4");
        let dir = crate::vm_service::guest_settings_dir(&disk);
        let draws = dir.join(POLICY_FILE);
        let shaders = dir.join(GPL_POLICY_FILE);
        let refresh = || publish(root.path(), &disk).unwrap();
        let inode = |path: &Path| fs::symlink_metadata(path).unwrap().ino();
        refresh();
        let before = (inode(&draws), inode(&shaders));
        refresh();
        assert_eq!(before, (inode(&draws), inode(&shaders)));
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        save(&store, "steam-230410", "background-shader-preparation", 1).unwrap();
        refresh();
        assert_eq!(inode(&draws), before.0);
        assert_ne!(inode(&shaders), before.1);
        assert_eq!(
            fs::read_to_string(&shaders).unwrap(),
            "Warframe.x64.exe on\n"
        );
        let target = root.path().join("target");
        fs::rename(&draws, &target).unwrap();
        symlink(&target, &draws).unwrap();
        fs::set_permissions(&shaders, fs::Permissions::from_mode(0o644)).unwrap();
        refresh();
        assert!(draws.symlink_metadata().unwrap().is_file());
        assert_eq!(fs::read(&draws).unwrap(), fs::read(target).unwrap());
        assert_eq!(shaders.metadata().unwrap().mode() & 0o777, 0o600);
    }

    #[test]
    fn start_puts_real_folders_back_where_linux_or_a_game_left_something_else() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let machine = root.path().join("machines/default");
        let disk = machine.join("runtime.ext4");
        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("file"), b"mine").unwrap();
        environment(&disk).unwrap();
        for name in [
            "guest-control/compilation-policies",
            "shader-caches/mesa",
            "shader-caches/metal",
            "shader-caches/vkr",
            "shader-caches/dxmt",
            "shader-caches/xdg",
        ] {
            let folder = machine.join(name);
            let kind = || folder.symlink_metadata().unwrap();
            for left in ["link", "dead link", "file"] {
                fs::remove_dir(&folder).unwrap();
                match left {
                    "link" => symlink(&outside, &folder).unwrap(),
                    "dead link" => symlink(root.path().join("missing"), &folder).unwrap(),
                    _ => fs::write(&folder, b"").unwrap(),
                }
                environment(&disk).unwrap_or_else(|error| panic!("{name}, {left}: {error:#}"));
                assert!(kind().is_dir(), "{name}, {left}");
            }
            fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
            environment(&disk).unwrap();
            assert_eq!(kind().permissions().mode() & 0o777, 0o700, "{name}");
            fs::write(folder.join("kept"), b"").unwrap();
            environment(&disk).unwrap();
            assert!(folder.join("kept").exists());
        }
        assert_eq!(fs::read(outside.join("file")).unwrap(), b"mine");
        assert!(!root.path().join("missing").exists());
    }

    #[test]
    fn visibility_exception_is_default_only_for_warframe() {
        let cat = catalogue();
        assert!(
            effective_policy(
                &cat,
                Some("steam-230410"),
                &TitleGraphicsOverrides::default()
            )
            .skip_occlusion
        );
        assert!(
            !effective_policy(
                &cat,
                Some("steam-231250"),
                &TitleGraphicsOverrides::default()
            )
            .skip_occlusion
        );
        let temp = tempfile::tempdir().unwrap();
        let disk = temp.path().join("machines/default/runtime.ext4");
        publish(temp.path(), &disk).unwrap();
        let dir = crate::vm_service::guest_settings_dir(&disk);
        assert_eq!(
            fs::read_to_string(dir.join(POLICY_FILE)).unwrap(),
            "* skip-until-ready 10 0 0\nWarframe.x64.exe skip-until-ready 10 0 1\n"
        );
        assert_eq!(
            fs::read_to_string(dir.join(GPL_POLICY_FILE)).unwrap(),
            "Warframe.x64.exe off\n"
        );
        let environment = environment(&disk).unwrap();
        assert!(
            environment[2]
                .1
                .to_string_lossy()
                .ends_with("guest-control/compilation-policies")
        );
        let (key, budget) = &environment[8];
        assert_eq!(key, "PORTWYN_METAL_BUDGET_FILE");
        assert_eq!(fs::metadata(budget).unwrap().len(), 2048);
        assert_eq!(super::environment(&disk).unwrap()[8], environment[8]);
        for (_, path) in &environment[3..8] {
            assert!(Path::new(path).is_dir());
            assert!(Path::new(path).starts_with(disk.parent().unwrap().join("shader-caches")));
        }
        // A link in place of a cache folder becomes a folder again; its target is left alone.
        let other = temp.path().join("other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("kept"), "x").unwrap();
        let folder = Path::new(&environment[7].1);
        fs::remove_dir_all(folder).unwrap();
        std::os::unix::fs::symlink(&other, folder).unwrap();
        super::environment(&disk).unwrap();
        assert!(fs::symlink_metadata(folder).unwrap().is_dir());
        assert!(other.join("kept").exists() && !folder.join("kept").exists());
    }
}
