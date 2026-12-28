//! Portwyn → **Show Portwyn Data in Finder** and **Remove Portwyn Data…**. Data is
//! removed while Portwyn quits, after Linux has shut down.
use super::{AppDelegate, DefinedClass, NSString, updates_ui};
use objc2::{
    MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject},
    sel,
};
use objc2_app_kit::{
    NSAlert, NSApplication, NSButton, NSControlStateValueOn, NSFont, NSTextField, NSView,
    NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSNotificationCenter, NSPoint, NSRect, NSSize, NSURL, NSUserDefaults,
};
use portwyn_app::data_removal::{self, Layout, Part};
use std::{cell::RefCell, path::PathBuf};

/// Where a removal that left something is kept for the next start. In the
/// Mac's defaults, because the data folder itself can be gone.
const LEFT_KEY: &str = "PortwynDataNotRemoved";

struct Pending {
    layout: Layout,
    parts: Vec<Part>,
}

thread_local! {
    /// The parts to remove at this quit, and at no later one.
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
    static OBSERVER: RefCell<Option<(Retained<AppDelegate>, Retained<RemovalObserver>)>> =
        const { RefCell::new(None) };
}

/// The quit ended without quitting. True if it would have removed data.
pub(super) fn cancel_removal() -> bool {
    PENDING.with_borrow_mut(Option::take).is_some()
}

define_class!(
    // SAFETY: a plain NSObject that only receives the will-terminate notice.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct RemovalObserver;

    impl RemovalObserver {
        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _notification: &AnyObject) {
            remove_pending();
        }
    }
);

fn remove_pending() {
    let Some(pending) = PENDING.with_borrow_mut(Option::take) else {
        return;
    };
    // Never delete under a running Linux; quit waits for it to stop.
    let running = OBSERVER.with_borrow(|observer| {
        observer
            .as_ref()
            .is_none_or(|(delegate, _)| delegate.ivars().controller.borrow().owns_process())
    });
    if running {
        eprintln!("Portwyn kept its data: Linux was still running");
        keep_failure(&pending.parts);
        return;
    }
    let left = pending.layout.remove(&pending.parts);
    if pending.parts.contains(&Part::Settings)
        && let Some(id) = objc2_foundation::NSBundle::mainBundle().bundleIdentifier()
    {
        NSUserDefaults::standardUserDefaults().removePersistentDomainForName(&id);
        if let Some(home) = std::env::var_os("HOME") {
            let saved = PathBuf::from(home)
                .join("Library/Saved Application State")
                .join(format!("{id}.savedState"));
            let _ = std::fs::remove_dir_all(saved);
        }
    }
    keep_failure(&left);
}

fn keep_failure(left: &[Part]) {
    if let Some(note) = data_removal::failure_note(left) {
        // SAFETY: a string is a property list value.
        unsafe {
            NSUserDefaults::standardUserDefaults().setObject_forKey(
                Some(&NSString::from_str(&note)),
                &NSString::from_str(LEFT_KEY),
            );
        }
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

pub(super) fn show_in_finder(path: &std::path::Path) {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_slice(&[&*url]));
}

fn alert(mtm: MainThreadMarker, title: &str, text: &str, buttons: &[&str]) -> Retained<NSAlert> {
    let alert = super::alert_ui::alert(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(text));
    for button in buttons {
        alert.addButtonWithTitle(&NSString::from_str(button));
    }
    alert
}

/// One checkbox per part with its size, and a line saying what it holds.
#[allow(clippy::cast_precision_loss)] // Five rows.
fn choices(
    mtm: MainThreadMarker,
    sizes: &[(Part, u64)],
) -> (Retained<NSView>, Vec<(Part, Retained<NSButton>)>) {
    const ROW: f64 = 46.0;
    let height = ROW * sizes.len() as f64;
    let view = NSView::initWithFrame(
        NSView::alloc(mtm),
        NSRect::new(NSPoint::ZERO, NSSize::new(420.0, height)),
    );
    let mut boxes = Vec::new();
    for (index, (part, bytes)) in sizes.iter().enumerate() {
        let top = height - ROW * (index as f64 + 1.0);
        let title = format!("{} · {}", part.label(), portwyn_app::human_bytes(*bytes));
        // SAFETY: a checkbox with no target or action.
        let check = unsafe {
            NSButton::checkboxWithTitle_target_action(&NSString::from_str(&title), None, None, mtm)
        };
        check.setFrame(NSRect::new(
            NSPoint::new(0.0, top + 22.0),
            NSSize::new(420.0, 22.0),
        ));
        view.addSubview(&check);
        let detail = NSTextField::labelWithString(&NSString::from_str(part.detail()), mtm);
        detail.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        detail.setTextColor(Some(&objc2_app_kit::NSColor::secondaryLabelColor()));
        detail.setFrame(NSRect::new(
            NSPoint::new(20.0, top + 4.0),
            NSSize::new(400.0, 16.0),
        ));
        view.addSubview(&detail);
        boxes.push((*part, check));
    }
    (view, boxes)
}

impl AppDelegate {
    fn observe_quit(&self) {
        if OBSERVER.with_borrow(Option::is_some) {
            return;
        }
        // SAFETY: plain NSObject init on the main thread.
        let observer: Retained<RemovalObserver> =
            unsafe { msg_send![RemovalObserver::alloc(self.mtm()), init] };
        // SAFETY: the observer implements the selector and lives in OBSERVER
        // until Portwyn exits.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                &observer,
                sel!(applicationWillTerminate:),
                Some(objc2_app_kit::NSApplicationWillTerminateNotification),
                None,
            );
        }
        OBSERVER.with_borrow_mut(|kept| *kept = Some((self.retain(), observer)));
    }

    /// The alert for a removal that left something at the last quit.
    pub(super) fn take_removal_failure() -> Option<(&'static str, String)> {
        let defaults = NSUserDefaults::standardUserDefaults();
        let key = NSString::from_str(LEFT_KEY);
        let note = defaults.stringForKey(&key)?;
        defaults.removeObjectForKey(&key);
        data_removal::failure_alert(&note.to_string())
    }

    fn data_layout(&self) -> anyhow::Result<Layout> {
        Layout::new(&self.ivars().application_support, home().as_deref())
    }

    /// Portwyn → **Show Portwyn Data in Finder**.
    pub(super) fn show_portwyn_data(&self) {
        show_in_finder(&self.ivars().application_support);
    }

    /// Portwyn → **Remove Portwyn Data…**.
    pub(super) fn remove_portwyn_data(&self) {
        let mtm = self.mtm();
        if self.ivars().recovery.borrow().is_active() {
            alert(
                mtm,
                "Disk Recovery Is Running",
                "Wait for Disk Recovery to finish, then try again.",
                &["OK"],
            )
            .runModal();
            return;
        }
        // Linux from a Portwyn that quit unexpectedly may still write to the disk.
        if self.last_shutdown_running() {
            alert(
                mtm,
                "Portwyn Is Finishing Its Last Shutdown",
                "Wait a minute, then try again.",
                &["OK"],
            )
            .runModal();
            return;
        }
        let layout = match self.data_layout() {
            Ok(layout) => layout,
            Err(error) => {
                eprintln!("Remove Portwyn Data: {error:#}");
                return;
            }
        };
        let sizes = layout.sizes();
        let (view, boxes) = choices(mtm, &sizes);
        let ask = alert(
            mtm,
            "Remove Portwyn Data",
            "Choose what to remove from this Mac. Portwyn shuts down and quits, then removes it.",
            &["Remove…", "Cancel"],
        );
        ask.setAccessoryView(Some(&view));
        if ask.runModal() != 1000 {
            return;
        }
        let parts: Vec<Part> = boxes
            .iter()
            .filter(|(_, check)| check.state() == NSControlStateValueOn)
            .map(|(part, _)| *part)
            .collect();
        if parts.is_empty() {
            return;
        }
        let total: u64 = sizes
            .iter()
            .filter(|(part, _)| parts.contains(part))
            .map(|(_, bytes)| bytes)
            .sum();
        let everything = Part::ALL.iter().all(|part| parts.contains(part));
        let warning = if parts.contains(&Part::Games) {
            "Your installed games, and any saves that haven’t synced to the cloud, will be deleted. This can’t be undone."
        } else {
            "This can’t be undone."
        };
        let after = if everything {
            "You can then move Portwyn to the Trash."
        } else {
            "Open Portwyn again to keep playing."
        };
        let confirm = alert(
            mtm,
            &format!(
                "Remove {} of Portwyn Data?",
                portwyn_app::human_bytes(total)
            ),
            &format!("{warning} {after}"),
            &["Remove and Quit", "Cancel"],
        );
        let buttons = confirm.buttons();
        buttons
            .objectAtIndex(0)
            .setKeyEquivalent(&NSString::from_str(""));
        buttons
            .objectAtIndex(1)
            .setKeyEquivalent(&NSString::from_str("\r"));
        if confirm.runModal() != 1000 {
            return;
        }
        self.observe_quit();
        PENDING.with_borrow_mut(|pending| *pending = Some(Pending { layout, parts }));
        updates_ui::skip_quit_question();
        NSApplication::sharedApplication(mtm).terminate(None);
        // Still here without a pending quit: it was cancelled, so nothing is
        // removed on some later quit.
        if !self.ivars().termination_pending.get() {
            cancel_removal();
            updates_ui::take_quit_confirmed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quit_that_did_not_happen_removes_nothing_later() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("preferences.toml"), "").unwrap();
        let layout = Layout::new(root.path(), None).unwrap();
        PENDING.with_borrow_mut(|pending| {
            *pending = Some(Pending {
                layout,
                parts: vec![Part::Settings],
            });
        });
        assert!(AppDelegate::end_system_quit());
        assert!(PENDING.with_borrow(Option::is_none));
        remove_pending();
        assert!(root.path().join("preferences.toml").exists());
        assert!(!AppDelegate::end_system_quit());
    }

    /// Every way a quit can end without quitting goes through one place.
    #[test]
    fn every_refused_quit_ends_there() {
        let mut found = 0;
        for source in [
            include_str!("macos_settings.rs"),
            include_str!("macos_system_quit.rs"),
        ] {
            let lines: Vec<&str> = source.lines().collect();
            for (index, line) in lines.iter().enumerate() {
                if !line.contains("NSApplicationTerminateReply::TerminateCancel")
                    && !line.contains("replyToApplicationShouldTerminate(false)")
                {
                    continue;
                }
                found += 1;
                assert!(
                    lines[index.saturating_sub(4)..index]
                        .iter()
                        .any(|before| before.contains("Self::end_system_quit()")),
                    "line {}",
                    index + 1
                );
            }
        }
        assert_eq!(found, 4);
    }
}
