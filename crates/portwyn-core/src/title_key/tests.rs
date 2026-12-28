use super::*;

/// One valid ID and build per store, and IDs each store must refuse.
fn samples(store: Store) -> (&'static str, Option<&'static str>, &'static [&'static str]) {
    match store {
        Store::Steam => (
            "570",
            Some("1234567"),
            &["0", "0570", "12345678901", "4294967296", "a"],
        ),
        Store::Epic => (
            "0a2d9f6403244d12969e11da6713137b",
            Some("1.0.3+CL-12"),
            &["a/b", "a b", "ü"],
        ),
        Store::Gog => (
            "1207658924",
            Some("57241521838466560"),
            &["0123", "12a", "123456789012345678901"],
        ),
        Store::Amazon => (
            "amzn1.adg.product.5b3c9b4e-0000-4000-8000-000000000000",
            Some("4c2e5d6f-1a2b"),
            &["a/b", "-x"],
        ),
        Store::Local => (
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            None,
            &[
                "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                "abc",
            ],
        ),
    }
}

/// Every adapter must pass this.
#[test]
fn adapter_contract() {
    let mut prefixes = std::collections::BTreeSet::new();
    for store in Store::ALL {
        let adapter = store.adapter();
        assert_eq!(Store::parse(adapter.token()), Some(store));
        assert!(prefixes.insert(adapter.prefix()), "duplicate prefix");
        assert!(!adapter.prefix().contains('-'));
        assert!(!adapter.label().is_empty());
        let (id, build, refused) = samples(store);
        let key = TitleKey::new(store, id).unwrap();
        // One canonical string, and it round-trips.
        assert_eq!(TitleKey::parse(&key.title_id()), Some(key.clone()));
        assert_eq!(key.to_string(), key.title_id());
        assert!(key.title_id().len() <= 128);
        // Universal refusals: traversal, separators, empty, oversize.
        let huge = "a".repeat(200);
        for bad in [
            "",
            "..",
            "../x",
            "a..b",
            ".x",
            "a/b",
            "a\\b",
            "a b",
            "a\0",
            huge.as_str(),
        ]
        .iter()
        .chain(refused)
        {
            assert!(!adapter.valid_id(bad), "{store:?} accepted {bad:?}");
            assert!(TitleKey::parse(&format!("{}-{bad}", adapter.prefix())).is_none());
        }
        for bad in ["", "a/b", "a b", "..", huge.as_str()] {
            assert!(!adapter.valid_build(bad), "{store:?} build {bad:?}");
        }
        assert!(!key.storage_key().is_empty() && !key.storage_key().contains('/'));
        if let Some(class) = key.window_class() {
            assert!(is_store_game_window(&class), "{store:?} window {class}");
        }
        if let Some(build) = build {
            let with_build = key.clone().with_build(build).unwrap();
            assert_eq!(with_build.build(), Some(build));
            assert_eq!(with_build.title_id(), key.title_id());
            let wire = serde_json::to_value(&with_build).unwrap();
            assert_eq!(wire["store"], adapter.token());
            assert_eq!(wire["store_app_id"], id);
            assert_eq!(
                serde_json::from_value::<TitleKey>(wire).unwrap(),
                with_build
            );
        }
    }
}

#[test]
fn steam_keys_are_unchanged() {
    let key = TitleKey::parse("steam-570").unwrap();
    assert_eq!(key.steam_app_id(), Some(570));
    assert_eq!(key.title_id(), "steam-570");
    assert_eq!(key.storage_key(), "570");
    assert_eq!(
        TitleKey::parse("epic-Sugar").unwrap().storage_key(),
        "epic-Sugar"
    );
    assert!(key.shareable());
    assert_eq!(key.launcher(), Launcher::Steam);
    assert!(!TitleKey::steam(480).unwrap().shareable());
    assert!(TitleKey::steam(0).is_none());
}

#[test]
fn heroic_stores_launch_through_heroic_and_share() {
    for id in ["epic-Sugar", "gog-1207658924", "amazon-amzn1.adg.product.x"] {
        let key = TitleKey::parse(id).unwrap();
        assert_eq!(key.launcher(), Launcher::Heroic);
        assert!(key.shareable());
        assert_eq!(key.steam_app_id(), None);
    }
    assert!(TitleKey::parse("heroic-epic-Sugar").is_none());
    assert!(TitleKey::parse("Epic-Sugar").is_none());
    assert!(TitleKey::parse(&format!("epic-{}", "a".repeat(65))).is_none());
    assert!(TitleKey::parse(&format!("amazon-{}", "a".repeat(96))).is_some());
}

#[test]
fn local_programs_stay_on_the_mac() {
    let id = format!("exe-{}", "b".repeat(64));
    let key = TitleKey::parse(&id).unwrap();
    assert_eq!(key.store(), Store::Local);
    assert!(!key.shareable());
    assert_eq!(key.launcher(), Launcher::Program);
    assert!(key.clone().with_build("1").is_none());
    // "local" is a wire token, not a title-ID prefix.
    assert!(TitleKey::parse(&format!("local-{}", "b".repeat(64))).is_none());
    let wire = serde_json::json!({"store":"epic","store_app_id":"../x"});
    assert!(serde_json::from_value::<TitleKey>(wire).is_err());
}

#[test]
fn game_windows_come_from_the_adapters() {
    assert!(is_store_game_window("steam_app_1091500"));
    assert!(is_store_game_window("steam_app_0"));
    for other in [
        "steam_app_",
        "steam_app_x",
        "steam",
        "labwc",
        "steam_proton",
        "Heroic",
    ] {
        assert!(!is_store_game_window(other), "{other}");
    }
    assert_eq!(
        TitleKey::parse("gog-1").unwrap().window_class().as_deref(),
        Some("steam_app_portwyn-42cab578d391ca4e24576f20f9302bef4ddd005e58d3f5cc5b43a658b838a2ee")
    );
    assert!(is_store_game_window(
        TitleKey::parse(&format!("exe-{}", "d".repeat(64)))
            .unwrap()
            .window_class()
            .as_deref()
            .unwrap()
    ));
}

/// The cases the guest's Python and the telemetry service also test.
#[test]
fn shared_cases_agree() {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("../../../../config/title-key-cases.json")).unwrap();
    let stores = cases["stores"].as_object().unwrap();
    assert_eq!(stores.len(), Store::ALL.len());
    let strings = |value: &serde_json::Value| -> Vec<String> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    };
    for (token, case) in stores {
        let store = Store::parse(token).unwrap();
        let adapter = store.adapter();
        assert_eq!(case["prefix"], adapter.prefix());
        for id in strings(&case["valid_ids"]) {
            let key = TitleKey::parse(&format!("{}-{id}", adapter.prefix())).unwrap();
            assert_eq!(
                key.shareable(),
                case["shareable"].as_bool().unwrap(),
                "{id}"
            );
        }
        for id in strings(&case["private_ids"]) {
            assert!(!TitleKey::new(store, &id).unwrap().shareable(), "{id}");
        }
        for id in strings(&case["invalid_ids"]) {
            assert!(TitleKey::new(store, &id).is_none(), "{token} {id}");
        }
        for build in strings(&case["valid_builds"]) {
            assert!(adapter.valid_build(&build), "{token} {build}");
        }
        for build in strings(&case["invalid_builds"]) {
            assert!(!adapter.valid_build(&build), "{token} {build}");
        }
    }
    for id in strings(&cases["invalid_title_ids"]) {
        assert!(TitleKey::parse(&id).is_none(), "{id}");
    }
    for (id, name) in cases["file_names"].as_object().unwrap() {
        assert_eq!(&file_name_for(id), name.as_str().unwrap(), "{id}");
        assert_eq!(
            title_id_from_file_name(name.as_str().unwrap()).as_ref(),
            Some(id)
        );
    }
    for name in strings(&cases["invalid_file_names"]) {
        assert!(
            title_id_from_file_name(&name)
                .and_then(|id| TitleKey::parse(&id))
                .is_none(),
            "{name}"
        );
    }
}

#[test]
fn file_names_are_case_stable_and_keep_steam_names() {
    // Steam, GOG and local names are exactly the title ID.
    for id in [
        "steam-570",
        "gog-1207658924",
        &format!("exe-{}", "a".repeat(64)),
    ] {
        let key = TitleKey::parse(id).unwrap();
        assert_eq!(key.file_name(), id);
        assert_eq!(TitleKey::from_file_name(id), Some(key));
    }
    // Case variants stay distinct once case is ignored.
    let names: Vec<String> = [
        "epic-Sugar",
        "epic-sugar",
        "epic-SUGAR",
        "amazon-amzn1.adg.A_b-C",
    ]
    .iter()
    .map(|id| TitleKey::parse(id).unwrap().file_name())
    .collect();
    assert_eq!(names[0], "epic-+sugar");
    assert_eq!(names[3], "amazon-amzn1.adg.+a_b-+c");
    let mut folded: Vec<String> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
    folded.dedup();
    assert_eq!(folded.len(), names.len());
    for (name, id) in names.iter().zip(["epic-Sugar", "epic-sugar", "epic-SUGAR"]) {
        assert_eq!(name, &name.to_ascii_lowercase());
        assert_eq!(TitleKey::from_file_name(name).unwrap().title_id(), id);
    }
    // Names never produced are rejected.
    for bad in ["epic-Sugar", "epic-+", "epic-+1", "epic-++a"] {
        assert_eq!(
            title_id_from_file_name(bad).and_then(|id| TitleKey::parse(&id)),
            None,
            "{bad}"
        );
    }
}
