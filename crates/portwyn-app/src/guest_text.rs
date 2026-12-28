use unicode_general_category::{GeneralCategory, get_general_category};

pub const WINDOW_TITLE: usize = 120;
pub const APP_NAME: usize = 64;
pub const MESSAGE: usize = 512;

#[must_use]
pub fn guest_text(text: &str, limit: usize) -> String {
    let clean: String = text
        .chars()
        .filter(|&c| {
            !matches!(
                get_general_category(c),
                GeneralCategory::Control
                    | GeneralCategory::Format
                    | GeneralCategory::LineSeparator
                    | GeneralCategory::ParagraphSeparator
            )
        })
        .skip_while(|c| c.is_whitespace())
        .take(limit)
        .collect();
    clean.trim_end().to_owned()
}

pub(crate) fn display_name(text: &mut String, fallback: &str) {
    *text = guest_text(text, WINDOW_TITLE);
    if text.is_empty() {
        fallback.clone_into(text);
    }
}

pub(crate) fn sanitize_window_report(report: &mut portwyn_protocol::WindowReport) {
    report.message = guest_text(&report.message, MESSAGE);
    for window in &mut report.windows {
        display_name(&mut window.title, "App");
    }
    if let Some(controls) = &mut report.app_window_controls {
        for app in &mut controls.apps {
            app.name = guest_text(&app.name, APP_NAME);
        }
    }
    if let Some(result) = &mut report.steam_launch_result {
        result.message = guest_text(&result.message, MESSAGE);
    }
    if let Some(result) = &mut report.app_result {
        result.message = guest_text(&result.message, MESSAGE);
    }
    for data in report.app_data.iter_mut().flatten() {
        for name in &mut data.others {
            display_name(name, "App");
        }
    }
    if let Some(tray) = &mut report.tray {
        tray.items
            .retain(|item| !item.key.is_empty() && item.key.len() <= 256);
        tray.items.truncate(16);
        for item in &mut tray.items {
            item.title = guest_text(&item.title, APP_NAME);
            item.tooltip = guest_text(&item.tooltip, MESSAGE);
            sanitize_menu(&mut item.menu, 4, &mut 64);
        }
    }
}

fn sanitize_menu(
    entries: &mut Vec<portwyn_protocol::TrayMenuEntry>,
    depth: usize,
    left: &mut usize,
) {
    if depth == 0 {
        entries.clear();
        return;
    }
    let mut kept = 0;
    for entry in entries.iter_mut().take(*left) {
        if *left == 0 {
            break;
        }
        kept += 1;
        *left -= 1;
        entry.label = guest_text(&entry.label, WINDOW_TITLE);
        sanitize_menu(&mut entry.children, depth - 1, left);
    }
    entries.truncate(kept);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_controls_and_formatting_and_limits_unicode_characters() {
        assert_eq!(guest_text(" \n\u{202e}Café\u{200b}\u{2028}! ", 4), "Café");
        assert_eq!(guest_text("\0\t\u{7f}\u{2066}\u{fff9}", 100), "");
    }
}
