#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#[cfg(windows)]
mod activation;
mod desktop;
mod desktop_updates;
mod panel;
mod update;
use netnut_rotator_rust::runtime::Runtime;
use std::{env, fs, io, path::PathBuf};
fn data_dir() -> io::Result<PathBuf> {
    if let Some(path) = env::var_os("NETNUT_DATA_DIR") {
        return Ok(path.into());
    }
    #[cfg(windows)]
    let root = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let root = env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"));
    root.map(|dir| dir.join("Netnut Rotator"))
        .ok_or_else(|| io::Error::other("No per-user data directory"))
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let first = env::args_os().nth(1);
    if first.as_deref() == Some("--version".as_ref()) {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let smoke = first.as_deref() == Some("--smoke-test".as_ref());
    if first.as_deref() == Some("--update-helper".as_ref()) {
        let path = env::current_exe()?;
        let data = path
            .parent()
            .ok_or("missing helper directory")?
            .canonicalize()?;
        if data != data_dir()?.canonicalize()? {
            return Err("unexpected helper directory".into());
        }
        return update::install::dispatch(&data);
    }
    let data = data_dir()?;
    if smoke
        && (env::var_os("NETNUT_DATA_DIR").is_none()
            || !data.is_absolute()
            || data.read_dir()?.next().is_some())
    {
        return Err("Smoke test requires an empty isolated NETNUT_DATA_DIR".into());
    }
    fs::create_dir_all(&data)?;
    let data = data.canonicalize()?;
    let background = !smoke && env::args_os().skip(1).any(|arg| arg == "--background");
    #[cfg(windows)]
    let activation = std::sync::Arc::new(activation::Activation::new(&data)?);
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(data.join("app.lock"))?;
    #[cfg(windows)]
    if !activation.claim(&lock, background)? {
        return Ok(());
    }
    #[cfg(not(windows))]
    if let Err(e) = fs2::FileExt::try_lock_exclusive(&lock) {
        if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() {
            return Ok(());
        }
        return Err(e.into());
    }
    let trial = if smoke {
        None
    } else {
        update::install::startup(&data)?
    };
    desktop::run(
        Runtime::open(&data)?,
        background,
        data,
        smoke,
        trial,
        #[cfg(windows)]
        activation,
    )
}
