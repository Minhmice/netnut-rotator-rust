use crate::{rotation::Quota, runtime::Status};

const COOLDOWN: u64 = 600;
const RULES: [(u64, &str); 4] = [
    (0, "Verified standby reserve is below the minimum."),
    (
        120,
        "9Router has been unreachable or unavailable for at least two minutes.",
    ),
    (0, "An account reported an authentication fault."),
    (
        120,
        "Codex demand has exceeded capacity for at least two minutes at the slot cap.",
    ),
];

#[derive(Default)]
pub struct Alerts {
    incidents: [Incident; 4],
}

#[derive(Default)]
struct Incident {
    since: Option<u64>,
    last_sent: Option<u64>,
    notified: bool,
}

impl Incident {
    fn update(&mut self, condition: Option<bool>, now: u64, delay: u64) -> bool {
        if condition != Some(true) {
            self.since = None;
            if condition == Some(false) {
                self.notified = false;
            }
            return false;
        }
        let since = *self.since.get_or_insert(now);
        if self.notified
            || now.saturating_sub(since) < delay
            || self
                .last_sent
                .is_some_and(|last| now.saturating_sub(last) < COOLDOWN)
        {
            return false;
        }
        self.notified = true;
        self.last_sent = Some(now);
        true
    }
}

impl Alerts {
    /// Observe a published snapshot; `now` is elapsed time in seconds from a monotonic clock.
    pub fn observe(&mut self, status: &Status, mask: u8, now: u64) {
        if mask & 15 == 0 {
            for state in &mut self.incidents {
                state.update(Some(false), now, 0);
            }
            return;
        }
        let mut messages = [None; 4];
        for (i, condition) in conditions(status).into_iter().enumerate() {
            let state = &mut self.incidents[i];
            if mask & (1 << i) == 0 {
                state.update(Some(false), now, 0);
            } else if state.update(condition, now, RULES[i].0) {
                messages[i] = Some(RULES[i].1);
            }
        }
        if messages.iter().any(Option::is_some) {
            notify(messages);
        }
    }
}

pub fn reserve_shortage(ready: usize, unknown: usize, minimum: u8) -> Option<bool> {
    let minimum = usize::from(minimum);
    if ready >= minimum {
        Some(false)
    } else if ready.saturating_add(unknown) < minimum {
        Some(true)
    } else {
        None
    }
}

fn conditions(status: &Status) -> [Option<bool>; 4] {
    let mut ready = 0;
    let mut standby_unknown = 0;
    let mut auth_fault = false;
    let mut auth_unknown = false;
    if status.observed {
        for account in status
            .accounts
            .iter()
            .filter(|account| !status.blocked.contains(&account.id))
        {
            let unknown = account.quota == Quota::Unknown;
            if !account.active {
                if account.ready && account.fresh(status.config.standby_interval) {
                    ready += 1;
                } else if account.checked_at.is_none_or(|at| {
                    crate::engine::now_ms() / 1000
                        >= at.saturating_add(status.config.standby_interval)
                }) || matches!(
                    account.eligibility(false),
                    "unread" | "stale" | "quota_missing"
                ) {
                    standby_unknown += 1;
                }
            }
            auth_fault |= account.quota == Quota::AccountFault;
            auth_unknown |= unknown;
        }
    }
    let offline = status.connected.then_some(!status.observed || status.stale);
    let excess = if status.observed && !status.stale {
        status.codex_rpm.map(|rpm| {
            status.config.auto
                && status.config.enabled
                && status.active.len() >= usize::from(status.config.max_slots)
                && rpm > status.config.rpm_per_slot * u64::from(status.config.max_slots)
        })
    } else {
        None
    };
    [
        if status.observed && !status.stale && status.config.enabled {
            reserve_shortage(ready, standby_unknown, status.reserve_min)
        } else {
            None
        },
        offline,
        (status.observed && (auth_fault || !auth_unknown)).then_some(auth_fault),
        excess,
    ]
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn notify(messages: [Option<&'static str>; 4]) {
    // A short-lived worker reaps native helpers without blocking runtime publishing.
    let _ = std::thread::Builder::new().spawn(move || {
        let body = messages.into_iter().flatten().collect::<Vec<_>>().join(" ");
        let _ = notification_command(&body)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    });
}

#[cfg(target_os = "macos")]
fn notification_command(body: &str) -> std::process::Command {
    let mut command = std::process::Command::new("/usr/bin/osascript");
    command.env_clear().args([
        "-e",
        "on run argv",
        "-e",
        "display notification (item 1 of argv) with title \"NetNut Rotator\"",
        "-e",
        "end run",
        "--",
        body,
    ]);
    command
}

#[cfg(target_os = "windows")]
fn notification_command(body: &str) -> std::process::Command {
    use std::{os::windows::process::CommandExt, path::PathBuf, process::Command};

    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType=WindowsRuntime] > $null
[Windows.UI.Notifications.ToastNotification, Windows.UI.Notifications, ContentType=WindowsRuntime] > $null
$xml = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02)
$text = $xml.GetElementsByTagName('text')
$text.Item(0).AppendChild($xml.CreateTextNode('NetNut Rotator')) > $null
$text.Item(1).AppendChild($xml.CreateTextNode($env:NETNUT_ALERT_BODY)) > $null
$toast = [Windows.UI.Notifications.ToastNotification]::new($xml)
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe').Show($toast)
"#;
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut command =
        Command::new(PathBuf::from(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    command
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .env_clear()
        .env("SystemRoot", root)
        .env("NETNUT_ALERT_BODY", body)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            SCRIPT,
        ]);
    command
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn notify(_: [Option<&'static str>; 4]) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standby_waits_for_verified_data() {
        let mut status = Status::default();
        assert_eq!(conditions(&status)[0], None);
        status.observed = true;
        status.stale = false;
        status.config.enabled = true;
        status.reserve_min = 1;
        status.accounts = [crate::engine::AccountView {
            id: String::new(),
            active: false,
            quota: Quota::Unknown,
            ready: false,
            threshold: None,
            checked_at: None,
        }]
        .into();
        assert_eq!(conditions(&status)[0], None);
        std::sync::Arc::make_mut(&mut status.accounts)[0].quota = Quota::AccountFault;
        std::sync::Arc::make_mut(&mut status.accounts)[0].checked_at = Some(0);
        assert_eq!(conditions(&status)[0], None);
        std::sync::Arc::make_mut(&mut status.accounts)[0].checked_at =
            Some(crate::engine::now_ms() / 1000);
        assert_eq!(conditions(&status)[0], Some(true));
        assert_eq!(conditions(&status)[2], Some(true));
    }

    #[test]
    fn persistence_recovery_and_cooldown() {
        let mut state = Incident::default();
        assert!(!state.update(Some(true), 0, 120));
        assert!(!state.update(Some(true), 119, 120));
        assert!(!state.update(None, 120, 120));
        assert!(!state.update(Some(true), 121, 120));
        assert!(state.update(Some(true), 241, 120));
        assert!(!state.update(Some(true), 500, 120));
        assert!(!state.update(None, 501, 120));
        assert!(!state.update(Some(true), 502, 120));
        assert!(!state.update(Some(false), 503, 120));
        assert!(!state.update(Some(true), 504, 120));
        assert!(!state.update(Some(true), 840, 120));
        assert!(state.update(Some(true), 841, 120));
    }

    #[test]
    fn only_fresh_codex_rpm_above_actual_cap_counts() {
        let mut status = Status {
            observed: true,
            connected: true,
            ..Status::default()
        };
        status.config.auto = true;
        status.config.enabled = true;
        status.config.max_slots = 2;
        status.codex_rpm = Some(21);
        status.active = vec![String::new()];
        assert_eq!(conditions(&status)[3], Some(false));
        status.active.push(String::new());
        assert_eq!(conditions(&status)[3], Some(true));
        status.codex_rpm = Some(20);
        assert_eq!(conditions(&status)[3], Some(false));
        status.stale = true;
        assert_eq!(conditions(&status)[3], None);
        assert_eq!(conditions(&status)[1], Some(true));
    }
}
