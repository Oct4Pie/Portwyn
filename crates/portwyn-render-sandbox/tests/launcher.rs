//! Drive the real launcher binary. These checks never start a renderer.

use std::{path::Path, process::Command};

const LAUNCHER: &str = env!("CARGO_BIN_EXE_portwyn-render-sandbox");

fn server(directory: &Path) -> std::path::PathBuf {
    let marker = directory.join("server-ran");
    let server = directory.join("virgl_render_server");
    std::fs::write(
        &server,
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    server
}

fn launcher(mode: &str, server: &Path) -> Command {
    let mut command = Command::new(LAUNCHER);
    command
        .env_clear()
        .env("PORTWYN_RENDERER_SANDBOX", mode)
        .env("PORTWYN_RENDERER_SANDBOX_SERVER", server);
    command
}

#[test]
fn print_profile_reports_the_profile_without_running_the_server() {
    let directory = tempfile::tempdir().unwrap();
    let server = server(directory.path());
    let output = launcher("enforce", &server)
        .arg("--print-profile")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let profile = String::from_utf8(output.stdout).unwrap();
    assert!(profile.starts_with("(version 1)\n"));
    assert!(profile.lines().any(|line| line == "(deny default)"));
    assert!(
        profile.contains(
            &std::fs::canonicalize(&server)
                .unwrap()
                .display()
                .to_string()
        )
    );
    assert!(!directory.path().join("server-ran").exists());
}

#[test]
fn off_mode_refuses_to_launch() {
    let directory = tempfile::tempdir().unwrap();
    let server = server(directory.path());
    let output = launcher("off", &server)
        .args(["--socket-fd", "3"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(70));
    assert!(String::from_utf8_lossy(&output.stderr).contains("PORTWYN_RENDERER_SANDBOX:error:"));
    assert!(!directory.path().join("server-ran").exists());
}

/// Without Seatbelt the launcher must fail closed rather than run the server
/// unsandboxed. On macOS this path is the Mac qualification, not a unit test.
#[cfg(not(target_os = "macos"))]
#[test]
fn unsupported_platform_fails_closed() {
    let directory = tempfile::tempdir().unwrap();
    let server = server(directory.path());
    for mode in ["report", "enforce"] {
        let output = launcher(mode, &server)
            .args(["--socket-fd", "3"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(70), "{mode}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("could not apply profile"), "{stderr}");
        assert!(!directory.path().join("server-ran").exists(), "{mode}");
    }
}

/// A worker must not be able to swap a writable folder for a link.
#[cfg(target_os = "macos")]
#[test]
fn writable_folder_stays_in_place() {
    let directory = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(directory.path()).unwrap();
    let server = server(&root);
    let (cache, missing) = (root.join("cache"), root.join("missing"));
    std::fs::create_dir(&cache).unwrap();
    std::fs::create_dir(root.join("other")).unwrap();
    let output = launcher("enforce", &server)
        .env("XDG_CACHE_HOME", &cache)
        .env("MESA_SHADER_CACHE_DIR", &missing)
        .arg("--print-profile")
        .output()
        .unwrap();
    // The shell needs more than a worker may do; the rules for files stay as they are.
    let profile = String::from_utf8(output.stdout).unwrap().replace(
        "(deny default)",
        &format!(
            "(allow default)(deny file-write* (subpath \"{}\"))",
            root.display()
        ),
    );
    let runs = |script: &str| {
        Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/bin/sh", "-c", script])
            .current_dir(&root)
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(!runs("echo x > other/file"));
    assert!(!runs("ln -s \"$PWD/other\" missing"));
    assert!(runs("ln -s \"$PWD/other\" cache/link"));
    assert!(!runs("mv cache/link missing"));
    assert!(!runs("mv cache other-name"));
    assert!(!runs("rm -r cache"));
    assert!(cache.is_dir() && !missing.exists());
    assert!(runs(
        "mkdir missing && echo x > missing/new && mv missing/new missing/old && rm missing/old"
    ));
}
