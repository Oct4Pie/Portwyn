//! One app's settings sheet: the graphics each detected API uses, the
//! performance choices people actually change, and everything else under
//! Advanced. Saving and resolving stay in `LibraryModel`.
use super::{
    AppDelegate, Cell, Context, DefinedClass, GraphicsOptionPicker, MainThreadMarker,
    MainThreadOnly, NSBackingStoreType, NSBox, NSBoxType, NSButton, NSColor, NSFont, NSPoint,
    NSPopUpButton, NSRect, NSScrollView, NSSize, NSString, NSTextField, NSView, NSWindow,
    NSWindowStyleMask, RefCell, Result, Retained, sel,
};
use objc2_app_kit::{
    NSAccessibility, NSAutoresizingMaskOptions, NSBezelStyle, NSLineBreakMode, NSSwitch,
};
use portwyn_app::library_presentation::UPSCALING;
use portwyn_core::Upscaling;

const WIDTH: f64 = 600.0;
const CONTROL_X: f64 = 268.0;
const CONTROL_WIDTH: f64 = 308.0;
const MAX_HEIGHT: f64 = 620.0;
const FOOTER: f64 = 60.0;

/// Options shown in Performance; every other per-app option is Advanced.
const PERFORMANCE: [&str; 3] = [
    "faster-shader-preparation",
    "cold-scene-effects",
    "share-shaders",
];

pub(super) struct TitleSettingsViews {
    pub(super) window: Retained<NSWindow>,
    #[cfg(feature = "developer-tools")]
    pub(super) content: Retained<NSView>,
    scroll: Retained<NSScrollView>,
    name: Retained<NSTextField>,
    pub(super) hint: Retained<NSTextField>,
    pub(super) version: Retained<NSPopUpButton>,
    pub(super) version_row: Retained<NSView>,
    pub(super) version_download_row: Retained<NSView>,
    pub(super) version_download: Retained<NSButton>,
    pub(super) version_pending: Cell<bool>,
    graphics_heading: Retained<NSTextField>,
    recommendation_row: Retained<NSView>,
    pub(super) recommendation_text: Retained<NSTextField>,
    recommendation_source: Retained<NSTextField>,
    pub(super) recommended: Retained<NSButton>,
    performance_heading: Retained<NSTextField>,
    /// Indexed like `API_FAMILIES`.
    pub(super) apis: Vec<Retained<NSPopUpButton>>,
    pub(super) api_rows: Vec<Retained<NSView>>,
    api_marks: Vec<Retained<NSTextField>>,
    show_all: Retained<NSButton>,
    show_all_label: Retained<NSTextField>,
    pub(super) show_all_apis: Cell<bool>,
    /// Indexed like `title_compatibility_settings`.
    pub(super) compatibility: Vec<GraphicsOptionPicker>,
    pub(super) option_rows: Vec<Retained<NSView>>,
    option_marks: Vec<Retained<NSTextField>>,
    faster: Retained<NSSwitch>,
    /// Shown only while Interface scale is Retina (2×).
    retina_row: Retained<NSView>,
    pub(super) retina: Retained<NSPopUpButton>,
    retina_mark: Retained<NSTextField>,
    pub(super) upscaling_row: Retained<NSView>,
    pub(super) upscaling: Retained<NSPopUpButton>,
    upscaling_hint: Retained<NSTextField>,
    upscaling_mark: Retained<NSTextField>,
    pub(super) generation_row: Retained<NSView>,
    pub(super) generation: Retained<NSPopUpButton>,
    generation_mark: Retained<NSTextField>,
    pub(super) generation_hint: Retained<NSTextField>,
    pub(super) full_speed_in_background: Retained<NSButton>,
    advanced: Retained<NSButton>,
    advanced_label: Retained<NSTextField>,
    pub(super) show_advanced: Cell<bool>,
    pub(super) title_id: RefCell<String>,
    pub(super) choices: RefCell<Vec<Vec<String>>>,
}

fn text(mtm: MainThreadMarker, value: &str, size: f64) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(&NSString::from_str(value), mtm);
    field.setFont(Some(&NSFont::systemFontOfSize(size)));
    field
}

fn heading(mtm: MainThreadMarker, value: &str) -> Retained<NSTextField> {
    let field = text(mtm, value, 13.0);
    field.setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
    field.setFrameSize(NSSize::new(WIDTH - 48.0, 18.0));
    field
}

/// A changed-from-default marker beside a row's label.
fn mark(mtm: MainThreadMarker) -> Retained<NSTextField> {
    let field = text(mtm, "●", 8.0);
    field.setTextColor(Some(&NSColor::controlAccentColor()));
    field.setFrame(NSRect::new(
        NSPoint::new(10.0, 0.0),
        NSSize::new(12.0, 12.0),
    ));
    field.setToolTip(Some(&NSString::from_str("Changed for this app")));
    field
}

impl TitleSettingsViews {
    fn show_upscaling(
        &self,
        choice: Upscaling,
        suggested: Option<Upscaling>,
        base: Option<u16>,
    ) -> Result<()> {
        let small = matches!(choice, Upscaling::Balanced | Upscaling::Performance);
        self.upscaling_hint.setHidden(!small);
        if small {
            self.upscaling_hint.setStringValue(&NSString::from_str(
                "If a launcher is cut off, try Quality.",
            ));
        }
        for (index, (mode, label)) in UPSCALING.iter().copied().enumerate() {
            let item = self
                .upscaling
                .itemAtIndex(index.try_into()?)
                .context("Missing upscaling mode")?;
            if Some(mode) == suggested {
                item.setTitle(&NSString::from_str(&format!("{label} (Recommended)")));
                if choice != mode {
                    let hint = if matches!(base, Some(40 | 60)) {
                        format!("Try {label} for 120 fps.")
                    } else {
                        format!("Try {label} to use less graphics memory.")
                    };
                    self.upscaling_hint
                        .setStringValue(&NSString::from_str(&hint));
                    self.upscaling_hint.setHidden(false);
                }
            } else {
                item.setTitle(&NSString::from_str(label));
            }
        }
        let index = UPSCALING
            .iter()
            .position(|&(value, _)| value == choice)
            .context("Unknown upscaling mode")?;
        self.upscaling.selectItemAtIndex(index.try_into()?);
        self.upscaling.setEnabled(true);
        self.upscaling_mark.setHidden(choice.is_off());
        Ok(())
    }

    pub(super) fn selected_upscaling(&self) -> Result<Upscaling> {
        let index = usize::try_from(self.upscaling.indexOfSelectedItem())?;
        UPSCALING
            .get(index)
            .map(|&(mode, _)| mode)
            .context("Unknown upscaling mode")
    }
}

/// Label on the left, optional explanation under it.
fn row(mtm: MainThreadMarker, label: &str, detail: &str, marker: &NSTextField) -> Retained<NSView> {
    let height = if detail.is_empty() {
        34.0
    } else if detail.len() > 90 {
        90.0
    } else {
        52.0
    };
    let view = NSView::initWithFrame(
        NSView::alloc(mtm),
        NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, height)),
    );
    let title = text(mtm, label, 13.0);
    title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    title.setFrame(NSRect::new(
        NSPoint::new(24.0, height - 24.0),
        NSSize::new(CONTROL_X - 36.0, 18.0),
    ));
    view.addSubview(&title);
    marker.setFrameOrigin(NSPoint::new(10.0, height - 21.0));
    marker.setHidden(true);
    view.addSubview(marker);
    if !detail.is_empty() {
        let note = NSTextField::wrappingLabelWithString(&NSString::from_str(detail), mtm);
        note.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        note.setTextColor(Some(&NSColor::secondaryLabelColor()));
        note.setFrame(NSRect::new(
            NSPoint::new(24.0, 2.0),
            NSSize::new(CONTROL_X - 36.0, height - 24.0),
        ));
        view.addSubview(&note);
    }
    view
}

impl AppDelegate {
    fn sheet_picker(
        &self,
        mtm: MainThreadMarker,
        parent: &NSView,
        action: objc2::runtime::Sel,
    ) -> Retained<NSPopUpButton> {
        let height = parent.frame().size.height;
        let picker = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(mtm),
            NSRect::new(
                NSPoint::new(CONTROL_X, height - 30.0),
                NSSize::new(CONTROL_WIDTH, 26.0),
            ),
            false,
        );
        // SAFETY: the retained delegate implements every sheet action.
        unsafe {
            picker.setTarget(Some(self));
            picker.setAction(Some(action));
        }
        // Each row starts with its title.
        if let Some(title) = parent
            .subviews()
            .iter()
            .find_map(|view| view.downcast::<NSTextField>().ok())
        {
            picker.setAccessibilityLabel(Some(&title.stringValue()));
        }
        parent.addSubview(&picker);
        picker
    }

    fn sheet_button(
        &self,
        mtm: MainThreadMarker,
        title: &str,
        action: objc2::runtime::Sel,
    ) -> Retained<NSButton> {
        // SAFETY: the retained delegate implements every sheet action.
        unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(self),
                Some(action),
                mtm,
            )
        }
    }

    #[allow(clippy::too_many_lines)] // One factory owns this sheet's controls.
    pub(super) fn create_title_settings_window(
        &self,
        mtm: MainThreadMarker,
    ) -> &TitleSettingsViews {
        self.ivars().title_settings_views.get_or_init(|| {
            let window = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(mtm),
                    NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, MAX_HEIGHT)),
                    NSWindowStyleMask::Titled,
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            unsafe { window.setReleasedWhenClosed(false) };
            window.setTitle(&NSString::from_str("App Settings"));
            let viewport = window.contentView().expect("sheet content");
            let scroll = NSScrollView::initWithFrame(
                NSScrollView::alloc(mtm),
                NSRect::new(
                    NSPoint::new(0.0, FOOTER),
                    NSSize::new(WIDTH, MAX_HEIGHT - FOOTER),
                ),
            );
            scroll.setDrawsBackground(false);
            scroll.setHasVerticalScroller(true);
            scroll.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            let content = NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, MAX_HEIGHT)),
            );
            scroll.setDocumentView(Some(&content));
            viewport.addSubview(&scroll);

            let name = text(mtm, "", 17.0);
            name.setFont(Some(&NSFont::boldSystemFontOfSize(17.0)));
            name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            name.setFrameSize(NSSize::new(WIDTH - 48.0, 22.0));
            content.addSubview(&name);
            // Wraps: the anti-cheat warning takes two lines.
            let hint = NSTextField::wrappingLabelWithString(
                &NSString::from_str("Changes apply the next time the app starts."),
                mtm,
            );
            hint.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            hint.setTextColor(Some(&NSColor::secondaryLabelColor()));
            hint.setFrameSize(NSSize::new(WIDTH - 48.0, 16.0));
            content.addSubview(&hint);
            let graphics_heading = heading(mtm, "Graphics");
            content.addSubview(&graphics_heading);
            let recommendation_row = NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, 88.0)),
            );
            let recommendation_text =
                NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
            recommendation_text.setFont(Some(&NSFont::systemFontOfSize(13.0)));
            recommendation_text.setFrame(NSRect::new(
                NSPoint::new(24.0, 46.0),
                NSSize::new(WIDTH - 48.0, 36.0),
            ));
            recommendation_row.addSubview(&recommendation_text);
            let recommendation_source =
                NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
            recommendation_source.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            recommendation_source.setTextColor(Some(&NSColor::secondaryLabelColor()));
            recommendation_source.setFrame(NSRect::new(
                NSPoint::new(24.0, 8.0),
                NSSize::new(410.0, 34.0),
            ));
            recommendation_row.addSubview(&recommendation_source);
            let recommended =
                self.sheet_button(mtm, "Use Recommended", sel!(useRecommendedTitleSettings:));
            recommended.setFrame(NSRect::new(
                NSPoint::new(440.0, 10.0),
                NSSize::new(140.0, 28.0),
            ));
            recommendation_row.addSubview(&recommended);
            recommendation_row.setHidden(true);
            content.addSubview(&recommendation_row);
            let performance_heading = heading(mtm, "Performance");
            content.addSubview(&performance_heading);

            let mut api_rows = Vec::new();
            let mut api_marks = Vec::new();
            let apis = portwyn_app::settings_model::API_FAMILIES
                .iter()
                .enumerate()
                .map(|(index, api)| {
                    let marker = mark(mtm);
                    let view = row(
                        mtm,
                        portwyn_app::settings_model::api_display_name(*api),
                        "",
                        &marker,
                    );
                    content.addSubview(&view);
                    let picker = self.sheet_picker(mtm, &view, sel!(selectTitleApi:));
                    picker.setTag(isize::try_from(index).expect("seven APIs"));
                    api_rows.push(view);
                    api_marks.push(marker);
                    picker
                })
                .collect();
            let show_all = self.sheet_button(mtm, "All Graphics Types", sel!(toggleTitleApis:));
            show_all.setBezelStyle(NSBezelStyle::PushDisclosure);
            show_all.setButtonType(objc2_app_kit::NSButtonType::PushOnPushOff);
            show_all.setControlSize(objc2_app_kit::NSControlSize::Small);
            show_all.setFont(Some(&NSFont::systemFontOfSize(11.0)));
            show_all.sizeToFit();
            content.addSubview(&show_all);
            let show_all_label = text(mtm, "All graphics types", 12.0);
            show_all_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
            show_all_label.sizeToFit();
            content.addSubview(&show_all_label);

            let options = self
                .library_model()
                .and_then(|model| model.title_compatibility_settings(None))
                .unwrap_or_default();
            let mut option_rows = Vec::new();
            let mut option_marks = Vec::new();
            let faster = NSSwitch::initWithFrame(
                NSSwitch::alloc(mtm),
                NSRect::new(NSPoint::ZERO, NSSize::new(40.0, 24.0)),
            );
            faster.setAccessibilityLabel(Some(&NSString::from_str(
                "Faster shader preparation",
            )));
            // SAFETY: the retained delegate implements toggleFasterShaders:.
            unsafe {
                faster.setTarget(Some(self));
                faster.setAction(Some(sel!(toggleFasterShaders:)));
            }
            let compatibility = options
                .into_iter()
                .enumerate()
                .map(|(index, option)| {
                    let label = option
                        .label
                        .strip_suffix(" (experimental)")
                        .unwrap_or(&option.label)
                        .to_owned();
                    let marker = mark(mtm);
                    let view = row(mtm, &label, &option.description, &marker);
                    content.addSubview(&view);
                    let picker = self.sheet_picker(mtm, &view, sel!(selectTitleCompatibility:));
                    picker.setTag(isize::try_from(index).expect("bounded options"));
                    if option.id == "faster-shader-preparation" {
                        // An On/Off choice reads better as a checkbox; the
                        // hidden picker keeps the shared save path.
                        picker.setHidden(true);
                        faster.setFrameOrigin(NSPoint::new(
                            CONTROL_X,
                            view.frame().size.height - 29.0,
                        ));
                        view.addSubview(&faster);
                    }
                    option_rows.push(view);
                    option_marks.push(marker);
                    GraphicsOptionPicker {
                        id: option.id,
                        picker,
                        hint: text(mtm, "", 11.0),
                    }
                })
                .collect();
            let upscaling_mark = mark(mtm);
            let upscaling_row = row(
                mtm,
                "Upscaling",
                "Draws fewer pixels than full resolution and sharpens the picture. This can raise frame rate and reduce heat.",
                &upscaling_mark,
            );
            content.addSubview(&upscaling_row);
            let upscaling = self.sheet_picker(mtm, &upscaling_row, sel!(selectTitleUpscaling:));
            for (_, label) in UPSCALING {
                upscaling.addItemWithTitle(&NSString::from_str(label));
            }
            let upscaling_hint = text(mtm, "", 11.0);
            upscaling_hint.setTextColor(Some(&NSColor::secondaryLabelColor()));
            upscaling_hint.setFrame(NSRect::new(
                NSPoint::new(CONTROL_X, upscaling_row.frame().size.height - 50.0),
                NSSize::new(CONTROL_WIDTH, 18.0),
            ));
            upscaling_row.addSubview(&upscaling_hint);
            let generation_mark = mark(mtm);
            let generation_row = row(
                mtm,
                "Frame generation",
                "Experimental · Adds frames between real ones for smoother motion. Controls respond slightly later.",
                &generation_mark,
            );
            content.addSubview(&generation_row);
            let generation = self.sheet_picker(mtm, &generation_row, sel!(selectTitleFrameGeneration:));
            for label in ["Off","On"] {
                generation.addItemWithTitle(&NSString::from_str(label));
            }
            let generation_hint = text(mtm, "", 11.0);
            generation_hint.setTextColor(Some(&NSColor::secondaryLabelColor()));
            generation_hint.setFrame(NSRect::new(
                NSPoint::new(CONTROL_X, generation_row.frame().size.height - 50.0),
                NSSize::new(CONTROL_WIDTH, 18.0),
            ));
            generation_row.addSubview(&generation_hint);
            let retina_mark = mark(mtm);
            let retina_row = row(
                mtm,
                "Resolution on Retina",
                "Standard runs faster · Full is sharper",
                &retina_mark,
            );
            content.addSubview(&retina_row);
            let retina = self.sheet_picker(mtm, &retina_row, sel!(selectTitleRetinaResolution:));
            for label in ["Standard", "Full"] {
                retina.addItemWithTitle(&NSString::from_str(label));
            }
            // SAFETY: the retained delegate implements this action.
            let full_speed_in_background = unsafe {
                NSButton::checkboxWithTitle_target_action(
                    &NSString::from_str("Keep full speed in background"),
                    Some(self),
                    Some(sel!(toggleFullSpeedInBackground:)),
                    mtm,
                )
            };
            full_speed_in_background.setToolTip(Some(&NSString::from_str(
                "Portwyn slows hidden windows by default. Turn this on to keep this game at full speed when Portwyn’s window is hidden. Applies right away.",
            )));
            full_speed_in_background.sizeToFit();
            content.addSubview(&full_speed_in_background);
            let advanced = self.sheet_button(mtm, "Advanced", sel!(toggleTitleAdvanced:));
            advanced.setBezelStyle(NSBezelStyle::PushDisclosure);
            advanced.setButtonType(objc2_app_kit::NSButtonType::PushOnPushOff);
            advanced.sizeToFit();
            content.addSubview(&advanced);
            let advanced_label = heading(mtm, "Advanced");
            advanced_label.sizeToFit();
            content.addSubview(&advanced_label);

            let footer_rule = NSBox::initWithFrame(
                NSBox::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, FOOTER), NSSize::new(WIDTH, 1.0)),
            );
            footer_rule.setBoxType(NSBoxType::Separator);
            footer_rule.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            viewport.addSubview(&footer_rule);
            let reset = self.sheet_button(mtm, "Reset to Defaults", sel!(resetTitleSettings:));
            reset.setFrame(NSRect::new(
                NSPoint::new(20.0, 16.0),
                NSSize::new(150.0, 28.0),
            ));
            viewport.addSubview(&reset);
            if portwyn_app::title_routes::frame_generation_available()
                || portwyn_app::title_routes::upscaling_available()
            {
                let details = self.sheet_button(mtm, "Details…", sel!(showTitlePresentation:));
                details.setFrame(NSRect::new(
                    NSPoint::new(180.0, 16.0),
                    NSSize::new(100.0, 28.0),
                ));
                viewport.addSubview(&details);
            }
            let done = self.sheet_button(mtm, "Done", sel!(closeTitleSettings:));
            done.setKeyEquivalent(&NSString::from_str("\r"));
            done.setFrame(NSRect::new(
                NSPoint::new(WIDTH - 120.0, 16.0),
                NSSize::new(100.0, 28.0),
            ));
            done.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            viewport.addSubview(&done);
            let version_row = row(
                mtm,
                "Version",
                "Steam restarts to use this.",
                &mark(mtm),
            );
            let version = self.sheet_picker(mtm, &version_row, sel!(selectTitleVersion:));
            for label in ["Windows (Recommended)", "Linux"] {
                version.addItemWithTitle(&NSString::from_str(label));
            }
            content.addSubview(&version_row);
            let version_download_row = NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, 58.0)),
            );
            let note = NSTextField::wrappingLabelWithString(
                &NSString::from_str(portwyn_app::linux_games::DOWNLOAD_HINT),
                mtm,
            );
            note.setFont(Some(&NSFont::systemFontOfSize(11.0)));
            note.setTextColor(Some(&NSColor::secondaryLabelColor()));
            note.setFrame(NSRect::new(
                NSPoint::new(24.0, 8.0),
                NSSize::new(430.0, 42.0),
            ));
            version_download_row.addSubview(&note);
            let version_download = self.sheet_button(mtm, "Download", sel!(downloadLinuxGames:));
            version_download.setToolTip(Some(&NSString::from_str(
                portwyn_app::linux_games::DOWNLOAD_HINT,
            )));
            version_download.setFrame(NSRect::new(
                NSPoint::new(470.0, 14.0),
                NSSize::new(106.0, 28.0),
            ));
            version_download_row.addSubview(&version_download);
            content.addSubview(&version_download_row);
            TitleSettingsViews {
                window,
                #[cfg(feature = "developer-tools")]
                content: content.clone(),
                scroll,
                name,
                hint,
                version,
                version_row,
                version_download_row,
                version_download,
                version_pending: Cell::new(false),
                graphics_heading,
                recommendation_row,
                recommendation_text,
                recommendation_source,
                recommended,
                performance_heading,
                apis,
                api_rows,
                api_marks,
                show_all,
                show_all_label,
                show_all_apis: Cell::new(false),
                compatibility,
                option_rows,
                option_marks,
                faster,
                retina_row,
                retina,
                retina_mark,
                upscaling_row,
                upscaling,
                upscaling_hint,
                upscaling_mark,
                generation_row,
                generation,
                generation_mark,
                generation_hint,
                full_speed_in_background,
                advanced,
                advanced_label,
                show_advanced: Cell::new(false),
                title_id: RefCell::new(String::new()),
                choices: RefCell::new(Vec::new()),
            }
        })
    }

    pub(super) fn set_title_settings_name(&self, name: &str) {
        if let Some(views) = self.ivars().title_settings_views.get() {
            views.name.setStringValue(&NSString::from_str(name));
            views
                .window
                .setTitle(&NSString::from_str(&format!("{name} Settings")));
        }
    }

    /// Reload every control from the saved policy and lay the sheet out.
    #[allow(clippy::too_many_lines)] // One refresh owns every dependent control.
    pub(super) fn refresh_title_settings(&self) -> Result<()> {
        let views = self
            .ivars()
            .title_settings_views
            .get()
            .context("Settings closed")?;
        let id = views.title_id.borrow().clone();
        let linux =
            portwyn_app::linux_games::LinuxGames::for_disk(&self.ivars().disks.default_disk_path());
        let supports_linux = super::linux_games_ui::requirement_available(self)
            && linux.supports_linux(&id).unwrap_or(false);
        let installed = linux.installed()?;
        let state = linux.state()?;
        let selected = views.version_pending.get()
            || state.versions.get(id.trim_start_matches("steam-"))
                == Some(&portwyn_app::linux_games::Version::Linux);
        views.version.selectItemAtIndex(isize::from(selected));
        views.version_row.setHidden(!supports_linux);
        views
            .version_download_row
            .setHidden(!supports_linux || !selected || installed);
        views
            .version_download
            .setEnabled(supports_linux && self.ivars().linux_games_worker.borrow().is_none());
        let model = self.library_model()?;
        let scaling_available = portwyn_app::title_routes::upscaling_available() && !selected;
        let generation = portwyn_app::title_routes::frame_generation_available() && !selected;
        views.generation_row.setHidden(!generation);
        let on = generation && model.frame_generation(&id)?;
        let hints = model.presentation_hints(on)?;
        if generation {
            views.generation.selectItemAtIndex(isize::from(on));
            views.generation.setEnabled(true);
            views.generation_mark.setHidden(!on);
            views.generation_hint.setHidden(!on);
            if on {
                let hint = portwyn_app::library_presentation::generation_hint(&hints);
                views
                    .generation_hint
                    .setStringValue(&NSString::from_str(hint));
            }
        }
        views.upscaling_row.setHidden(!scaling_available);
        let mut scaling = false;
        if scaling_available {
            let choice = model.upscaling(&id)?;
            views.show_upscaling(choice, hints.upscaling, hints.base)?;
            scaling = !choice.is_off();
        }
        let retina = {
            let settings = self.ivars().model.borrow();
            self.current_interface_scale(settings.as_ref().context("settings model was released")?)
                == portwyn_core::RetinaScale::Retina
        };
        views.retina_row.setHidden(scaling || !retina);
        let full = model.retina_resolution(&id)? == portwyn_core::RetinaResolution::Full;
        views.retina.selectItemAtIndex(isize::from(full));
        views.retina.setEnabled(true);
        let default_full = portwyn_app::title_routes::default_retina_resolution(&id)
            == portwyn_core::RetinaResolution::Full;
        views.retina_mark.setHidden(full == default_full);
        let pacing_enabled = self.ivars().background_rate.is_some();
        views.full_speed_in_background.setHidden(!pacing_enabled);
        if pacing_enabled {
            views
                .full_speed_in_background
                .setState(isize::from(model.keeps_full_speed_in_background(&id)?));
        }
        let capabilities = self.ivars().controller.borrow().capabilities().cloned();
        let recommendation = model.title_recommendation(&id, capabilities.as_ref())?;
        views.recommendation_row.setHidden(recommendation.is_none());
        if let Some((recommendation, different)) = &recommendation {
            views
                .recommendation_text
                .setStringValue(&NSString::from_str(if *different {
                    "Portwyn recommends other settings for this game."
                } else {
                    "Using the recommended settings for this game."
                }));
            views
                .recommendation_text
                .setToolTip(Some(&NSString::from_str(&recommendation.route_summary)));
            views
                .recommendation_source
                .setStringValue(&NSString::from_str(&recommendation.source_line));
            views.recommended.setHidden(!different);
        }
        let rows = model.title_api_settings(&id, capabilities.as_ref())?;
        // An unchanged game follows its recommendation, so that is what
        // Default means here.
        let mut defaults = model.default_api_stacks(capabilities.as_ref())?;
        if let Some((recommendation, false)) = &recommendation {
            defaults.extend(recommendation.settings.api_stacks.clone());
        }
        let recommended = model.recommended_api_stacks(&id, capabilities.as_ref());
        let route_name = |id: &str| {
            self.ivars().model.borrow().as_ref().and_then(|m| {
                m.catalogue()
                    .stacks
                    .iter()
                    .find(|s| s.id == id)
                    .map(|s| portwyn_app::settings_model::friendly_stack_label(&s.label))
            })
        };
        let mut values = Vec::new();
        for (index, (api, choices, selected)) in rows.iter().enumerate() {
            let picker = &views.apis[index];
            picker.removeAllItems();
            picker.setAutoenablesItems(false);
            for (choice_index, (stack, label)) in choices.iter().enumerate() {
                let route = if stack.is_empty() {
                    defaults.get(api).map(String::as_str)
                } else {
                    Some(stack.as_str())
                };
                let label = if !stack.is_empty() {
                    label.clone()
                } else if route.is_some() && route == recommended.get(api).map(String::as_str) {
                    "Default (Recommended)".to_owned()
                } else {
                    "Default".to_owned()
                };
                picker.addItemWithTitle(&NSString::from_str(&label));
                super::set_route_tooltip(picker, choice_index, *api, stack);
                if let Some(item) = picker.itemAtIndex(isize::try_from(choice_index)?) {
                    item.setSubtitle(
                        route
                            .and_then(route_name)
                            .map(|name| NSString::from_str(&name))
                            .as_deref(),
                    );
                }
                if label == "Saved Choice Unavailable"
                    && let Some(item) = picker.itemAtIndex(isize::try_from(choice_index)?)
                {
                    item.setEnabled(false);
                    item.setToolTip(Some(&NSString::from_str("Choose another graphics option.")));
                }
            }
            Self::select_picker(picker, *selected);
            picker.setEnabled(choices.len() > 1);
            let tip = if picker.isEnabled() {
                portwyn_app::vm_service::api_route_warning(*api, &choices[*selected].0)
            } else {
                Some("Start Portwyn to see the graphics choices.")
            };
            picker.setToolTip(tip.map(NSString::from_str).as_deref());
            views.api_marks[index].setHidden(*selected == 0);
            values.push(choices.iter().map(|(stack, _)| stack.clone()).collect());
        }
        *views.choices.borrow_mut() = values;

        let options = model
            .title_compatibility_settings_with_capabilities(Some(&id), capabilities.as_ref())?;
        let baseline = model.title_default_settings(&id)?;
        let inherited = model.inherited_option_values()?;
        let mut advanced_changed = false;
        for (index, (option, row)) in options.iter().zip(&views.compatibility).enumerate() {
            row.picker.removeAllItems();
            for value in &option.values {
                let value = if value != "Use Portwyn Settings" {
                    value.clone()
                } else if let Some(used) = inherited.get(&option.id) {
                    format!("Default ({used})")
                } else {
                    "Default".to_owned()
                };
                row.picker.addItemWithTitle(&NSString::from_str(&value));
            }
            Self::select_picker(&row.picker, option.selected_index);
            row.picker.setEnabled(option.supported);
            row.picker.setToolTip(
                (!option.supported && !selected && option.id != "share-shaders")
                    .then(|| portwyn_app::settings_model::unavailable_option_hint(&option.id))
                    .map(NSString::from_str)
                    .as_deref(),
            );
            let changed = baseline
                .get(index)
                .is_some_and(|base| base.selected_index != option.selected_index);
            views.option_marks[index].setHidden(!changed);
            if changed && !PERFORMANCE.contains(&option.id.as_str()) {
                advanced_changed = true;
            }
            if option.id == "faster-shader-preparation" {
                views
                    .faster
                    .setState(isize::from(option.selected_index == 0));
                views.faster.setEnabled(option.supported);
            }
        }
        if advanced_changed {
            views.show_advanced.set(true);
        }

        let observed =
            portwyn_app::game_settings::observations(&self.ivars().disks.default_disk_path())?
                .into_iter()
                .find(|t| t.title_id == id);
        let detected: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, (api, _, _))| {
                observed.as_ref().is_some_and(|t| {
                    t.apis
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(&format!("{api:?}")))
                })
            })
            .map(|(index, _)| index)
            .collect();
        let running = self
            .ivars()
            .controller
            .borrow()
            .active_session_records()
            .iter()
            .any(|s| s.title_id().as_ref() == Some(&id));
        let applies = if self.ivars().waiting_routes.borrow().includes(&id)
            && self.ivars().controller.borrow().owns_process()
        {
            "Restart Portwyn to use this."
        } else if running {
            "This app is running. Changes apply the next time it starts."
        } else {
            "Changes apply the next time the app starts."
        };
        views.hint.setStringValue(&NSString::from_str(
            &if portwyn_app::community_compat::anti_cheat(self.ivars().disks.data_root(), &id) {
                format!(
                    "{}\n{applies}",
                    portwyn_app::community_compat::ANTI_CHEAT_WARNING
                )
            } else {
                applies.to_owned()
            },
        ));
        self.layout_title_settings(&detected);
        Ok(())
    }

    /// Stack the visible sections from the top and size the sheet to fit.
    #[allow(clippy::too_many_lines)] // One pass places every section in order.
    fn layout_title_settings(&self, detected: &[usize]) {
        let Some(views) = self.ivars().title_settings_views.get() else {
            return;
        };
        let changed_api = |index: usize| !views.api_marks[index].isHidden();
        let show_all = views.show_all_apis.get() || detected.is_empty();
        let api_visible: Vec<bool> = (0..views.api_rows.len())
            .map(|index| show_all || detected.contains(&index) || changed_api(index))
            .collect();
        let hidden_apis = api_visible.iter().filter(|visible| !**visible).count();
        // Lay out downward from y = 0, then flip into AppKit coordinates.
        let mut placed: Vec<(&NSView, f64, f64)> = Vec::new();
        let mut y = 20.0;
        placed.push((&views.name, y, 22.0));
        y += 24.0;
        let hint_height = views
            .hint
            .cell()
            .map_or(16.0, |cell| {
                cell.cellSizeForBounds(NSRect::new(
                    NSPoint::ZERO,
                    NSSize::new(WIDTH - 48.0, f64::MAX),
                ))
                .height
                .ceil()
            })
            .max(16.0);
        views
            .hint
            .setFrameSize(NSSize::new(WIDTH - 48.0, hint_height));
        placed.push((&views.hint, y, hint_height));
        y += hint_height + 18.0;
        if !views.version_row.isHidden() {
            let height = views.version_row.frame().size.height;
            placed.push((&views.version_row, y, height));
            y += height;
        }
        if !views.version_download_row.isHidden() {
            placed.push((&views.version_download_row, y, 58.0));
            y += 58.0;
        }
        // A Linux version draws without these choices.
        let linux = !views.version_row.isHidden() && views.version.indexOfSelectedItem() == 1;
        views.graphics_heading.setHidden(linux);
        if linux {
            views.recommendation_row.setHidden(true);
            views.retina_row.setHidden(true);
        } else {
            placed.push((&views.graphics_heading, y, 18.0));
            y += 24.0;
        }
        if !views.recommendation_row.isHidden() {
            placed.push((&views.recommendation_row, y, 88.0));
            y += 88.0;
        }
        let mut ordered: Vec<usize> = detected.to_vec();
        ordered.extend((0..views.api_rows.len()).filter(|index| !detected.contains(index)));
        for index in ordered {
            let view = &views.api_rows[index];
            let visible = api_visible[index] && !linux;
            view.setHidden(!visible);
            if visible {
                let height = view.frame().size.height;
                placed.push((view, y, height));
                y += height;
            }
        }
        views.show_all.setHidden(
            linux || detected.is_empty() || (hidden_apis == 0 && !views.show_all_apis.get()),
        );
        views
            .show_all
            .setState(isize::from(views.show_all_apis.get()));
        if !views.show_all.isHidden() {
            let height = views.show_all.frame().size.height;
            placed.push((&views.show_all, y + 4.0, height));
            y += height + 10.0;
        }
        y += 18.0;
        placed.push((&views.performance_heading, y, 18.0));
        y += 24.0;
        let mut advanced_rows = Vec::new();
        // The wait limit only means something while effects wait briefly.
        let bounded = views
            .compatibility
            .iter()
            .find(|option| option.id == "cold-scene-effects")
            .is_some_and(|option| option.picker.indexOfSelectedItem() == 2);
        for (option, view) in views.compatibility.iter().zip(&views.option_rows) {
            // Share shaders is Steam-only for now; hide rather than grey it out.
            if (option.id == "cold-scene-wait" && !bounded)
                || (option.id == "share-shaders" && !option.picker.isEnabled())
                || (linux && portwyn_app::library_model::is_windows_only_option(&option.id))
            {
                view.setHidden(true);
                continue;
            }
            if PERFORMANCE.contains(&option.id.as_str()) {
                let height = view.frame().size.height;
                view.setHidden(false);
                placed.push((view, y, height));
                y += height;
            } else {
                advanced_rows.push(view);
            }
        }
        for view in [
            &views.upscaling_row,
            &views.generation_row,
            &views.retina_row,
        ] {
            if !view.isHidden() {
                let height = view.frame().size.height;
                placed.push((view, y, height));
                y += height;
            }
        }
        if !views.full_speed_in_background.isHidden() {
            let height = views.full_speed_in_background.frame().size.height;
            placed.push((&views.full_speed_in_background, y + 4.0, height));
            y += height + 8.0;
        }
        y += 18.0;
        views
            .advanced
            .setState(isize::from(views.show_advanced.get()));
        let height = views.advanced.frame().size.height;
        placed.push((&views.advanced, y, height));
        y += height + 10.0;
        for view in advanced_rows {
            view.setHidden(!views.show_advanced.get());
            if views.show_advanced.get() {
                let height = view.frame().size.height;
                placed.push((view, y, height));
                y += height;
            }
        }
        y += 16.0;
        let content_height = y;
        let document = views
            .scroll
            .documentView()
            .expect("title settings document");
        // Distance from the top, to keep while the sheet is open.
        let scrolled = if views.window.isVisible() {
            let shown = views.scroll.contentView().bounds();
            document.frame().size.height - shown.origin.y - shown.size.height
        } else {
            0.0
        };
        document.setFrameSize(NSSize::new(WIDTH, content_height));
        for (view, top, height) in placed {
            let x = if view.frame().size.width >= WIDTH {
                0.0
            } else {
                24.0
            };
            view.setFrameOrigin(NSPoint::new(x, content_height - top - height));
        }
        // Each disclosure's words sit beside its chevron.
        views.show_all_label.setHidden(views.show_all.isHidden());
        for (button, label) in [
            (&views.show_all, &views.show_all_label),
            (&views.advanced, &views.advanced_label),
        ] {
            let frame = button.frame();
            let size = label.frame().size;
            label.setFrameOrigin(NSPoint::new(
                frame.origin.x + frame.size.width + 4.0,
                frame.origin.y + (frame.size.height - size.height) / 2.0,
            ));
        }
        let height = (content_height + FOOTER).min(MAX_HEIGHT);
        views.window.setContentSize(NSSize::new(WIDTH, height));
        views.scroll.setFrame(NSRect::new(
            NSPoint::new(0.0, FOOTER),
            NSSize::new(WIDTH, height - FOOTER),
        ));
        let clip = views.scroll.contentView();
        clip.scrollToPoint(NSPoint::new(
            0.0,
            (content_height - (height - FOOTER) - scrolled.max(0.0)).max(0.0),
        ));
        views.scroll.reflectScrolledClipView(&clip);
    }

    pub(super) fn title_settings_failed(&self) {
        if let Some(views) = self.ivars().title_settings_views.get() {
            views.hint.setStringValue(&NSString::from_str(
                "These settings can’t be read. Choose Reset to Defaults to start again.",
            ));
            for picker in &views.apis {
                picker.setEnabled(false);
            }
            for row in &views.compatibility {
                row.picker.setEnabled(false);
            }
            views.faster.setEnabled(false);
            views.retina.setEnabled(false);
            views.upscaling.setEnabled(false);
            views.generation.setEnabled(false);
        }
    }
}
