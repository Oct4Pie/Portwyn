//! Every saved choice must come back the way the app opens it.
use crate::settings_model::{SettingsModel, default_catalogue_path};
use portwyn_core::updates::{UpdateChannel, UpdatePreferences};
use portwyn_core::{
    AppPreferences, AppWindowMode, BackgroundShaderMode, ClipboardSharing, ColdDrawMode,
    ColdDrawPolicy, DesktopProfile, DisplayPreferences, FexCachePolicy, GameLogs,
    GraphicsApiFamily, GraphicsOption, GraphicsOptionValue, PreferencesStore, ResizePolicy,
    RetinaResolution, RetinaScale, SelectionObjective, SharedFolder, TitleGraphicsOverrides,
    TitlePreferences, Upscaling, VmPreferences,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

const LIMIT: &str = "frame-rate-limit";

fn open(root: &Path) -> SettingsModel {
    SettingsModel::open(root.to_owned(), &default_catalogue_path().unwrap()).unwrap()
}

fn chosen(refresh: Option<u16>, limit: Option<&str>) -> AppPreferences {
    let mut chosen = AppPreferences::default();
    chosen.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
    chosen.display.fixed_refresh_hz = refresh;
    if let Some(limit) = limit {
        chosen
            .graphics
            .option_values
            .insert(LIMIT.into(), GraphicsOptionValue::Choice(limit.into()));
    }
    chosen
}

/// The frame limit and whether it follows the display, as a start gives them
/// to Linux.
fn started(root: &Path) -> (u64, bool) {
    let disk = root.join("machine.ext4");
    let share = crate::vm_service::guest_settings_dir(&disk);
    fs::create_dir_all(&share).unwrap();
    fs::write(
        share.join(crate::vm_service::GRAPHICS_ROUTES_FILE),
        format!(
            "# desktop={:?}\n# lane=kosmickrisp\n",
            DesktopProfile::ZinkVenusKosmickrisp
        ),
    )
    .unwrap();
    crate::title_routes::publish_for_boot(
        root,
        &disk,
        open(root).catalogue(),
        &mut BTreeSet::new(),
    )
    .unwrap();
    let snapshot: serde_json::Value = serde_json::from_slice(
        &fs::read(share.join(crate::title_routes::TITLE_ROUTES_FILE)).unwrap(),
    )
    .unwrap();
    (
        snapshot["frame_rate_limit_hz"].as_u64().unwrap(),
        snapshot["frame_rate_limit_automatic"].as_bool().unwrap(),
    )
}

/// Open and start with `expected`, leave the file alone, then save twice.
fn keeps(root: &Path, expected: &AppPreferences, case: &str) {
    let path = root.join("preferences.toml");
    let before = fs::read_to_string(&path).unwrap();
    let refresh = expected.display.refresh_hz();
    let limit = match expected.graphics.option_values.get(LIMIT) {
        None => (refresh.min(60), true),
        Some(GraphicsOptionValue::Choice(choice)) => match choice.as_str() {
            "display" => (refresh, true),
            "unlimited" => (0, false),
            fps => (fps.strip_prefix("fps-").unwrap().parse().unwrap(), false),
        },
        Some(other) => panic!("{other:?}"),
    };
    let limit = (u64::from(limit.0), limit.1);
    let store = PreferencesStore::new(root.to_owned()).unwrap();
    let mut expected = expected.clone();
    for save in 0..3 {
        let mut model = open(root);
        assert_eq!(model.preferences(), &expected, "{case}, save {save}");
        assert_eq!(store.load_app().unwrap(), expected, "{case}, save {save}");
        assert_eq!(started(root), limit, "{case}, save {save}");
        if save == 0 {
            assert_eq!(fs::read_to_string(&path).unwrap(), before, "{case}");
        }
        // Another setting, as the player would change it.
        model
            .change_and_save(|model| model.select_audio(usize::from(save == 1)))
            .unwrap();
        expected.vm.audio = model.preferences().vm.audio;
    }
}

#[test]
fn every_refresh_and_frame_rate_choice_survives_opening_and_starting() {
    let limits = [
        None,
        Some("auto"),
        Some("display"),
        Some("unlimited"),
        Some("fps-30"),
        Some("fps-40"),
        Some("fps-60"),
    ];
    for refresh in [None, Some(30), Some(60), Some(120)] {
        for limit in limits {
            let mut saved = chosen(refresh, limit);
            let case = format!("{refresh:?} {limit:?}");
            // Automatic is the default, so the file leaves it out.
            let same = chosen(refresh, limit.filter(|limit| *limit != "auto"));

            let new = tempfile::tempdir().unwrap();
            let store = PreferencesStore::new(new.path().to_owned()).unwrap();
            store.save_app(&saved).unwrap();
            keeps(new.path(), &same, &format!("new file: {case}"));

            // An older version saved after this one: no comment line.
            let rolled_back = tempfile::tempdir().unwrap();
            let store = PreferencesStore::new(rolled_back.path().to_owned()).unwrap();
            store.save_app(&saved).unwrap();
            fs::write(
                store.app_preferences_path(),
                toml::to_string(&same).unwrap(),
            )
            .unwrap();
            keeps(rolled_back.path(), &same, &format!("rolled back: {case}"));

            // Only an older version ever ran. It had no Automatic for either.
            let (Some(hz), true) = (refresh, limit != Some("auto")) else {
                continue;
            };
            let old = tempfile::tempdir().unwrap();
            fs::write(
                old.path().join("preferences.toml"),
                toml::to_string(&saved).unwrap(),
            )
            .unwrap();
            saved = match (hz, limit) {
                // 60 Hz was the default there, and the rate was also the limit.
                (60, None | Some("display")) => chosen(None, None),
                (60, limit) => chosen(None, limit),
                (120, None) => chosen(refresh, Some("display")),
                _ => saved,
            };
            keeps(old.path(), &saved, &format!("old file: {case}"));
        }
    }
}

fn other_value(option: &GraphicsOption) -> GraphicsOptionValue {
    let other = match option {
        GraphicsOption::Boolean { default, .. } => GraphicsOptionValue::Boolean(!default),
        GraphicsOption::Integer {
            default, values, ..
        } => GraphicsOptionValue::Integer(*values.iter().find(|v| *v != default).unwrap()),
        GraphicsOption::Choice {
            default, values, ..
        } => GraphicsOptionValue::Choice(values.iter().find(|v| *v != default).unwrap().clone()),
    };
    assert_ne!(other, option.default_value());
    other
}

#[test]
fn every_app_setting_survives_saving_and_opening() {
    use GraphicsApiFamily as Api;
    let root = tempfile::tempdir().unwrap();
    let choice = |value: &str| GraphicsOptionValue::Choice(value.into());
    let mut graphics = AppPreferences::default().graphics;
    graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
    graphics.api_stacks = BTreeMap::from([(Api::D3d11, "dxvk-moltenvk".into())]);
    graphics.objective = SelectionObjective::Performance;
    graphics.api_objectives = BTreeMap::from([(Api::D3d12, SelectionObjective::Compatibility)]);
    // No `..default()`: a new setting has to be added here.
    let saved = AppPreferences {
        schema_version: 2,
        vm: VmPreferences {
            cpus: 6,
            memory_mib: 6144,
            graphics_memory_mib: 2048,
            networking: false,
            local_network: true,
            developer_ssh: true,
            developer_console: true,
            audio: false,
            input: false,
            clipboard: ClipboardSharing::Off,
            fex_cache_policy: FexCachePolicy::Persistent,
            shared_folders: vec![SharedFolder {
                name: "Games".into(),
                path: root.path().to_owned(),
                read_only: true,
            }],
            game_logs: GameLogs::Verbose,
            disk_gib: 64,
            start_steam: false,
            menu_bar_icons: false,
        },
        display: DisplayPreferences {
            fullscreen: true,
            width: 1920,
            height: 1200,
            retina_scale: Some(RetinaScale::Retina),
            fixed_refresh_hz: Some(60),
            resize_policy: ResizePolicy::Fixed,
            app_windows: AppWindowMode::Always,
        },
        graphics,
        updates: UpdatePreferences {
            channel: UpdateChannel::Beta,
            channel_chosen: true,
            check_at_startup: false,
        },
        legacy_cleanup_declined: true,
    };
    let catalogue = open(root.path()).catalogue().clone();
    let resolved = portwyn_core::resolve_graphics_preferences(&catalogue, &saved, None).unwrap();
    let stack = catalogue
        .stacks
        .iter()
        .find(|stack| stack.id == resolved.stack)
        .unwrap();
    let options: Vec<_> = stack
        .options
        .iter()
        .map(|id| (id.clone(), other_value(&catalogue.options[id])))
        .collect();
    let store = PreferencesStore::new(root.path().to_owned()).unwrap();
    for limit in ["display", "unlimited"] {
        let mut saved = saved.clone();
        saved.graphics.option_values.extend(options.clone());
        saved
            .graphics
            .option_values
            .insert(LIMIT.into(), choice(limit));
        store.save_app(&saved).unwrap();
        for _ in 0..2 {
            let model = open(root.path());
            assert_eq!(model.preferences(), &saved);
            // Linux input can't be turned off in Settings, only in the file.
            store.save_app(model.preferences()).unwrap();
        }
        assert_eq!(store.load_app().unwrap(), saved);
    }
}

#[test]
fn every_app_specific_setting_survives_saving_and_opening() {
    let root = tempfile::tempdir().unwrap();
    let store = PreferencesStore::new(root.path().to_owned()).unwrap();
    let saved = TitlePreferences {
        schema_version: 1,
        title_id: "steam-480".into(),
        // No `..default()`: a new setting has to be added here.
        graphics: TitleGraphicsOverrides {
            keep_full_speed_in_background: true,
            faster_shader_preparation: Some(false),
            background_shaders: true,
            background_shader_mode: Some(BackgroundShaderMode::Auto),
            compute_at_load: Some(false),
            cold_draws: Some(ColdDrawPolicy {
                mode: ColdDrawMode::Bounded,
                wait_ms: 20,
                repeated_targets_only: true,
                skip_occlusion: true,
            }),
            stack: Some("dxvk-moltenvk".into()),
            api_stacks: BTreeMap::from([(GraphicsApiFamily::D3d11, "dxmt".into())]),
            acknowledged_routes: BTreeMap::from([(GraphicsApiFamily::D3d11, "dxmt".into())]),
            option_values: BTreeMap::from([(
                LIMIT.into(),
                GraphicsOptionValue::Choice("auto".into()),
            )]),
            present_wait: Some(false),
            present_trace: true,
            retina_resolution: Some(RetinaResolution::Full),
            upscaling: Upscaling::Balanced,
            frame_generation: true,
        },
    };
    store.save_title(&saved).unwrap();
    let opened = store.load_title("steam-480").unwrap().unwrap();
    assert_eq!(opened, saved);
    store.save_title(&opened).unwrap();
    assert_eq!(store.load_title("steam-480").unwrap().unwrap(), saved);
}

#[test]
fn choices_in_their_own_files_survive_saving_and_opening() {
    use crate::{direct_scanout, library_grid, machine_storage, prepared_shaders};
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let title = portwyn_core::title_key::TitleKey::steam(480).unwrap();

    let mut shaders = prepared_shaders::Preferences {
        privacy_version: prepared_shaders::SHADER_PRIVACY_VERSION,
        download: false,
        share_default: false,
        sharing: prepared_shaders::TitleChoices::default(),
        share_decided: true,
    };
    shaders.sharing.insert(title, true);
    prepared_shaders::save(root, &shaders).unwrap();
    direct_scanout::set(root, "steam-480", true).unwrap();
    assert!(library_grid::toggle_favorite(root, "steam-480").unwrap());
    let disks = crate::disk_store::DiskStore::new(root.to_owned()).unwrap();
    machine_storage::set_update_backup(&disks, true).unwrap();

    // Opening and saving Settings must leave them alone.
    let mut model = open(root);
    model
        .change_and_save(|model| model.select_audio(0))
        .unwrap();
    open(root).save().unwrap();

    let read = prepared_shaders::preferences(root).unwrap();
    assert_eq!(
        serde_json::to_value(&read).unwrap(),
        serde_json::to_value(&shaders).unwrap()
    );
    assert!(direct_scanout::titles(root).contains("steam-480"));
    assert!(library_grid::load_favorites(root).contains("steam-480"));
    assert!(machine_storage::keeps_update_backup(&disks).unwrap());
}

#[test]
fn opening_never_saves_over_values_the_player_must_correct() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("preferences.toml");
    // From before Automatic Interface scale, which is adopted once.
    let mut saved = chosen(Some(60), Some("display"));
    saved.display.retina_scale = Some(RetinaScale::Standard);
    let source = saved.to_toml().unwrap().replace("cpus = 4", "cpus = 0");
    fs::write(&path, &source).unwrap();
    let model = open(root.path());
    assert!(model.save().is_err());
    assert_eq!(model.preferences().display, saved.display);
    assert_eq!(fs::read_to_string(&path).unwrap(), source);

    fs::write(&path, saved.to_toml().unwrap()).unwrap();
    open(root.path());
    saved.display.retina_scale = None;
    assert_eq!(open(root.path()).preferences(), &saved);
}
