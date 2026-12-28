//! Durable update transaction journal. The journal lives outside SQLite so it
//! remains readable when a new version cannot open or migrate the database.

use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

const JOURNAL: &str = "update-transaction.json";
const TEMP: &str = "update-transaction.json.tmp";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Phase {
    Prepared,
    Replacing,
    Replaced,
    Trial,
    RollingBack,
    RolledBack,
    Committed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Transaction {
    pub phase: Phase,
    pub install_path: PathBuf,
    pub app_backup: PathBuf,
    pub database: PathBuf,
    pub database_backup: PathBuf,
    pub version: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Recovery {
    None,
    AwaitTrial,
    Rollback,
    Committed,
}

impl Transaction {
    /// Decide recovery before opening the database or allowing router writes.
    pub fn recovery(&self) -> Recovery {
        match self.phase {
            Phase::Prepared | Phase::RolledBack => Recovery::None,
            Phase::Replaced => Recovery::AwaitTrial,
            Phase::Replacing | Phase::Trial | Phase::RollingBack => Recovery::Rollback,
            Phase::Committed => Recovery::Committed,
        }
    }

    /// Persist the next phase before performing any action it authorizes.
    pub fn transition(&mut self, directory: &Path, next: Phase) -> io::Result<()> {
        let valid = matches!(
            (self.phase, next),
            (Phase::Prepared, Phase::Replacing)
                | (Phase::Replacing, Phase::Replaced)
                | (Phase::Replacing, Phase::RollingBack)
                | (Phase::Replaced, Phase::Trial)
                | (Phase::Replaced, Phase::RollingBack)
                | (Phase::Trial, Phase::Committed)
                | (Phase::Trial, Phase::RollingBack)
                | (Phase::RollingBack, Phase::RolledBack)
        );
        if !valid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid update transition",
            ));
        }
        let mut updated = self.clone();
        updated.phase = next;
        updated.save(directory)?;
        *self = updated;
        Ok(())
    }

    pub fn create(&self, directory: &Path) -> io::Result<()> {
        if self.phase != Phase::Prepared || directory.join(JOURNAL).exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "update transaction already exists or is not prepared",
            ));
        }
        self.save(directory)
    }

    fn save(&self, directory: &Path) -> io::Result<()> {
        let temp = directory.join(TEMP);
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        replace_journal(&temp, &directory.join(JOURNAL))?;
        sync_directory(directory)
    }
}

pub fn clear(directory: &Path) -> io::Result<()> {
    fs::remove_file(directory.join(JOURNAL))?;
    sync_directory(directory)
}

pub fn load(directory: &Path) -> io::Result<Option<Transaction>> {
    match fs::read(directory.join(JOURNAL)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn replace_journal(source: &Path, destination: &Path) -> io::Result<()> {
    fs::rename(source, destination)
}

#[cfg(windows)]
fn replace_journal(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let from: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    if unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> io::Result<()> {
    fs::File::open(path)?.sync_all()
}

#[cfg(windows)]
fn sync_directory(_path: &Path) -> io::Result<()> {
    // MoveFileExW was called with MOVEFILE_WRITE_THROUGH above.
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn replace_journal(_source: &Path, _destination: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "unsupported platform",
    ))
}

#[cfg(not(any(unix, windows)))]
fn sync_directory(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "unsupported platform",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transaction() -> Transaction {
        Transaction {
            phase: Phase::Prepared,
            install_path: "app".into(),
            app_backup: "app-backup".into(),
            database: "database".into(),
            database_backup: "database-backup".into(),
            version: "0.4.1".into(),
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn crashes_before_commit_restore_but_committed_data_is_never_restored() {
        let dir = tempfile::tempdir().unwrap();
        let mut tx = transaction();
        tx.create(dir.path()).unwrap();
        assert_eq!(
            load(dir.path()).unwrap().unwrap().recovery(),
            Recovery::None
        );
        tx.transition(dir.path(), Phase::Replacing).unwrap();
        assert_eq!(
            load(dir.path()).unwrap().unwrap().recovery(),
            Recovery::Rollback
        );
        tx.transition(dir.path(), Phase::Replaced).unwrap();
        assert_eq!(
            load(dir.path()).unwrap().unwrap().recovery(),
            Recovery::AwaitTrial
        );
        tx.transition(dir.path(), Phase::Trial).unwrap();
        assert_eq!(
            load(dir.path()).unwrap().unwrap().recovery(),
            Recovery::Rollback
        );
        tx.transition(dir.path(), Phase::Committed).unwrap();
        assert_eq!(
            load(dir.path()).unwrap().unwrap().recovery(),
            Recovery::Committed
        );
        assert!(tx.transition(dir.path(), Phase::RollingBack).is_err());
    }

    #[test]
    fn malformed_journal_is_not_treated_as_no_update() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(JOURNAL), b"{").unwrap();
        assert!(load(dir.path()).is_err());
    }
}
