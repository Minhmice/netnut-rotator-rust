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
    Foundation::WAIT_OBJECT_0,
    System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject},
};

pub struct Activation(OwnedHandle);

impl Activation {
    // Open before taking app.lock so a concurrent launch can signal even during startup.
    pub fn new(data: &Path) -> io::Result<Self> {
        let mut hash = DefaultHasher::new();
        data.canonicalize()?.hash(&mut hash);
        let name: Vec<_> = format!("Local\\NetnutRotator.Show.{:016x}\0", hash.finish())
            .encode_utf16()
            .collect();
        // SAFETY: name is null-terminated. A successful call transfers one owned handle.
        let handle = unsafe { CreateEventW(ptr::null(), 0, 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }

    pub fn request(&self) -> io::Result<()> {
        if unsafe { SetEvent(self.0.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn wait(&self, timeout: u32) -> bool {
        // The owned event stays alive for the entire wait and resets after one delivery.
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), timeout) == WAIT_OBJECT_0 }
    }

    pub fn listen(self, proxy: EventLoopProxy<Update>) -> io::Result<()> {
        thread::Builder::new()
            .name("netnut-activation".into())
            .spawn(move || {
                while self.wait(INFINITE) {
                    if proxy.send_event(Update::Show).is_err() {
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
