//! Signed update primitives for the native GPUI desktop.
//!
//! The GPUI channel has its own manifest and archive format. It deliberately
//! stops after a verified download: applying, restarting, and rolling back an
//! installed desktop remain platform-owned operations.

use anyhow::{anyhow, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
};

const ENDPOINT: &str =
    "https://github.com/veithly/vibeshell/releases/latest/download/gpui-latest.json";
const PRODUCT_ID: &str = "vibeshell-gpui";
const MANIFEST_SCHEMA: u32 = 1;
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
// The release configuration wraps the complete two-line minisign.pub in Base64.
const PUBLIC_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IERBNzAyNzI3MENGQUZENEEKUldSSy9mb01KeWR3Mmtvdng3VjhNOVNZQzFwRlBNSGFVcDZwLzJlUXhSWGJCNENJZjB0UEVVVFUK";
const MAX_MANIFEST_BYTES: usize = 512 * 1024;
const MAX_ARTIFACT_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct PlatformAsset {
    pub name: String,
    pub format: String,
    pub url: String,
    /// Raw four-line Minisign text, as produced by the release signer.
    pub signature: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct UpdateManifest {
    pub schema: u32,
    pub product: String,
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub pub_date: Option<String>,
    pub platforms: HashMap<String, PlatformAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub notes: Option<String>,
    pub date: Option<String>,
    pub artifact_name: String,
    pub format: String,
    pub url: String,
    pub(crate) signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadedUpdate {
    pub info: UpdateInfo,
    pub path: PathBuf,
    pub bytes: u64,
}

fn target() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = std::env::consts::ARCH;
    format!("{os}-{arch}")
}

fn expected_format(platform: &str) -> Option<&'static str> {
    match platform.split('-').next() {
        Some("windows") => Some("zip"),
        Some("darwin" | "linux") => Some("tar.gz"),
        _ => None,
    }
}

fn expected_label(platform: &str) -> Option<&'static str> {
    match platform {
        "windows-x86_64" => Some("windows-x64"),
        "windows-aarch64" => Some("windows-arm64"),
        "linux-aarch64" => Some("linux-arm64"),
        "darwin-aarch64" => Some("macos-arm64"),
        "darwin-x86_64" => Some("macos-x64"),
        "linux-x86_64" => Some("linux-x64"),
        _ => None,
    }
}

fn validate_artifact_name(name: &str, format: &str) -> Result<()> {
    let path = Path::new(name);
    ensure!(
        !name.is_empty()
            && path.file_name().and_then(|part| part.to_str()) == Some(name)
            && !name.starts_with('.'),
        "GPUI update artifact name must be a plain file name"
    );
    ensure!(
        name.starts_with("VibeShell-GPUI-") && !name.contains("Preview"),
        "Update artifact is not a native GPUI package"
    );
    let expected_suffix = match format {
        "zip" => ".zip",
        "tar.gz" => ".tar.gz",
        _ => return Err(anyhow!("Unsupported native GPUI package format")),
    };
    ensure!(
        name.ends_with(expected_suffix),
        "GPUI update artifact does not match its declared format"
    );
    Ok(())
}

fn validate_versioned_name(name: &str, format: &str, version: &str, platform: &str) -> Result<()> {
    validate_artifact_name(name, format)?;
    let label = expected_label(platform)
        .ok_or_else(|| anyhow!("Unknown GPUI update platform: {platform}"))?;
    let version = parse_version(version)?;
    ensure!(
        name == format!("VibeShell-GPUI-{version}-{label}.{format}"),
        "GPUI update artifact does not match its version or platform"
    );
    Ok(())
}

fn validate_url(raw: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(raw).map_err(|_| anyhow!("Invalid update URL"))?;
    ensure!(matches!(url.scheme(), "https"), "Update URL must use HTTPS");
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "Update URL must not contain credentials"
    );
    ensure!(
        url.host_str() == Some("github.com")
            && url.port().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url
                .path()
                .starts_with("/veithly/vibeshell/releases/download/"),
        "Update URL must point to a GitHub Release asset"
    );
    Ok(url)
}

fn validate_asset(platform: &str, version: &str, asset: &PlatformAsset) -> Result<()> {
    let expected = expected_format(platform)
        .ok_or_else(|| anyhow!("Unknown GPUI update platform: {platform}"))?;
    ensure!(
        asset.format == expected,
        "GPUI update asset format does not match its platform"
    );
    validate_versioned_name(&asset.name, &asset.format, version, platform)?;
    let url = validate_url(&asset.url)?;
    ensure!(
        url.path_segments()
            .and_then(|mut segments| segments.next_back())
            == Some(asset.name.as_str()),
        "GPUI update URL does not match its artifact name"
    );
    signature_for(&asset.signature, &asset.name)?;
    Ok(())
}

fn select_asset(manifest: &UpdateManifest) -> Result<PlatformAsset> {
    let platform = target();
    let asset = manifest
        .platforms
        .get(&platform)
        .cloned()
        .ok_or_else(|| anyhow!("No signed GPUI update asset for this platform"))?;
    validate_asset(&platform, &manifest.version, &asset)?;
    Ok(asset)
}

fn parse_version(raw: &str) -> Result<Version> {
    Version::parse(raw.strip_prefix('v').unwrap_or(raw))
        .with_context(|| format!("Invalid update version: {raw}"))
}

fn is_newer_than_current(version: &str) -> Result<bool> {
    Ok(parse_version(version)?
        .cmp_precedence(&parse_version(CURRENT_VERSION)?)
        .is_gt())
}

pub fn parse_manifest(bytes: &[u8]) -> Result<UpdateManifest> {
    ensure!(
        bytes.len() <= MAX_MANIFEST_BYTES,
        "Update manifest exceeds its size limit"
    );
    let manifest: UpdateManifest =
        serde_json::from_slice(bytes).context("Invalid GPUI update manifest")?;
    ensure!(
        manifest.schema == MANIFEST_SCHEMA,
        "Unsupported GPUI update manifest schema"
    );
    ensure!(
        manifest.product == PRODUCT_ID,
        "Update manifest is not for the native GPUI desktop"
    );
    ensure!(
        !manifest.version.trim().is_empty(),
        "Update manifest has no version"
    );
    let _ = parse_version(&manifest.version)?;
    ensure!(
        !manifest.platforms.is_empty(),
        "Update manifest has no platforms"
    );
    for (platform, asset) in &manifest.platforms {
        validate_asset(platform, &manifest.version, asset)?;
    }
    let _ = select_asset(&manifest)?;
    Ok(manifest)
}

fn release_key() -> Result<PublicKey> {
    let envelope = STANDARD
        .decode(PUBLIC_KEY)
        .context("Invalid release key encoding")?;
    PublicKey::decode(std::str::from_utf8(&envelope)?).context("Invalid updater public key")
}

fn signature_for(raw: &str, name: &str) -> Result<Signature> {
    let raw = raw.trim();
    ensure!(
        raw.lines().count() == 4 && raw.starts_with("untrusted comment: "),
        "Expected a four-line Minisign signature"
    );
    let signature = Signature::decode(raw).context("Invalid raw update signature envelope")?;
    // Bind the product, platform and release version, not just the bytes.
    let mut names = signature
        .trusted_comment()
        .split_whitespace()
        .filter_map(|s| s.strip_prefix("file:"));
    ensure!(
        names.next() == Some(name) && names.next().is_none(),
        "Signed artifact name does not match the GPUI release"
    );
    Ok(signature)
}

pub fn verify_artifact(bytes: &[u8], signature_text: &str) -> Result<()> {
    ensure!(
        bytes.len() as u64 <= MAX_ARTIFACT_BYTES,
        "Update artifact exceeds its size limit"
    );
    let key = release_key()?;
    let signature = Signature::decode(signature_text.trim())
        .context("Invalid raw update signature envelope")?;
    key.verify(bytes, &signature, false)
        .map_err(|_| anyhow!("Update signature verification failed"))
}

pub async fn check() -> Result<Option<UpdateInfo>> {
    let client = crate::network::http_client()?;
    let response = client
        .get(ENDPOINT)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .context("Signed GPUI update check failed")?;
    ensure!(
        response.status().is_success(),
        "Signed GPUI update check returned HTTP {}",
        response.status()
    );
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .context("Could not read GPUI update manifest")?
    {
        ensure!(
            bytes.len() + chunk.len() <= MAX_MANIFEST_BYTES,
            "Update manifest exceeds its size limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    let manifest = parse_manifest(&bytes)?;
    if !is_newer_than_current(&manifest.version)? {
        return Ok(None);
    }
    let asset = select_asset(&manifest)?;
    let url = validate_url(&asset.url)?;
    Ok(Some(UpdateInfo {
        version: manifest.version,
        notes: manifest.notes,
        date: manifest.pub_date,
        artifact_name: asset.name,
        format: asset.format,
        url: url.to_string(),
        signature: asset.signature,
    }))
}

fn validate_info(info: &UpdateInfo) -> Result<Signature> {
    ensure!(
        is_newer_than_current(&info.version)?,
        "Not a newer GPUI release"
    );
    let asset = PlatformAsset {
        name: info.artifact_name.clone(),
        format: info.format.clone(),
        url: info.url.clone(),
        signature: info.signature.clone(),
    };
    validate_asset(&target(), &info.version, &asset)?;
    signature_for(&info.signature, &info.artifact_name)
}

async fn check_file(path: &Path, key: &PublicKey, signature: &Signature) -> Result<u64> {
    use tokio::io::AsyncReadExt;
    let metadata = tokio::fs::symlink_metadata(path).await?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_ARTIFACT_BYTES,
        "Invalid GPUI update cache entry"
    );
    let mut file = tokio::fs::File::open(path).await?;
    let mut buffer = vec![0; 128 * 1024];
    let mut bytes = 0;
    let mut verifier = key.verify_stream(signature)?;
    loop {
        let n = file.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        ensure!(
            bytes <= MAX_ARTIFACT_BYTES,
            "Update artifact exceeds its size limit"
        );
        verifier.update(&buffer[..n]);
    }
    ensure!(
        bytes > 0 && bytes == metadata.len(),
        "Incomplete GPUI update"
    );
    verifier
        .finalize()
        .context("Update signature verification failed")?;
    Ok(bytes)
}

async fn cache_response(
    mut response: reqwest::Response,
    final_path: &Path,
    key: &PublicKey,
    signature: &Signature,
) -> Result<u64> {
    use tokio::io::AsyncWriteExt;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "GPUI update artifact download returned HTTP {}",
        response.status()
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|n| n <= MAX_ARTIFACT_BYTES),
        "Update artifact exceeds its size limit"
    );
    let temp = tempfile::Builder::new()
        .prefix(".vibeshell-gpui-update-")
        .suffix(".partial")
        .tempfile_in(final_path.parent().context("Missing update directory")?)?;
    // Keep the TempPath guard alive across cancellation and failed verification.
    let (file, path) = temp.into_parts();
    let mut file = tokio::fs::File::from_std(file);
    let mut bytes = 0u64;
    while let Some(chunk) = response
        .chunk()
        .await
        .context("GPUI update artifact read failed")?
    {
        bytes += chunk.len() as u64;
        ensure!(
            bytes <= MAX_ARTIFACT_BYTES,
            "Update artifact exceeds its size limit"
        );
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    ensure!(
        check_file(&path, key, signature).await? == bytes,
        "GPUI update changed during download"
    );
    path.persist_noclobber(final_path)
        .context("Could not commit verified GPUI update")?;
    Ok(bytes)
}

fn check_directory(directory: &Path) -> Result<()> {
    let metadata = std::fs::symlink_metadata(directory)?;
    ensure!(
        metadata.is_dir() && !metadata.is_symlink(),
        "Invalid GPUI update directory"
    );
    Ok(())
}

pub async fn download(info: &UpdateInfo, directory: &Path) -> Result<DownloadedUpdate> {
    let signature = validate_info(info)?;
    let key = release_key()?;
    key.verify_stream(&signature)?;
    tokio::fs::create_dir_all(directory)
        .await
        .context("Could not create the GPUI update cache")?;
    check_directory(directory)?;
    let path = directory.join(&info.artifact_name);
    let bytes = match tokio::fs::symlink_metadata(&path).await {
        Ok(_) => check_file(&path, &key, &signature)
            .await
            .context("Cached archive failed verification. Move it aside before retrying.")?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let response = crate::network::http_client()?
                .get(validate_url(&info.url)?)
                .send()
                .await
                .context("GPUI update artifact download failed")?;
            cache_response(response, &path, &key, &signature).await?
        }
        Err(e) => return Err(e.into()),
    };
    Ok(DownloadedUpdate {
        info: info.clone(),
        path,
        bytes,
    })
}

pub(crate) async fn recheck(download: &DownloadedUpdate, directory: &Path) -> Result<()> {
    check_directory(directory)?;
    ensure!(
        download.path == directory.join(&download.info.artifact_name),
        "Unexpected GPUI archive location"
    );
    let signature = validate_info(&download.info)?;
    check_file(&download.path, &release_key()?, &signature).await?;
    Ok(())
}

/// Open the containing folder in the platform file manager. This is the
/// user-facing handoff for a verified archive; it is not installation.
pub fn reveal(path: &Path) -> Result<()> {
    let metadata = std::fs::symlink_metadata(path).context("Downloaded GPUI update is missing")?;
    ensure!(
        metadata.is_file() && !metadata.file_type().is_symlink(),
        "Downloaded GPUI update is not a regular file"
    );
    let path = path
        .canonicalize()
        .context("Could not resolve GPUI update path")?;
    #[cfg(target_os = "linux")]
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("Downloaded GPUI update has no containing folder"))?;

    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = Command::new("open");
        command.args(["-R", path.to_string_lossy().as_ref()]);
        command
    };
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = Command::new("explorer.exe");
        command.arg(format!("/select,{}", path.display()));
        command
    };
    #[cfg(target_os = "linux")]
    let mut command = {
        let mut command = Command::new("xdg-open");
        command.arg(parent);
        command
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    return Err(anyhow!(
        "Showing GPUI updates is unsupported on this platform"
    ));

    command
        .spawn()
        .context("Could not open the GPUI update folder")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn platform_manifest(version: &str) -> UpdateManifest {
        let platform = target();
        let format = expected_format(&platform).unwrap();
        let extension = if format == "zip" { "zip" } else { "tar.gz" };
        let name = format!(
            "VibeShell-GPUI-{version}-{}.{extension}",
            expected_label(&platform).unwrap()
        );
        UpdateManifest {
            schema: MANIFEST_SCHEMA,
            product: PRODUCT_ID.into(),
            version: version.into(),
            notes: None,
            pub_date: None,
            platforms: HashMap::from([(
                platform,
                PlatformAsset {
                    name: name.clone(),
                    format: format.into(),
                    url: format!(
                        "https://github.com/veithly/vibeshell/releases/download/v{version}/{name}"
                    ),
                    signature: "raw minisign envelope".into(),
                },
            )]),
        }
    }

    #[test]
    fn malformed_manifest_fails_closed() {
        assert!(parse_manifest(br#"{}"#).is_err());
    }

    #[test]
    fn tauri_manifest_is_not_a_gpui_manifest() {
        let manifest = serde_json::json!({
            "version": "99.0.0",
            "platforms": {}
        });
        assert!(parse_manifest(&serde_json::to_vec(&manifest).unwrap()).is_err());
    }

    #[test]
    fn manifest_requires_native_archive_metadata() {
        let mut manifest = platform_manifest("99.0.0");
        let asset = manifest.platforms.values_mut().next().unwrap();
        asset.name = "VibeShell-1.2.4-linux-x64.AppImage".into();
        assert!(parse_manifest(&serde_json::to_vec(&manifest).unwrap()).is_err());
    }

    #[test]
    fn versions_are_compared_against_the_running_desktop() {
        assert!(is_newer_than_current("99.0.0").unwrap());
        assert!(!is_newer_than_current("0.0.1").unwrap());
        assert!(is_newer_than_current("not-semver").is_err());
    }

    #[test]
    fn oversized_manifest_fails_closed() {
        assert!(parse_manifest(&vec![b' '; MAX_MANIFEST_BYTES + 1]).is_err());
    }

    #[test]
    fn invalid_signature_fails_closed() {
        assert!(verify_artifact(b"fixture", "not-a-signature").is_err());
    }

    #[test]
    fn artifact_names_cannot_escape_the_update_cache() {
        assert!(
            validate_artifact_name("../VibeShell-GPUI-1.0.0-linux-x64.tar.gz", "tar.gz").is_err()
        );
        assert!(validate_artifact_name("VibeShell-GPUI-1.0.0-linux-x64.tar.gz", "tar.gz").is_ok());
    }

    #[test]
    fn embedded_release_key_decodes_as_a_minisign_envelope() {
        release_key().unwrap();
    }

    #[tokio::test]
    #[ignore = "needs Node.js to exercise the release manifest generator with an ephemeral signer"]
    async fn signed_gpui_release_reaches_cache_only_after_verification() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let tmp = tempfile::tempdir().unwrap();
        let platform = target();
        let name = platform_manifest("99.0.0").platforms[&platform]
            .name
            .clone();
        let generator = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/tests/gpui_signed_fixture.mjs");
        let output = Command::new("node")
            .arg(generator)
            .arg(tmp.path())
            .arg(&platform)
            .arg(&name)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "fixture failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let key = PublicKey::from_base64(std::str::from_utf8(&output.stdout).unwrap()).unwrap();
        let manifest =
            parse_manifest(&std::fs::read(tmp.path().join("gpui-latest.json")).unwrap()).unwrap();
        let asset = select_asset(&manifest).unwrap();
        let signature = signature_for(&asset.signature, &name).unwrap();
        assert!(signature_for(&asset.signature, "another-version.tar.gz").is_err());
        let payload = std::fs::read(tmp.path().join(&name)).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for data in [b"changed bytes".to_vec(), payload] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0; 2048];
                socket.read(&mut buf).await.unwrap();
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len()
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
                socket.write_all(&data).await.unwrap();
            }
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cache = tmp.path().join("cache");
        std::fs::create_dir(&cache).unwrap();
        let path = cache.join(&name);
        for valid in [false, true] {
            let response = client.get(format!("http://{addr}/")).send().await.unwrap();
            let result = cache_response(response, &path, &key, &signature).await;
            assert_eq!(result.is_ok(), valid, "{result:?}");
            assert_eq!(
                std::fs::read_dir(&cache).unwrap().count(),
                usize::from(valid)
            );
        }
        server.await.unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            std::fs::read(tmp.path().join(&name)).unwrap()
        );
        check_file(&path, &key, &signature).await.unwrap();
        assert!(check_file(&path, &release_key().unwrap(), &signature)
            .await
            .is_err());
        std::fs::write(&path, b"altered after download").unwrap();
        assert!(check_file(&path, &key, &signature).await.is_err());
    }

    #[test]
    fn platform_mapping_is_stable() {
        assert!(target().contains('-'));
    }
}
