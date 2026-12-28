use std::{
    error::Error,
    ffi::{CString, c_char, c_int, c_uint, c_void},
    fs,
    io::{self, ErrorKind},
    os::unix::{ffi::OsStrExt, fs::DirBuilderExt},
    path::{Path, PathBuf},
    process::Command,
};

const APP: &str = "Netnut Rotator.app";
const BIN: &str = "netnut-rotator-rust";
const BUNDLE_ID: &str = "com.netnutrotator.desktop";
const MARKER: &std::ffi::CStr = c"com.netnutrotator.update.previous";
const ENOATTR: i32 = 93;
const RENAME_SWAP: c_uint = 0x00000002;
const RENAME_EXCL: c_uint = 0x00000004;

unsafe extern "C" {
    fn renamex_np(from: *const c_char, to: *const c_char, flags: c_uint) -> c_int;
    fn getxattr(
        path: *const c_char,
        name: *const c_char,
        value: *mut c_void,
        size: usize,
        position: u32,
        options: c_int,
    ) -> isize;
    fn setxattr(
        path: *const c_char,
        name: *const c_char,
        value: *const c_void,
        size: usize,
        position: u32,
        options: c_int,
    ) -> c_int;
    fn removexattr(path: *const c_char, name: *const c_char, options: c_int) -> c_int;
}

fn c_path(path: &Path) -> Result<CString> {
    Ok(CString::new(path.as_os_str().as_bytes())?)
}

fn mark(path: &Path, kind: u8) -> Result<()> {
    let path = c_path(path)?;
    let value = [kind];
    if unsafe {
        setxattr(
            path.as_ptr(),
            MARKER.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            0,
        )
    } != 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

fn clear_marker(path: &Path) -> Result<()> {
    let path = c_path(path)?;
    if unsafe { removexattr(path.as_ptr(), MARKER.as_ptr(), 0) } != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ENOATTR) {
            return Err(error.into());
        }
    }
    Ok(())
}

fn marker(path: &Path) -> Result<Option<u8>> {
    let path = c_path(path)?;
    let mut value = [0u8];
    let result = unsafe {
        getxattr(
            path.as_ptr(),
            MARKER.as_ptr(),
            value.as_mut_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    if result < 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ENOATTR) {
            return Ok(None);
        }
        return Err(error.into());
    }
    if result != 1 {
        return Err(invalid("invalid update marker"));
    }
    Ok(Some(value[0]))
}

fn rename_with(first: &Path, second: &Path, flags: c_uint) -> Result<()> {
    let first = c_path(first)?;
    let second = c_path(second)?;
    if unsafe { renamex_np(first.as_ptr(), second.as_ptr(), flags) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

fn swap(first: &Path, second: &Path) -> Result<()> {
    rename_with(first, second, RENAME_SWAP)
}

type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;

fn invalid(message: &str) -> Box<dyn Error> {
    io::Error::new(ErrorKind::InvalidInput, message.to_owned()).into()
}

fn checked_root(root: &Path) -> Result<()> {
    if root.file_name().and_then(|n| n.to_str()) != Some(APP) {
        return Err(invalid("unexpected application name"));
    }
    let parent = root
        .parent()
        .ok_or_else(|| invalid("missing application directory"))?;
    if !parent.is_absolute() || parent.canonicalize()? != parent {
        return Err(invalid("application directory must be canonical"));
    }
    let system = Path::new("/Applications");
    let user = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join("Applications"));
    if parent != system && user.as_deref() != Some(parent) {
        return Err(invalid("application is outside Applications"));
    }
    Ok(())
}

fn checked_pair(root: &Path, backup: &Path) -> Result<()> {
    checked_root(root)?;
    let mut name = root.as_os_str().to_os_string();
    name.push(".previous");
    if backup != Path::new(&name) {
        return Err(invalid("invalid backup path"));
    }
    Ok(())
}

fn directory(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() => Ok(true),
        Ok(_) => Err(invalid("expected a real directory, not a symlink")),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn run(program: &str, args: &[&std::ffi::OsStr]) -> Result<Vec<u8>> {
    let output = Command::new(program).args(args).output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "{program} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ))
        .into());
    }
    Ok(output.stdout)
}

fn field(plist: &Path, key: &str) -> Result<String> {
    let output = run(
        "/usr/bin/plutil",
        &[
            "-extract".as_ref(),
            key.as_ref(),
            "raw".as_ref(),
            "-o".as_ref(),
            "-".as_ref(),
            plist.as_os_str(),
        ],
    )?;
    Ok(String::from_utf8(output)?.trim().to_owned())
}

fn verify_app(app: &Path, version: &str, team: &str) -> Result<()> {
    let plist = app.join("Contents/Info.plist");
    if field(&plist, "CFBundleIdentifier")? != BUNDLE_ID
        || field(&plist, "CFBundleShortVersionString")? != version
        || field(&plist, "CFBundleExecutable")? != BIN
    {
        return Err(invalid("bundle identity or version mismatch"));
    }
    let binary = executable(app);
    // Thin little-endian Mach-O 64, CPU_TYPE_ARM64. No developer tools required.
    let mut header = [0; 8];
    std::io::Read::read_exact(&mut fs::File::open(binary)?, &mut header)?;
    if header != [0xcf, 0xfa, 0xed, 0xfe, 0x0c, 0, 0, 1] {
        return Err(invalid("unsupported application architecture"));
    }
    let requirement = format!("anchor apple generic and certificate leaf[subject.OU] = \"{team}\"");
    run(
        "/usr/bin/codesign",
        &[
            "--verify".as_ref(),
            "--deep".as_ref(),
            "--strict".as_ref(),
            "-R".as_ref(),
            requirement.as_ref(),
            app.as_os_str(),
        ],
    )?;
    run(
        "/usr/sbin/spctl",
        &[
            "--assess".as_ref(),
            "--type".as_ref(),
            "execute".as_ref(),
            app.as_os_str(),
        ],
    )?;
    Ok(())
}

struct Stage {
    path: PathBuf,
    mounted: bool,
}

impl Drop for Stage {
    fn drop(&mut self) {
        if self.mounted {
            self.mounted = !Command::new("/usr/bin/hdiutil")
                .args(["detach".as_ref(), self.path.join("mount").as_os_str()])
                .status()
                .is_ok_and(|status| status.success());
        }
        // Never remove a live mount point if detach failed.
        if !self.mounted {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

pub(super) fn target(exe: &Path) -> Result<PathBuf> {
    let root = exe
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .ok_or_else(|| invalid("executable is not in an app bundle"))?;
    checked_root(root)?;
    if exe != executable(root) || !directory(root)? || exe.canonicalize()? != exe {
        return Err(invalid("invalid installed executable"));
    }
    Ok(root.to_path_buf())
}

pub(super) fn executable(root: &Path) -> PathBuf {
    root.join("Contents/MacOS").join(BIN)
}

pub(super) fn install(root: &Path, backup: &Path, package: &Path, version: &str) -> Result<()> {
    checked_pair(root, backup)?;
    let team = option_env!("NETNUT_APPLE_TEAM_ID")
        .filter(|team| !team.is_empty() && team.bytes().all(|b| b.is_ascii_alphanumeric()))
        .ok_or_else(|| invalid("Apple Team ID is not pinned"))?;
    if !directory(root)? || directory(backup)? {
        return Err(invalid("missing installed app or backup already exists"));
    }
    if !package.is_absolute() || !fs::symlink_metadata(package)?.file_type().is_file() {
        return Err(invalid("invalid disk image path"));
    }
    run(
        "/usr/bin/hdiutil",
        &["verify".as_ref(), package.as_os_str()],
    )?;
    run(
        "/usr/sbin/spctl",
        &[
            "--assess".as_ref(),
            "--type".as_ref(),
            "open".as_ref(),
            "--context".as_ref(),
            "context:primary-signature".as_ref(),
            package.as_os_str(),
        ],
    )?;
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
    let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let stage_path = root
        .parent()
        .unwrap()
        .join(format!(".netnut-update-{suffix}"));
    fs::DirBuilder::new().mode(0o700).create(&stage_path)?;
    let mut stage = Stage {
        path: stage_path,
        mounted: false,
    };
    let mount = stage.path.join("mount");
    fs::create_dir(&mount)?;
    run(
        "/usr/bin/hdiutil",
        &[
            "attach".as_ref(),
            "-readonly".as_ref(),
            "-nobrowse".as_ref(),
            "-mountpoint".as_ref(),
            mount.as_os_str(),
            package.as_os_str(),
        ],
    )?;
    stage.mounted = true;
    let source = mount.join(APP);
    if !directory(&source)? {
        return Err(invalid("disk image has no application"));
    }
    let staged_app = stage.path.join(APP);
    run(
        "/usr/bin/ditto",
        &[source.as_os_str(), staged_app.as_os_str()],
    )?;
    run("/usr/bin/hdiutil", &["detach".as_ref(), mount.as_os_str()])?;
    stage.mounted = false;
    verify_app(&staged_app, version, team)?;
    // The marker travels with the old bundle, making rollback idempotent across crashes.
    clear_marker(&staged_app)?;
    mark(&staged_app, 2)?;
    mark(root, 1)?;
    rename_with(&staged_app, backup, RENAME_EXCL)?;
    swap(root, backup)?;
    Ok(())
}

pub(super) fn rollback(root: &Path, backup: &Path) -> Result<()> {
    checked_pair(root, backup)?;
    if !directory(backup)? {
        return if directory(root)? {
            Ok(())
        } else {
            Err(invalid("both app and backup are missing"))
        };
    }
    rollback_pair(root, backup)
}

fn rollback_pair(root: &Path, backup: &Path) -> Result<()> {
    if !directory(root)? {
        return Err(invalid("installed app is missing; backup retained"));
    }
    match (marker(root)?, marker(backup)?) {
        (Some(2), Some(1)) => swap(root, backup)?,
        (Some(1), Some(2)) => {}
        _ => return Err(invalid("cannot identify update pair; backup retained")),
    }
    // root is old now. A retry after interruption sees the same marker on root.
    fs::remove_dir_all(backup)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rollback_survives_interruption_before_and_after_swap() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("app");
        let backup = temp.path().join("backup");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&backup).unwrap();
        fs::write(root.join("old"), b"old").unwrap();
        fs::write(backup.join("new"), b"new").unwrap();
        mark(&root, 1).unwrap();
        mark(&backup, 2).unwrap();
        rollback_pair(&root, &backup).unwrap();
        assert!(root.join("old").is_file());
        fs::create_dir(&backup).unwrap();
        fs::write(backup.join("new"), b"new").unwrap();
        mark(&backup, 2).unwrap();
        swap(&root, &backup).unwrap();
        rollback_pair(&root, &backup).unwrap();
        assert!(root.join("old").is_file());
        assert!(!backup.exists());
    }

    #[test]
    fn rejects_outside_applications_without_touching_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(APP);
        let backup = temp.path().join(format!("{APP}.previous"));
        fs::create_dir(&root).unwrap();
        fs::create_dir(&backup).unwrap();
        fs::write(backup.join("original"), b"original").unwrap();
        assert!(rollback(&root, &backup).is_err());
        assert!(root.is_dir());
        assert_eq!(fs::read(backup.join("original")).unwrap(), b"original");
    }
}
