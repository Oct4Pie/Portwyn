//! The alert for a start that ends before Portwyn has a window.
use objc2_app_kit::{NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::{MainThreadMarker, NSString};
use portwyn_app::start_failure;

/// Checks and tests start Portwyn with arguments or a test bundle; they read
/// the exit code, and an alert would hold them up.
fn opened_by_player() -> bool {
    std::env::args_os().nth(1).is_none()
        && matches!(super::application_support_root_in_bundle(), Ok(None))
}

pub fn show(error: &anyhow::Error) {
    let Some(mtm) = MainThreadMarker::new().filter(|_| opened_by_player()) else {
        return;
    };
    let free = super::application_support_root()
        .ok()
        .and_then(|root| start_failure::free_bytes(&root));
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    let alert = super::alert_ui::alert(mtm);
    alert.setMessageText(&NSString::from_str(start_failure::TITLE));
    alert.setInformativeText(&NSString::from_str(start_failure::text(error, free)));
    for button in ["Quit", "Get Help"] {
        alert.addButtonWithTitle(&NSString::from_str(button));
    }
    if alert.runModal() != NSAlertFirstButtonReturn {
        super::AppDelegate::open_troubleshooting();
    }
}
