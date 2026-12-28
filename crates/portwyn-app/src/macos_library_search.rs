//! The Library's search field.
use objc2::{
    MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained, runtime::Bool,
};
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSSearchField};
use objc2_foundation::NSRect;

define_class!(
    // SAFETY: NSSearchField has no extra subclassing requirements here.
    #[unsafe(super(NSSearchField))]
    #[thread_kind = MainThreadOnly]
    #[name = "PortwynLibrarySearch"]
    pub struct LibrarySearch;

    impl LibrarySearch {
        /// ⌘F works wherever the focus is: AppKit asks every view in the
        /// window, and this one is never hidden.
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> Bool {
            let held = event.modifierFlags()
                & (NSEventModifierFlags::Command
                    | NSEventModifierFlags::Shift
                    | NSEventModifierFlags::Option
                    | NSEventModifierFlags::Control);
            let find = held == NSEventModifierFlags::Command
                && event
                    .charactersIgnoringModifiers()
                    .is_some_and(|key| key.to_string().eq_ignore_ascii_case("f"));
            if find && let Some(window) = self.window() {
                return window.makeFirstResponder(Some(self)).into();
            }
            // SAFETY: NSSearchField implements performKeyEquivalent:.
            unsafe { msg_send![super(self), performKeyEquivalent: event] }
        }
    }
);

impl LibrarySearch {
    pub fn field(mtm: MainThreadMarker, frame: NSRect) -> Retained<NSSearchField> {
        // SAFETY: initWithFrame: is NSSearchField's initializer.
        let field: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: frame] };
        field.into_super()
    }
}
