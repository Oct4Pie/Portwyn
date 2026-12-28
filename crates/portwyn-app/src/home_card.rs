//! The message card at the top of Home: wrapped text, at most one action and
//! a close button. It takes no focus and plays no sound.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityAnnouncementKey,
    NSAccessibilityAnnouncementRequestedNotification, NSAccessibilityPostNotificationWithUserInfo,
    NSAutoresizingMaskOptions, NSBezelStyle, NSBox, NSBoxType, NSButton, NSColor, NSFont, NSImage,
    NSTextField, NSTitlePosition, NSView, NSWindow,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};

const MAX_WIDTH: f64 = 560.0;
const EDGE: f64 = 16.0;
const PADDING: f64 = 12.0;
const GAP: f64 = 12.0;
const CLOSE_SIZE: f64 = 20.0;

#[derive(Clone)]
pub struct HomeCard {
    pub view: Retained<NSBox>,
    label: Retained<NSTextField>,
    action: Option<Retained<NSButton>>,
    close: Retained<NSButton>,
}

impl HomeCard {
    /// `target` implements `close` and, if given, the action's selector.
    pub fn new(
        mtm: MainThreadMarker,
        text: &str,
        action: Option<(&str, Sel)>,
        target: &AnyObject,
        close: Sel,
    ) -> Self {
        let view = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::ZERO);
        view.setBoxType(NSBoxType::Custom);
        view.setTitlePosition(NSTitlePosition::NoTitle);
        view.setBorderWidth(0.5);
        view.setBorderColor(&NSColor::separatorColor());
        view.setFillColor(&NSColor::windowBackgroundColor());
        view.setCornerRadius(10.0);
        view.setContentViewMargins(NSSize::ZERO);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        let label = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
        label.setSelectable(false);
        label.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        // SAFETY: the target outlives Home and implements both selectors.
        let button = |title: &str, action: Sel| unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(target),
                Some(action),
                mtm,
            )
        };
        let action = action.map(|(title, selector)| {
            let button = button(title, selector);
            button.setBezelStyle(NSBezelStyle::Push);
            button.sizeToFit();
            button
        });
        let name = NSString::from_str("Close");
        let close = button("", close);
        if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("xmark"),
            Some(&name),
        ) {
            close.setImage(Some(&image));
        } else {
            close.setTitle(&NSString::from_str("×"));
        }
        close.setBordered(false);
        close.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        close.setToolTip(Some(&name));
        close.setAccessibilityLabel(Some(&name));
        if let Some(inner) = view.contentView() {
            inner.addSubview(&label);
            if let Some(action) = &action {
                inner.addSubview(action);
            }
            inner.addSubview(&close);
        }
        Self {
            view,
            label,
            action,
            close,
        }
    }

    /// Size the card for Home's content and put it at the top.
    pub fn layout(&self, content: NSRect) {
        let action = self
            .action
            .as_ref()
            .map_or(NSSize::ZERO, |button| button.frame().size);
        let action_space = if action.width > 0.0 {
            action.width + GAP
        } else {
            0.0
        };
        let around = EDGE + action_space + GAP + CLOSE_SIZE + PADDING;
        let widest = (content.size.width - 2.0 * EDGE).min(MAX_WIDTH) - around;
        let text = self.label.sizeThatFits(NSSize::new(widest, f64::MAX));
        let (text_width, text_height) = (text.width.ceil().min(widest), text.height.ceil());
        let width = text_width + around;
        let height = text_height.max(action.height).max(CLOSE_SIZE) + 2.0 * PADDING;
        self.view.setFrame(NSRect::new(
            NSPoint::new(
                ((content.size.width - width) / 2.0).round(),
                content.size.height - height - EDGE,
            ),
            NSSize::new(width, height),
        ));
        let middle = |of: f64| ((height - of) / 2.0).round();
        self.label.setFrame(NSRect::new(
            NSPoint::new(EDGE, middle(text_height)),
            NSSize::new(text_width, text_height),
        ));
        let mut x = EDGE + text_width + GAP;
        if let Some(button) = &self.action {
            button.setFrameOrigin(NSPoint::new(x, middle(action.height)));
            x += action.width + GAP;
        }
        self.close.setFrame(NSRect::new(
            NSPoint::new(x, height - PADDING - CLOSE_SIZE),
            NSSize::new(CLOSE_SIZE, CLOSE_SIZE),
        ));
    }

    /// Fade out over `AppKit`'s default animation time.
    pub fn fade(&self) {
        // SAFETY: NSView's animator proxy answers NSView's own setters.
        let animator: Retained<NSView> = unsafe { objc2::msg_send![&*self.view, animator] };
        animator.setAlphaValue(0.0);
    }
}

/// Have `VoiceOver` read `text` without moving its focus.
pub fn announce(window: &NSWindow, text: &str) {
    // SAFETY: AppKit's constants, a live window and an NSString value.
    unsafe {
        let info = NSDictionary::from_retained_objects(
            &[NSAccessibilityAnnouncementKey],
            &[Retained::into_super(Retained::into_super(
                NSString::from_str(text),
            ))],
        );
        NSAccessibilityPostNotificationWithUserInfo(
            window,
            NSAccessibilityAnnouncementRequestedNotification,
            Some(&info),
        );
    }
}
