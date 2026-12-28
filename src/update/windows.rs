use std::{
    error::Error,
    ffi::{OsStr, OsString},
    fs, io,
    os::windows::{ffi::OsStrExt, fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
};

const MARKER: &str = r"Software\Netnut Rotator\Updater";
const PRODUCT: &str = r"Software\Netnut Rotator\Netnut Rotator";
const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Netnut Rotator";
const EXE: &str = "netnut-rotator-rust.exe";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const BOOTSTRAP: &str = "NetnutRotatorUpdateRecovery";

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegGetValueW(
        key: isize,
        subkey: *const u16,
        value: *const u16,
        flags: u32,
        kind: *mut u32,
        data: *mut std::ffi::c_void,
        size: *mut u32,
    ) -> i32;
    fn RegDeleteTreeW(key: isize, subkey: *const u16) -> i32;
    fn RegOpenKeyExW(
        key: isize,
        subkey: *const u16,
        options: u32,
        access: u32,
        result: *mut isize,
    ) -> i32;
    fn RegDeleteValueW(key: isize, name: *const u16) -> i32;
    fn RegFlushKey(key: isize) -> i32;
    fn RegCloseKey(key: isize) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHGetFolderPathW(hwnd: isize, folder: i32, token: isize, flags: u32, path: *mut u16) -> i32;
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(Some(0)).collect()
}

fn registry_string(key: &str, name: &str) -> io::Result<OsString> {
    use std::os::windows::ffi::OsStringExt;
    const HKCU: isize = 0x80000001u32 as i32 as isize;
    const STRING_64: u32 = 0x00000002 | 0x00010000;
    let key = wide(OsStr::new(key));
    let name = wide(OsStr::new(name));
    let mut bytes = 0;
    let status = unsafe {
        RegGetValueW(
            HKCU,
            key.as_ptr(),
            name.as_ptr(),
            STRING_64,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut bytes,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status));
    }
    if bytes < 2 || bytes > 65536 || bytes % 2 != 0 {
        return Err(io::Error::other("invalid installation registry value"));
    }
    let mut data = vec![0u16; (bytes / 2) as usize];
    let status = unsafe {
        RegGetValueW(
            HKCU,
            key.as_ptr(),
            name.as_ptr(),
            STRING_64,
            std::ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status));
    }
    let len = (bytes / 2) as usize;
    if len == 0 || len > data.len() || data[len - 1] != 0 || data[..len - 1].contains(&0) {
        return Err(io::Error::other("invalid installation registry string"));
    }
    Ok(OsString::from_wide(&data[..len - 1]))
}

fn canonical_directory(path: &Path) -> io::Result<PathBuf> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 {
        return Err(io::Error::other(
            "installation directory is not a real directory",
        ));
    }
    path.canonicalize()
}

fn resolved_path(path: &Path) -> io::Result<PathBuf> {
    if path.exists() {
        return path.canonicalize();
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid protected path"))?;
    Ok(resolved_path(parent)?.join(
        path.file_name()
            .ok_or_else(|| io::Error::other("invalid protected path"))?,
    ))
}

fn overlaps(a: &Path, b: &Path) -> bool {
    let a = a.to_string_lossy().to_lowercase();
    let b = b.to_string_lossy().to_lowercase();
    let a = Path::new(&a);
    let b = Path::new(&b);
    a.starts_with(b) || b.starts_with(a)
}

fn protect_paths(root: &Path) -> io::Result<()> {
    let root = canonical_directory(root)?;
    let local =
        std::env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("missing LOCALAPPDATA"))?;
    let data = PathBuf::from(&local).join("Netnut Rotator");
    if std::env::var_os("NETNUT_DATA_DIR").is_some()
        || !data.is_absolute()
        || overlaps(&root, &resolved_path(&data)?)
    {
        return Err(io::Error::other("installation overlaps application data"));
    }
    // CSIDL paths resolve redirected shell folders, unlike USERPROFILE concatenation.
    for folder in [
        0x0005, 0x0010, 0x000d, 0x000e, 0x0027, 0x0006, 0x0008, 0x000b, 0x0026, 0x0023,
    ] {
        let mut buffer = [0u16; 260];
        if unsafe { SHGetFolderPathW(0, folder, 0, 0, buffer.as_mut_ptr()) } == 0 {
            use std::os::windows::ffi::OsStringExt;
            let len = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
            let path = resolved_path(Path::new(&OsString::from_wide(&buffer[..len])))?;
            let root_folded = root.to_string_lossy().to_lowercase();
            let path_folded = path.to_string_lossy().to_lowercase();
            if Path::new(&path_folded).starts_with(Path::new(&root_folded)) {
                return Err(io::Error::other(
                    "installation contains a protected shell folder",
                ));
            }
        }
    }
    // Never rename a shell folder or a directory containing one.
    for name in [
        "LOCALAPPDATA",
        "APPDATA",
        "USERPROFILE",
        "PROGRAMDATA",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "SystemRoot",
        "PUBLIC",
        "TEMP",
        "TMP",
    ] {
        if let Some(path) = std::env::var_os(name) {
            let path = resolved_path(Path::new(&path))?;
            let root_folded = root.to_string_lossy().to_lowercase();
            let path_folded = path.to_string_lossy().to_lowercase();
            if Path::new(&path_folded).starts_with(Path::new(&root_folded)) {
                return Err(io::Error::other(
                    "installation contains a protected directory",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn target(exe: &Path) -> Result<PathBuf, Box<dyn Error>> {
    if exe.file_name() != Some(OsStr::new(EXE)) {
        return Err("unexpected application executable".into());
    }
    let root = exe.parent().ok_or("missing installation directory")?;
    let registered = PathBuf::from(registry_string(MARKER, "InstallDir")?);
    let product = PathBuf::from(registry_string(PRODUCT, "")?);
    let install_location = registry_string(UNINSTALL, "InstallLocation")?;
    let location = install_location
        .to_str()
        .ok_or("invalid install location")?
        .trim_matches('"');
    let canonical = canonical_directory(root)?;
    protect_paths(root)?;
    if !root.is_absolute()
        || root.parent().is_none_or(|parent| parent.parent().is_none())
        || canonical_directory(&registered)? != canonical
        || canonical_directory(&product)? != canonical
        || canonical_directory(Path::new(location))? != canonical
        || !exe.is_file()
        || !root.join("uninstall.exe").is_file()
    {
        return Err("unsupported or inconsistent per-user NSIS installation".into());
    }
    Ok(root.to_path_buf())
}

fn registry_tool() -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut buffer = vec![0u16; 32768];
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(OsString::from_wide(&buffer[..len])).join("reg.exe"))
}

fn run_registry(args: &[&OsStr]) -> io::Result<()> {
    let status = Command::new(registry_tool()?).args(args).status()?;
    if !status.success() {
        return Err(io::Error::other("registry backup or restore failed"));
    }
    Ok(())
}

fn export(key: &str, destination: &Path) -> io::Result<()> {
    let key = format!(r"HKCU\{key}");
    run_registry(&[
        OsStr::new("export"),
        OsStr::new(&key),
        destination.as_os_str(),
        OsStr::new("/y"),
    ])?;
    fs::OpenOptions::new()
        .write(true)
        .open(destination)?
        .sync_all()
}

fn flush_run_key() -> io::Result<()> {
    const HKCU: isize = 0x80000001u32 as i32 as isize;
    let mut key = 0;
    let status = unsafe {
        RegOpenKeyExW(
            HKCU,
            wide(OsStr::new(RUN)).as_ptr(),
            0,
            0x0003 | 0x0100,
            &mut key,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status));
    }
    let status = unsafe { RegFlushKey(key) };
    unsafe {
        RegCloseKey(key);
    }
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status));
    }
    Ok(())
}

fn register_bootstrap(root: &Path) -> io::Result<()> {
    let helper = std::env::current_exe()?;
    if helper.file_name() != Some(OsStr::new("netnut-update-helper.exe")) {
        return Err(io::Error::other("invalid update helper"));
    }
    let mut command = OsString::from("\"");
    command.push(helper.as_os_str());
    command.push("\" --update-helper rollback \"");
    command.push(root.as_os_str());
    command.push("\"");
    if command.encode_wide().count() > 260 {
        return Err(io::Error::other(
            "update recovery command exceeds Windows Run key limit",
        ));
    }
    run_registry(&[
        OsStr::new("add"),
        OsStr::new(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run"),
        OsStr::new("/v"),
        OsStr::new(BOOTSTRAP),
        OsStr::new("/t"),
        OsStr::new("REG_SZ"),
        OsStr::new("/d"),
        &command,
        OsStr::new("/f"),
        OsStr::new("/reg:64"),
    ])?;
    flush_run_key()
}

pub(super) fn clear_bootstrap() -> Result<(), Box<dyn Error>> {
    const HKCU: isize = 0x80000001u32 as i32 as isize;
    let mut key = 0;
    let status = unsafe {
        RegOpenKeyExW(
            HKCU,
            wide(OsStr::new(RUN)).as_ptr(),
            0,
            0x0003 | 0x0100,
            &mut key,
        )
    };
    if status == 2 {
        return Ok(());
    }
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status).into());
    }
    let status = unsafe { RegDeleteValueW(key, wide(OsStr::new(BOOTSTRAP)).as_ptr()) };
    let flushed = if status == 0 {
        unsafe { RegFlushKey(key) }
    } else {
        0
    };
    unsafe {
        RegCloseKey(key);
    }
    if status != 0 && status != 2 {
        return Err(io::Error::from_raw_os_error(status).into());
    }
    if flushed != 0 {
        return Err(io::Error::from_raw_os_error(flushed).into());
    }
    Ok(())
}

fn check_paths(root: &Path, backup: &Path) -> io::Result<()> {
    let mut expected = root.as_os_str().to_os_string();
    expected.push(".previous");
    if backup != Path::new(&expected) || root.parent().is_none() {
        return Err(io::Error::other("invalid update backup path"));
    }
    Ok(())
}

pub(super) fn install(
    root: &Path,
    backup: &Path,
    package: &Path,
    version: &str,
) -> Result<(), Box<dyn Error>> {
    check_paths(root, backup)?;
    target(&executable(root))?;
    if !package.is_absolute() || !fs::symlink_metadata(package)?.file_type().is_file() {
        return Err("invalid installer package".into());
    }
    if semver::Version::parse(version)?
        <= semver::Version::parse(&registry_string(UNINSTALL, "DisplayVersion")?.to_string_lossy())?
    {
        return Err("installer version is not newer".into());
    }
    fs::create_dir(backup)?;
    export(MARKER, &backup.join("marker.reg"))?;
    export(PRODUCT, &backup.join("product.reg"))?;
    export(UNINSTALL, &backup.join("uninstall.reg"))?;
    register_bootstrap(root)?;
    fs::rename(root, backup.join("app"))?;

    // NSIS requires /D= to be the unquoted final argument, including spaces.
    let mut install_dir = OsString::from("/D=");
    install_dir.push(root.as_os_str());
    let status = Command::new(package)
        .args(["/S", "/UPDATE", "/NS"])
        .raw_arg(install_dir)
        .status()?;
    if !status.success() {
        return Err("NSIS installation failed".into());
    }
    target(&executable(root))?;
    if registry_string(UNINSTALL, "DisplayVersion")? != OsStr::new(version) {
        return Err("installed version does not match verified package".into());
    }
    Ok(())
}

pub(super) fn rollback(root: &Path, backup: &Path) -> Result<(), Box<dyn Error>> {
    check_paths(root, backup)?;
    let old = backup.join("app");
    if !old.exists() {
        return Ok(());
    }
    let metadata = fs::symlink_metadata(&old)?;
    if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 {
        return Err("invalid application backup".into());
    }
    for name in ["marker.reg", "product.reg", "uninstall.reg"] {
        if !fs::symlink_metadata(backup.join(name))?
            .file_type()
            .is_file()
        {
            return Err("incomplete registry backup".into());
        }
    }
    for (key, name) in [
        (MARKER, "marker.reg"),
        (PRODUCT, "product.reg"),
        (UNINSTALL, "uninstall.reg"),
    ] {
        const HKCU: isize = 0x80000001u32 as i32 as isize;
        let key = wide(OsStr::new(key));
        let result = unsafe { RegDeleteTreeW(HKCU, key.as_ptr()) };
        if result != 0 && result != 2 {
            return Err(io::Error::from_raw_os_error(result).into());
        }
        let file = backup.join(name);
        run_registry(&[
            OsStr::new("import"),
            file.as_os_str(),
            OsStr::new("/reg:64"),
        ])?;
    }
    match fs::symlink_metadata(root) {
        Ok(metadata) if metadata.is_dir() && metadata.file_attributes() & 0x400 == 0 => {
            fs::remove_dir_all(root)?
        }
        Ok(_) => return Err("invalid replacement directory".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    fs::rename(old, root)?;
    Ok(())
}

pub(super) fn executable(root: &Path) -> PathBuf {
    root.join(EXE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_is_case_insensitive_and_component_aware() {
        assert!(overlaps(
            Path::new(r"C:\Users\A\Netnut Rotator"),
            Path::new(r"c:\users\a\netnut rotator\data")
        ));
        assert!(overlaps(
            Path::new(r"C:\Users\A"),
            Path::new(r"c:\users\a\netnut rotator")
        ));
        assert!(!overlaps(
            Path::new(r"C:\Users\A\Netnut Rotator.old"),
            Path::new(r"c:\users\a\netnut rotator")
        ));
    }

    #[test]
    fn rollback_before_swap_preserves_installed_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("app");
        let backup = dir.path().join("app.previous");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&backup).unwrap();
        fs::write(root.join(EXE), b"old").unwrap();
        rollback(&root, &backup).unwrap();
        rollback(&root, &backup).unwrap();
        assert_eq!(fs::read(root.join(EXE)).unwrap(), b"old");
    }

    #[test]
    fn backup_must_be_exact_sibling() {
        let root = Path::new(r"C:\Users\alice\App Data\Netnut Rotator");
        assert!(
            check_paths(
                root,
                Path::new(r"C:\Users\alice\App Data\Netnut Rotator.previous")
            )
            .is_ok()
        );
        assert!(check_paths(root, Path::new(r"C:\Users\alice\App Data\other.previous")).is_err());
        assert!(
            check_paths(
                root,
                Path::new(r"C:\Users\alice\App Data\Netnut Rotator\backup")
            )
            .is_err()
        );
    }
}
