use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-env-changed=NETNUT_UPDATE_PUBLIC_KEY_HEX");
    println!("cargo:rerun-if-env-changed=NETNUT_APPLE_TEAM_ID");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
        || env::var_os("CARGO_FEATURE_DESKTOP").is_none()
    {
        return;
    }

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=icons/icon.ico");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let script = out.join("app-icon.rc");
    let resource = out.join("app-icon.res");
    let version = env::var("CARGO_PKG_VERSION").expect("Cargo version");
    let parts: Vec<u16> = version
        .split('.')
        .map(|part| part.parse().expect("numeric version"))
        .collect();
    assert_eq!(parts.len(), 3, "expected stable version");
    let comma = format!("{},{},{},0", parts[0], parts[1], parts[2]);
    let resource_script = format!(
        r#"1 ICON "icons/icon.ico"
1 VERSIONINFO
FILEVERSION {comma}
PRODUCTVERSION {comma}
FILEFLAGSMASK 0x3fL
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileVersion", "{version}\0"
      VALUE "ProductVersion", "{version}\0"
      VALUE "ProductName", "Netnut Rotator\0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    fs::write(&script, resource_script).expect("write app-icon.rc");

    let status = Command::new(sdk_rc().unwrap_or_else(|| PathBuf::from("rc.exe")))
        .args(["/nologo", "/fo"])
        .arg(&resource)
        .arg(&script)
        .status()
        .expect("run rc.exe (install the Windows SDK or put rc.exe on PATH)");
    assert!(
        status.success(),
        "rc.exe failed to compile icons/icon.ico: {status}"
    );
    println!(
        "cargo:rustc-link-arg-bin=netnut-rotator-rust={}",
        resource.display()
    );
}

fn sdk_rc() -> Option<PathBuf> {
    // Cargo can find MSVC without a developer shell, but rc.exe is not on PATH there.
    let program_files = env::var_os("ProgramFiles(x86)").or_else(|| env::var_os("ProgramFiles"))?;
    let host_arch = match env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        arch => arch,
    };
    fs::read_dir(PathBuf::from(program_files).join("Windows Kits/10/bin"))
        .ok()?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let rc = entry.path().join(host_arch).join("rc.exe");
            if !rc.is_file() {
                return None;
            }
            let name = entry.file_name();
            let mut version = [0_u32; 4];
            for (part, number) in name.to_str()?.split('.').zip(&mut version) {
                *number = part.parse().ok()?;
            }
            Some((version, rc))
        })
        .max_by_key(|(version, _)| *version)
        .map(|(_, rc)| rc)
}
