//! A verified copy of the running executable owns replacement after app.lock is released.
use super::{
    DownloadedUpdate, pinned_key,
    recovery::{self, Phase, Recovery, Transaction},
    verify_asset, verify_manifest,
};
use fs2::FileExt;
use std::{
    env,
    error::Error,
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;
const DB: &str = "state.sqlite3";
const SAVED: &str = "state.sqlite3.before-update";
const HELPER: &str = "netnut-update-helper";

fn helper_path(data: &Path) -> PathBuf {
    data.join(format!("{HELPER}{}", env::consts::EXE_SUFFIX))
}
fn backup(root: &Path) -> PathBuf {
    let mut path = root.as_os_str().to_owned();
    path.push(".previous");
    path.into()
}
fn lock_file(path: &Path) -> Result<File> {
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    file.try_lock_exclusive()?;
    Ok(file)
}
fn lock_app(data: &Path) -> Result<File> {
    let file = File::options()
        .read(true)
        .write(true)
        .open(data.join("app.lock"))?;
    FileExt::lock_exclusive(&file)?;
    Ok(file)
}
fn lock_target(root: &Path) -> Result<File> {
    lock_file(
        &root
            .parent()
            .ok_or("invalid application path")?
            .join(".netnut-rotator-install.lock"),
    )
}
fn validate(tx: &Transaction, data: &Path, root: &Path) -> Result<()> {
    if tx.install_path != root
        || tx.app_backup != backup(root)
        || tx.database != data.join(DB)
        || tx.database_backup != data.join(SAVED)
    {
        return Err("unexpected transaction paths".into());
    }
    Ok(())
}
fn snapshot(data: &Path) -> Result<()> {
    let path = data.join(SAVED);
    let db = rusqlite::Connection::open(data.join(DB))?;
    db.execute(
        "VACUUM INTO ?1",
        [path.to_str().ok_or("invalid database path")?],
    )?;
    File::options().write(true).open(path)?.sync_all()?;
    Ok(())
}
fn restore_database(tx: &Transaction) -> Result<()> {
    // A rollback can restart after any interruption: retain the snapshot until RolledBack.
    let temp = tx.database.with_extension("restore");
    if temp.try_exists()? {
        fs::remove_file(&temp)?;
    }
    fs::copy(&tx.database_backup, &temp)?;
    File::options().write(true).open(&temp)?.sync_all()?;
    for suffix in ["sqlite3-shm", "sqlite3-wal", "sqlite3-journal"] {
        let sidecar = tx.database.with_extension(suffix);
        if sidecar.try_exists()? {
            fs::remove_file(sidecar)?;
        }
    }
    fs::rename(temp, &tx.database)?;
    Ok(())
}
fn rollback(tx: &mut Transaction, data: &Path) -> Result<()> {
    if tx.phase != Phase::RollingBack {
        tx.transition(data, Phase::RollingBack)?;
    }
    platform::rollback(&tx.install_path, &tx.app_backup)?;
    restore_database(tx)?;
    let failed = data.join("updates").join("failed-version");
    fs::write(&failed, &tx.version)?;
    File::options().write(true).open(failed)?.sync_all()?;
    tx.transition(data, Phase::RolledBack)?;
    #[cfg(windows)]
    platform::clear_bootstrap()?;
    Ok(())
}
fn helper(data: &Path, root: &Path, mode: &str) -> Result<Command> {
    let path = helper_path(data);
    // Never execute a helper left by an earlier download or supplied by a package.
    if path.try_exists()? {
        fs::remove_file(&path)?;
    }
    fs::copy(env::current_exe()?, &path)?;
    let mut cmd = Command::new(path);
    cmd.arg("--update-helper")
        .arg(mode)
        .arg(root)
        .current_dir(data);
    Ok(cmd)
}

pub fn supported() -> bool {
    pinned_key().is_ok() && env::current_exe().is_ok_and(|exe| platform::target(&exe).is_ok())
}

pub fn begin(data: &Path, download: &DownloadedUpdate, relaunch: bool) -> Result<()> {
    let root = platform::target(&env::current_exe()?)?;
    if recovery::load(data)?.is_some()
        || backup(&root).try_exists()?
        || data.join(SAVED).try_exists()?
    {
        return Err("previous update needs recovery".into());
    }
    let mut cmd = helper(data, &root, "apply")?;
    cmd.arg(&download.directory)
        .arg(if relaunch { "restart" } else { "quit" })
        .spawn()?;
    Ok(())
}

fn apply(data: &Path, root: &Path, stage: &Path, relaunch: bool) -> Result<()> {
    let _install = lock_target(root)?;
    let app = lock_app(data)?;
    let exe = platform::executable(root);
    if platform::target(&exe)? != root
        || recovery::load(data)?.is_some()
        || backup(root).try_exists()?
    {
        return Err("installation unavailable".into());
    }
    if stage.parent() != Some(data.join("updates").as_path())
        || !stage.file_name().and_then(|s| s.to_str()).is_some_and(|s| {
            s.starts_with("update-")
                && s.len() == 39
                && s[7..].bytes().all(|c| c.is_ascii_hexdigit())
        })
        || !fs::symlink_metadata(stage)?.is_dir()
    {
        return Err("invalid staging directory".into());
    }
    let (os, arch) = (env::consts::OS, env::consts::ARCH);
    let manifest_path = stage.join(format!("manifest-{os}-{arch}.json"));
    let signature_path = stage.join("manifest.sig");
    if fs::metadata(&manifest_path)?.len() > 65536 || fs::metadata(&signature_path)?.len() != 64 {
        return Err("invalid update metadata".into());
    }
    let manifest = verify_manifest(
        &fs::read(manifest_path)?,
        &fs::read(signature_path)?,
        &pinned_key()?,
    )?;
    let asset = stage.join(&manifest.asset_name);
    verify_asset(&asset, &manifest, env!("CARGO_PKG_VERSION"), os, arch)?;
    let mut tx = Transaction {
        phase: Phase::Prepared,
        install_path: root.to_owned(),
        app_backup: backup(root),
        database: data.join(DB),
        database_backup: data.join(SAVED),
        version: manifest.version.clone(),
    };
    tx.create(data)?;
    snapshot(data)?;
    tx.transition(data, Phase::Replacing)?;
    let installed = platform::install(root, &tx.app_backup, &asset, &manifest.version);
    let _ = fs::remove_dir_all(stage);
    if let Err(error) = installed.and_then(|_| probe_version(&exe, &tx.version)) {
        rollback(&mut tx, data)?;
        return Err(error);
    }
    tx.transition(data, Phase::Replaced)?;
    // Quit performs only the non-GUI executable check. Trial starts on next open.
    if !relaunch {
        return Ok(());
    }
    drop(app);
    let outcome = supervise(data, &exe);
    if outcome.is_err() {
        let _app = lock_app(data)?;
        // A commit can race with the timeout. Never roll back a committed database.
        if let Some(mut latest) = recovery::load(data)? {
            validate(&latest, data, root)?;
            if latest.version == tx.version
                && matches!(latest.phase, Phase::Replaced | Phase::Trial)
            {
                rollback(&mut latest, data)?;
            }
        }
    }
    outcome
}

fn probe_version(exe: &Path, version: &str) -> Result<()> {
    let mut child = Command::new(exe)
        .arg("--version")
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            child.wait()?;
            return Err("installed executable did not respond".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let output = child.wait_with_output()?;
    if !output.status.success() || std::str::from_utf8(&output.stdout)?.trim() != version {
        return Err("installed executable version mismatch".into());
    }
    Ok(())
}

fn supervise(data: &Path, exe: &Path) -> Result<()> {
    let mut child = Command::new(exe).arg("--update-trial").spawn()?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if recovery::load(data)?.is_none_or(|tx| tx.phase == Phase::Committed) {
            return Ok(());
        }
        if child.try_wait()?.is_some() {
            return Err("new application exited before commit".into());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            child.wait()?;
            return Err("new application startup timed out".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn dispatch(data: &Path) -> Result<()> {
    let mut args = env::args_os().skip(2);
    let mode = args.next().ok_or("missing helper action")?;
    let root = PathBuf::from(args.next().ok_or("missing install location")?);
    if env::current_exe()?.canonicalize()? != helper_path(data).canonicalize()? {
        return Err("invalid helper".into());
    }
    if mode == "apply" {
        let stage = PathBuf::from(args.next().ok_or("missing package")?);
        let relaunch = args.next().ok_or("missing restart mode")? == "restart";
        return apply(data, &root, &stage, relaunch);
    }
    if mode != "rollback" {
        return Err("invalid helper mode".into());
    }
    let app = File::options()
        .read(true)
        .write(true)
        .open(data.join("app.lock"))?;
    loop {
        if !recovery::load(data)?.is_some_and(|tx| tx.recovery() == Recovery::Rollback) {
            return Ok(());
        }
        match FileExt::try_lock_exclusive(&app) {
            Ok(()) => break,
            Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
                std::thread::sleep(Duration::from_millis(200))
            }
            Err(e) => return Err(e.into()),
        }
    }
    let _install = lock_target(&root)?;
    let Some(mut tx) = recovery::load(data)? else {
        return Ok(());
    };
    validate(&tx, data, &root)?;
    if tx.recovery() == Recovery::Rollback {
        rollback(&mut tx, data)?;
    }
    Ok(())
}

pub struct Trial {
    data: PathBuf,
    transaction: Transaction,
    started: Instant,
}
impl Trial {
    pub fn commit(mut self) -> Result<()> {
        if self.started.elapsed() >= Duration::from_secs(30) {
            return Err("update health check timed out".into());
        }
        self.transaction.transition(&self.data, Phase::Committed)?;
        // Cleanup is retryable; a failure after commit must never restore old data.
        let _ = cleanup(&self.data, &self.transaction);
        Ok(())
    }
}
fn cleanup(data: &Path, tx: &Transaction) -> Result<()> {
    #[cfg(windows)]
    if matches!(tx.phase, Phase::Committed | Phase::RolledBack) {
        platform::clear_bootstrap()?;
    }
    if matches!(tx.phase, Phase::Committed | Phase::RolledBack) && tx.app_backup.try_exists()? {
        fs::remove_dir_all(&tx.app_backup)?;
    }
    if tx.database_backup.try_exists()? {
        fs::remove_file(&tx.database_backup)?;
    }
    recovery::clear(data)?;
    Ok(())
}

// Reuse the previous executable, never overwrite it with a potentially broken trial.
fn rollback_helper(data: &Path, root: &Path) -> Result<Command> {
    let path = helper_path(data);
    if !fs::symlink_metadata(&path)?.is_file() {
        return Err("missing recovery helper".into());
    }
    let mut cmd = Command::new(path);
    cmd.arg("--update-helper")
        .arg("rollback")
        .arg(root)
        .current_dir(data);
    Ok(cmd)
}

// Called under app.lock, before migrations and before the engine is scheduled.
pub fn startup(data: &Path) -> Result<Option<Trial>> {
    let Some(mut tx) = recovery::load(data)? else {
        return Ok(None);
    };
    let root = platform::target(&env::current_exe()?)?;
    validate(&tx, data, &root)?;
    match tx.recovery() {
        Recovery::None | Recovery::Committed => {
            cleanup(data, &tx)?;
            Ok(None)
        }
        Recovery::Rollback => {
            rollback_helper(data, &root)?.spawn()?;
            Err("Restoring the previous version. Reopen after recovery.".into())
        }
        Recovery::AwaitTrial => {
            tx.transition(data, Phase::Trial)?;
            // An explicit restart is supervised by the installer. Arm the previous
            // executable on deferred launch before opening SQLite.
            if env::args_os().nth(1).as_deref() != Some("--update-trial".as_ref()) {
                rollback_helper(data, &root)?.spawn()?;
            }
            if tx.version != env!("CARGO_PKG_VERSION") {
                return Err("unexpected trial version".into());
            }
            let watchdog = data.to_owned();
            std::thread::Builder::new()
                .name("update-watchdog".into())
                .spawn(move || {
                    std::thread::sleep(Duration::from_secs(30));
                    if matches!(recovery::load(&watchdog),Ok(Some(t)) if t.phase==Phase::Trial) {
                        std::process::exit(1);
                    }
                })?;
            Ok(Some(Trial {
                data: data.to_owned(),
                transaction: tx,
                started: Instant::now(),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn failed_launch_is_detected_before_trial_startup() {
        let data = tempfile::tempdir().unwrap();
        let root = data.path().join("App");
        let mut tx = Transaction {
            phase: Phase::Prepared,
            install_path: root.clone(),
            app_backup: backup(&root),
            database: data.path().join(DB),
            database_backup: data.path().join(SAVED),
            version: "0.4.1".into(),
        };
        tx.create(data.path()).unwrap();
        tx.transition(data.path(), Phase::Replacing).unwrap();
        tx.transition(data.path(), Phase::Replaced).unwrap();
        assert!(supervise(data.path(), &root).is_err());
        assert!(supervise(data.path(), Path::new("/usr/bin/false")).is_err());
        assert_eq!(
            recovery::load(data.path()).unwrap().unwrap().phase,
            Phase::Replaced
        );
    }

    #[test]
    fn snapshot_restores_data_and_rejects_unrelated_paths() {
        let d = tempfile::tempdir().unwrap();
        let data = d.path();
        let root = data.join("App");
        let tx = Transaction {
            phase: Phase::Trial,
            install_path: root.clone(),
            app_backup: backup(&root),
            database: data.join(DB),
            database_backup: data.join(SAVED),
            version: "0.4.1".into(),
        };
        assert!(validate(&tx, data, &data.join("Other")).is_err());
        let db = rusqlite::Connection::open(&tx.database).unwrap();
        db.execute_batch("CREATE TABLE a(v); INSERT INTO a VALUES(41);")
            .unwrap();
        drop(db);
        snapshot(data).unwrap();
        fs::write(&tx.database, b"broken migration").unwrap();
        restore_database(&tx).unwrap();
        let db = rusqlite::Connection::open(&tx.database).unwrap();
        assert_eq!(
            db.query_row("SELECT v FROM a", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            41
        );
    }
}
