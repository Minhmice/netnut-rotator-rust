use crate::{
    desktop::Update,
    update::{self, DownloadedUpdate},
};
use std::{
    error::Error,
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};
use tao::event_loop::EventLoopProxy;
use tray_icon::menu::{CheckMenuItem, MenuItem, Submenu};

const PERIOD: Duration = Duration::from_secs(6 * 60 * 60);

pub struct Updates {
    pub menu: Submenu,
    pub staged: Option<DownloadedUpdate>,
    pub next: Option<Instant>,
    checking: bool,
    generation: u64,
    enabled: CheckMenuItem,
    status: MenuItem,
    apply: MenuItem,
    data: PathBuf,
    isolated: bool,
}
impl Updates {
    pub fn new(data: PathBuf, isolated: bool) -> Result<Self, Box<dyn Error>> {
        let supported = !isolated && update::install::supported();
        let automatic = supported && !data.join("updates.disabled").exists();
        let enabled = CheckMenuItem::with_id(
            "updates-toggle",
            "Automatic updates",
            supported,
            automatic,
            None,
        );
        let status = MenuItem::with_id(
            "updates-status",
            if supported {
                "No check yet"
            } else {
                "Manual installation required"
            },
            false,
            None,
        );
        let apply = MenuItem::with_id("updates-apply", "Install and restart", false, None);
        let menu = Submenu::with_items(
            format!("Updates · {}", env!("CARGO_PKG_VERSION")),
            !isolated,
            &[
                &status,
                &enabled,
                &MenuItem::with_id("updates-check", "Check for updates", true, None),
                &apply,
                &MenuItem::with_id("updates-auth", "Set GitHub access…", true, None),
                &MenuItem::with_id("updates-remove", "Remove saved GitHub access", true, None),
            ],
        )?;
        Ok(Self {
            menu,
            staged: None,
            next: automatic.then(Instant::now),
            checking: false,
            generation: 0,
            enabled,
            status,
            apply,
            data,
            isolated,
        })
    }
    pub fn check(&mut self, proxy: EventLoopProxy<Update>) {
        self.start_check(proxy, false);
    }
    fn start_check(&mut self, proxy: EventLoopProxy<Update>, manual: bool) {
        self.next = self.enabled.is_checked().then(|| Instant::now() + PERIOD);
        if self.checking || self.isolated || self.staged.is_some() {
            return;
        }
        let directory = self.data.join("updates");
        let generation = self.generation;
        self.checking = true;
        self.status.set_text("Checking GitHub…");
        if std::thread::Builder::new()
            .name("release-check".into())
            .spawn(move || {
                let result = update::check(&directory, manual);
                let _ = proxy.send_event(Update::Downloaded(generation, result));
            })
            .is_err()
        {
            self.checking = false;
            self.status.set_text("Cannot start update check");
        }
    }
    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.checking = false;
        self.apply.set_enabled(false);
        if let Some(package) = self.staged.take() {
            let _ = fs::remove_dir_all(package.directory);
        }
    }
    pub fn received(
        &mut self,
        generation: u64,
        result: Result<Option<DownloadedUpdate>, update::UpdateError>,
    ) {
        if generation != self.generation {
            if let Ok(Some(package)) = result {
                let _ = fs::remove_dir_all(package.directory);
            }
            return;
        }
        self.checking = false;
        match result {
            Ok(Some(package)) => {
                if update::install::supported() {
                    self.status
                        .set_text(format!("Verified {} · ready", package.version));
                    self.staged = Some(package);
                    self.apply.set_enabled(true);
                } else {
                    self.status.set_text("Update available · install manually");
                    let _ = fs::remove_dir_all(package.directory);
                }
            }
            Ok(None) => self.status.set_text("Up to date"),
            Err(error) => self.status.set_text(error.to_string()),
        }
    }
    pub fn automatic(&self) -> bool {
        self.enabled.is_checked()
    }
    pub fn action(
        &mut self,
        id: &str,
        proxy: EventLoopProxy<Update>,
    ) -> Result<(), Box<dyn Error>> {
        if self.isolated {
            return Ok(());
        }
        match id {
            "updates-toggle" => {
                let path = self.data.join("updates.disabled");
                let on = self.automatic();
                let result = if on {
                    fs::remove_file(path)
                } else {
                    fs::write(path, [])
                };
                if let Err(err) = result {
                    self.enabled.set_checked(!on);
                    return Err(err.into());
                }
                if on {
                    self.check(proxy);
                } else {
                    self.next = None;
                }
            }
            "updates-check" => self.start_check(proxy, true),
            "updates-auth" => {
                if update::prompt_and_store_credential()? {
                    self.invalidate();
                    self.check(proxy);
                }
            }
            "updates-remove" => {
                self.invalidate();
                self.enabled.set_checked(false);
                self.next = None;
                self.status.set_text("Automatic updates disabled");
                let disabled = fs::write(self.data.join("updates.disabled"), []);
                update::remove_credential()?;
                disabled?;
                self.status.set_text("Local access removed");
            }
            _ => (),
        }
        Ok(())
    }
}
