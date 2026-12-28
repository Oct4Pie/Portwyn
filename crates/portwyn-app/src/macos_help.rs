//! The Help menu: the website, Discord and Discussions.
use super::{AppDelegate, DefinedClass, NSString};
use objc2_app_kit::NSWorkspace;
use objc2_foundation::NSURL;
use portwyn_app::{app_updates, help_links};

fn open(url: Option<String>) {
    if let Some(url) = url.and_then(|url| NSURL::URLWithString(&NSString::from_str(&url))) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

impl AppDelegate {
    fn repository(&self) -> Option<String> {
        app_updates::repository(&self.ivars().resources.update_config())
    }

    pub(super) fn questions_url(&self) -> Option<String> {
        help_links::discussions(self.repository().as_deref())
    }

    /// Help → **Troubleshooting**.
    pub(super) fn open_troubleshooting() {
        open(Some(help_links::site_page(help_links::TROUBLESHOOTING)));
    }

    /// Help → **Join the Discord**.
    pub(super) fn open_discord() {
        open(Some(help_links::DISCORD.to_owned()));
    }

    /// Help → **Ask a Question**.
    pub(super) fn open_questions(&self) {
        open(self.questions_url());
    }
}
