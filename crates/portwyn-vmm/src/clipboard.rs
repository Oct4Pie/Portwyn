//! Small `AppKit` adapter for the general pasteboard: plain text and PNG
//! images.
//!
//! Clipboard contents never enter diagnostic logs. A changed pasteboard with
//! no string type may carry an image; file URLs are ignored.
//!
//! Reading waits for the app that owns the contents if it only promised them,
//! for as long as that app hangs. Each change is read on a thread of its own.

#![allow(unsafe_code)]

use std::{
    sync::mpsc::{Receiver, TryRecvError, channel},
    thread,
};

use crate::clipboard_image::strip_png_metadata;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardTypePNG,
    NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSData, NSDictionary, NSString};
use portwyn_protocol::MAX_CLIPBOARD_IMAGE_BYTES;

pub(crate) struct HostClipboard {
    pasteboard: Retained<NSPasteboard>,
    seen_change: isize,
    reading: Option<Receiver<PasteboardChange>>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PasteboardChange {
    Unchanged,
    /// Changed; the contents aren't here yet.
    Reading,
    /// With the image as PNG, if there is one and it was asked for.
    NonText(Option<Vec<u8>>),
    Text(String),
}

fn read(pasteboard: &NSPasteboard, images: bool) -> PasteboardChange {
    // SAFETY: AppKit exports this immutable pasteboard type constant.
    pasteboard
        .stringForType(unsafe { NSPasteboardTypeString })
        .map_or_else(
            || PasteboardChange::NonText(images.then(|| image_png(pasteboard)).flatten()),
            |value| PasteboardChange::Text(value.to_string()),
        )
}

/// The pasteboard's image as PNG, with only drawing chunks.
fn image_png(pasteboard: &NSPasteboard) -> Option<Vec<u8>> {
    // SAFETY: AppKit exports these immutable pasteboard type constants.
    let png = if let Some(png) = pasteboard.dataForType(unsafe { NSPasteboardTypePNG }) {
        png
    } else {
        let tiff = pasteboard.dataForType(unsafe { NSPasteboardTypeTIFF })?;
        let bitmap = NSBitmapImageRep::imageRepWithData(&tiff)?;
        // SAFETY: an empty property dictionary is valid for PNG output.
        unsafe {
            bitmap.representationUsingType_properties(
                NSBitmapImageFileType::PNG,
                &NSDictionary::new(),
            )
        }?
    };
    if png.len() as u64 > MAX_CLIPBOARD_IMAGE_BYTES {
        return None;
    }
    strip_png_metadata(png.to_vec())
}

impl HostClipboard {
    pub(crate) fn new() -> Self {
        let pasteboard = match std::env::var("PORTWYN_TEST_PASTEBOARD") {
            Ok(name) => Self::test_pasteboard(&name),
            Err(std::env::VarError::NotPresent) => NSPasteboard::generalPasteboard(),
            Err(error) => panic!("invalid PORTWYN_TEST_PASTEBOARD: {error}"),
        };
        let seen_change = pasteboard.changeCount();
        Self {
            pasteboard,
            seen_change,
            reading: None,
        }
    }

    fn test_pasteboard(name: &str) -> Retained<NSPasteboard> {
        assert!(
            name.starts_with("app.portwyn.test.") && name.len() <= 128,
            "PORTWYN_TEST_PASTEBOARD must name a app.portwyn.test.* private pasteboard"
        );
        NSPasteboard::pasteboardWithName(&NSString::from_str(name))
    }

    pub(crate) fn has_change(&self) -> bool {
        self.is_reading() || self.pasteboard.changeCount() != self.seen_change
    }

    #[cfg(test)]
    pub(crate) fn external_text_for_test(&mut self, text: &str) {
        let seen = self.seen_change;
        assert!(self.set_text(text));
        self.seen_change = seen;
    }

    /// Never waits for another app. `Reading` until the contents are here.
    pub(crate) fn changed_contents(&mut self, images: bool) -> PasteboardChange {
        let change = self.pasteboard.changeCount();
        if change == self.seen_change {
            let Some(reading) = &self.reading else {
                return PasteboardChange::Unchanged;
            };
            let contents = match reading.try_recv() {
                Err(TryRecvError::Empty) => return PasteboardChange::Reading,
                Err(TryRecvError::Disconnected) => PasteboardChange::NonText(None),
                Ok(contents) => contents,
            };
            self.reading = None;
            return contents;
        }
        self.seen_change = change;
        let name = self.pasteboard.name().to_string();
        let (contents, reading) = channel();
        let started = thread::Builder::new()
            .name("portwyn-clipboard".into())
            .spawn(move || {
                objc2::rc::autoreleasepool(|_| {
                    let pasteboard = NSPasteboard::pasteboardWithName(&NSString::from_str(&name));
                    let _ = contents.send(read(&pasteboard, images));
                });
            });
        if let Err(error) = started {
            eprintln_limited!("could not read the Mac clipboard: {error}");
            return PasteboardChange::NonText(None);
        }
        // A read still stuck on an older owner is left behind.
        self.reading = Some(reading);
        PasteboardChange::Reading
    }

    pub(crate) fn is_reading(&self) -> bool {
        self.reading.is_some()
    }

    #[cfg(test)]
    pub(crate) fn read_for_test(&mut self) -> PasteboardChange {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match self.changed_contents(true) {
                PasteboardChange::Reading => {
                    assert!(std::time::Instant::now() < deadline, "never read");
                    thread::sleep(std::time::Duration::from_millis(1));
                }
                contents => return contents,
            }
        }
    }

    pub(crate) fn set_png(&mut self, png: &[u8]) -> bool {
        self.pasteboard.clearContents();
        let data = NSData::with_bytes(png);
        // SAFETY: AppKit exports this immutable pasteboard type constant.
        let ok = self
            .pasteboard
            .setData_forType(Some(&data), unsafe { NSPasteboardTypePNG });
        self.seen_change = self.pasteboard.changeCount();
        ok
    }

    pub(crate) fn set_text(&mut self, text: &str) -> bool {
        self.pasteboard.clearContents();
        let ok = self
            .pasteboard
            // SAFETY: AppKit exports this immutable pasteboard type constant.
            .setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
        self.seen_change = self.pasteboard.changeCount();
        ok
    }

    #[cfg(test)]
    pub(crate) fn private_for_test() -> Self {
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        Self {
            seen_change: pasteboard.changeCount(),
            pasteboard,
            reading: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn text_for_test(&self) -> Option<String> {
        // SAFETY: AppKit exports this immutable pasteboard type constant.
        self.pasteboard
            .stringForType(unsafe { NSPasteboardTypeString })
            .map(|value| value.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_test_pasteboard_round_trip_stays_in_its_own_board() {
        let name = format!("app.portwyn.test.clipboard.{}", std::process::id());
        let board = HostClipboard::test_pasteboard(&name);
        let mut clipboard = HostClipboard {
            seen_change: board.changeCount(),
            pasteboard: board,
            reading: None,
        };
        assert!(clipboard.set_text("private guest round trip"));
        let reopened = HostClipboard::test_pasteboard(&name);
        assert_eq!(
            reopened
                .stringForType(unsafe { NSPasteboardTypeString })
                .unwrap()
                .to_string(),
            "private guest round trip"
        );
        clipboard.pasteboard.clearContents();
    }

    /// The owner promises text and then hangs, like an app that isn't
    /// responding.
    #[test]
    fn an_owner_that_hangs_does_not_hold_the_caller() {
        const OWNER: &str = "function run(arguments) {
            ObjC.import('AppKit');
            const board = $.NSPasteboard.pasteboardWithName(arguments[0]);
            const types = $.NSArray.arrayWithObject($.NSPasteboardTypeString);
            board.declareTypesOwner(types, $.NSObject.new);
            const soon = $.NSDate.dateWithTimeIntervalSinceNow(0.2);
            $.NSRunLoop.mainRunLoop.runUntilDate(soon);
            $.NSThread.sleepForTimeInterval(600);
        }";
        struct Owner(std::process::Child);
        impl Drop for Owner {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let name = format!("app.portwyn.test.hung.{}", std::process::id());
        let pasteboard = HostClipboard::test_pasteboard(&name);
        let mut clipboard = HostClipboard {
            seen_change: pasteboard.changeCount(),
            pasteboard,
            reading: None,
        };
        let child = std::process::Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e", OWNER, &name])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let owner = Owner(child);
        let started = std::time::Instant::now();
        while !clipboard.has_change() {
            assert!(started.elapsed().as_secs() < 10, "no owner");
            thread::sleep(std::time::Duration::from_millis(5));
        }
        // Until it hangs.
        thread::sleep(std::time::Duration::from_secs(1));
        for _ in 0..100 {
            let started = std::time::Instant::now();
            assert_eq!(clipboard.changed_contents(true), PasteboardChange::Reading);
            assert!(clipboard.has_change());
            assert!(started.elapsed().as_millis() < 500);
            thread::sleep(std::time::Duration::from_millis(5));
        }
        drop(owner);
        assert_eq!(clipboard.read_for_test(), PasteboardChange::NonText(None));
        assert!(!clipboard.has_change());
    }

    #[test]
    #[should_panic(expected = "private pasteboard")]
    fn test_override_rejects_general_pasteboard_name() {
        HostClipboard::test_pasteboard("NSGeneralPboard");
    }

    #[test]
    fn private_pasteboard_reports_text_changes_and_ignores_nontext() {
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        let mut clipboard = HostClipboard {
            seen_change: pasteboard.changeCount(),
            pasteboard: pasteboard.clone(),
            reading: None,
        };
        assert!(matches!(
            clipboard.read_for_test(),
            PasteboardChange::Unchanged
        ));
        pasteboard.clearContents();
        // SAFETY: AppKit exports this immutable pasteboard type constant.
        assert!(
            pasteboard.setString_forType(&NSString::from_str("Portwyn λ"), unsafe {
                NSPasteboardTypeString
            })
        );
        assert!(
            matches!(clipboard.read_for_test(), PasteboardChange::Text(text) if text == "Portwyn λ")
        );
        assert!(matches!(
            clipboard.read_for_test(),
            PasteboardChange::Unchanged
        ));
        pasteboard.clearContents();
        assert!(matches!(
            clipboard.read_for_test(),
            PasteboardChange::NonText(None)
        ));
        assert!(clipboard.set_text("Linux → Mac"));
        assert!(matches!(
            clipboard.read_for_test(),
            PasteboardChange::Unchanged
        ));
    }
}
