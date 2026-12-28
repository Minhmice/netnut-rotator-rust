pub mod install;
mod native;
pub mod recovery;

use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use thiserror::Error;

const PRODUCT: &str = "netnut-rotator-rust";
const API: &str = "https://api.github.com/repos/Minhmice/netnut-rotator-rust/releases/latest";
const MAX_PACKAGE: u64 = 512 * 1024 * 1024;
const MAX_MANIFEST: u64 = 64 * 1024;
const SERVICE: &str = "netnut-rotator-rust.github-updates";
const ACCOUNT: &str = "Minhmice/netnut-rotator-rust";

#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("update signing key missing or invalid")]
    MissingKey,
    #[error("update signature invalid")]
    Signature,
    #[error("invalid update manifest")]
    Manifest,
    #[error("update version or platform is incompatible")]
    Incompatible,
    #[error("update asset missing or invalid")]
    Asset,
    #[error("update request failed")]
    Network,
    #[error("credential store unavailable")]
    Credential,
    #[error("native credential input unavailable")]
    NativeInput,
    #[error("Previous update failed · check manually to retry")]
    FailedVersion,
    #[error("update storage failed")]
    Storage,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub product: String,
    pub version: String,
    pub os: String,
    pub arch: String,
    pub asset_name: String,
    pub length: u64,
    pub sha256: String,
}

#[derive(Debug)]
pub struct DownloadedUpdate {
    pub version: String,
    pub directory: PathBuf,
}

fn decode_hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != N * 2 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0; N];
    for (i, item) in out.iter_mut().enumerate() {
        *item = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

pub fn pinned_key() -> Result<[u8; 32], UpdateError> {
    option_env!("NETNUT_UPDATE_PUBLIC_KEY_HEX")
        .and_then(decode_hex)
        .ok_or(UpdateError::MissingKey)
}

pub fn verify_manifest(
    bytes: &[u8],
    signature: &[u8],
    key: &[u8],
) -> Result<Manifest, UpdateError> {
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(UpdateError::Manifest);
    }
    let key: &[u8; 32] = key.try_into().map_err(|_| UpdateError::Signature)?;
    let key = VerifyingKey::from_bytes(key).map_err(|_| UpdateError::Signature)?;
    let signature = Signature::try_from(signature).map_err(|_| UpdateError::Signature)?;
    key.verify_strict(bytes, &signature)
        .map_err(|_| UpdateError::Signature)?;
    serde_json::from_slice(bytes).map_err(|_| UpdateError::Manifest)
}

fn validate_manifest(m: &Manifest, current: &str, os: &str, arch: &str) -> Result<(), UpdateError> {
    let version = semver::Version::parse(&m.version).map_err(|_| UpdateError::Manifest)?;
    let current = semver::Version::parse(current).map_err(|_| UpdateError::Incompatible)?;
    if m.product != PRODUCT
        || m.os != os
        || m.arch != arch
        || !version.pre.is_empty()
        || !version.build.is_empty()
        || version <= current
    {
        return Err(UpdateError::Incompatible);
    }
    if m.asset_name.is_empty()
        || m.asset_name == "."
        || m.asset_name == ".."
        || !m
            .asset_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || m.length == 0
        || m.length > MAX_PACKAGE
        || decode_hex::<32>(&m.sha256).is_none()
    {
        return Err(UpdateError::Manifest);
    }
    Ok(())
}

pub fn verify_asset(
    path: &Path,
    m: &Manifest,
    current_version: &str,
    os: &str,
    arch: &str,
) -> Result<(), UpdateError> {
    validate_manifest(m, current_version, os, arch)?;
    if path.file_name().and_then(|n| n.to_str()) != Some(&m.asset_name) {
        return Err(UpdateError::Asset);
    }
    let file = File::open(path).map_err(|_| UpdateError::Storage)?;
    let mut reader = file.take(m.length + 1);
    let mut hash = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|_| UpdateError::Storage)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        hash.update(&buf[..n]);
    }
    if total != m.length
        || hash.finalize().as_slice() != decode_hex::<32>(&m.sha256).ok_or(UpdateError::Manifest)?
    {
        return Err(UpdateError::Asset);
    }
    Ok(())
}

fn entry() -> Result<keyring::Entry, UpdateError> {
    if !cfg!(any(target_os = "macos", target_os = "windows")) {
        return Err(UpdateError::Credential);
    }
    keyring::Entry::new(SERVICE, ACCOUNT).map_err(|_| UpdateError::Credential)
}

fn credential() -> Result<Option<String>, UpdateError> {
    match entry()?.get_password() {
        Ok(s) => Ok(Some(s)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(UpdateError::Credential),
    }
}

pub fn remove_credential() -> Result<(), UpdateError> {
    match entry()?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err(UpdateError::Credential),
    }
}

/// Must be called on the native UI thread. No secret passes through the WebView.
pub fn prompt_and_store_credential() -> Result<bool, UpdateError> {
    match native::prompt()? {
        None => Ok(false),
        Some(secret) => {
            if secret.is_empty() || secret.contains(['\r', '\n']) {
                return Err(UpdateError::Credential);
            }
            entry()?
                .set_password(&secret)
                .map_err(|_| UpdateError::Credential)?;
            Ok(true)
        }
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<ReleaseAsset>,
}
#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    url: String,
}

impl Release {
    fn asset_url(&self, name: &str) -> Result<&str, UpdateError> {
        let mut items = self.assets.iter().filter(|a| a.name == name);
        let first = items.next().ok_or(UpdateError::Asset)?;
        if items.next().is_some() {
            return Err(UpdateError::Asset);
        }
        Ok(&first.url)
    }
}

fn api_url(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("api.github.com")
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
}

fn fetch(
    client: &reqwest::blocking::Client,
    url: &str,
    token: Option<&str>,
    accept: &str,
    max: u64,
) -> Result<Vec<u8>, UpdateError> {
    let mut body = Vec::new();
    fetch_into(client, url, token, accept, max, &mut body)?;
    Ok(body)
}

fn fetch_into(
    client: &reqwest::blocking::Client,
    url: &str,
    token: Option<&str>,
    accept: &str,
    max: u64,
    output: &mut impl Write,
) -> Result<(), UpdateError> {
    let mut url = reqwest::Url::parse(url).map_err(|_| UpdateError::Network)?;
    if !api_url(&url) {
        return Err(UpdateError::Network);
    }
    for _ in 0..6 {
        if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
            return Err(UpdateError::Network);
        }
        let mut request = client
            .get(url.clone())
            .header(reqwest::header::ACCEPT, accept);
        if api_url(&url) {
            if let Some(token) = token {
                request = request.bearer_auth(token);
            }
        }
        let response = request.send().map_err(|_| UpdateError::Network)?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|s| s.to_str().ok())
                .ok_or(UpdateError::Network)?;
            url = url.join(location).map_err(|_| UpdateError::Network)?;
            continue;
        }
        if !response.status().is_success() || response.content_length().is_some_and(|n| n > max) {
            return Err(UpdateError::Network);
        }
        let count =
            std::io::copy(&mut response.take(max + 1), output).map_err(|_| UpdateError::Network)?;
        if count > max {
            return Err(UpdateError::Asset);
        }
        return Ok(());
    }
    Err(UpdateError::Network)
}

fn write_new(path: &Path, data: &[u8]) -> Result<(), UpdateError> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| UpdateError::Storage)?;
    f.write_all(data)
        .and_then(|_| f.sync_all())
        .map_err(|_| UpdateError::Storage)
}

fn check_retry(directory: &Path, version: &str, manual: bool) -> Result<(), UpdateError> {
    if !manual {
        match fs::read_to_string(directory.join("failed-version")) {
            Ok(failed) if failed == version => return Err(UpdateError::FailedVersion),
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(UpdateError::Storage);
            }
            _ => (),
        }
    }
    Ok(())
}

/// Blocking network and disk work. Run on a dedicated worker, never the UI thread.
pub fn check(directory: &Path, manual: bool) -> Result<Option<DownloadedUpdate>, UpdateError> {
    let key = pinned_key()?;
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    if !matches!((os, arch), ("macos", "aarch64") | ("windows", "x86_64")) {
        return Err(UpdateError::Incompatible);
    }
    let token = credential()?;
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("netnut-rotator-rust/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(120))
        .connect_timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| UpdateError::Network)?;
    let release: Release = serde_json::from_slice(&fetch(
        &client,
        API,
        token.as_deref(),
        "application/vnd.github+json",
        1024 * 1024,
    )?)
    .map_err(|_| UpdateError::Network)?;
    if release.draft || release.prerelease {
        return Err(UpdateError::Incompatible);
    }
    let version = release
        .tag_name
        .strip_prefix('v')
        .ok_or(UpdateError::Incompatible)?;
    let latest = semver::Version::parse(version).map_err(|_| UpdateError::Incompatible)?;
    let current =
        semver::Version::parse(env!("CARGO_PKG_VERSION")).map_err(|_| UpdateError::Incompatible)?;
    if !latest.pre.is_empty() || !latest.build.is_empty() {
        return Err(UpdateError::Incompatible);
    }
    if latest <= current {
        return Ok(None);
    }
    check_retry(directory, version, manual)?;
    let manifest_name = format!("manifest-{os}-{arch}.json");
    let manifest_bytes = fetch(
        &client,
        release.asset_url(&manifest_name)?,
        token.as_deref(),
        "application/octet-stream",
        MAX_MANIFEST,
    )?;
    let signature = fetch(
        &client,
        release.asset_url(&format!("{manifest_name}.sig"))?,
        token.as_deref(),
        "application/octet-stream",
        64,
    )?;
    let manifest = verify_manifest(&manifest_bytes, &signature, &key)?;
    validate_manifest(&manifest, env!("CARGO_PKG_VERSION"), os, arch)?;
    if manifest.version != version {
        return Err(UpdateError::Incompatible);
    }
    let package_url = release.asset_url(&manifest.asset_name)?;
    fs::create_dir_all(directory).map_err(|_| UpdateError::Storage)?;
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| UpdateError::Storage)?;
    let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let staging = directory.join(format!("update-{suffix}"));
    fs::create_dir(&staging).map_err(|_| UpdateError::Storage)?;
    let result = (|| {
        let manifest_path = staging.join(manifest_name);
        let signature_path = staging.join("manifest.sig");
        let asset_path = staging.join(&manifest.asset_name);
        write_new(&manifest_path, &manifest_bytes)?;
        write_new(&signature_path, &signature)?;
        let mut package = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&asset_path)
            .map_err(|_| UpdateError::Storage)?;
        fetch_into(
            &client,
            package_url,
            token.as_deref(),
            "application/octet-stream",
            manifest.length,
            &mut package,
        )?;
        package.sync_all().map_err(|_| UpdateError::Storage)?;
        verify_asset(&asset_path, &manifest, env!("CARGO_PKG_VERSION"), os, arch)?;
        Ok(DownloadedUpdate {
            version: manifest.version.clone(),
            directory: staging.clone(),
        })
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result.map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    #[test]
    fn rollback_blocks_only_automatic_retry_of_the_failed_release() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("failed-version"), "0.4.1").unwrap();
        assert!(matches!(
            check_retry(dir.path(), "0.4.1", false),
            Err(UpdateError::FailedVersion)
        ));
        assert!(check_retry(dir.path(), "0.4.1", true).is_ok());
        assert!(check_retry(dir.path(), "0.4.2", false).is_ok());
    }

    #[test]
    fn tamper_rejected() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let original = br#"{"product":"netnut-rotator-rust","version":"0.4.1","os":"macos","arch":"aarch64","asset_name":"app.dmg","length":1,"sha256":"0000000000000000000000000000000000000000000000000000000000000000"}"#;
        let signature = key.sign(original).to_bytes();
        let mut changed = original.to_vec();
        changed[1] ^= 1;
        assert!(verify_manifest(original, &signature, &key.verifying_key().to_bytes()).is_ok());
        assert!(verify_manifest(&changed, &signature, &key.verifying_key().to_bytes()).is_err());
    }
    #[test]
    fn compatibility_and_integrity_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.dmg");
        fs::write(&path, b"test").unwrap();
        let mut m = Manifest {
            product: PRODUCT.into(),
            version: "0.4.1".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            asset_name: "app.dmg".into(),
            length: 4,
            sha256: format!("{:x}", Sha256::digest(b"test")),
        };
        assert!(verify_asset(&path, &m, "0.4.0", "macos", "aarch64").is_ok());
        assert!(verify_asset(&path, &m, "0.4.1", "macos", "aarch64").is_err());
        assert!(verify_asset(&path, &m, "0.4.0", "windows", "x86_64").is_err());
        m.length = 5;
        assert!(verify_asset(&path, &m, "0.4.0", "macos", "aarch64").is_err());
        m.length = 4;
        m.sha256 = "00".repeat(32);
        assert!(verify_asset(&path, &m, "0.4.0", "macos", "aarch64").is_err());
    }
    #[test]
    fn stable_versions_reject_build_metadata() {
        let mut m = Manifest {
            product: PRODUCT.into(),
            version: "0.4.1+other".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            asset_name: "app.dmg".into(),
            length: 1,
            sha256: "00".repeat(32),
        };
        assert!(validate_manifest(&m, "0.4.0", "macos", "aarch64").is_err());
        m.version = "0.4.1".into();
        assert!(validate_manifest(&m, "0.4.0", "macos", "aarch64").is_ok());
    }

    #[test]
    fn release_asset_lookup_rejects_missing_and_duplicate_names() {
        let mut release = Release {
            tag_name: "v0.4.1".into(),
            draft: false,
            prerelease: false,
            assets: vec![ReleaseAsset {
                name: "app.dmg".into(),
                url: "https://api.github.com/a".into(),
            }],
        };
        assert!(release.asset_url("missing").is_err());
        assert_eq!(
            release.asset_url("app.dmg").unwrap(),
            "https://api.github.com/a"
        );
        release.assets.push(ReleaseAsset {
            name: "app.dmg".into(),
            url: "https://api.github.com/b".into(),
        });
        assert!(release.asset_url("app.dmg").is_err());
    }

    #[test]
    fn retrieval_rejects_non_api_initial_url() {
        let client = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        assert!(matches!(
            fetch(
                &client,
                "https://example.com/file",
                Some("secret"),
                "application/octet-stream",
                64
            ),
            Err(UpdateError::Network)
        ));
    }
    #[test]
    fn authorization_is_limited_to_github_api_origin() {
        assert!(api_url(
            &reqwest::Url::parse("https://api.github.com/repos/a/b").unwrap()
        ));
        assert!(!api_url(
            &reqwest::Url::parse("https://api.github.com.evil.example/").unwrap()
        ));
        assert!(!api_url(
            &reqwest::Url::parse("https://api.github.com:444/").unwrap()
        ));
        assert!(!api_url(
            &reqwest::Url::parse("http://api.github.com/").unwrap()
        ));
    }
}
