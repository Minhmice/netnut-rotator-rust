use netnut_rotator_rust::{
    rotation::Quota,
    runtime::{Command, Runtime, Status},
};
use rfd::{MessageButtons, MessageDialog, MessageDialogResult};
use std::{
    env,
    error::Error,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tao::{
    event::{Event, StartCause, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    platform::run_return::EventLoopExtRunReturn,
};
use tray_icon::{
    MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu},
};
const TITLE: &str = "Netnut Rotator";
pub(crate) enum Update {
    Action(MenuEvent),
    Started,
    Downloaded(
        u64,
        Result<Option<crate::update::DownloadedUpdate>, crate::update::UpdateError>,
    ),
    Install(bool, bool),
    State(Box<Status>),
    Toggle(tray_icon::Rect),
    Show,
    #[cfg(windows)]
    Activate,
    Panel(tao::window::WindowId, String),
    QuotaHistory(
        tao::window::WindowId,
        u32,
        Option<netnut_rotator_rust::journal::QuotaHistory>,
    ),
}
fn metric(v: Option<u64>) -> String {
    match v {
        None => "—".into(),
        Some(n) if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1e6),
        Some(n) if n >= 10_000 => format!("{:.1}K", n as f64 / 1e3),
        Some(n) => n.to_string(),
    }
}
fn summary(s: &Status) -> String {
    let active = if s.observed {
        s.active.len().to_string()
    } else {
        "—".into()
    };
    let health = if s.observed {
        let (healthy, ready) = s.pool_counts();
        format!("{healthy} healthy · {ready} ready")
    } else {
        "— healthy · — ready".into()
    };
    format!(
        "{active}/{} Codex · {health} · {} tokens · {} RPM{}",
        s.desired,
        metric(s.codex_tokens),
        s.codex_rpm.map_or("—".into(), |n| n.to_string()),
        if s.stale { " (stale)" } else { "" }
    )
}
pub(super) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn duration(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("{seconds} s"),
        _ if seconds % 3600 == 0 => format!("{} h", seconds / 3600),
        _ => format!("{} min", seconds.div_ceil(60)),
    }
}

fn quota_label(index: usize, quota: Quota, now: u64) -> String {
    let Quota::Known {
        percent, reset_at, ..
    } = quota
    else {
        return format!("Account {index} · Quota unavailable");
    };
    if !(0.0..=100.0).contains(&percent) {
        return format!("Account {index} · Quota unavailable");
    }
    let filled = (percent / 10.0).floor() as usize;
    let bar = "█".repeat(filled) + &"░".repeat(10 - filled);
    let reset = match reset_at.and_then(|at| u64::try_from(at).ok()) {
        Some(at) if at > now => format!("Resets in {}", duration(at - now)),
        Some(_) => "Reset time passed".into(),
        None => "Reset time unavailable".into(),
    };
    format!("Account {index} · {bar} {percent:.1}% left · {reset}")
}

fn is_reduction(s: &Status, target: u8) -> bool {
    s.observed && s.active.len() > usize::from(target)
}

struct Presets {
    menu: Submenu,
    items: Vec<(u64, CheckMenuItem)>,
}

impl Presets {
    fn new(
        title: &str,
        key: &str,
        values: impl IntoIterator<Item = u64>,
        label: impl Fn(u64) -> String,
    ) -> Result<Self, Box<dyn Error>> {
        let menu = Submenu::new(title, true);
        let mut items = Vec::new();
        for value in values {
            let item =
                CheckMenuItem::with_id(format!("{key}:{value}"), label(value), true, false, None);
            menu.append(&item)?;
            items.push((value, item));
        }
        Ok(Self { menu, items })
    }

    fn update(&self, title: String, selected: Option<u64>, allowed: impl Fn(u64) -> bool) {
        self.menu.set_text(title);
        for (value, item) in &self.items {
            item.set_checked(selected == Some(*value));
            item.set_enabled(allowed(*value));
        }
    }
}

fn quota_rows(s: &Status, now: u64) -> impl Iterator<Item = String> + '_ {
    s.active.iter().enumerate().map(move |(i, id)| {
        let quota = s
            .quotas
            .iter()
            .find(|(account, _)| account == id)
            .map_or(Quota::Unknown, |(_, quota)| *quota);
        let mut label = quota_label(i + 1, quota, now);
        if !s.observed {
            label.push_str(" (stale)");
        }
        label
    })
}

fn message(text: &str) -> MessageDialog {
    MessageDialog::new().set_title(TITLE).set_description(text)
}
pub fn run(
    runtime: Runtime,
    background: bool,
    data: std::path::PathBuf,
    smoke: bool,
    mut trial: Option<crate::update::install::Trial>,
    #[cfg(windows)] activation: Arc<crate::activation::Activation>,
) -> Result<(), Box<dyn Error>> {
    let mut events = EventLoopBuilder::<Update>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        events.set_activation_policy(ActivationPolicy::Accessory);
    }
    let exe = env::current_exe()?;
    let startup = auto_launch::AutoLaunchBuilder::new()
        .set_app_name(TITLE)
        .set_app_path(exe.to_str().ok_or("Invalid application path")?)
        .set_args(&["--background"])
        .set_windows_enable_mode(auto_launch::WindowsEnableMode::CurrentUser)
        .build()?;
    let login_enabled = !smoke && startup.is_enabled().unwrap_or(false);
    // Upgrade the old sign-in command without enabling a disabled login item.
    if login_enabled && !background && env::var_os("NETNUT_DATA_DIR").is_none() {
        if let Err(error) = startup.enable() {
            message(&format!("Cannot update sign-in command: {error}")).show();
        }
    }
    let icon = if cfg!(target_os = "macos") {
        include_bytes!("../icons/tray.png").as_slice()
    } else {
        include_bytes!("../icons/32x32.png").as_slice()
    };
    let rgba = image::load_from_memory(icon)?.into_rgba8();
    let (w, h) = rgba.dimensions();
    let icon = tray_icon::Icon::from_rgba(rgba.into_raw(), w, h)?;
    let stats = MenuItem::with_id("status", "Netnut Rotator · Starting…", true, None);
    let refresh = MenuItem::with_id("refresh", "Refresh quota", true, None);
    let quotas = Submenu::new("Active account quotas", true);
    let quota_details = MenuItem::with_id("quota-details", "Quota not checked yet", true, None);
    quotas.append(&quota_details)?;
    let mut account_rows: Vec<MenuItem> = Vec::new();
    let rotation = CheckMenuItem::with_id("rotation", "Rotation", true, false, None);
    let auto = CheckMenuItem::with_id("auto", "Auto Scaling", true, false, None);
    let target = Presets::new("Manual slots", "target", 2..=8, |n| format!("{n} accounts"))?;
    let minimum = Presets::new("Minimum slots", "minimum", 2..=8, |n| {
        format!("{n} accounts")
    })?;
    let maximum = Presets::new("Maximum slots", "maximum", 2..=8, |n| {
        format!("{n} accounts")
    })?;
    let rpm = Presets::new(
        "Target RPM/account",
        "rpm",
        [5, 10, 15, 20, 30, 40, 60],
        |n| format!("{n} RPM"),
    )?;
    let interval = Presets::new(
        "Active interval",
        "interval",
        [15, 30, 60, 120, 180, 300, 600, 900, 1800, 3600],
        duration,
    )?;
    let standby = Presets::new(
        "Standby interval",
        "standby",
        [300, 600, 900, 1800, 3600],
        duration,
    )?;
    let scaling = Submenu::with_items(
        "Scaling",
        true,
        &[
            &auto,
            &target.menu,
            &PredefinedMenuItem::separator(),
            &minimum.menu,
            &maximum.menu,
            &rpm.menu,
        ],
    )?;
    let cadence = Submenu::with_items("Quota polling", true, &[&interval.menu, &standby.menu])?;
    let login = CheckMenuItem::with_id("login", "Open at sign-in", true, login_enabled, None);
    let mut updates = crate::desktop_updates::Updates::new(
        data.clone(),
        smoke || env::var_os("NETNUT_DATA_DIR").is_some(),
    )?;
    let menu = Menu::with_items(&[
        &stats,
        &quotas,
        &refresh,
        &PredefinedMenuItem::separator(),
        &rotation,
        &scaling,
        &cadence,
        &PredefinedMenuItem::separator(),
        &login,
        &updates.menu,
        &MenuItem::with_id("quit", "Quit", true, None),
    ])?;
    let builder = TrayIconBuilder::new()
        .with_tooltip(TITLE)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_menu_on_right_click(true);
    #[cfg(target_os = "macos")]
    let builder = builder.with_icon_templated(icon);
    #[cfg(not(target_os = "macos"))]
    let builder = builder.with_icon(icon);
    let mut builder = Some(builder);
    let mut tray = None;
    let proxy = events.create_proxy();
    MenuEvent::set_event_handler(Some(Arc::new(move |event| {
        let _ = proxy.send_event(Update::Action(event));
    })));
    let proxy = events.create_proxy();
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            rect,
            ..
        } = event
        {
            let _ = proxy.send_event(Update::Toggle(rect));
        }
    }));
    let panel_proxy = events.create_proxy();
    #[cfg(windows)]
    activation.clone().listen(panel_proxy.clone())?;
    let proxy = events.create_proxy();
    let mut panel: Option<crate::panel::Panel> = None;
    let mut compact = false;
    let mut dismissed = None::<std::time::Instant>;
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let (start_tx, start_rx) = std::sync::mpsc::channel::<()>();
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let worker = std::thread::Builder::new().name("netnut-engine".into()).spawn(move || {
        if smoke {return;}
        if start_rx.recv().is_err(){return;}
        executor.block_on(async move {
            tokio::select! {
                _ = shutdown => (),
                _ = runtime.run(rx, |s| { let _ = proxy.send_event(Update::State(Box::new(s.clone()))); }) => (),
            }
        })
    })?;
    let mut current = Status::default();
    let mut alerts = netnut_rotator_rust::alerts::Alerts::default();
    let started = std::time::Instant::now();
    let mut initialized = false;
    let mut failure: Option<Box<dyn Error>> = None;
    let mut stopping = false;
    let mut running = false;
    let mut smoke_complete = false;
    events.run_return(|event, target_loop, flow| {
        if matches!(flow, ControlFlow::ExitWithCode(_)) { return; }
        if running && !stopping && updates.next.is_some_and(|at|std::time::Instant::now()>=at) {updates.check(panel_proxy.clone());}
        *flow=if running && !stopping {updates.next.map_or(ControlFlow::Wait,ControlFlow::WaitUntil)} else {ControlFlow::Wait};
        if stopping && !matches!(event,Event::UserEvent(Update::Install(..))) {return;}
        #[cfg(windows)]
        let event = if matches!(event, Event::UserEvent(Update::Activate)) {
            let _ = activation.acknowledge();
            Event::UserEvent(Update::Show)
        } else { event };
        match event {
            Event::NewEvents(StartCause::Init) => {
                if let Some(builder) = builder.take() {
                    match builder.build() {
                        Ok(icon) => {
                            tray = Some(icon);
                            let _=panel_proxy.send_event(Update::Started);
                        }
                        Err(error) => { failure = Some(error.into()); *flow = ControlFlow::Exit; }
                    }
                }
            }
            Event::UserEvent(Update::Started)=>{
                if let Some(t)=trial.take() && let Err(e)=t.commit(){failure=Some(e);*flow=ControlFlow::Exit;return;}
                running=true;
                if !smoke {let _=start_tx.send(());}
                if !background {let _=panel_proxy.send_event(Update::Show);}
                if updates.next.is_some(){updates.check(panel_proxy.clone());*flow=ControlFlow::WaitUntil(updates.next.unwrap());}
            }
            Event::UserEvent(Update::Downloaded(generation,result))=>updates.received(generation,result),
            Event::UserEvent(Update::Install(safe,relaunch))=>{
                if safe {
                    if let Some(package)=updates.staged.take() && let Err(e)=crate::update::install::begin(&data,&package,relaunch){
                        message(&format!("Cannot start update: {e}. Reopen the application.")).show();
                        failure=Some(e);
                    }
                    *flow=ControlFlow::Exit;
                }else if relaunch {
                    stopping=false;
                    message("Finish the active handoff before installing the update.").show();
                }else{*flow=ControlFlow::Exit;}
            }
            Event::Reopen { .. } | Event::UserEvent(Update::Show) | Event::UserEvent(Update::Toggle(_)) => {
                let rect = if let Event::UserEvent(Update::Toggle(rect)) = event {
                    if panel.take().is_some() || dismissed.is_some_and(|at| at.elapsed().as_millis() < 180) {return;}
                    rect
                } else {
                    if let Some(p) = &panel {
                        p.focus();
                        return;
                    }
                    tray.as_ref().and_then(|icon| icon.rect()).unwrap_or_else(|| {
                        let mut rect = tray_icon::Rect::default();
                        if let Some(m) = target_loop.primary_monitor() {
                            rect.position = m.position().cast();
                            rect.position.x += f64::from(m.size().width) - 1.;
                            if cfg!(windows) { rect.position.y += f64::from(m.size().height) - 1.; }
                        }
                        rect
                    })
                };
                match crate::panel::Panel::open(target_loop, panel_proxy.clone(), rect, compact) {
                    Ok(window) => panel = Some(window),
                    Err(error) => {message(&format!("Cannot open control center: {error}. Right-click the icon for the native menu.")).show();}
                }
            }
            Event::WindowEvent { window_id, event:WindowEvent::CloseRequested, .. } if panel.as_ref().is_some_and(|p| p.id()==window_id) => panel=None,
            #[cfg(target_os="macos")]
            Event::WindowEvent { window_id, event:WindowEvent::Focused(false), .. } if panel.as_ref().is_some_and(|p| p.id()==window_id && p.dismiss_on_blur()) => {
                dismissed=Some(std::time::Instant::now());
                panel=None;
            }
            Event::UserEvent(Update::Panel(id, request)) => {
                let Some(p) = panel.as_mut().filter(|p| p.id()==id) else {return;};
                match request.as_str() {
                    "ready" => p.show(&current, compact,smoke),
                    "rendered" if smoke && tray.is_some() && running =>{smoke_complete=true;*flow=ControlFlow::Exit;}
                    _ if smoke=>(),
                    key if key.starts_with("reserve:")=>{
                        if let Ok(n @ 1..=8)=key[8..].parse::<u8>(){let _=tx.send(Command::Reserve(n));}
                    }
                    key if key.starts_with("history:") => {
                        if let Some((scope, revision)) = crate::panel::HistoryScope::from_request(key) {
                            p.select_history(&current, scope, revision);
                        }
                    }
                    key if key.starts_with("quota-history:") => {
                        let mut parts = key.split(':').skip(1);
                        if let (Some(number), Some(days), Some(revision), None) = (parts.next(), parts.next(), parts.next(), parts.next())
                            && let (Ok(number), Ok(days @ (1 | 7 | 30)), Ok(revision)) = (number.parse(), days.parse(), revision.parse::<u32>())
                            && let Some(account) = p.account(number)
                            && current.accounts.iter().any(|a| a.id == account)
                        {
                            let proxy = panel_proxy.clone();
                            let _ = tx.send(Command::QuotaHistory { router: current.config.url.clone(), account, days,
                                reply: Box::new(move |rows| { let _ = proxy.send_event(Update::QuotaHistory(id, revision, rows)); }) });
                        }
                    }
                    "drag" => p.drag(),
                    "pin" => p.toggle_pin(),
                    key if key.starts_with("priority:") || key.starts_with("alert:") => {
                        let mut parts=key.split(':');
                        if let (Some(kind),Some(n),Some(value),None)=(parts.next(),parts.next(),parts.next(),parts.next()) {
                            match kind {
                                "priority"=>if let (Some(account),Ok(rank @ -1..=1))=(n.parse().ok().and_then(|number|p.account(number)),value.parse::<i8>()){
                                    let _=tx.send(Command::Priority(account,rank));
                                },
                                "alert"=>if let (Ok(bit @ (1|2|4|8)),"0"|"1")=(n.parse::<u8>(),value){
                                    let _=tx.send(Command::Alert(bit,value=="1"));
                                },
                                _=>(),
                            }
                        }
                    }
                    key if key.starts_with("on:") || key.starts_with("prepareOff:") => {
                        if let Some(number)=key.split_once(':').and_then(|(_,n)|n.parse().ok()) && let Some(account)=p.account(number) {
                            if key.starts_with("on:") {
                                if current.accounts.iter().any(|a|a.id==account){let _=tx.send(Command::Account(account,true));}
                            } else if let Some(request)=current.disable_request(&account) {
                                let text=format!("Turn off Account {number:02}?\n\n{} active, {} healthy and {} verified standby left. Rotation is {}. Replacement is not guaranteed. This account stays off until you re-enable it.",current.active.len()-1,request.healthy_after,request.reserves,if request.enabled{"on"}else{"paused"});
                                if message(&text).set_buttons(MessageButtons::YesNo).show()==MessageDialogResult::Yes {let _=tx.send(Command::Disable(request));}
                            }else{message("Refresh the account list before turning an account off.").show();}
                        }
                    }
                    "blur" if !p.dismiss_on_blur() => return,
                    "blur" | "close" => {
                        if request=="blur" { dismissed=Some(std::time::Instant::now()); }
                        panel=None;
                    }
                    "compact" | "expand" => {
                        compact = request=="compact";
                        p.resize(compact);
                    }
                    _ => {
                        if let Some(action) = crate::panel::menu_action(&request) {
                            let _ = panel_proxy.send_event(Update::Action(MenuEvent { id: action.into() }));
                        }
                    }
                }
            }
            Event::UserEvent(Update::QuotaHistory(id, revision, rows)) => {
                if let Some(p) = panel.as_ref().filter(|p| p.id() == id) { p.quota_history(revision, rows); }
            }
            Event::UserEvent(Update::State(s)) => {
                let s = *s;
                alerts.observe(&s,s.mask,started.elapsed().as_secs());
                if let Some(p)=&mut panel {
                    if current.config.url != s.config.url { p.clear_quota_history(); }
                    p.update(&s);
                }
                if !initialized || current.observed != s.observed || current.active.len() != s.active.len()
                    || current.pool_counts()!=s.pool_counts()
                    || current.desired != s.desired || current.codex_tokens != s.codex_tokens
                    || current.config.auto != s.config.auto || current.config.max_slots != s.config.max_slots || current.config.target != s.config.target
                    || current.codex_rpm != s.codex_rpm || current.stale != s.stale
                {
                    let label = summary(&s);
                    stats.set_text(&label);
                    if let Some(tray) = &tray {
                        let _ = tray.set_tooltip(Some(format!("{TITLE} · {label}")));
                        #[cfg(target_os = "macos")]
                        tray.set_title(Some(if s.observed {format!("{}/{}",s.active.len(),if s.config.auto { s.config.max_slots } else { s.config.target })} else {"—".into()}));
                    }
                }
                let now = unix_now();
                if !initialized || current.observed != s.observed || current.active.len() != s.active.len() {
                    quotas.set_text(if s.observed {format!("Session quota   ·   {} active",s.active.len())}else{"Session quota   ·   unavailable".into()});
                }
                quota_details.set_text(s.updated_at.map_or_else(
                    || "Quota not checked yet".into(),
                    |t| format!("Last quota check · {} ago", duration(now.saturating_sub(t))),
                ));
                while account_rows.len() > s.active.len() {
                    if quotas.remove(account_rows.last().unwrap()).is_err() { break; }
                    account_rows.pop();
                }
                for (i, label) in quota_rows(&s, now).enumerate() {
                    if let Some(row) = account_rows.get(i) {
                        row.set_text(label);
                    } else {
                        let row = MenuItem::with_id(format!("account:{i}"), label, true, None);
                        if quotas.append(&row).is_err() { break; }
                        account_rows.push(row);
                    }
                }
                if initialized && current.config == s.config && current.connected == s.connected {
                    current = s;
                    return;
                }
                initialized = true;
                let cfg = &s.config;
                rotation.set_checked(cfg.enabled);
                rotation.set_enabled(s.connected || cfg.enabled);
                auto.set_checked(cfg.auto);
                scaling.set_text(if cfg.auto { format!("Auto scaling   ·   {}–{} slots",cfg.min_slots,cfg.max_slots) } else { format!("Manual   ·   {} slots",cfg.target) });
                cadence.set_text(format!("Quota checks   ·   {} / {}",duration(cfg.interval),duration(cfg.standby_interval)));
                target.update("Manual slots".into(), (!cfg.auto).then_some(cfg.target.into()), |_| true);
                minimum.update(format!("Minimum slots · {}", cfg.min_slots), Some(cfg.min_slots.into()), |n| n <= u64::from(cfg.max_slots));
                maximum.update(format!("Maximum slots · {}", cfg.max_slots), Some(cfg.max_slots.into()), |n| n >= u64::from(cfg.min_slots));
                rpm.update(format!("Target RPM/account · {}", cfg.rpm_per_slot), Some(cfg.rpm_per_slot), |_| true);
                interval.update(format!("Active interval · {}", duration(cfg.interval)), Some(cfg.interval), |_| true);
                standby.update(format!("Standby interval · {}", duration(cfg.standby_interval)), Some(cfg.standby_interval), |_| true);
                current = s;
            }
            Event::UserEvent(Update::Action(event)) => {
                let id = event.id.0.as_str();
                let action = match id {
                    "quit" | "updates-apply" if updates.staged.is_some() && (id!="quit" || updates.automatic())=>{
                        let proxy=panel_proxy.clone();let relaunch=id!="quit";
                        stopping=tx.send(Command::StopForUpdate(Box::new(move|safe|{let _=proxy.send_event(Update::Install(safe,relaunch));}))).is_ok();
                        if !stopping {message("Cannot verify a safe update point.").show();}
                        return;
                    }
                    "quit" => { *flow = ControlFlow::Exit; return; }
                    key if key.starts_with("updates-")=>{
                        if let Err(e)=updates.action(key,panel_proxy.clone()){message(&format!("Update settings: {e}")).show();}
                        *flow=updates.next.map_or(ControlFlow::Wait,ControlFlow::WaitUntil);
                        return;
                    }
                    "status" => {
                        let strategy = match current.strategy.as_deref() {
                            Some("fill-first") => "Fill-first · extra accounts may stay idle",
                            Some("round-robin") => "Round-robin",
                            _ => "Unknown",
                        };
                        let load = if current.codex_rpm.is_none() && current.config.auto && current.config.enabled {
                            "\nWaiting for a fresh Codex RPM sample"
                        } else { "" };
                        message(&format!("{}\n\n{}{load}\n9Router strategy: {strategy}\nAll providers today: {} tokens · {} RPM", summary(&current), current.reason, metric(current.tokens), metric(current.rpm))).show();
                        return;
                    }
                    "quota-details" => {
                        let rows = quota_rows(&current, unix_now()).collect::<Vec<_>>().join("\n");
                        message(if rows.is_empty() { "No active account quotas observed yet." } else { &rows }).show();
                        return;
                    }
                    "refresh" => Command::Refresh,
                    "rotation" => {
                        rotation.set_checked(current.config.enabled);
                        Command::Rotation(!current.config.enabled)
                    }
                    "auto" => {
                        auto.set_checked(current.config.auto);
                        Command::Auto(!current.config.auto)
                    }
                    "login" => {
                        let Ok(on) = startup.is_enabled() else {
                            login.set_checked(current.config.autostart);
                            message("Cannot read login setting").show();
                            return;
                        };
                        let result = if on { startup.disable() } else { startup.enable() };
                        let actual = startup.is_enabled();
                        login.set_checked(actual.as_ref().copied().unwrap_or(on));
                        if result.is_err() || actual.ok() != Some(!on) {
                            message("Cannot update login setting").show();
                            return;
                        }
                        Command::Startup(!on)
                    }
                    _ => {
                        let Some((key, value)) = id.split_once(':') else { return; };
                        let Ok(value) = value.parse::<u64>() else { return; };
                        if key == "account" {
                            if let Some(row) = quota_rows(&current, unix_now()).nth(value as usize) { message(&row).show(); }
                            return;
                        }
                        let (presets, selected) = match key {
                            "target" => (&target, (!current.config.auto).then_some(current.config.target.into())),
                            "minimum" => (&minimum, Some(current.config.min_slots.into())),
                            "maximum" => (&maximum, Some(current.config.max_slots.into())),
                            "rpm" => (&rpm, Some(current.config.rpm_per_slot)),
                            "interval" => (&interval, Some(current.config.interval)),
                            "standby" => (&standby, Some(current.config.standby_interval)),
                            _ => return,
                        };
                        let Some((_, item)) = presets.items.iter().find(|(n, _)| *n == value) else { return; };
                        item.set_checked(selected == Some(value));
                        match key {
                            "target" => {
                                let slots = value as u8;
                                let reduction = is_reduction(&current, slots);
                                if reduction && message(&format!("Switch to manual and reduce from {} to {slots} Codex accounts? Pending requests will be checked, but new requests can arrive during the change.", current.active.len())).set_buttons(MessageButtons::YesNo).show() != MessageDialogResult::Yes {
                                    return;
                                }
                                Command::Target(slots, if reduction { current.active.clone() } else { Vec::new() })
                            }
                            "minimum" => Command::Minimum(value as u8),
                            "maximum" => Command::Maximum(value as u8),
                            "rpm" => Command::Rpm(value),
                            "interval" => Command::Interval(value),
                            "standby" => Command::StandbyInterval(value),
                            _ => return,
                        }
                    }
                };
                let _ = tx.send(action);
            }
            _ => (),
        }
    });
    drop(start_tx);
    let _ = stop.send(());
    worker.join().map_err(|_| "Engine exited unexpectedly")?;
    if let Some(error) = failure {
        return Err(error);
    }
    if smoke {
        if !smoke_complete {
            return Err("Smoke renderer did not confirm startup".into());
        }
        std::fs::write(data.join("smoke.ready"), env!("CARGO_PKG_VERSION"))?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn account_label_anonymizes_and_distinguishes_unknown_from_empty() {
        let mut s = Status {
            observed: true,
            active: vec!["missing-id".into(), "active-id".into()],
            quotas: vec![
                ("standby-id".into(), Quota::Unknown),
                (
                    "active-id".into(),
                    Quota::Known {
                        percent: 0.0,
                        reset_at: Some(3700),
                        weekly: None,
                    },
                ),
            ],
            ..Status::default()
        };
        assert_eq!(
            quota_rows(&s, 100).collect::<Vec<_>>(),
            [
                "Account 1 · Quota unavailable",
                "Account 2 · ░░░░░░░░░░ 0.0% left · Resets in 1 h",
            ]
        );
        s.observed = false;
        assert!(quota_rows(&s, 100).nth(1).unwrap().contains("stale"));
    }

    #[test]
    fn reduction_requires_observed_extra_accounts() {
        let mut s = Status {
            active: vec!["a".into(), "b".into(), "c".into()],
            ..Status::default()
        };
        assert!(!is_reduction(&s, 2));
        s.observed = true;
        assert!(is_reduction(&s, 2));
        assert!(!is_reduction(&s, 3));
    }
    #[test]
    fn missing_usage_is_not_zero() {
        let mut s = Status::default();
        assert!(summary(&s).contains("— RPM"));
        s.rpm = Some(60);
        s.codex_rpm = Some(0);
        s.stale = true;
        assert!(summary(&s).contains("0 RPM (stale)"));
    }
}
