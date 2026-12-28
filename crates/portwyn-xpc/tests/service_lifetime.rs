//! macOS may end an idle XPC service at any time. These tests run the real
//! service in a signed app bundle and check when it counts as idle.
#![cfg(target_os = "macos")]

use portwyn_xpc::{PresentationClient, PresentationSurface};
use std::{
    ffi::{c_char, c_void},
    fs,
    os::unix::process::ExitStatusExt,
    path::Path,
    process::Command,
    thread::sleep,
    time::{Duration, Instant},
};

const APP: &str = "PORTWYN_TEST_SERVICE_APP";
const DIRTY: u32 = 4;
const SUPPORTS_IDLE_EXIT: u32 = 2;
const SIGKILL: i32 = 9;
/// The service answered with a refusal; other values mean it didn't.
const BAD_REPLY: i32 = 1;

unsafe extern "C" {
    fn proc_get_dirty(pid: i32, flags: *mut u32) -> i32;
    fn proc_terminate(pid: i32, signal: *mut i32) -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
    fn portwyn_xpc_create_bgra_surface(width: u32, height: u32) -> *mut c_void;
    fn portwyn_xpc_release_surface(surface: *mut c_void);
    fn portwyn_xpc_presentation_connect(service: *const c_char) -> *mut c_void;
    fn portwyn_xpc_presentation_disconnect(client: *mut c_void);
    fn portwyn_xpc_presentation_register(
        client: *mut c_void,
        session: *const c_char,
        width: u32,
        height: u32,
        surfaces: *const *mut c_void,
        count: usize,
    ) -> i32;
}

/// A pool whose last surface has another size. The Rust client refuses it
/// before the service sees it, so send it with the C one.
fn refused_registration() {
    unsafe {
        let client = portwyn_xpc_presentation_connect(c"app.portwyn.vm.vmm-service".as_ptr());
        assert!(!client.is_null());
        let surfaces = [64, 64, 32].map(|size| portwyn_xpc_create_bgra_surface(size, size));
        let status = portwyn_xpc_presentation_register(
            client,
            c"bad".as_ptr(),
            64,
            64,
            surfaces.as_ptr(),
            surfaces.len(),
        );
        assert_eq!(status, BAD_REPLY);
        for surface in surfaces {
            portwyn_xpc_release_surface(surface);
        }
        portwyn_xpc_presentation_disconnect(client);
    }
}

fn within(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() > limit {
            return false;
        }
        sleep(Duration::from_millis(20));
    }
    true
}

fn alive(pid: i32) -> bool {
    unsafe { kill(pid, 0) == 0 }
}

fn dirty(pid: i32) -> bool {
    let mut flags = 0;
    assert_eq!(unsafe { proc_get_dirty(pid, &raw mut flags) }, 0);
    assert_ne!(flags & SUPPORTS_IDLE_EXIT, 0, "macOS doesn't manage it");
    flags & DIRTY != 0
}

/// A message keeps the service in use for a moment, so look twice.
fn in_use(pid: i32) -> bool {
    !within(Duration::from_millis(500), || !dirty(pid))
}

fn idle(pid: i32) -> bool {
    within(Duration::from_secs(5), || !dirty(pid))
}

fn works(client: &PresentationClient, session: &str) -> bool {
    client.send_resize(session, 64, 64).is_ok()
}

/// Runs as the app. Writes the service's process ID for the test.
fn app(report: &Path) {
    let connect = || PresentationClient::connect().unwrap();
    let service = |client: &PresentationClient| i32::try_from(client.peer_pid()).unwrap();
    let good = [(); 3].map(|()| PresentationSurface::new_bgra(64, 64).unwrap());

    let first = connect();
    let pid = service(&first);
    assert!(pid > 0);
    assert!(idle(pid), "no session yet");

    first.register_session("one", &good).unwrap();
    assert!(in_use(pid), "registered");
    first.register_session("two", &good).unwrap();
    assert!(in_use(pid), "registered twice");
    assert!(works(&first, "two") && !works(&first, "one"));
    refused_registration();
    assert!(in_use(pid) && works(&first, "two"), "refused halfway");

    first.unregister_session("two").unwrap();
    assert!(idle(pid), "unregistered");
    assert!(first.unregister_session("two").is_err());
    refused_registration();
    assert!(idle(pid), "refused without a session");

    first.register_session("three", &good).unwrap();
    drop(first);
    assert!(idle(pid), "connection lost");

    let old = connect();
    old.register_session("four", &good).unwrap();
    let new = connect();
    new.register_session("five", &good).unwrap();
    drop(old);
    assert!(in_use(pid), "the connection of an older session ended");
    assert!(works(&new, "five"));

    // What macOS does to end a service.
    let mut signal = 0;
    assert_eq!(unsafe { proc_terminate(pid, &raw mut signal) }, 0);
    assert_ne!(signal, SIGKILL);
    sleep(Duration::from_millis(500));
    assert_eq!(service(&new), pid);
    assert!(works(&new, "five"), "the session survived");
    new.unregister_session("five").unwrap();
    assert!(
        within(Duration::from_secs(5), || !alive(pid)),
        "the service stayed after its last session"
    );

    // launchd waits up to 10 s before it starts a service again that ended
    // soon after its start.
    let last = connect();
    let mut pid = 0;
    assert!(within(Duration::from_secs(20), || {
        pid = service(&last);
        pid > 0
    }));
    last.register_session("six", &good).unwrap();
    assert!(in_use(pid));
    fs::write(report, pid.to_string()).unwrap();
    // Home is killed. Nothing is unregistered.
    unsafe { kill(i32::try_from(std::process::id()).unwrap(), SIGKILL) };
}

fn sign(path: &Path, identifier: &str) {
    let output = Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-", "--identifier", identifier])
        .arg(path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn the_service_is_in_use_exactly_while_a_session_is_registered() {
    if let Some(report) = std::env::var_os(APP) {
        return app(Path::new(&report));
    }
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("service-lifetime");
    let _ = fs::remove_dir_all(&root);
    let app = root.join("Portwyn.app");
    let service = app.join("Contents/XPCServices/PortwynVMMService.xpc");
    let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/macos");
    for (bundle, plist, source, name) in [
        (
            &service,
            "PortwynVMMService-Info.plist",
            Path::new(env!("CARGO_BIN_EXE_portwyn-vmm-service")),
            "portwyn-vmm-service",
        ),
        (
            &app,
            "Portwyn-Info.plist",
            &std::env::current_exe().unwrap(),
            "Portwyn",
        ),
    ] {
        fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        fs::copy(config.join(plist), bundle.join("Contents/Info.plist")).unwrap();
        fs::copy(source, bundle.join("Contents/MacOS").join(name)).unwrap();
    }
    sign(&service, "app.portwyn.vm.vmm-service");
    sign(&app, "app.portwyn.vm");
    let report = root.join("service-pid");
    let output = Command::new(app.join("Contents/MacOS/Portwyn"))
        .args([
            "--exact",
            "the_service_is_in_use_exactly_while_a_session_is_registered",
            "--nocapture",
        ])
        .env(APP, &report)
        .output()
        .unwrap();
    assert_eq!(output.status.signal(), Some(SIGKILL), "{output:?}");
    let pid: i32 = fs::read_to_string(&report).unwrap().parse().unwrap();
    assert!(
        within(Duration::from_secs(10), || !alive(pid)),
        "the service outlived the app"
    );
    fs::remove_dir_all(&root).unwrap();
}

/// Home ends Linux first when it quits, and an app window tells Home. With
/// these keys macOS could kill either without asking.
#[test]
fn macos_asks_every_app_before_it_ends_it() {
    let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/macos");
    for name in ["Portwyn", "PortwynAppHelper", "PortwynVMMService"] {
        let plist = fs::read_to_string(config.join(format!("{name}-Info.plist"))).unwrap();
        for key in [
            "NSSupportsSuddenTermination",
            "NSSupportsAutomaticTermination",
        ] {
            assert!(!plist.contains(key), "{name}: {key}");
        }
    }
}
