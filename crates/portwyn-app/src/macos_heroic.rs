//! `AppKit` side of the Heroic download: the Settings row and guest requests.
use super::{
    AppDelegate, DefinedClass, HeroicWorker, NSString, SetupControl, TryRecvError, sync_channel,
    thread,
};
use portwyn_app::heroic_package::{HeroicPackage, Status};
use portwyn_app::optional_download::Requirement;
use portwyn_app::player_message::player_message;

/// What the Settings row shows besides the package files.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct HeroicRow {
    settings: bool,
    inactive: bool,
    downloading: bool,
    percent: Option<u64>,
}

impl AppDelegate {
    fn heroic(&self) -> HeroicPackage {
        HeroicPackage::for_disk(&self.ivars().disks.default_disk_path())
    }

    fn heroic_requirement(&self) -> Option<Requirement> {
        Requirement::read(&self.ivars().resources.heroic_requirement()).ok()
    }

    pub(super) fn refresh_heroic(&self) {
        let Some(views) = self.ivars().settings_views.get() else {
            return;
        };
        let preferences = &views.preferences;
        let requirement = self.heroic_requirement();
        let installed = self.heroic().has_any_package();
        let worker = self.ivars().heroic_worker.borrow();
        preferences
            .heroic_group
            .setHidden(!installed && requirement.is_none());
        let title = worker.as_ref().map_or_else(
            || {
                if installed {
                    "Remove".into()
                } else {
                    "Download".into()
                }
            },
            |worker| match Status::from_progress(&worker.control.progress(), worker.total) {
                Status::Downloading { received, total } => {
                    format!("{}%", received.saturating_mul(100) / total.max(1))
                }
                _ => "…".into(),
            },
        );
        preferences
            .heroic_button
            .setTitle(&NSString::from_str(&title));
        preferences.heroic_button.setEnabled(
            worker.is_none()
                && if installed {
                    self.vm_is_inactive()
                } else {
                    requirement.is_some()
                },
        );
        preferences
            .heroic_size
            .setStringValue(&NSString::from_str(&requirement.map_or_else(
                String::new,
                |req| {
                    portwyn_app::human_bytes(if installed {
                        req.installed_bytes
                    } else {
                        req.download_bytes
                    })
                },
            )));
    }

    pub(super) fn change_heroic_download(&self) {
        let heroic = self.heroic();
        if heroic.has_any_package() {
            let question = self.game_alert(
                "Remove Heroic?",
                "You can download it again.",
                &["Remove", "Cancel"],
            );
            if question.runModal() != objc2_app_kit::NSAlertFirstButtonReturn {
                return;
            }
            if let Err(error) = heroic.remove(self.vm_is_inactive()) {
                eprintln!("Heroic removal: {error:#}");
                if let Some(views) = self.ivars().settings_views.get() {
                    views.message.setStringValue(&NSString::from_str(
                        "Couldn’t remove Heroic. Shut down Portwyn and try again.",
                    ));
                }
            }
            self.refresh_heroic();
        } else {
            self.start_heroic_download(None);
        }
    }

    /// Verify the published package or download it. A guest request joins a
    /// running download.
    fn start_heroic_download(&self, nonce: Option<String>) {
        if let Some(worker) = self.ivars().heroic_worker.borrow_mut().as_mut() {
            if nonce.is_some() {
                worker.nonce = nonce;
                worker.last = None;
            }
            return;
        }
        let heroic = self.heroic();
        let Some(requirement) = self.heroic_requirement() else {
            if let Some(nonce) = nonce
                && let Err(error) = heroic.write_status(&nonce, Status::Failed)
            {
                eprintln!("Heroic status: {error:#}");
            }
            return;
        };
        let control = SetupControl::default();
        let worker_control = control.clone();
        let (sender, receiver) = sync_channel(1);
        *self.ivars().heroic_worker.borrow_mut() = Some(HeroicWorker {
            receiver,
            control,
            nonce,
            total: requirement.download_bytes,
            last: None,
        });
        thread::spawn(move || {
            let result = heroic
                .verify(&requirement, &worker_control)
                .and_then(|ready| {
                    if ready {
                        Ok(())
                    } else {
                        heroic.install(&requirement, &worker_control)
                    }
                });
            let _ = sender.send(result);
        });
        self.refresh_heroic();
    }

    pub(super) fn poll_heroic(&self) {
        let heroic = self.heroic();
        if !self.ivars().heroic_checked.replace(true)
            && let Some(requirement) = self.heroic_requirement()
            && heroic.needs_download(&requirement)
        {
            self.start_heroic_download(None);
        }
        match heroic.take_request() {
            Ok(Some(nonce)) => self.start_heroic_download(Some(nonce)),
            Ok(None) => {}
            Err(error) => eprintln!("Heroic request: {error:#}"),
        }
        let result = self
            .ivars()
            .heroic_worker
            .borrow()
            .as_ref()
            .and_then(|worker| match worker.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Err(anyhow::anyhow!("Heroic worker ended")))
                }
            });
        let mut changed = result.is_some();
        if let Some(result) = result {
            let worker = self.ivars().heroic_worker.borrow_mut().take();
            self.ivars().heroic_pruned.set(false);
            if let Err(error) = &result {
                eprintln!("Heroic download: {error:#}");
                self.show_download_failure("Heroic", player_message(error));
            }
            if let Some(nonce) = worker.and_then(|worker| worker.nonce)
                && let Err(error) = heroic.write_status(&nonce, Status::from_result(&result))
            {
                eprintln!("Heroic status: {error:#}");
            }
        } else if let Some(worker) = self.ivars().heroic_worker.borrow_mut().as_mut()
            && let Some(nonce) = worker.nonce.clone()
        {
            let status = match Status::from_progress(&worker.control.progress(), worker.total) {
                // Whole percents are enough for the guest's label.
                Status::Downloading { received, total } => Status::Downloading {
                    received: received.saturating_mul(100) / total.max(1),
                    total: 100,
                },
                other => other,
            };
            if worker.last != Some(status) {
                worker.last = Some(status);
                if let Err(error) = heroic.write_status(&nonce, status) {
                    eprintln!("Heroic status: {error:#}");
                }
            }
        }
        let inactive = self.vm_is_inactive();
        if !inactive {
            self.ivars().heroic_pruned.set(false);
        } else if self.ivars().heroic_worker.borrow().is_none()
            && !self.ivars().heroic_pruned.replace(true)
            && let Some(requirement) = self.heroic_requirement()
        {
            changed = true;
            if let Err(error) = heroic.prune(&requirement, true) {
                eprintln!("Heroic cleanup: {error:#}");
            }
        }
        // The row reads the pin and scans downloads; redo that only when
        // something it shows can have changed.
        let worker = self.ivars().heroic_worker.borrow();
        let percent = worker.as_ref().and_then(|worker| {
            match Status::from_progress(&worker.control.progress(), worker.total) {
                Status::Downloading { received, total } => {
                    Some(received.saturating_mul(100) / total.max(1))
                }
                _ => None,
            }
        });
        let row = HeroicRow {
            settings: self.ivars().settings_views.get().is_some(),
            inactive,
            downloading: worker.is_some(),
            percent,
        };
        drop(worker);
        if self.ivars().heroic_row.replace(Some(row)) != Some(row) || changed {
            self.refresh_heroic();
        }
    }
}

#[cfg(feature = "developer-tools")]
pub(super) fn check_offscreen(delegate: &AppDelegate) -> anyhow::Result<()> {
    use super::snapshot_native_view;
    use objc2_app_kit::{
        NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    };
    let disk = delegate.ivars().disks.default_disk_path();
    let settings = portwyn_app::vm_service::guest_settings_dir(&disk);
    let views = delegate
        .ivars()
        .settings_views
        .get()
        .expect("Settings factory");
    let group = &views.preferences.heroic_group;
    for (name, appearance) in [
        ("light", unsafe { NSAppearanceNameAqua }),
        ("dark", unsafe { NSAppearanceNameDarkAqua }),
    ] {
        let appearance = NSAppearance::appearanceNamed(appearance).expect("system appearance");
        group.setAppearance(Some(&appearance));
        delegate.refresh_heroic();
        anyhow::ensure!(
            views.preferences.heroic_button.title().to_string() == "Download",
            "Heroic row doesn't offer Download"
        );
        snapshot_native_view(group, &format!("heroic-storage-download-{name}"))?;
        // UI fixture only: the download and its checks are unit-tested.
        let package = settings
            .join("heroic")
            .join(format!("{}.deb", "a".repeat(64)));
        std::fs::create_dir_all(package.parent().expect("package folder"))?;
        std::fs::write(&package, b"fixture")?;
        delegate.refresh_heroic();
        anyhow::ensure!(
            views.preferences.heroic_button.title().to_string() == "Remove",
            "downloaded Heroic doesn't offer Remove"
        );
        snapshot_native_view(group, &format!("heroic-storage-remove-{name}"))?;
        HeroicPackage::for_disk(&disk).remove(true)?;
    }
    Ok(())
}
