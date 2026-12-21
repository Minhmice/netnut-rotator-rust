use netnut_rotator_rust::runtime::{Command, Runtime, Status};
use rfd::{MessageButtons, MessageDialog, MessageDialogResult};
use std::{env, error::Error, sync::Arc};
use tao::{
    event::{Event, StartCause},
    event_loop::{ControlFlow, EventLoopBuilder},
    platform::run_return::EventLoopExtRunReturn,
};
use tray_icon::{
    TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu},
};
const TITLE: &str = "Netnut Rotator";
enum Update {
    Action(MenuEvent),
    State(Status),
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
    format!(
        "{active}/{} · {} tokens · {} RPM{}",
        s.config.target,
        metric(s.tokens),
        s.rpm.map_or("—".into(), |n| n.to_string()),
        if s.stale { " (stale)" } else { "" }
    )
}
fn message(text: &str) -> MessageDialog {
    MessageDialog::new().set_title(TITLE).set_description(text)
}
pub fn run(runtime: Runtime) -> Result<(), Box<dyn Error>> {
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
        .build()?;
    let icon = if cfg!(target_os = "macos") {
        include_bytes!("../icons/tray.png").as_slice()
    } else {
        include_bytes!("../icons/32x32.png").as_slice()
    };
    let rgba = image::load_from_memory(icon)?.into_rgba8();
    let (w, h) = rgba.dimensions();
    let icon = tray_icon::Icon::from_rgba(rgba.into_raw(), w, h)?;
    let stats = MenuItem::new("Netnut Rotator · Starting", false, None);
    let reason = MenuItem::new("Reading environment", false, None);
    let strategy = MenuItem::new("9Router · strategy unknown", false, None);
    let rotation = MenuItem::with_id("rotation", "Rotation", false, None);
    let target = Submenu::new("Target slots", true);
    for id in ["2", "3"] {
        target.append(&MenuItem::with_id(id, format!("{id} slots"), true, None))?;
    }
    let interval = Submenu::new("Interval", true);
    for seconds in [15, 30, 60, 120, 300, 600, 900, 1800, 3600] {
        interval.append(&MenuItem::with_id(
            seconds.to_string(),
            format!("{seconds} s"),
            true,
            None,
        ))?;
    }
    let login = MenuItem::with_id("login", "Open at sign-in", true, None);
    let menu = Menu::with_items(&[
        &stats,
        &reason,
        &strategy,
        &PredefinedMenuItem::separator(),
        &rotation,
        &target,
        &interval,
        &login,
        &PredefinedMenuItem::separator(),
        &MenuItem::with_id("reload", "Reload environment", true, None),
        &MenuItem::with_id(
            "link",
            "Link .env…",
            env::var_os("NETNUT_ENV_FILE").is_none(),
            None,
        ),
        &MenuItem::with_id("quit", "Quit", true, None),
    ])?;
    let builder = TrayIconBuilder::new()
        .with_tooltip(TITLE)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(true);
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
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let worker=std::thread::Builder::new().name("netnut-engine".into()).spawn(move||executor.block_on(async move{tokio::select!{_=shutdown=>(),_=runtime.run(rx,|s|{let _=proxy.send_event(Update::State(s.clone()));})=>()}}))?;
    let mut current = Status::default();
    let mut failure = None;
    events.run_return(|event,_,flow|{
        *flow=ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init)=>if let Some(builder)=builder.take(){match builder.build(){Ok(icon)=>tray=Some(icon),Err(e)=>{failure=Some(e);*flow=ControlFlow::Exit;}}},
            Event::UserEvent(Update::State(s))=>{
                let label=summary(&s);stats.set_text(&label);reason.set_text(s.reason);
                strategy.set_text(match s.strategy.as_deref(){Some("fill-first")=>"Fill-first · extra slots may stay idle",Some("round-robin")=>"9Router · round-robin",_=>"9Router · strategy unknown"});
                if let Some(tray)=&tray{let _=tray.set_tooltip(Some(format!("{TITLE} · {label}")));#[cfg(target_os="macos")]tray.set_title(Some(&label));}
                rotation.set_enabled(s.connected);rotation.set_text(if s.connected && s.config.enabled{"Rotation: On"}else{"Rotation: Off"});
                target.set_text(format!("Target slots: {}",s.config.target));interval.set_text(format!("Interval: {} s",s.config.interval));
                login.set_text(if startup.is_enabled().unwrap_or(false){"Open at sign-in: On"}else{"Open at sign-in: Off"});current=s;
            }
            Event::UserEvent(Update::Action(event))=>{
                let action=match event.id.0.as_str(){
                    "quit"=>{*flow=ControlFlow::Exit;return},
                    "link"=>{let Some(path)=rfd::FileDialog::new().set_title("Choose 9Router .env").pick_file() else{return};Command::Link(path)},
                    "reload"=>Command::Reload,
                    "rotation"=>Command::Rotation(!current.config.enabled),
                    "login"=>{let Ok(on)=startup.is_enabled() else{message("Cannot read login setting").show();return};
                        let result=if on{startup.disable()}else{startup.enable()};if result.is_err()||startup.is_enabled().ok()!=Some(!on){message("Cannot update login setting").show();return}Command::Startup(!on)},
                    "2"=>{if current.active.len()==3 && message("Reduce to two Codex accounts? Pending requests will be checked, but new requests can arrive during the change.").set_buttons(MessageButtons::YesNo).show()!=MessageDialogResult::Yes{return}Command::Target(2,current.active.clone())},
                    "3"=>Command::Target(3,vec![]),
                    id=>{let Ok(seconds)=id.parse() else{return};Command::Interval(seconds)},
                };let _=tx.send(action);
            }
            _=>()
        }
    });
    let _ = stop.send(());
    worker.join().map_err(|_| "Engine exited unexpectedly")?;
    if let Some(error) = failure {
        return Err(error.into());
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_usage_is_not_zero() {
        let mut s = Status::default();
        assert!(summary(&s).contains("— tokens · — RPM"));
        s.tokens = Some(12_500_000);
        s.rpm = Some(0);
        s.stale = true;
        assert!(summary(&s).contains("12.5M tokens · 0 RPM (stale)"));
    }
}
