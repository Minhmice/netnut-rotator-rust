use crate::desktop::Update;
use netnut_rotator_rust::{rotation::Quota, runtime::Status};
use serde_json::{Value, json};
use std::{collections::HashMap, error::Error};
use tao::{
    dpi::{PhysicalPosition, PhysicalSize},
    event_loop::{EventLoopProxy, EventLoopWindowTarget},
    monitor::MonitorHandle,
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
                Quota::Known { percent, reset_at } if (0.0..=100.0).contains(&percent) => (Some((percent * 10.0).round()/10.0), reset_at),
                _ => (None,None),
            };
            json!({"id":id,"active":a.active,"ready":s.observed && a.ready,"threshold":a.threshold,
                "checked_at":a.checked_at,"percent":percent,"reset_at":reset_at,"fault":a.quota == Quota::AccountFault})
        }).collect();
        json!({"accounts":accounts,"connected":s.connected,"observed":s.observed,"stale":s.stale,
            "tokens":s.codex_tokens,"rpm":s.codex_rpm,"pending":s.pending,"desired":s.desired,
            "activity":s.activity.as_ref(),"history_error":s.history_error,"reason":s.reason,"checking":s.checking,
            "updated_at":s.updated_at,"config":{"enabled":cfg.enabled,"auto":cfg.auto,"target":cfg.target,
            "min_slots":cfg.min_slots,"max_slots":cfg.max_slots,"interval":cfg.interval,"standby_interval":cfg.standby_interval,
            "rpm_per_slot":cfg.rpm_per_slot,"autostart":cfg.autostart}})
    }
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
    let h = px(if compact { 300.0 } else { 610.0 })
        .min(available)
        .max(1);
    let w = px(if compact { 328.0 } else { 408.0 })
        .min(size.width as i32 - 2 * gap)
        .max(1);
    let left = origin.x + gap;
    let right = origin.x + size.width as i32 - gap - w;
    let position = PhysicalPosition::new(
        (x - w / 2).clamp(left, right.max(left)),
        if up { above - h } else { below },
    );
    (position, PhysicalSize::new(w as u32, h as u32))
}

// Drop the webview before its parent. No browser process is created on tray startup.
pub(super) struct Panel {
    view: WebView,
    _context: WebContext,
    window: Window,
    monitor: MonitorHandle,
    anchor: Rect,
    labels: Labels,
    ready: bool,
}

impl Panel {
    pub fn open(
        events: &EventLoopWindowTarget<Update>,
        proxy: EventLoopProxy<Update>,
        anchor: Rect,
        compact: bool,
    ) -> Result<Self, Box<dyn Error>> {
        let monitor = events
            .monitor_from_point(anchor.position.x, anchor.position.y)
            .or_else(|| events.primary_monitor())
            .ok_or("No display available")?;
        let (pos, size) = bounds(
            anchor,
            monitor.position(),
            monitor.size(),
            monitor.scale_factor(),
            compact,
        );
        let builder = WindowBuilder::new()
            .with_title("Netnut Rotator")
            .with_decorations(false)
            .with_resizable(false)
            .with_always_on_top(true)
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
        let window = builder.build(events)?;
        let id = window.id();
        let mut context = WebContext::new(Some(crate::data_dir()?.join("WebView")));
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
            monitor,
            anchor,
            labels: Labels::default(),
            ready: false,
        })
    }
    pub fn id(&self) -> WindowId {
        self.window.id()
    }
    #[cfg(target_os = "macos")]
    pub fn visible(&self) -> bool {
        self.ready
    }
    pub fn resize(&self, compact: bool) {
        let (pos, size) = bounds(
            self.anchor,
            self.monitor.position(),
            self.monitor.size(),
            self.monitor.scale_factor(),
            compact,
        );
        self.window.set_inner_size(size);
        self.window.set_outer_position(pos);
    }
    pub fn show(&mut self, status: &Status, compact: bool) {
        if self.ready {
            return;
        }
        self.ready = true;
        let data = self.labels.snapshot(status);
        let _ = self
            .view
            .evaluate_script(&format!("receive({data},{compact},{})", cfg!(windows)));
        self.window.set_visible(true);
        self.focus();
    }
    pub fn focus(&self) {
        if self.ready {
            self.window.set_focus();
            let _ = self.view.focus();
        }
    }
    pub fn update(&mut self, status: &Status) {
        if self.ready {
            let data = self.labels.snapshot(status);
            let _ = self.view.evaluate_script(&format!("receive({data})"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use netnut_rotator_rust::engine::AccountView;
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
