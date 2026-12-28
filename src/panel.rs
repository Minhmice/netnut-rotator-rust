use crate::desktop::Update;
use netnut_rotator_rust::{rotation::Quota, runtime::Status};
use serde_json::{Value, json};
use std::{collections::HashMap, error::Error, fs, io, path::PathBuf};
use tao::{
    dpi::{PhysicalPosition, PhysicalSize},
    event_loop::{EventLoopProxy, EventLoopWindowTarget},
    window::{Window, WindowBuilder, WindowId},
};
use tray_icon::Rect;
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder};

const HTML: &str = concat!(
    "<!doctype html><html lang='en'><head><meta charset='utf-8'>",
    "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'\">",
    "<title>Netnut Rotator</title><style>",
    include_str!("panel/style.css"),
    "</style></head><body>",
    include_str!("panel/filters.svg"),
    "<div id='unit'><div class='shell'><section class='app' aria-label='Netnut Rotator'></section></div></div>",
    "<script>'use strict';",
    include_str!("panel/views.js"),
    "\n",
    include_str!("panel/motion.js"),
    "\n",
    include_str!("panel/controller.js"),
    "</script></body></html>"
);

pub(super) fn menu_action(request: &str) -> Option<&str> {
    match request {
        "refresh" | "rotation" | "auto" | "login" => Some(request),
        _ => {
            let (key, value) = request.split_once(':')?;
            // desktop.rs additionally checks the value against the native menu presets.
            (matches!(
                key,
                "target" | "minimum" | "maximum" | "rpm" | "interval" | "standby"
            ) && value.parse::<u64>().is_ok())
            .then_some(request)
        }
    }
}

#[derive(Default)]
struct Labels {
    numbers: HashMap<String, usize>,
    next: usize,
}

impl Labels {
    fn snapshot(&mut self, s: &Status) -> Value {
        let cfg = &s.config;
        // Project only display data. Router IDs, endpoints and credentials never enter the page.
        let accounts: Vec<_> = s.accounts.iter().map(|a| {
            let id = match self.numbers.get(&a.id) {
                Some(id) => *id,
                None => {
                    self.next += 1;
                    self.numbers.insert(a.id.clone(), self.next);
                    self.next
                }
            };
            let (percent, reset_at) = match a.quota {
                Quota::Known { percent, reset_at, .. } if (0.0..=100.0).contains(&percent) => (Some((percent * 10.0).round()/10.0), reset_at),
                _ => (None,None),
            };
            let weekly=a.quota.weekly();
            let blocked=s.blocked.contains(&a.id);
            let fresh=a.fresh(if a.active {cfg.interval} else {cfg.standby_interval});
            let estimate=s.weekly_estimates.get(&a.id).filter(|_|s.observed && !s.stale && fresh);
            let eligibility=if !blocked && !a.active && a.checked_at.is_some() && !fresh {"stale"} else {a.eligibility(blocked)};
            json!({"id":id,"active":a.active,"blocked":blocked,"ready":!blocked && s.observed && a.ready && fresh,"threshold":a.threshold,
                "weekly_percent":weekly.map(|w|w.percent),"weekly_reset_at":weekly.and_then(|w|w.reset_at),
                "weekly_eta":estimate.map(|e|e.0),"confidence":estimate.map(|e|e.1),"eligibility":eligibility,
                "rank":s.ranks.get(&a.id).copied().unwrap_or(0),"eta":s.estimates.get(&a.id),
                "checked_at":a.checked_at,"percent":percent,"reset_at":reset_at,"fault":a.quota == Quota::AccountFault})
        }).collect();
        let counts = s.observed.then(|| s.pool_counts());
        let preview = if !s.observed || s.stale {
            "Waiting for fresh data".to_owned()
        } else if !s.config.enabled {
            "Rotation paused".to_owned()
        } else {
            let mut text = s.preview.clone();
            for (action, id) in [
                ("off", &s.preview_accounts.0),
                ("on", &s.preview_accounts.1),
            ] {
                if let Some(number) = id.as_ref().and_then(|id| self.numbers.get(id)) {
                    text.push_str(&format!(" · {action} A{number:02}"));
                }
            }
            text
        };
        json!({"accounts":accounts,"connected":s.connected,"observed":s.observed,"stale":s.stale,
            "scale":s.scale,"mask":s.mask,
            "healthy":counts.map(|c|c.0),"ready_count":counts.map(|c|c.1),"reserve_min":s.reserve_min,
            "preview":preview,"handoff":s.handoff,
            "switching":s.switching,"notice":s.account_notice,
            "tokens":s.codex_tokens,"rpm":s.codex_rpm,"pending":s.pending,"desired":s.desired,
            "history_error":s.history_error,"reason":s.reason,"checking":s.checking,
            "updated_at":s.updated_at,"config":{"enabled":cfg.enabled,"auto":cfg.auto,"target":cfg.target,
            "min_slots":cfg.min_slots,"max_slots":cfg.max_slots,"interval":cfg.interval,"standby_interval":cfg.standby_interval,
            "rpm_per_slot":cfg.rpm_per_slot,"autostart":cfg.autostart}})
    }

    fn history(&self, s: &Status, scope: HistoryScope, revision: u32) -> Option<String> {
        let (name, seconds, pulse) = match scope {
            HistoryScope::None => return None,
            HistoryScope::Overview => ("overview", 3600, false),
            HistoryScope::Hour => ("hour", 3600, true),
            HistoryScope::Day => ("day", 86400, true),
        };
        let cutoff = crate::desktop::unix_now().saturating_sub(seconds + 5);
        let samples =
            &s.activity.samples[s.activity.samples.partition_point(|(at, _)| *at < cutoff)..];
        let timeline: Vec<_> = if pulse {
            s.timeline
                .iter()
                .map(|event| {
                    let number = event.account.as_ref().and_then(|id| self.numbers.get(id));
                    (event.at, &event.kind, number, &event.reason)
                })
                .collect()
        } else {
            Vec::new()
        };
        let changes = if pulse && timeline.is_empty() {
            &s.activity.changes[..]
        } else {
            &[]
        };
        Some(json!({"scope":name,"revision":revision,"samples":samples,"changes":changes,"timeline":timeline}).to_string())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HistoryScope {
    None,
    Overview,
    Hour,
    Day,
}

impl HistoryScope {
    pub(super) fn from_request(request: &str) -> Option<(Self, u32)> {
        let (scope, revision) = request.strip_prefix("history:")?.split_once(':')?;
        let scope = match scope {
            "none" => Self::None,
            "overview" => Self::Overview,
            "hour" => Self::Hour,
            "day" => Self::Day,
            _ => return None,
        };
        Some((scope, revision.parse().ok()?))
    }
}

fn dispatch_update(
    old: &str,
    previous: Option<&str>,
    data: &str,
    history: Option<&str>,
    send: impl FnOnce(&str) -> bool,
) -> bool {
    if old == data && previous == history {
        return false;
    }
    let next = if old == data { "null" } else { data };
    let chart = if previous == history {
        "null"
    } else {
        history.unwrap_or("null")
    };
    send(&format!("updatePanel({next},{chart})"))
}

fn dimensions(compact: bool) -> (f64, f64) {
    if compact { (328., 300.) } else { (408., 610.) }
}

fn bounds(
    anchor: Rect,
    origin: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    scale: f64,
    compact: bool,
) -> (PhysicalPosition<i32>, PhysicalSize<u32>) {
    let px = |n: f64| (n * scale).round() as i32;
    let gap = px(8.0);
    let x = anchor.position.x as i32 + anchor.size.width as i32 / 2;
    let top = origin.y + gap;
    let bottom = origin.y + size.height as i32 - gap;
    let above = anchor.position.y as i32 - gap;
    let below = anchor.position.y as i32 + anchor.size.height as i32 + gap;
    let up = above - top > bottom - below;
    let available = if up { above - top } else { bottom - below };
    let (width, height) = dimensions(compact);
    let h = px(height).min(available).max(1);
    let w = px(width).min(size.width as i32 - 2 * gap).max(1);
    let left = origin.x + gap;
    let right = origin.x + size.width as i32 - gap - w;
    let position = PhysicalPosition::new(
        (x - w / 2).clamp(left, right.max(left)),
        if up { above - h } else { below },
    );
    (position, PhysicalSize::new(w as u32, h as u32))
}

#[derive(Default, serde::Deserialize, serde::Serialize, PartialEq, Clone, Copy)]
struct Placement {
    pinned: bool,
    position: Option<(i32, i32)>,
}

impl Placement {
    fn load(path: &std::path::Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, path: &std::path::Path) -> io::Result<()> {
        let temp = path.with_extension("tmp");
        fs::write(&temp, serde_json::to_vec(self)?)?;
        fs::rename(temp, path)
    }
}

fn floating_bounds(
    (x, y): (i32, i32),
    origin: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    scale: f64,
    compact: bool,
) -> (PhysicalPosition<i32>, PhysicalSize<u32>) {
    let gap = (8. * scale).round() as i32;
    let fit = |coord: i32, start: i32, span: u32, length: f64| {
        let length = ((length * scale).round() as i32)
            .min(span as i32 - 2 * gap)
            .max(1);
        let min = start + gap;
        (
            coord.clamp(min, (start + span as i32 - gap - length).max(min)),
            length as u32,
        )
    };
    let (width, height) = dimensions(compact);
    let (left, w) = fit(x, origin.x, size.width, width);
    let (top, h) = fit(y, origin.y, size.height, height);
    (PhysicalPosition::new(left, top), PhysicalSize::new(w, h))
}

// Drop the webview before its parent. No browser process is created on tray startup.
pub(super) struct Panel {
    view: WebView,
    _context: WebContext,
    window: Window,
    placement_path: PathBuf,
    saved: Placement,
    pinned: bool,
    initial: PhysicalPosition<i32>,
    anchor: Rect,
    labels: Labels,
    ready: bool,
    snapshot: String,
    history_scope: HistoryScope,
    history_revision: u32,
    history: Option<String>,
}

impl Panel {
    pub fn open(
        events: &EventLoopWindowTarget<Update>,
        proxy: EventLoopProxy<Update>,
        anchor: Rect,
        compact: bool,
    ) -> Result<Self, Box<dyn Error>> {
        let data = crate::data_dir()?;
        let placement_path = data.join("panel.json");
        let saved = Placement::load(&placement_path);
        let restored = saved.position.and_then(|(x, y)| {
            events
                .available_monitors()
                .find(|m| {
                    let origin = m.position();
                    let size = m.size();
                    (origin.x..origin.x + size.width as i32).contains(&x)
                        && (origin.y..origin.y + size.height as i32).contains(&y)
                })
                .map(|m| floating_bounds((x, y), m.position(), m.size(), m.scale_factor(), compact))
        });
        let (pos, size) = if let Some(restored) = restored {
            restored
        } else {
            let m = events
                .monitor_from_point(anchor.position.x, anchor.position.y)
                .or_else(|| events.primary_monitor())
                .ok_or("No display available")?;
            bounds(anchor, m.position(), m.size(), m.scale_factor(), compact)
        };
        let builder = WindowBuilder::new()
            .with_title("Netnut Rotator")
            .with_decorations(false)
            .with_resizable(false)
            .with_always_on_top(saved.pinned)
            .with_visible(false)
            .with_position(pos)
            .with_inner_size(size);
        #[cfg(windows)]
        let builder = {
            use tao::platform::windows::WindowBuilderExtWindows;
            builder
                .with_skip_taskbar(true)
                .with_undecorated_shadow(true)
        };
        #[cfg(all(windows, target_env = "msvc"))]
        let builder = {
            use tao::{
                platform::windows::{IconExtWindows, WindowBuilderExtWindows},
                window::Icon,
            };
            // Resource ID declared by build.rs.
            let icon = Icon::from_resource(1, None)?;
            builder
                .with_window_icon(Some(icon.clone()))
                .with_taskbar_icon(Some(icon))
        };
        let window = builder.build(events)?;
        let id = window.id();
        let mut context = WebContext::new(Some(data.join("WebView")));
        // NavigateToString reports a data URI on WebView2, WKWebView uses about:blank.
        let loaded = std::cell::Cell::new(false);
        let web = WebViewBuilder::new_with_web_context(&mut context)
            .with_html(HTML)
            .with_focused(false)
            .with_devtools(false)
            .with_hotkeys_zoom(false)
            .with_background_color((16, 17, 20, 255))
            .with_navigation_handler(move |url| {
                (url == "about:blank" || url.starts_with("data:text/html")) && !loaded.replace(true)
            })
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_ipc_handler(move |req| {
                if req.body().len() <= 32 {
                    let _ = proxy.send_event(Update::Panel(id, req.into_body()));
                }
            });
        #[cfg(windows)]
        let web = {
            use wry::WebViewBuilderExtWindows;
            web.with_default_context_menus(false)
        };
        let view = web.build(&window)?;
        Ok(Self {
            view,
            _context: context,
            window,
            placement_path,
            saved,
            pinned: saved.pinned,
            initial: pos,
            anchor,
            labels: Labels::default(),
            ready: false,
            snapshot: String::new(),
            history_scope: HistoryScope::None,
            history_revision: 0,
            history: None,
        })
    }
    pub fn id(&self) -> WindowId {
        self.window.id()
    }
    pub fn account(&self, number: usize) -> Option<String> {
        self.labels
            .numbers
            .iter()
            .find(|(_, n)| **n == number)
            .map(|(id, _)| id.clone())
    }
    pub fn dismiss_on_blur(&self) -> bool {
        self.ready && !self.pinned
    }
    pub fn drag(&self) {
        let _ = self.window.drag_window();
    }
    pub fn toggle_pin(&mut self) {
        self.pinned = !self.pinned;
        self.window.set_always_on_top(self.pinned);
        let _ = self
            .view
            .evaluate_script(&format!("setPinned({})", self.pinned));
        self.persist();
    }
    fn floating_position(&self) -> Option<(i32, i32)> {
        let pos = self.window.outer_position().ok()?;
        (self.saved.position.is_some() || pos != self.initial).then_some((pos.x, pos.y))
    }
    fn persist(&mut self) {
        let next = Placement {
            pinned: self.pinned,
            position: self.floating_position().or(self.saved.position),
        };
        if next != self.saved {
            match next.save(&self.placement_path) {
                Ok(()) => self.saved = next,
                Err(e) => eprintln!("Cannot save window placement: {e}"),
            }
        }
    }
    pub fn resize(&mut self, compact: bool) {
        let Some(m) = self.window.current_monitor() else {
            return;
        };
        let (pos, size) = if let Some(xy) = self.floating_position() {
            floating_bounds(xy, m.position(), m.size(), m.scale_factor(), compact)
        } else {
            let result = bounds(
                self.anchor,
                m.position(),
                m.size(),
                m.scale_factor(),
                compact,
            );
            self.initial = result.0;
            result
        };
        self.window.set_inner_size(size);
        self.window.set_outer_position(pos);
    }
    pub fn show(&mut self, status: &Status, compact: bool, smoke: bool) {
        if self.ready {
            return;
        }
        self.ready = true;
        self.snapshot = self.labels.snapshot(status).to_string();
        if !compact {
            self.history_scope = HistoryScope::Overview;
        }
        self.history = self
            .labels
            .history(status, self.history_scope, self.history_revision);
        let _ = self.view.evaluate_script(&format!(
            "window.__smoke={smoke};receive({},{compact},{},{},{})",
            self.snapshot,
            cfg!(windows),
            self.pinned,
            self.history.as_deref().unwrap_or("null")
        ));
        self.window.set_visible(true);
        self.focus();
    }
    pub fn focus(&self) {
        if self.ready {
            self.window.set_focus();
            let _ = self.view.focus();
        }
    }
    pub(super) fn select_history(&mut self, status: &Status, scope: HistoryScope, revision: u32) {
        if revision > self.history_revision {
            self.history_scope = scope;
            self.history_revision = revision;
            self.history = None;
            self.update(status);
        }
    }

    pub(super) fn quota_history(
        &self,
        revision: u32,
        rows: Option<netnut_rotator_rust::journal::QuotaHistory>,
    ) {
        if let Ok(rows) = serde_json::to_string(&rows) {
            let _ = self
                .view
                .evaluate_script(&format!("receiveQuotaHistory({revision},{rows})"));
        }
    }

    pub(super) fn clear_quota_history(&self) {
        let _ = self.view.evaluate_script("closeQuotaHistory()");
    }

    pub fn update(&mut self, status: &Status) {
        if !self.ready {
            return;
        }
        let data = self.labels.snapshot(status).to_string();
        let history = self
            .labels
            .history(status, self.history_scope, self.history_revision);
        if dispatch_update(
            &self.snapshot,
            self.history.as_deref(),
            &data,
            history.as_deref(),
            |script| self.view.evaluate_script(script).is_ok(),
        ) {
            self.snapshot = data;
            self.history = history;
        }
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        if self.ready {
            self.persist();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use netnut_rotator_rust::engine::AccountView;
    #[test]
    fn restores_pin_and_clamps_expansion_on_a_scaled_secondary_monitor() {
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path().join("panel.json");
        let saved = Placement {
            pinned: true,
            position: Some((-42, 670)),
        };
        saved.save(&path).unwrap();
        let restored = Placement::load(&path);
        assert!(restored.pinned);
        let (pos, size) = floating_bounds(
            restored.position.unwrap(),
            (-1280, 0).into(),
            (1280, 720).into(),
            1.5,
            false,
        );
        assert_eq!((pos.x, pos.y), (-624, 12));
        assert_eq!((size.width, size.height), (612, 696));
        Placement {
            pinned: false,
            position: Some((pos.x, pos.y)),
        }
        .save(&path)
        .unwrap();
        assert!(!Placement::load(&path).pinned);
        fs::write(&path, b"{").unwrap();
        assert!(Placement::load(&path).position.is_none());
    }
    #[test]
    fn panel_never_receives_router_identity_or_unscoped_usage() {
        let mut s = Status {
            tokens: Some(999),
            codex_tokens: Some(0),
            observed: true,
            ..Default::default()
        };
        s.config.url = "https://private.example".into();
        s.accounts = vec![AccountView {
            id: "sensitive".into(),
            active: true,
            ready: false,
            quota: Quota::Unknown,
            threshold: None,
            checked_at: None,
        }]
        .into();
        let v = Labels::default().snapshot(&s);
        assert_eq!(v["tokens"], 0);
        assert!(v["accounts"][0]["percent"].is_null());
        assert!(!v.to_string().contains("sensitive"));
        assert!(!v.to_string().contains("private.example"));
        assert_eq!(menu_action("quit"), None);
        assert_eq!(menu_action("target:2;quit"), None);
    }
    #[test]
    fn ipc_budgets_cover_roster_overview_and_pulse() {
        use netnut_rotator_rust::journal::{Activity, Event};
        use std::sync::Arc;
        let now = crate::desktop::unix_now();
        let mut status = Status {
            observed: true,
            connected: true,
            ..Default::default()
        };
        status.accounts = (0..32)
            .map(|i| AccountView {
                id: format!("id-{i}"),
                active: i < 4,
                ready: i >= 4,
                quota: Quota::Known {
                    percent: 95.5,
                    reset_at: Some(now as i64 + 3600),
                    weekly: Some(netnut_rotator_rust::rotation::QuotaWindow {
                        percent: 80.,
                        reset_at: Some(now as i64 + 36000),
                    }),
                },
                threshold: None,
                checked_at: Some(now),
            })
            .collect();
        status.activity = Arc::new(Activity {
            samples: (0..1440).rev().map(|i| (now - i * 60, Some(18))).collect(),
            changes: vec![],
        });
        status.timeline = (0..100)
            .map(|i| Event {
                at: now - 3600 * i,
                kind: "Activated".into(),
                account: Some("id-0".into()),
                reason: "Weekly exhausted".into(),
            })
            .collect();
        let mut labels = Labels::default();
        let data = labels.snapshot(&status).to_string();
        for (scope, cap) in [
            (HistoryScope::None, 11500),
            (HistoryScope::Overview, 13000),
            (HistoryScope::Hour, 18000),
            (HistoryScope::Day, 41000),
        ] {
            let history = labels.history(&status, scope, 1);
            let measure = |old, previous, next| {
                let mut count = (0, 0);
                dispatch_update(old, previous, next, history.as_deref(), |script| {
                    count.0 += 1;
                    count.1 += script.len();
                    true
                });
                count
            };
            let (sends, bytes) = measure("", None, &data);
            eprintln!("IPC cap={cap} sends={sends} bytes={bytes}");
            assert_eq!(sends, 1);
            assert!(bytes <= cap, "{bytes} bytes > {cap}");
            assert_eq!(measure(&data, history.as_deref(), &data), (0, 0));
            assert_eq!(
                measure(&data, history.as_deref(), "{\"rpm\":1}"),
                (1, "updatePanel({\"rpm\":1},null)".len())
            );
        }
    }
    #[test]
    fn history_only_sends_data_for_selected_scope() {
        use netnut_rotator_rust::journal::Activity;
        let now = crate::desktop::unix_now();
        let status = Status {
            activity: Activity {
                samples: vec![(now - 7200, Some(91)), (now - 60, Some(14))],
                changes: vec![(now - 60, 2, 3)],
            }
            .into(),
            ..Default::default()
        };
        let labels = Labels::default();
        assert!(labels.history(&status, HistoryScope::None, 0).is_none());
        let overview: Value =
            serde_json::from_str(&labels.history(&status, HistoryScope::Overview, 0).unwrap())
                .unwrap();
        assert_eq!(overview["samples"], json!([[now - 60, 14]]));
        assert_eq!(overview["changes"], json!([]));
        let day: Value =
            serde_json::from_str(&labels.history(&status, HistoryScope::Day, 2).unwrap()).unwrap();
        assert_eq!(day["samples"], json!([[now - 7200, 91], [now - 60, 14]]));
        assert_eq!(day["changes"], json!([[now - 60, 2, 3]]));
    }
    #[test]
    fn popover_fits_scaled_secondary_display_at_both_edges() {
        for y in [0., 695.] {
            let rect = Rect {
                position: PhysicalPosition::new(-22., y),
                size: PhysicalSize::new(22, 22),
            };
            let (pos, size) = bounds(
                rect,
                PhysicalPosition::new(-1280, 0),
                PhysicalSize::new(1280, 720),
                1.5,
                false,
            );
            assert!(pos.x >= -1280 && pos.x + size.width as i32 <= 0);
            assert!(pos.y >= 0 && pos.y + size.height as i32 <= 720);
            assert!(if y == 0. {
                pos.y > 22
            } else {
                pos.y + (size.height as i32) < 695
            });
        }
    }
}
