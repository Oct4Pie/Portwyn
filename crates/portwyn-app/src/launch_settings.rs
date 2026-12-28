//! The settings one launch used, and where each came from. Kept with the local
//! session record; never uploaded.
use crate::route_switch::Why;
use portwyn_core::title_key::TitleKey;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    Default,
    AllApps,
    Recommended,
    ThisApp,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::AllApps => "All apps",
            Self::Recommended => "Recommended",
            Self::ThisApp => "This app",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchSetting {
    pub id: String,
    pub name: String,
    pub value: String,
    pub source: Source,
    /// What Linux reported at the start, when that wasn't `value`. Empty when
    /// nothing took its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran_with: Option<String>,
    /// Why Portwyn started the app with `ran_with`, where it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<Why>,
}

/// Choice indices Linux reported when the app started, by option ID.
pub type Reported = BTreeMap<&'static str, usize>;

/// Add what Linux wrote to its route log `log` when it started `title` at
/// `started`: its launch options, and the settings they replaced.
pub fn add_guest_tuning(
    settings: &mut Vec<LaunchSetting>,
    log: &str,
    title: &TitleKey,
    started: u64,
) {
    let notices = launch_notices(log, title, started);
    for notice in &notices {
        let Some(option) = notice
            .strip_prefix("PORTWYN_GRAPHICS_COMPATIBILITY:option=")
            .and_then(|rest| rest.split_once(':'))
            .filter(|(_, rest)| rest.split(':').next() == Some("value=player"))
            .map(|(option, _)| option)
        else {
            continue;
        };
        let id = match option {
            "d3d12-shader-model" => "d3d12-shader-model-66",
            option => option,
        };
        for setting in settings.iter_mut().filter(|setting| setting.id == id) {
            setting.ran_with = Some(String::new());
        }
    }
    settings.extend(tuning(&notices));
}

/// The notices of one launch, oldest first.
fn launch_notices<'a>(log: &'a str, title: &TitleKey, started: u64) -> Vec<&'a str> {
    let identity = title.steam_app_id().map_or_else(
        || format!("title_id={}", title.title_id()),
        |id| format!("appid={id}"),
    );
    // One launch writes its notices together. Stop at the gap before them.
    let mut notices = Vec::new();
    let mut next = None;
    for line in log.lines().rev() {
        let mut words = line.splitn(3, ' ');
        let (Some(at), Some(id), Some(notice)) = (words.next(), words.next(), words.next()) else {
            continue;
        };
        let Some(at) = portwyn_core::shader_package::utc_seconds(at) else {
            continue;
        };
        if id != identity || at > started {
            continue;
        }
        if next.map_or(started - at > 600, |next: u64| next.saturating_sub(at) > 5) {
            break;
        }
        next = Some(at);
        notices.push(notice);
    }
    notices.reverse();
    notices
}

/// Launch options and `graphics.json` values. The log has only their names.
fn tuning(notices: &[&str]) -> Vec<LaunchSetting> {
    let mut out: Vec<LaunchSetting> = Vec::new();
    for notice in notices {
        let mut fields = notice.split(':');
        let kind = fields.next().unwrap_or_default();
        let fields: BTreeMap<_, _> = fields.filter_map(|field| field.split_once('=')).collect();
        let Some(variable) = fields.get("variable") else {
            continue;
        };
        let name = match kind {
            // Portwyn sets this one for every session.
            "PORTWYN_GRAPHICS_USER_TUNING" if *variable != "DXMT_LOG_LEVEL" => "Launch option",
            // Steam's own title defaults aren't launch options.
            "PORTWYN_GRAPHICS_ROUTE_OVERRIDDEN" if !variable.starts_with("SteamCompatConfig.") => {
                "Launch option"
            }
            "PORTWYN_GRAPHICS_TITLE_CONFIG" if fields.get("source") == Some(&"managed") => {
                "graphics.json"
            }
            _ => continue,
        };
        let id = format!("env-{variable}");
        if out.iter().all(|setting| setting.id != id) {
            out.push(LaunchSetting {
                id,
                name: name.into(),
                value: (*variable).to_owned(),
                source: Source::ThisApp,
                // Named when Linux ignored or removed the option.
                ran_with: fields.contains_key("actual").then(String::new),
                why: None,
            });
        }
    }
    out
}

/// One line for each setting, with those that weren't used first.
#[must_use]
pub fn lines(settings: &[LaunchSetting]) -> String {
    let (changed, used): (Vec<_>, Vec<_>) = settings.iter().partition(|s| s.ran_with.is_some());
    changed
        .into_iter()
        .map(|s| {
            let started = s
                .ran_with
                .as_deref()
                .filter(|value| !value.is_empty())
                .map(|value| match s.why {
                    None => format!(". The app started with {value}."),
                    Some(Why::Worked) => format!(
                        ". The app started with {value}, which worked after {} failed.",
                        s.value
                    ),
                    Some(Why::NoAnswer) => {
                        format!(
                            ". You didn’t answer the question, so the app started with {value}."
                        )
                    }
                    Some(Why::Chosen) => {
                        format!(". You chose {value} when the app started.")
                    }
                })
                .or_else(|| {
                    (!s.id.starts_with("env-"))
                        .then(|| " · Launch options changed this setting.".to_owned())
                })
                .unwrap_or_default();
            format!("{}: {} · Not used{started}", s.name, s.value)
        })
        .chain(
            used.into_iter()
                .map(|s| format!("{}: {} · {}", s.name, s.value, s.source.label())),
        )
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_launch_names_its_launch_options_and_graphics_file() {
        let log = "\
2026-12-23T10:00:00Z appid=480 PORTWYN_GRAPHICS_USER_TUNING:variable=DXVK_HUD
2026-12-23T10:05:00Z appid=480 PORTWYN_GRAPHICS_USER_TUNING:variable=DXMT_LOG_LEVEL
2026-12-23T10:05:00Z appid=480 PORTWYN_GRAPHICS_ROUTE_OVERRIDDEN:variable=PROTON_USE_WINED3D:requested=external-environment:actual=saved-route-policy:reason=translator-environment-stripped
2026-12-23T10:05:00Z appid=480 PORTWYN_GRAPHICS_ROUTE_OVERRIDDEN:variable=SteamCompatConfig.wined3d:requested=wined3d:actual=saved-route-policy:reason=translator-config-stripped
2026-12-23T10:05:00Z appid=480 PORTWYN_GRAPHICS_USER_TUNING:variable=DXMT_CONFIG:actual=unused:reason=not-read-by-linux
2026-12-23T10:05:00Z appid=480 PORTWYN_GRAPHICS_USER_TUNING:variable=VKD3D_CONFIG
2026-12-23T10:05:01Z appid=7 PORTWYN_GRAPHICS_USER_TUNING:variable=DXVK_CONFIG
2026-12-23T10:05:02Z appid=480 PORTWYN_GRAPHICS_TITLE_CONFIG:appid=480:variable=PROTON_CPU_TOPOLOGY:source=managed
2026-12-23T10:05:02Z appid=480 PORTWYN_GRAPHICS_TITLE_CONFIG:appid=480:variable=VKD3D_CONFIG:source=user-environment
not a notice
2026-12-23T10:09:00Z appid=480 PORTWYN_GRAPHICS_USER_TUNING:variable=DXVK_FILTER
";
        let guest_tuning = |log: &str, title: &TitleKey, started| {
            let mut settings = Vec::new();
            add_guest_tuning(&mut settings, log, title, started);
            settings
        };
        let started = portwyn_core::shader_package::utc_seconds("2026-12-23T10:05:20Z").unwrap();
        let title = TitleKey::steam(480).unwrap();
        assert_eq!(
            lines(&guest_tuning(log, &title, started)),
            "Launch option: PROTON_USE_WINED3D · Not used\nLaunch option: DXMT_CONFIG · Not used\nLaunch option: VKD3D_CONFIG · This app\ngraphics.json: PROTON_CPU_TOPOLOGY · This app"
        );
        assert_eq!(
            lines(&guest_tuning(log, &title, started + 240)),
            "Launch option: DXVK_FILTER · This app"
        );
        assert!(guest_tuning(log, &title, started + 3_600).is_empty());
        assert!(guest_tuning("", &title, started).is_empty());
    }

    #[test]
    fn a_setting_a_launch_option_replaced_was_not_used() {
        let row = |id: &str, name: &str, value: &str| LaunchSetting {
            id: id.into(),
            name: name.into(),
            value: value.into(),
            source: Source::ThisApp,
            ran_with: None,
            why: None,
        };
        let mut settings = vec![
            row("reported-gpu", "Reported GPU", "AMD"),
            row("d3d12-shader-model-66", "Shader model", "6.6"),
            row("d3d12-claimed-feature-level", "Feature level", "12_1"),
            row("frame-rate-limit", "Frame rate", "60 fps"),
        ];
        let log = "\
2026-12-23T10:00:00Z appid=480 PORTWYN_GRAPHICS_COMPATIBILITY:option=reported-gpu:value=player
2026-12-23T10:05:00Z appid=480 PORTWYN_GRAPHICS_USER_TUNING:variable=PROTON_LOG
2026-12-23T10:05:00Z appid=480 PORTWYN_GRAPHICS_USER_TUNING:variable=VKD3D_SHADER_MODEL
2026-12-23T10:05:01Z appid=480 PORTWYN_GRAPHICS_COMPATIBILITY:option=reported-gpu:value=1002:73bf
2026-12-23T10:05:01Z appid=480 PORTWYN_GRAPHICS_COMPATIBILITY:option=d3d12-shader-model:value=player
2026-12-23T10:05:01Z appid=7 PORTWYN_GRAPHICS_COMPATIBILITY:option=d3d12-claimed-feature-level:value=player
2026-12-23T10:05:01Z appid=480 PORTWYN_GRAPHICS_COMPATIBILITY:option=frame-rate-limit:value=player:source=STRANGLE_FPS
";
        let started = portwyn_core::shader_package::utc_seconds("2026-12-23T10:05:20Z").unwrap();
        add_guest_tuning(&mut settings, log, &TitleKey::steam(480).unwrap(), started);
        assert_eq!(
            lines(&settings),
            "Shader model: 6.6 · Not used · Launch options changed this setting.\n\
             Frame rate: 60 fps · Not used · Launch options changed this setting.\n\
             Reported GPU: AMD · This app\n\
             Feature level: 12_1 · This app\n\
             Launch option: PROTON_LOG · This app\n\
             Launch option: VKD3D_SHADER_MODEL · This app"
        );
    }

    #[test]
    fn a_choice_that_was_not_used_comes_first() {
        let setting = |name: &str, source, ran_with: Option<&str>| LaunchSetting {
            id: name.to_lowercase(),
            name: name.into(),
            value: "On".into(),
            source,
            ran_with: ran_with.map(str::to_owned),
            why: None,
        };
        assert_eq!(
            lines(&[
                setting("Upscaling", Source::ThisApp, None),
                setting("Effects", Source::Recommended, Some("Off")),
            ]),
            "Effects: On · Not used. The app started with Off.\nUpscaling: On · This app"
        );
    }

    #[test]
    fn a_switched_graphics_option_says_why() {
        let line = |why| {
            lines(&[LaunchSetting {
                id: "api-d3d11".into(),
                name: "Direct3D 11".into(),
                value: "DXMT".into(),
                source: Source::ThisApp,
                ran_with: Some("DXVK".into()),
                why: Some(why),
            }])
        };
        assert_eq!(
            line(Why::Worked),
            "Direct3D 11: DXMT · Not used. The app started with DXVK, which worked after DXMT failed."
        );
        assert_eq!(
            line(Why::NoAnswer),
            "Direct3D 11: DXMT · Not used. You didn’t answer the question, so the app started with DXVK."
        );
        assert_eq!(
            line(Why::Chosen),
            "Direct3D 11: DXMT · Not used. You chose DXVK when the app started."
        );
    }
}
