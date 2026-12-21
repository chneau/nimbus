use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const BUILD_TAG: &str = match option_env!("NIMBUS_BUILD_TAG") {
    Some(value) => value,
    None => "dev",
};
pub const BUILD_COMMIT: &str = match option_env!("NIMBUS_BUILD_COMMIT") {
    Some(value) => value,
    None => "unknown",
};
pub const BUILD_DATE: &str = match option_env!("NIMBUS_BUILD_DATE") {
    Some(value) => value,
    None => "unknown",
};

const RELEASES_URL: &str = "https://api.github.com/repos/chneau/nimbus/releases?per_page=30";
const LINUX_X86_64_ASSET_NAME: &str = "nimbus-linux-x86_64.tar.gz";
const LINUX_AARCH64_ASSET_NAME: &str = "nimbus-linux-aarch64.tar.gz";
const LINUX_ASSET_NAME: &str = if cfg!(target_arch = "aarch64") {
    LINUX_AARCH64_ASSET_NAME
} else {
    LINUX_X86_64_ASSET_NAME
};
const WINDOWS_ASSET_NAME: &str = "nimbus-windows-x86_64.zip";
const CHECKSUMS_NAME: &str = "SHA256SUMS";
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_UPDATE_BINARY: u64 = 512 * 1024 * 1024;

pub const CAN_INSTALL: bool =
    cfg!(target_os = "linux") || cfg!(all(target_os = "windows", target_arch = "x86_64"));

fn platform_asset() -> Option<&'static str> {
    if cfg!(target_os = "linux") {
        Some(LINUX_ASSET_NAME)
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some(WINDOWS_ASSET_NAME)
    } else {
        None
    }
}

#[derive(Clone, Debug)]
pub struct Release {
    pub tag: String,
    pub name: String,
    pub notes_url: String,
    pub asset_name: String,
    pub asset_url: String,
    pub checksums_url: String,
    pub size: u64,
}

#[derive(Clone)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Confirm(Release),
    Installing,
    Installed(PathBuf),
    Failed(String),
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    name: Option<String>,
    html_url: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

fn version_number(tag: &str) -> Option<(u64, u64, u64)> {
    let version = tag.trim().trim_start_matches('v');
    let core = version.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    Some((major, minor, patch))
}

fn request_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "GitHub timed out. Check your connection and retry.".into()
    } else if error.is_connect() {
        "GitHub is unreachable. Check your connection and retry.".into()
    } else {
        format!("GitHub request failed: {error}")
    }
}

fn status_error(status: reqwest::StatusCode) -> String {
    match status.as_u16() {
        403 => "GitHub refused the request (rate limit or access). Retry later.".into(),
        404 => "No GitHub releases were found for this build.".into(),
        other => format!("GitHub returned HTTP {other}. Retry later."),
    }
}

fn release_from_api(release: ApiRelease, asset_name: &str) -> Result<Release, String> {
    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name == asset_name)
        .ok_or_else(|| format!("Release {} has no {asset_name}.", release.tag_name))?;
    let checksums = release
        .assets
        .iter()
        .find(|asset| asset.name == CHECKSUMS_NAME)
        .ok_or_else(|| format!("Release {} has no {CHECKSUMS_NAME}.", release.tag_name))?;
    Ok(Release {
        tag: release.tag_name.clone(),
        name: release.name.unwrap_or_else(|| release.tag_name.clone()),
        notes_url: release.html_url,
        asset_name: asset_name.to_owned(),
        asset_url: asset.browser_download_url.clone(),
        checksums_url: checksums.browser_download_url.clone(),
        size: asset.size,
    })
}

pub async fn check(http: &reqwest::Client) -> Result<Option<Release>, String> {
    let response = http
        .get(RELEASES_URL)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(request_error)?;
    if !response.status().is_success() {
        return Err(status_error(response.status()));
    }
    let releases: Vec<ApiRelease> = response
        .json()
        .await
        .map_err(|e| format!("GitHub response could not be read: {e}"))?;
    let current = version_number(BUILD_TAG).unwrap_or((0, 0, 0));
    let Some(asset_name) = platform_asset() else {
        return Ok(None);
    };
    let mut latest: Option<((u64, u64, u64), ApiRelease)> = None;
    for release in releases {
        if release.draft || release.prerelease {
            continue;
        }
        let Some(number) = version_number(&release.tag_name)
            .or_else(|| release.name.as_deref().and_then(version_number))
        else {
            continue;
        };
        if latest.as_ref().is_none_or(|(best, _)| number > *best) {
            latest = Some((number, release));
        }
    }
    let Some((number, release)) = latest else {
        return Ok(None);
    };
    if number <= current {
        return Ok(None);
    }
    release_from_api(release, asset_name).map(Some)
}

fn safe_tag(tag: &str) -> String {
    let value: String = tag
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
        .collect();
    if value.is_empty() {
        "update".into()
    } else {
        value
    }
}

async fn fetch_text(client: &reqwest::Client, url: &str) -> Result<String, String> {
    let response = client.get(url).send().await.map_err(request_error)?;
    if !response.status().is_success() {
        return Err(status_error(response.status()));
    }
    response
        .text()
        .await
        .map_err(|e| format!("Could not read checksum response: {e}"))
}

async fn download(client: &reqwest::Client, url: &str, path: &Path) -> Result<String, String> {
    let mut response = client.get(url).send().await.map_err(request_error)?;
    if !response.status().is_success() {
        return Err(status_error(response.status()));
    }
    let mut file = tokio::fs::File::create(path)
        .await
        .map_err(|e| format!("Could not create update file: {e}"))?;
    let mut hasher = Sha256::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("Update download interrupted: {e}"))?
    {
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("Could not write update file: {e}"))?;
    }
    file.flush()
        .await
        .map_err(|e| format!("Could not finish update file: {e}"))?;
    use std::fmt::Write as _;
    let digest = hasher.finalize();
    let mut hash = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut hash, "{byte:02x}");
    }
    Ok(hash)
}

fn expected_checksum(checksums: &str, asset_name: &str) -> Option<String> {
    checksums.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let hash = fields.next()?;
        let name = fields.next()?.trim_start_matches('*');
        (name == asset_name).then(|| hash.to_ascii_lowercase())
    })
}

#[cfg(not(windows))]
fn extract_binary(archive: &Path, staging: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(staging)
        .map_err(|e| format!("Could not create staging directory: {e}"))?;
    let file =
        std::fs::File::open(archive).map_err(|e| format!("Could not open update archive: {e}"))?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(decoder);
    let entries = tar
        .entries()
        .map_err(|e| format!("Could not read update archive: {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("Could not read update entry: {e}"))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|e| format!("Could not read update path: {e}"))?
            .into_owned();
        if path.components().count() != 1
            || path.file_name() != Some(std::ffi::OsStr::new("nimbus"))
        {
            continue;
        }
        let size = entry.header().size().unwrap_or(0);
        if !(4096..=MAX_UPDATE_BINARY).contains(&size) {
            return Err(format!("Update binary has an invalid size: {size} bytes."));
        }
        let output = staging.join("nimbus");
        let mut file = std::fs::File::create(&output)
            .map_err(|e| format!("Could not create installed binary: {e}"))?;
        std::io::copy(&mut entry, &mut file)
            .map_err(|e| format!("Could not extract installed binary: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("Could not flush installed binary: {e}"))?;
        let mut magic = [0u8; 4];
        std::fs::File::open(&output)
            .and_then(|mut file| file.read_exact(&mut magic))
            .map_err(|e| format!("Could not validate installed binary: {e}"))?;
        if magic != *b"\x7fELF" {
            return Err("Update binary is not a Linux executable.".into());
        }
        return Ok(output);
    }
    Err("Update archive does not contain a nimbus binary.".to_owned())
}

#[cfg(windows)]
fn extract_binary(archive: &Path, staging: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(staging)
        .map_err(|e| format!("Could not create staging directory: {e}"))?;
    let file =
        std::fs::File::open(archive).map_err(|e| format!("Could not open update archive: {e}"))?;
    let mut zip =
        zip::ZipArchive::new(file).map_err(|e| format!("Could not read update archive: {e}"))?;
    let mut entry = zip
        .by_name("nimbus.exe")
        .map_err(|e| format!("Update archive does not contain nimbus.exe: {e}"))?;
    let size = entry.size();
    if !(4096..=MAX_UPDATE_BINARY).contains(&size) {
        return Err(format!("Update binary has an invalid size: {size} bytes."));
    }
    let output = staging.join("nimbus.exe");
    let mut file = std::fs::File::create(&output)
        .map_err(|e| format!("Could not create installed binary: {e}"))?;
    std::io::copy(&mut entry, &mut file)
        .map_err(|e| format!("Could not extract installed binary: {e}"))?;
    file.sync_all()
        .map_err(|e| format!("Could not flush installed binary: {e}"))?;
    let mut magic = [0u8; 2];
    std::fs::File::open(&output)
        .and_then(|mut file| file.read_exact(&mut magic))
        .map_err(|e| format!("Could not validate installed binary: {e}"))?;
    if magic != *b"MZ" {
        return Err("Update binary is not a Windows executable.".into());
    }
    Ok(output)
}

fn install_dir() -> Result<PathBuf, String> {
    if let Some(base) = std::env::var_os("NIMBUS_HOME") {
        #[cfg(windows)]
        return Ok(PathBuf::from(base).join("nimbus.exe"));
        #[cfg(not(windows))]
        return Ok(PathBuf::from(base).join("Applications").join("nimbus"));
    }
    #[cfg(windows)]
    {
        return std::env::current_exe()
            .map_err(|e| format!("Could not locate the running Nimbus executable: {e}"));
    }
    #[cfg(not(windows))]
    {
        let dirs = directories::BaseDirs::new()
            .ok_or_else(|| "Could not locate the home directory.".to_owned())?;
        Ok(dirs.home_dir().join("Applications").join("nimbus"))
    }
}

#[cfg(not(windows))]
fn backup_stamp() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let days = i64::try_from(seconds / 86_400).unwrap_or(i64::MAX);
    let daytime = seconds % 86_400;
    let hour = daytime / 3_600;
    let minute = (daytime % 3_600) / 60;
    let second = daytime % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

#[cfg(not(windows))]
fn create_backup(target: &Path, parent: &Path) -> Result<Option<PathBuf>, String> {
    let metadata = match std::fs::metadata(target) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "Could not inspect existing Nimbus binary at {}: {error}",
                target.display()
            ));
        }
    };
    if !metadata.is_file() {
        return Err(format!(
            "Cannot back up {} because it is not a regular file.",
            target.display()
        ));
    }
    let mut source = std::fs::File::open(target).map_err(|e| {
        format!(
            "Could not open existing Nimbus binary at {} for backup: {e}",
            target.display()
        )
    })?;
    let base = format!("nimbus.bak-{}", backup_stamp());
    let mut chosen = None;
    for index in 0..1_000u32 {
        let name = if index == 0 {
            base.clone()
        } else {
            format!("{base}-{index:03}")
        };
        let path = parent.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => {
                chosen = Some((path, file));
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!(
                    "Could not create backup {}: {error}",
                    path.display()
                ));
            }
        }
    }
    let Some((path, mut file)) = chosen else {
        return Err(format!(
            "Could not choose an unused backup name for {} in {}.",
            target.display(),
            parent.display()
        ));
    };
    let backup_result = (|| -> Result<(), String> {
        std::io::copy(&mut source, &mut file)
            .map_err(|e| format!("Could not write backup {}: {e}", path.display()))?;
        file.sync_all()
            .map_err(|e| format!("Could not flush backup {}: {e}", path.display()))?;
        std::fs::set_permissions(&path, metadata.permissions()).map_err(|e| {
            format!(
                "Could not set permissions on backup {}: {e}",
                path.display()
            )
        })?;
        Ok(())
    })();
    if let Err(error) = backup_result {
        if let Err(remove_error) = std::fs::remove_file(&path) {
            tracing::warn!(
                "Could not remove incomplete backup {}: {remove_error}",
                path.display()
            );
        }
        return Err(error);
    }
    Ok(Some(path))
}

#[cfg(not(windows))]
fn prune_backups(parent: &Path, current: &Path) {
    let entries = match std::fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(
                "Could not read {} to prune old Nimbus backups: {error}",
                parent.display()
            );
            return;
        }
    };
    let mut backups: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                tracing::warn!(
                    "Could not inspect an entry in {} while pruning backups: {error}",
                    parent.display()
                );
                continue;
            }
        };
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !name.starts_with("nimbus.bak-") {
            continue;
        }
        match entry.file_type() {
            Ok(file_type) if file_type.is_file() => {
                backups.push((name.to_owned(), entry.path()));
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(
                    "Could not inspect backup {}: {error}",
                    entry.path().display()
                );
            }
        }
    }
    backups.sort_by(|left, right| right.0.cmp(&left.0));
    for (_, path) in backups.into_iter().skip(3) {
        if path == current {
            continue;
        }
        if let Err(error) = std::fs::remove_file(&path) {
            tracing::warn!(
                "Could not remove old Nimbus backup {}: {error}",
                path.display()
            );
        }
    }
}

#[cfg(not(windows))]
fn install_binary(source: &Path, target: &Path) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| format!("Install path {} has no parent directory.", target.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("Could not create Applications directory: {e}"))?;
    let temporary = parent.join(format!(".nimbus.new-{}", std::process::id()));
    let result = (|| {
        std::fs::copy(source, &temporary)
            .map_err(|e| format!("Could not stage new binary: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("Could not set executable permissions: {e}"))?;
        }
        if let Some(backup) = create_backup(target, parent)? {
            prune_backups(parent, &backup);
        }
        std::fs::rename(&temporary, target)
            .map_err(|e| format!("Could not replace {}: {e}", target.display()))?;
        Ok(())
    })();
    if result.is_err()
        && let Err(error) = std::fs::remove_file(&temporary)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(
            "Could not remove staged binary {}: {error}",
            temporary.display()
        );
    }
    result
}

#[cfg(windows)]
fn install_binary(source: &Path, target: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;

    let parent = target
        .parent()
        .ok_or_else(|| "Invalid install path.".to_owned())?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("Could not create install directory: {e}"))?;
    let pid = std::process::id();
    let staged = parent.join(format!(".nimbus.new-{pid}"));
    let previous = parent.join(format!(".nimbus.old-{pid}.exe"));
    let script = parent.join(format!(".nimbus-update-{pid}.cmd"));
    let _ = std::fs::remove_file(&staged);
    let _ = std::fs::remove_file(&previous);
    std::fs::copy(source, &staged).map_err(|e| format!("Could not stage new binary: {e}"))?;
    if let Ok(entries) = std::fs::read_dir(parent) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(".nimbus.old-") && entry.path() != previous {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    if std::fs::rename(target, &previous).is_ok() {
        return match std::fs::rename(&staged, target) {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = std::fs::rename(&previous, target);
                let _ = std::fs::remove_file(&staged);
                Err(format!("Could not replace {}: {error}", target.display()))
            }
        };
    }
    let content = format!(
        "@echo off\r\nsetlocal\r\n:wait\r\ntasklist /FI \"PID eq {pid}\" 2>nul | find \"{pid}\" >nul\r\nif not errorlevel 1 (\r\n  timeout /t 1 /nobreak >nul\r\n  goto wait\r\n)\r\nmove /Y \"{}\" \"{}\" >nul\r\nif errorlevel 1 (\r\n  del \"{}\" >nul 2>&1\r\n  del \"%~f0\" >nul 2>&1\r\n  exit /b 1\r\n)\r\nstart \"\" \"{}\"\r\ndel \"%~f0\" >nul 2>&1\r\n",
        staged.display(),
        target.display(),
        staged.display(),
        target.display()
    );
    std::fs::write(&script, content).map_err(|e| format!("Could not stage update script: {e}"))?;
    let result = std::process::Command::new("cmd")
        .arg("/C")
        .arg(&script)
        .creation_flags(0x08000000 | 0x00000008)
        .spawn();
    if result.is_err() {
        let _ = std::fs::remove_file(&staged);
        let _ = std::fs::remove_file(&script);
    }
    result
        .map(|_| ())
        .map_err(|e| format!("Could not start update helper: {e}"))
}

async fn remove_file_if_present(path: &Path, description: &str) {
    if let Err(error) = tokio::fs::remove_file(path).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("Could not remove {description} {}: {error}", path.display());
    }
}

async fn remove_dir_if_present(path: &Path, description: &str) {
    if let Err(error) = tokio::fs::remove_dir_all(path).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("Could not remove {description} {}: {error}", path.display());
    }
}

async fn cleanup_update_dirs(updates: &Path, keep: &Path) {
    let mut entries = match tokio::fs::read_dir(updates).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            tracing::warn!("Could not read update cache {}: {error}", updates.display());
            return;
        }
    };
    loop {
        match entries.next_entry().await {
            Ok(Some(entry)) => {
                let path = entry.path();
                if path == keep {
                    continue;
                }
                match entry.file_type().await {
                    Ok(file_type) if file_type.is_dir() => {
                        if let Err(error) = tokio::fs::remove_dir_all(&path).await {
                            tracing::warn!(
                                "Could not remove stale update directory {}: {error}",
                                path.display()
                            );
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        tracing::warn!(
                            "Could not inspect update cache entry {}: {error}",
                            path.display()
                        );
                    }
                }
            }
            Ok(None) => break,
            Err(error) => {
                tracing::warn!("Could not read update cache {}: {error}", updates.display());
                break;
            }
        }
    }
}

pub async fn install(release: &Release, cache: &Path) -> Result<PathBuf, String> {
    if !CAN_INSTALL {
        return Err("Updates can only be installed on Linux/Steam Deck and Windows.".into());
    }
    let updates = cache.join("updates");
    let directory = updates.join(format!("{}-{}", safe_tag(&release.tag), std::process::id()));
    let result: Result<PathBuf, String> = async {
        let client = reqwest::Client::builder()
            .user_agent(concat!("Nimbus/", env!("CARGO_PKG_VERSION")))
            .timeout(DOWNLOAD_TIMEOUT)
            .build()
            .map_err(|e| format!("Could not create update client: {e}"))?;
        tokio::fs::create_dir_all(&directory)
            .await
            .map_err(|e| format!("Could not create update directory: {e}"))?;
        let archive = directory.join(&release.asset_name);
        let pending = directory.join(format!(".{}.part", release.asset_name));
        let actual = match download(&client, &release.asset_url, &pending).await {
            Ok(hash) => hash,
            Err(e) => {
                remove_file_if_present(&pending, "partial update download").await;
                return Err(e);
            }
        };
        let checksums = match fetch_text(&client, &release.checksums_url).await {
            Ok(text) => text,
            Err(e) => {
                remove_file_if_present(&pending, "partial update download").await;
                return Err(e);
            }
        };
        let expected = expected_checksum(&checksums, &release.asset_name).ok_or_else(|| {
            format!(
                "{CHECKSUMS_NAME} has no checksum for {}.",
                release.asset_name
            )
        })?;
        if actual != expected {
            remove_file_if_present(&pending, "partial update download").await;
            return Err("Downloaded update failed SHA-256 verification.".into());
        }
        tokio::fs::rename(&pending, &archive)
            .await
            .map_err(|e| format!("Could not store verified update: {e}"))?;
        let staging = directory.join("staging");
        remove_dir_if_present(&staging, "previous update staging directory").await;
        let archive_for_extract = archive.clone();
        let staging_for_extract = staging.clone();
        let binary = tokio::task::spawn_blocking(move || {
            extract_binary(&archive_for_extract, &staging_for_extract)
        })
        .await
        .map_err(|e| format!("Update extraction stopped: {e}"))??;
        let target = install_dir()?;
        let target_for_install = target.clone();
        tokio::task::spawn_blocking(move || install_binary(&binary, &target_for_install))
            .await
            .map_err(|e| format!("Update install stopped: {e}"))??;
        Ok(target)
    }
    .await;
    remove_dir_if_present(&directory, "update directory").await;
    cleanup_update_dirs(&updates, &directory).await;
    result
}
