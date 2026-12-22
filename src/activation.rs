use crate::desktop::Update;
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr, thread,
};
use tao::event_loop::EventLoopProxy;
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForSingleObject},
};

pub struct Activation {
    show: OwnedHandle,
    handled: OwnedHandle,
}

impl Activation {
    // Open before taking app.lock so a concurrent launch can signal even during startup.
    pub fn new(data: &Path) -> io::Result<Self> {
        let mut hash = DefaultHasher::new();
        data.canonicalize()?.hash(&mut hash);
        let id = hash.finish();
        Ok(Self {
            show: Self::event(id, "Show", false)?,
            handled: Self::event(id, "Handled", true)?,
        })
    }

    fn event(id: u64, kind: &str, manual: bool) -> io::Result<OwnedHandle> {
        let name: Vec<_> = format!("Local\\NetnutRotator.{kind}.{id:016x}\0")
            .encode_utf16()
            .collect();
        // SAFETY: name is null-terminated. A successful call transfers one owned handle.
        let handle = unsafe { CreateEventW(ptr::null(), manual.into(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    // Only the file lock grants ownership. A successful SetEvent alone does not
    // mean the UI loop is still dispatching requests during Quit.
    pub fn claim(&self, lock: &std::fs::File, background: bool) -> io::Result<bool> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut requested = false;
        loop {
            match fs2::FileExt::try_lock_exclusive(lock) {
                Ok(()) => {
                    // Other foreground launches waiting for the same handoff can exit:
                    // this owner will show the panel on startup.
                    if !background {
                        self.acknowledge()?;
                    }
                    return Ok(true);
                }
                Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {}
                Err(e) => return Err(e),
            }
            if background {
                return Ok(false);
            }
            if !requested {
                self.request()?;
                requested = true;
            }
            match unsafe { WaitForSingleObject(self.handled.as_raw_handle(), 40) } {
                WAIT_OBJECT_0 => return Ok(false),
                WAIT_TIMEOUT if std::time::Instant::now() < deadline => continue,
                WAIT_TIMEOUT => return Err(io::ErrorKind::TimedOut.into()),
                _ => return Err(io::Error::last_os_error()),
            }
        }
    }

    pub fn acknowledge(&self) -> io::Result<()> {
        if unsafe { SetEvent(self.handled.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn request(&self) -> io::Result<()> {
        if unsafe { ResetEvent(self.handled.as_raw_handle()) } == 0
            || unsafe { SetEvent(self.show.as_raw_handle()) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn wait(&self, timeout: u32) -> bool {
        // The owned event stays alive for the entire wait and resets after one delivery.
        unsafe { WaitForSingleObject(self.show.as_raw_handle(), timeout) == WAIT_OBJECT_0 }
    }

    pub fn listen(self: std::sync::Arc<Self>, proxy: EventLoopProxy<Update>) -> io::Result<()> {
        thread::Builder::new()
            .name("netnut-activation".into())
            .spawn(move || {
                while self.wait(INFINITE) {
                    if proxy.send_event(Update::Activate).is_err() {
                        break;
                    }
                }
            })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relaunch_during_quit_waits_for_exclusive_ownership() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = || {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(dir.path().join("app.lock"))
        };
        let owner = Activation::new(dir.path())?;
        let first = file()?;
        assert!(owner.claim(&first, false)?);
        let next = Activation::new(dir.path())?;
        assert!(!next.claim(&file()?, true)?);
        assert!(!owner.wait(0));
        let second = file()?;
        let handoff = thread::spawn(move || next.claim(&second, false).map(|won| (won, second)));
        assert!(owner.wait(1500));
        // Quit won the event-loop race: this request was never acknowledged.
        assert!(!handoff.is_finished());
        drop(first);
        let (won, second) = handoff.join().unwrap()?;
        assert!(won);
        assert!(fs2::FileExt::try_lock_exclusive(&file()?).is_err());
        drop(second);
        Ok(())
    }

    #[test]
    fn acknowledged_relaunch_leaves_original_owner_in_control() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("app.lock");
        let first = std::fs::File::create(&path)?;
        let owner = Activation::new(dir.path())?;
        assert!(owner.claim(&first, false)?);
        let next = Activation::new(dir.path())?;
        let second = std::fs::File::open(path)?;
        let launch = thread::spawn(move || next.claim(&second, false));
        assert!(owner.wait(1500));
        owner.acknowledge()?;
        assert!(!launch.join().unwrap()?);
        Ok(())
    }

    #[test]
    fn relaunch_wakes_only_its_profile_once_even_before_listener_starts() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let other = tempfile::tempdir()?;
        let primary = Activation::new(profile.path())?;
        let unrelated = Activation::new(other.path())?;
        assert!(!primary.wait(0));
        Activation::new(&profile.path().join("."))?.request()?;
        assert!(!unrelated.wait(0));
        assert!(primary.wait(500));
        assert!(!primary.wait(0));
        Ok(())
    }
}
