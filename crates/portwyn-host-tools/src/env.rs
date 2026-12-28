//! One environment contract for every host helper the app starts.
//!
//! A helper (curl, tar, zstd, e2fsck, debugfs, e2image, cp, ssh-keygen, the
//! VMM) gets a cleared environment, a fixed system `PATH` and only the
//! variables named here. Nothing else the app inherited from Finder, a
//! developer shell or a test harness reaches it: no `DYLD_*` loader overrides,
//! no `BASH_ENV`/`ENV` shell start-up files, no `CURL_HOME`/proxy or Vulkan
//! loader overrides, no stray Portwyn diagnostics such as compile dumps. A
//! variable a helper needs is set explicitly by its call site or launch plan.
//!
//! Build each helper with [`command`], [`parser_command`] or [`vmm_command`]
//! instead of `std::process::Command::new`. These only clear and set
//! variables, so `std` keeps using `posix_spawn`; never add a `pre_exec` hook
//! here (see `machine_storage::preserve_metadata`).

use std::{
    ffi::{OsStr, OsString},
    process::Command,
};

/// The only search path a helper gets. Callers that need the app's own tool
/// directory first (bundled `zstd` for bsdtar) prepend it explicitly.
pub const SYSTEM_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

/// Session identity, private temporary directory and text encoding. These
/// name the player's own home and temporary directory, never code to load.
/// `__CF_USER_TEXT_ENCODING` and the locale keep `pbcopy` and Foundation
/// tools encoding non-ASCII text correctly.
pub const INHERITED: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "__CF_USER_TEXT_ENCODING",
];

/// Diagnostic switches the VMM (and the renderer worker it starts, which
/// inherits its environment) reads. Only a developer build passes them, and
/// only when they are on (see [`developer_switch`]). Each only enables logging
/// or an offscreen window; none names a path, library, dump directory or a
/// behavior change that would invalidate a comparison. Those
/// (`PORTWYN_VIRGL_LIB_DIR`, `PORTWYN_KK_MSC_DUMP_DIR`, `DYLD_LIBRARY_PATH`,
/// `VK_DRIVER_FILES`, `PORTWYN_PRESENTATION_DIAGNOSTIC_UNSYNC`, ...) reach the
/// VMM only through its explicit launch plan. `DYLD_PRINT_LIBRARIES` prints
/// the loaded libraries and loads nothing.
pub const DEVELOPER_DIAGNOSTICS: &[&str] = &[
    "DYLD_PRINT_LIBRARIES",
    "RUST_BACKTRACE",
    "PORTWYN_AUDIO_TRACE",
    "PORTWYN_BACKGROUND_WINDOW",
    "PORTWYN_FENCE_TRACE",
    "PORTWYN_GPU_FLUSH_GAPS",
    "PORTWYN_GPU_FLUSH_INTERVALS",
    "PORTWYN_GRAPHICS_TRACE",
    "PORTWYN_KK_CACHE_LOG",
    "PORTWYN_KK_CACHE_TIMING",
    "PORTWYN_KK_MEMORY_TRACE",
    "PORTWYN_KK_MSC_WORKER_PROFILE",
    "PORTWYN_INPUT_TRACE",
    "PORTWYN_PRESENTATION_TRACE",
    "PORTWYN_PROFILE",
    "PORTWYN_STATS_OVERLAY",
    "PORTWYN_VIRGL_TRACE",
];

/// `PORTWYN_PRESENTATION_TRACE` in the app; always off in player builds.
#[must_use]
pub fn presentation_trace() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| developer_switch("PORTWYN_PRESENTATION_TRACE"))
}

/// A developer-only switch: on for any value except `0` or empty.
#[must_use]
pub fn developer_switch(name: &str) -> bool {
    developer_var(name).is_some_and(|value| !value.is_empty() && value != "0")
}

/// The environment a helper starts with, from the app's own `inherited`
/// variables: [`INHERITED`], any `extra` names, and [`SYSTEM_PATH`].
#[must_use]
pub fn allowed_environment(
    inherited: impl IntoIterator<Item = (OsString, OsString)>,
    extra: &[&str],
) -> Vec<(OsString, OsString)> {
    let mut allowed: Vec<_> = inherited
        .into_iter()
        .filter(|(key, _)| {
            key.to_str()
                .is_some_and(|key| INHERITED.contains(&key) || extra.contains(&key))
        })
        .collect();
    allowed.push(("PATH".into(), SYSTEM_PATH.into()));
    allowed
}

fn with_environment(program: impl AsRef<OsStr>, extra: &[&str]) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .envs(allowed_environment(std::env::vars_os(), extra));
    command
}

/// A helper command with the allowlisted environment.
#[must_use]
pub fn command(program: impl AsRef<OsStr>) -> Command {
    with_environment(program, &[])
}

/// A helper whose diagnostics Portwyn parses (e2fsck, debugfs, e2image): the
/// allowlisted environment with the C locale, so messages are untranslated.
#[must_use]
pub fn parser_command(program: impl AsRef<OsStr>) -> Command {
    let mut command = command(program);
    command.env("LC_ALL", "C").env("LANG", "C");
    command
}

/// Fault injection for problem-report tests: a renderer device loss on
/// request, a lower Metal heap limit and MSC compile-worker faults. They
/// reach the VMM only when a developer build starts with
/// `PORTWYN_DEVELOPER_FAULT_INJECTION=1`.
pub const DEVELOPER_FAULTS: &[&str] = &[
    "PORTWYN_RENDERER_DEVICE_LOSS_DIR",
    "PORTWYN_KK_TEST_HEAP_LIMIT_MIB",
    "PORTWYN_KK_TEST_WORKING_SET_MIB",
    "PORTWYN_KK_MSC_WORKER_TEST_FAULT",
    "PORTWYN_KK_MSC_WORKER_TEST_TIMEOUT_MS",
];
pub const DEVELOPER_FAULT_SWITCH: &str = "PORTWYN_DEVELOPER_FAULT_INJECTION";

/// Read a developer-only override. Player builds log the name once, without
/// recording its value.
#[must_use]
pub fn developer_var(name: &str) -> Option<OsString> {
    let value = std::env::var_os(name)?;
    #[cfg(feature = "developer-tools")]
    return Some(value);
    #[cfg(not(feature = "developer-tools"))]
    {
        use std::{collections::BTreeSet, sync::Mutex};
        static WARNED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
        drop(value);
        if WARNED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.to_owned())
        {
            eprintln!("Ignoring {name}: this build has no developer tools");
        }
        None
    }
}

/// The VMM, or a developer probe of it: the allowlisted environment plus
/// (in developer builds) the [`DEVELOPER_DIAGNOSTICS`] that are on and
/// [`DEVELOPER_FAULTS`] behind their switch. Its launch plan adds everything
/// else it needs.
#[must_use]
pub fn vmm_command(program: impl AsRef<OsStr>) -> Command {
    let faults: &[&str] =
        if developer_var(DEVELOPER_FAULT_SWITCH).as_deref() == Some(OsStr::new("1")) {
            DEVELOPER_FAULTS
        } else {
            &[]
        };
    let names: Vec<&str> = DEVELOPER_DIAGNOSTICS
        .iter()
        .copied()
        .filter(|name| developer_switch(name))
        .chain(faults.iter().copied())
        .collect();
    with_environment(program, &names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn pairs(values: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        values
            .iter()
            .map(|(key, value)| ((*key).into(), (*value).into()))
            .collect()
    }

    const HOSTILE: &[(&str, &str)] = &[
        ("HOME", "/Users/portwyn"),
        ("TMPDIR", "/var/folders/xy/T/"),
        ("PATH", "/opt/homebrew/bin:/usr/bin"),
        ("DYLD_INSERT_LIBRARIES", "/tmp/inject.dylib"),
        ("DYLD_LIBRARY_PATH", "/opt/homebrew/lib"),
        ("DYLD_PRINT_LIBRARIES", "1"),
        ("BASH_ENV", "/tmp/startup.sh"),
        ("ENV", "/tmp/startup.sh"),
        ("CURL_HOME", "/tmp/curlrc"),
        ("https_proxy", "http://proxy.invalid"),
        (
            "VK_ICD_FILENAMES",
            "/opt/homebrew/etc/vulkan/icd.d/MoltenVK_icd.json",
        ),
        ("VK_INSTANCE_LAYERS", "VK_LAYER_capture"),
        ("PORTWYN_KK_MSC_DUMP_DIR", "/tmp/dumps"),
        ("PORTWYN_VIRGL_LIB_DIR", "/tmp/virgl"),
        ("PORTWYN_GRAPHICS_TRACE", "1"),
        ("PYTHONPATH", "/tmp/py"),
    ];

    #[test]
    fn helpers_keep_only_session_identity_and_a_fixed_path() {
        let allowed: BTreeMap<_, _> = allowed_environment(pairs(HOSTILE), &[])
            .into_iter()
            .collect();
        let expected: BTreeMap<OsString, OsString> = pairs(&[
            ("HOME", "/Users/portwyn"),
            ("TMPDIR", "/var/folders/xy/T/"),
            ("PATH", SYSTEM_PATH),
        ])
        .into_iter()
        .collect();
        assert_eq!(allowed, expected);
    }

    #[test]
    fn fault_injection_requires_a_developer_build() {
        const CHILD: &str = "PORTWYN_FAULT_GATE_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            for _ in 0..2 {
                let command = vmm_command("/usr/bin/env");
                for name in DEVELOPER_FAULTS {
                    assert_eq!(
                        command.get_envs().any(|(key, _)| key == *name),
                        cfg!(feature = "developer-tools")
                    );
                }
            }
            return;
        }
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "env::tests::fault_injection_requires_a_developer_build",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env(DEVELOPER_FAULT_SWITCH, "1")
            .envs(DEVELOPER_FAULTS.iter().map(|name| (*name, "test-value")))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let warning = format!("Ignoring {DEVELOPER_FAULT_SWITCH}:");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            stderr.matches(&warning).count(),
            usize::from(!cfg!(feature = "developer-tools"))
        );
        assert!(!stderr.contains("test-value"));
    }

    #[test]
    fn trace_switches_need_a_developer_build_and_zero_is_off() {
        const CHILD: &str = "PORTWYN_TRACE_GATE_TEST_CHILD";
        if let Some(value) = std::env::var_os(CHILD) {
            let on = cfg!(feature = "developer-tools") && value == "1";
            for _ in 0..2 {
                let command = vmm_command("/usr/bin/env");
                for name in DEVELOPER_DIAGNOSTICS {
                    assert_eq!(
                        command.get_envs().any(|(key, _)| key == *name),
                        on,
                        "{name}"
                    );
                }
            }
            assert_eq!(presentation_trace(), on);
            return;
        }
        for value in ["0", "", "1"] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "env::tests::trace_switches_need_a_developer_build_and_zero_is_off",
                    "--nocapture",
                ])
                .env(CHILD, value)
                .envs(DEVELOPER_DIAGNOSTICS.iter().map(|name| (*name, value)))
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(
                stderr.matches("Ignoring PORTWYN_INPUT_TRACE:").count(),
                usize::from(!cfg!(feature = "developer-tools"))
            );
        }
    }

    #[test]
    fn trace_switches_never_name_paths_or_loader_overrides() {
        let allowed: BTreeMap<_, _> = allowed_environment(pairs(HOSTILE), DEVELOPER_DIAGNOSTICS)
            .into_iter()
            .collect();
        for kept in ["HOME", "PORTWYN_GRAPHICS_TRACE", "DYLD_PRINT_LIBRARIES"] {
            assert!(allowed.contains_key(OsStr::new(kept)), "{kept}");
        }
        for dropped in [
            "DYLD_INSERT_LIBRARIES",
            "DYLD_LIBRARY_PATH",
            "PORTWYN_KK_MSC_DUMP_DIR",
            "PORTWYN_VIRGL_LIB_DIR",
            "VK_ICD_FILENAMES",
            "BASH_ENV",
            "CURL_HOME",
        ] {
            assert!(!allowed.contains_key(OsStr::new(dropped)), "{dropped}");
        }
        assert_eq!(allowed[OsStr::new("PATH")], OsStr::new(SYSTEM_PATH));
        // Nothing that names a file to load or write passes as a diagnostic.
        for name in DEVELOPER_DIAGNOSTICS {
            assert!(
                !name.ends_with("_DIR") && !name.ends_with("_PATH") && !name.ends_with("_FILE"),
                "{name}"
            );
        }
    }

    /// The test process inherits `CARGO_*` and the developer's own variables;
    /// a helper must see none of them.
    #[test]
    fn a_spawned_helper_sees_only_the_allowlisted_environment() {
        for mut helper in [command("/usr/bin/env"), parser_command("/usr/bin/env")] {
            let output = helper.output().unwrap();
            assert!(output.status.success());
            let text = String::from_utf8(output.stdout).unwrap();
            let mut path = None;
            for line in text.lines() {
                let (key, value) = line.split_once('=').unwrap();
                if key == "PATH" {
                    path = Some(value.to_owned());
                }
                assert!(
                    key == "PATH" || INHERITED.contains(&key),
                    "helper inherited {key}"
                );
            }
            assert_eq!(path.as_deref(), Some(SYSTEM_PATH));
        }
        let parser = parser_command("/usr/bin/env").output().unwrap();
        let text = String::from_utf8(parser.stdout).unwrap();
        assert!(text.lines().any(|line| line == "LC_ALL=C"));
    }
}
