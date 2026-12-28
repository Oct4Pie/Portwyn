//! Every alert, sheet and panel starts here, so none of them can refuse Quit.
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSAlert, NSOpenPanel, NSSavePanel, NSWindow};

/// `AppKit` answers a quit with "User canceled", without asking Portwyn, while
/// a sheet, an alert with several buttons or a save panel is open. With this,
/// a sheet closes as canceled and Portwyn's own quit question follows.
pub(super) fn allow_quit(window: &NSWindow) {
    window.setPreventsApplicationTerminationWhenModal(false);
}

pub(super) fn alert(mtm: MainThreadMarker) -> Retained<NSAlert> {
    let alert = NSAlert::new(mtm);
    allow_quit(&alert.window());
    alert
}

pub(super) fn open_panel(mtm: MainThreadMarker) -> Retained<NSOpenPanel> {
    let panel = NSOpenPanel::openPanel(mtm);
    allow_quit(&panel);
    panel
}

pub(super) fn save_panel(mtm: MainThreadMarker) -> Retained<NSSavePanel> {
    let panel = NSSavePanel::savePanel(mtm);
    allow_quit(&panel);
    panel
}

/// Offscreen check of what these return, from the native view check.
#[cfg(feature = "developer-tools")]
pub(super) fn check(mtm: MainThreadMarker) -> anyhow::Result<()> {
    let (alert, open, save) = (alert(mtm).window(), open_panel(mtm), save_panel(mtm));
    let windows: [&NSWindow; 3] = [&alert, &open, &save];
    for window in windows {
        anyhow::ensure!(
            !window.preventsApplicationTerminationWhenModal(),
            "an open alert or panel would refuse Quit"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn no_alert_sheet_or_panel_can_refuse_quit() {
        let mut checked = 0;
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut directories = vec![source];
        while let Some(directory) = directories.pop() {
            for entry in std::fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    directories.push(path);
                    continue;
                }
                if path.extension().is_none_or(|kind| kind != "rs")
                    || path.ends_with("macos_alert.rs")
                {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let lines: Vec<_> = text.lines().collect();
                for (index, line) in lines.iter().enumerate() {
                    for made_elsewhere in [
                        "NSAlert::new(",
                        "NSAlert::alloc(",
                        "NSOpenPanel::openPanel(",
                        "NSSavePanel::savePanel(",
                        "runModalForWindow(",
                    ] {
                        assert!(
                            !line.contains(made_elsewhere),
                            "{}:{}: use alert_ui",
                            path.display(),
                            index + 1
                        );
                    }
                    if line.contains("beginSheet_completionHandler(") {
                        assert!(
                            lines[index.saturating_sub(4)..index]
                                .iter()
                                .any(|line| line.contains("allow_quit(")),
                            "{}:{}: call allow_quit first",
                            path.display(),
                            index + 1
                        );
                    }
                    checked += usize::from(line.contains("alert_ui::"));
                }
            }
        }
        assert!(checked > 10);
    }
}
