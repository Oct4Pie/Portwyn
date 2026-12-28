//! Allowlisted facts only: classes, model-wide hardware and app settings; nothing unique to one Mac.
use serde::{Deserialize, Serialize};
use std::{process::Command, sync::OnceLock};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacClass {
    pub chip: Chip,
    pub memory_gb: MemoryClass,
    pub macos_major: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Chip {
    M1,
    #[serde(rename = "M1 Pro")]
    M1Pro,
    #[serde(rename = "M1 Max")]
    M1Max,
    #[serde(rename = "M1 Ultra")]
    M1Ultra,
    M2,
    #[serde(rename = "M2 Pro")]
    M2Pro,
    #[serde(rename = "M2 Max")]
    M2Max,
    #[serde(rename = "M2 Ultra")]
    M2Ultra,
    M3,
    #[serde(rename = "M3 Pro")]
    M3Pro,
    #[serde(rename = "M3 Max")]
    M3Max,
    #[serde(rename = "M3 Ultra")]
    M3Ultra,
    M4,
    #[serde(rename = "M4 Pro")]
    M4Pro,
    #[serde(rename = "M4 Max")]
    M4Max,
    #[serde(rename = "M4 Ultra")]
    M4Ultra,
    M5,
    #[serde(rename = "M5 Pro")]
    M5Pro,
    #[serde(rename = "M5 Max")]
    M5Max,
    #[serde(rename = "M5 Ultra")]
    M5Ultra,
    #[serde(rename = "other")]
    Other,
}
impl Chip {
    #[must_use]
    pub fn classify(brand: &str) -> Self {
        let name = brand.trim().strip_prefix("Apple ").unwrap_or(brand.trim());
        serde_json::from_value(serde_json::Value::String(name.to_owned())).unwrap_or(Self::Other)
    }
}
const MEMORY: [u16; 10] = [8, 16, 18, 24, 32, 36, 48, 64, 96, 128];
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct MemoryClass(u16);
impl TryFrom<u16> for MemoryClass {
    type Error = &'static str;
    fn try_from(value: u16) -> Result<Self, Self::Error> {
        if MEMORY.contains(&value) {
            Ok(Self(value))
        } else {
            Err("unknown memory class")
        }
    }
}
impl From<MemoryClass> for u16 {
    fn from(value: MemoryClass) -> Self {
        value.0
    }
}
impl MemoryClass {
    #[must_use]
    pub fn classify(bytes: u64) -> Self {
        let gb = bytes / (1024 * 1024 * 1024);
        Self(
            MEMORY
                .into_iter()
                .rev()
                .find(|v| u64::from(*v) <= gb)
                .unwrap_or(8),
        )
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionHealth {
    pub vm_start_ms: Option<u64>,
    pub portwyn_failed: Option<bool>,
    pub vm_failed: Option<bool>,
    pub force_stopped: Option<bool>,
    pub memory_pressure_events: Option<u32>,
    pub out_of_memory_events: Option<u32>,
    pub shader_wait_us: Option<u64>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResolutionClass {
    UpTo1080p,
    P1440,
    K4OrMore,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RefreshClass {
    UpTo60,
    UpTo120,
    Over120,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WindowClass {
    Fullscreen,
    Windowed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PowerClass {
    Battery,
    PluggedIn,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Conditions {
    pub resolution: Option<ResolutionClass>,
    pub refresh: Option<RefreshClass>,
    pub window: Option<WindowClass>,
    pub power: Option<PowerClass>,
    pub low_power_mode: Option<bool>,
    pub thermal_pressure: Option<bool>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingChanges {
    pub graphics: u32,
    pub compilation: u32,
    pub display: u32,
}

/// Model-wide hardware: every Mac of one model reports the same values.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hardware {
    /// `hw.model`, such as `Mac17,7`.
    pub model_identifier: Option<String>,
    pub performance_cores: Option<u8>,
    pub efficiency_cores: Option<u8>,
    pub gpu_cores: Option<u16>,
}

/// `Mac17,7`: letters, then two numbers. Anything else stays on the Mac.
#[must_use]
pub fn valid_model_identifier(model: &str) -> bool {
    let Some((head, minor)) = model.split_once(',') else {
        return false;
    };
    let letters = head.bytes().take_while(u8::is_ascii_alphabetic).count();
    let major = &head[letters..];
    (2..=16).contains(&letters)
        && (1..=3).contains(&major.len())
        && major.bytes().all(|b| b.is_ascii_digit())
        && (1..=3).contains(&minor.len())
        && minor.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FrameRateLimit {
    Display,
    Unlimited,
    #[serde(rename = "fps-30")]
    Fps30,
    #[serde(rename = "fps-40")]
    Fps40,
    #[serde(rename = "fps-60")]
    Fps60,
}

impl FrameRateLimit {
    fn settings_version(self) -> Option<u8> {
        match self {
            Self::Display | Self::Unlimited => None,
            Self::Fps30 | Self::Fps40 | Self::Fps60 => Some(2),
        }
    }
}

/// App settings that change how a game runs, as the app last applied them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSettings {
    /// Version the settings independently of Steam and store title identities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u8>,
    pub frame_rate_limit: Option<FrameRateLimit>,
    pub background_throttle: Option<bool>,
    pub hardware_tso: Option<bool>,
}

/// The frame rate limit is Settings' global choice (`title_routes` applies it);
/// background throttling and hardware TSO are on unless a developer switch turns them off.
#[must_use]
pub fn session_settings(app: &portwyn_core::AppPreferences) -> SessionSettings {
    let frame_rate_limit = match app.graphics.option_values.get("frame-rate-limit") {
        Some(portwyn_core::GraphicsOptionValue::Choice(choice)) => match choice.as_str() {
            "display" => Some(FrameRateLimit::Display),
            "unlimited" => Some(FrameRateLimit::Unlimited),
            "fps-30" => Some(FrameRateLimit::Fps30),
            "fps-40" => Some(FrameRateLimit::Fps40),
            "auto" | "fps-60" => Some(FrameRateLimit::Fps60),
            _ => None,
        },
        _ => Some(FrameRateLimit::Fps60),
    };
    SessionSettings {
        schema_version: frame_rate_limit.and_then(FrameRateLimit::settings_version),
        frame_rate_limit,
        background_throttle: Some(crate::background_pacing::hidden_rate().is_some()),
        hardware_tso: Some(
            portwyn_host_tools::env::developer_var("PORTWYN_DEBUG_DISABLE_TSO")
                .is_none_or(|v| v != "1"),
        ),
    }
}

pub(crate) fn sysctl(name: &str) -> Option<String> {
    let result = Command::new("/usr/sbin/sysctl")
        .args(["-n", name])
        .output()
        .ok()?;
    result
        .status
        .success()
        .then(|| String::from_utf8_lossy(&result.stdout).trim().to_owned())
}
#[must_use]
pub fn mac_class() -> Option<MacClass> {
    static CLASS: OnceLock<Option<MacClass>> = OnceLock::new();
    CLASS
        .get_or_init(|| {
            let chip = Chip::classify(&sysctl("machdep.cpu.brand_string")?);
            let memory_gb = MemoryClass::classify(sysctl("hw.memsize")?.parse().ok()?);
            let major = sysctl("kern.osproductversion")?
                .split('.')
                .next()?
                .parse()
                .ok()?;
            Some(MacClass {
                chip,
                memory_gb,
                macos_major: major,
            })
        })
        .clone()
}

#[must_use]
pub fn hardware() -> Option<Hardware> {
    static HARDWARE: OnceLock<Option<Hardware>> = OnceLock::new();
    HARDWARE
        .get_or_init(|| {
            let cores = |level| {
                sysctl(&format!("hw.perflevel{level}.physicalcpu"))?
                    .parse()
                    .ok()
            };
            let hardware = Hardware {
                model_identifier: sysctl("hw.model").filter(|m| valid_model_identifier(m)),
                performance_cores: cores(0),
                efficiency_cores: cores(1),
                gpu_cores: crate::telemetry_gpu::gpu_cores(),
            };
            (hardware != Hardware::default()).then_some(hardware)
        })
        .clone()
}

#[must_use]
pub fn conditions() -> Conditions {
    let mut result = Conditions::default();
    if let Ok(output) = Command::new("/usr/bin/pmset").args(["-g", "batt"]).output()
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        result.power = if text.contains("AC Power") {
            Some(PowerClass::PluggedIn)
        } else if text.contains("Battery Power") {
            Some(PowerClass::Battery)
        } else {
            None
        };
    }
    #[cfg(target_os = "macos")]
    {
        let info = objc2_foundation::NSProcessInfo::processInfo();
        result.low_power_mode = Some(info.isLowPowerModeEnabled());
        result.thermal_pressure =
            Some(info.thermalState() != objc2_foundation::NSProcessInfoThermalState::Nominal);
    }
    result
}

/// Read the coarse kernel pressure level directly, without spawning a sampler.
/// Unsupported kernels remain unknown; exact memory counters never leave here.
pub(crate) fn memory_pressure() -> Option<bool> {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::{c_char, c_int, c_void};
        unsafe extern "C" {
            fn sysctlbyname(
                name: *const c_char,
                old: *mut c_void,
                len: *mut usize,
                new: *mut c_void,
                newlen: usize,
            ) -> c_int;
        }
        let mut value = 0u32;
        let mut size = std::mem::size_of::<u32>();
        // SAFETY: a fixed kernel key, correctly sized writable scalar, no writes.
        let result = unsafe {
            sysctlbyname(
                c"kern.memorystatus_vm_pressure_level".as_ptr(),
                std::ptr::from_mut(&mut value).cast(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if result == 0 && size == 4 {
            return Some(value > 1);
        }
    }
    None
}

#[allow(clippy::unnecessary_wraps)] // Non-macOS hosts must report unknown, never a false measurement.
pub(crate) fn thermal_state() -> Option<crate::telemetry::ThermalState> {
    #[cfg(target_os = "macos")]
    {
        use crate::telemetry::ThermalState;
        use objc2_foundation::NSProcessInfoThermalState as State;
        match objc2_foundation::NSProcessInfo::processInfo().thermalState() {
            State::Nominal => Some(ThermalState::Nominal),
            State::Fair => Some(ThermalState::Fair),
            State::Serious => Some(ThermalState::Serious),
            State::Critical => Some(ThermalState::Critical),
            _ => None,
        }
    }
    #[cfg(not(target_os = "macos"))]
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hardware_is_coarse_and_unknown_chips_never_escape() {
        assert_eq!(Chip::classify("Apple M5 Max"), Chip::M5Max);
        assert_eq!(Chip::classify("Apple Unreleased Serial ABC"), Chip::Other);
        assert_eq!(
            u16::from(MemoryClass::classify(31 * 1024 * 1024 * 1024)),
            24
        );
        assert_eq!(
            u16::from(MemoryClass::classify(512 * 1024 * 1024 * 1024)),
            128
        );
        assert!(serde_json::from_str::<MemoryClass>("31").is_err());
        assert!(serde_json::from_str::<Chip>("\"Apple M5 Max serial\"").is_err());
        assert!(serde_json::from_str::<Conditions>("{\"serial\":\"x\"}").is_err());
    }
    #[test]
    fn hardware_and_settings_serialize_as_the_service_expects() {
        for model in ["Mac17,7", "MacBookPro18,3", "iMac21,1"] {
            assert!(valid_model_identifier(model), "{model}");
        }
        for model in [
            "",
            "Mac17",
            "Mac17,7 C02XYZ",
            "M,1",
            "Mac1234,1",
            "Mac17,7,1",
            "17,7",
        ] {
            assert!(!valid_model_identifier(model), "{model}");
        }
        let hardware = Hardware {
            model_identifier: Some("Mac17,7".into()),
            performance_cores: Some(6),
            efficiency_cores: Some(12),
            gpu_cores: Some(40),
        };
        assert_eq!(
            serde_json::to_value(&hardware).unwrap(),
            serde_json::json!({"model_identifier":"Mac17,7","performance_cores":6,"efficiency_cores":12,"gpu_cores":40})
        );
        let settings = SessionSettings {
            schema_version: None,
            frame_rate_limit: Some(FrameRateLimit::Unlimited),
            background_throttle: Some(true),
            hardware_tso: Some(false),
        };
        assert_eq!(
            serde_json::to_value(&settings).unwrap(),
            serde_json::json!({"frame_rate_limit":"unlimited","background_throttle":true,"hardware_tso":false})
        );
        let mut app = portwyn_core::AppPreferences::default();
        assert_eq!(
            session_settings(&app).frame_rate_limit,
            Some(FrameRateLimit::Fps60)
        );
        app.graphics.option_values.insert(
            "frame-rate-limit".into(),
            portwyn_core::GraphicsOptionValue::Choice("unlimited".into()),
        );
        assert_eq!(
            session_settings(&app).frame_rate_limit,
            Some(FrameRateLimit::Unlimited)
        );
        assert!(serde_json::from_str::<Hardware>("{\"serial\":\"x\"}").is_err());
        for fps in [30, 40, 60] {
            app.graphics.option_values.insert(
                "frame-rate-limit".into(),
                portwyn_core::GraphicsOptionValue::Choice(format!("fps-{fps}")),
            );
            let value = serde_json::to_value(session_settings(&app)).unwrap();
            assert_eq!(value["schema_version"], 2);
            assert_eq!(value["frame_rate_limit"], format!("fps-{fps}"));
        }
        assert!(serde_json::from_str::<SessionSettings>("{\"frame_rate_limit\":\"30\"}").is_err());
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            let detected = super::hardware().expect("Apple silicon reports its hardware");
            assert!(
                detected
                    .model_identifier
                    .as_deref()
                    .is_some_and(valid_model_identifier)
            );
            assert!(detected.performance_cores.is_some_and(|n| n > 0));
        }
    }
}
