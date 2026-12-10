//! Self-update from GitHub Releases: find a newer release, download its
//! installer for this platform and run it. User data (config, integrations,
//! preferences, memory) lives outside the install location and is untouched.

use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

const LATEST: &str = "https://api.github.com/repos/thehayzes/zoram/releases/latest";
const DOWNLOAD_PREFIX: &str = "https://github.com/thehayzes/zoram/releases/download/";
// The repository was renamed; older releases may still report the previous address.
const LEGACY_DOWNLOAD_PREFIX: &str = "https://github.com/thehayzes/ATom/releases/download/";

fn trusted_download(url: &str) -> bool {
    url.starts_with(DOWNLOAD_PREFIX) || url.starts_with(LEGACY_DOWNLOAD_PREFIX)
}
const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub version: String,
    pub url: String,
    pub file_name: String,
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let core = text.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((parts.next()??, parts.next()??, parts.next().unwrap_or(Some(0))?))
}

/// The installer asset this platform can use, if the release has one.
fn asset_suffix() -> Option<&'static str> {
    if cfg!(windows) {
        Some("-windows-setup.exe")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("-linux-amd64.deb")
    } else if cfg!(target_os = "macos") {
        Some("-macos-universal.dmg")
    } else {
        None
    }
}

/// Picks the update from a GitHub release payload if it is newer than `current`.
fn pick(release: &Value, current: &str, suffix: &str) -> Option<Update> {
    let tag = release["tag_name"].as_str()?;
    if parse_version(tag)? <= parse_version(current)? {
        return None;
    }
    release["assets"].as_array()?.iter().find_map(|asset| {
        let name = asset["name"].as_str()?;
        let url = asset["browser_download_url"].as_str()?;
        (name.ends_with(suffix) && trusted_download(url)).then(|| Update {
            version: tag.trim_start_matches('v').to_owned(),
            url: url.to_owned(),
            file_name: name.to_owned(),
        })
    })
}

/// Returns the newest release if it is newer than the running version.
pub async fn check(client: &reqwest::Client) -> Result<Option<Update>, String> {
    let Some(suffix) = asset_suffix() else { return Ok(None) };
    let response = client
        .get(LATEST)
        .header("User-Agent", concat!("atom/", env!("CARGO_PKG_VERSION")))
        .header("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("could not check for updates: {e}"))?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Err("update check found no public release (the releases repository must be public)".into());
    }
    if !response.status().is_success() {
        return Err(format!("update check returned HTTP {}", response.status()));
    }
    let release: Value = response.json().await.map_err(|e| format!("bad update response: {e}"))?;
    Ok(pick(&release, current_version(), suffix))
}

/// What the front end should do once [`install`] succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed {
    /// The new version is installed; exit so it can start.
    Restart,
    /// The user has to finish the installation (the message says how).
    Manual(String),
}

/// Downloads and runs the installer.
pub async fn install(client: &reqwest::Client, update: &Update) -> Result<Installed, String> {
    if !trusted_download(&update.url) {
        return Err("refusing to download from an unexpected address".into());
    }
    let bytes = client
        .get(&update.url)
        .header("User-Agent", concat!("atom/", env!("CARGO_PKG_VERSION")))
        .timeout(INSTALL_TIMEOUT)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("download failed: {e}"))?
        .bytes()
        .await
        .map_err(|e| format!("download failed: {e}"))?;

    let dir = std::env::temp_dir().join(format!("atom-update-{}", update.version));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file: PathBuf = dir.join(&update.file_name);
    std::fs::write(&file, &bytes).map_err(|e| format!("could not save the installer: {e}"))?;
    run_installer(&file).await
}

pub fn can_update() -> bool {
    asset_suffix().is_some()
}

#[cfg(windows)]
async fn run_installer(file: &std::path::Path) -> Result<Installed, String> {
    // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP: the installer outlives ATom,
    // which exits right after so its files can be replaced. `/update=1` makes the
    // installer start the new version when it finishes.
    let mut cmd = std::process::Command::new(file);
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0000_0208);
    cmd.args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS", "/update=1"])
        .spawn()
        .map(|_| Installed::Restart)
        .map_err(|e| format!("could not start the installer: {e}"))
}

#[cfg(target_os = "linux")]
async fn run_installer(file: &std::path::Path) -> Result<Installed, String> {
    use std::os::unix::process::CommandExt;

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // pkexec shows the desktop's password prompt for the root-only package install.
    let output = tokio::time::timeout(
        INSTALL_TIMEOUT,
        tokio::process::Command::new("pkexec").arg("dpkg").arg("-i").arg(file).output(),
    )
    .await
    .map_err(|_| "the installation timed out".to_owned())?
    .map_err(|e| format!("could not run pkexec (is polkit installed?): {e}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "installation failed ({}). You can install {} manually.\n{}",
            output.status,
            file.display(),
            detail.trim()
        ));
    }
    // Start the new version a moment after this one exits.
    std::process::Command::new("sh")
        .arg("-c")
        .arg("sleep 2; exec \"$0\"")
        .arg(exe)
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| Installed::Restart)
        .map_err(|e| format!("installed, but could not restart: {e}"))
}

#[cfg(target_os = "macos")]
async fn run_installer(file: &std::path::Path) -> Result<Installed, String> {
    let status = tokio::process::Command::new("open")
        .arg(file)
        .status()
        .await
        .map_err(|e| format!("could not open the disk image: {e}"))?;
    if !status.success() {
        return Err(format!("could not open {}", file.display()));
    }
    Ok(Installed::Manual("Drag Zoram to Applications in the window that opened, then quit and reopen Zoram.".into()))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
async fn run_installer(_file: &std::path::Path) -> Result<Installed, String> {
    Err("updates are not supported on this platform".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn release(tag: &str) -> Value {
        let base = format!("{DOWNLOAD_PREFIX}{tag}");
        json!({
            "tag_name": tag,
            "assets": [
                { "name": "ATom-1-linux-amd64.deb", "browser_download_url": format!("{base}/ATom-1-linux-amd64.deb") },
                { "name": "ATom-1-windows-setup.exe", "browser_download_url": format!("{base}/ATom-1-windows-setup.exe") }
            ]
        })
    }

    #[test]
    fn compares_versions() {
        assert!(parse_version("v0.10.0") > parse_version("0.9.9"));
        assert_eq!(parse_version("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_version("v1.2.3-beta.1"), Some((1, 2, 3)));
        assert_eq!(parse_version("nightly"), None);
    }

    #[test]
    fn offers_only_newer_releases_with_a_matching_installer() {
        let update = pick(&release("v0.4.0"), "0.3.0", "-windows-setup.exe").unwrap();
        assert_eq!(update.version, "0.4.0");
        assert!(update.url.ends_with("ATom-1-windows-setup.exe"));
        assert!(pick(&release("v0.3.0"), "0.3.0", "-windows-setup.exe").is_none());
        assert!(pick(&release("v0.2.0"), "0.3.0", "-linux-amd64.deb").is_none());
        assert!(pick(&release("v0.4.0"), "0.3.0", "-macos.dmg").is_none());
    }

    #[test]
    fn accepts_downloads_from_the_renamed_repository() {
        let mut r = release("v0.4.0");
        r["assets"][0]["browser_download_url"] = json!(format!("{LEGACY_DOWNLOAD_PREFIX}v0.4.0/ATom-1-linux-amd64.deb"));
        assert!(pick(&r, "0.3.0", "-linux-amd64.deb").is_some());
    }

    #[test]
    fn ignores_assets_from_other_addresses() {
        let mut r = release("v0.4.0");
        r["assets"][0]["browser_download_url"] = json!("https://evil.example/ATom-1-linux-amd64.deb");
        assert!(pick(&r, "0.3.0", "-linux-amd64.deb").is_none());
    }
}
