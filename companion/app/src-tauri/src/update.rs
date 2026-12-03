//! Updates. Each `app-v*` tag publishes a GitHub release whose latest.json
//! names its version (docs/desktop-app.md). On Windows the app installs a
//! newer one itself with Tauri's updater, which checks the installer's
//! signature and starts the app again; on Linux the package manager installs
//! it from CupStream's repository, and the app only says that it exists.

use serde::Serialize;
use std::time::Duration;
use tauri::AppHandle;

/// The latest release's manifest. The updater (Windows) has the same URL in
/// tauri.conf.json.
#[cfg(not(windows))]
const MANIFEST: &str = "https://github.com/RAdu2005/cupstream/releases/latest/download/latest.json";

/// How often the app looks for a new release, after once at startup.
pub const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// A newer release than the one running.
#[derive(Clone)]
pub struct Found {
    pub version: String,
    #[cfg(windows)]
    update: tauri_plugin_updater::Update,
}

/// A newer release, as the window shows it.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateView {
    pub version: String,
    /// The app installs it itself (Windows); on Linux the system's updates
    /// do.
    pub installable: bool,
    pub installing: bool,
}

impl Found {
    pub fn view(&self) -> UpdateView {
        UpdateView {
            version: self.version.clone(),
            installable: cfg!(windows),
            installing: false,
        }
    }
}

#[cfg(windows)]
pub async fn check(app: &AppHandle) -> anyhow::Result<Option<Found>> {
    use tauri_plugin_updater::UpdaterExt;
    Ok(app.updater()?.check().await?.map(|update| Found {
        version: update.version.clone(),
        update,
    }))
}

#[cfg(not(windows))]
pub async fn check(app: &AppHandle) -> anyhow::Result<Option<Found>> {
    #[derive(serde::Deserialize)]
    struct Manifest {
        version: String,
    }
    let manifest: Manifest = cupstream_client::http_client()?
        .get(MANIFEST)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(newer(&manifest.version, &app.package_info().version)?.map(|version| Found { version }))
}

/// The latest release's version, when it is newer than the running one.
#[cfg(not(windows))]
fn newer(latest: &str, running: &semver::Version) -> anyhow::Result<Option<String>> {
    let latest = semver::Version::parse(latest.trim_start_matches('v'))?;
    Ok((latest > *running).then(|| latest.to_string()))
}

/// Downloads and runs the installer, which replaces the app and starts it
/// again: on success this ends the process and does not return.
#[cfg(windows)]
pub async fn install(found: Found) -> anyhow::Result<()> {
    found.update.download_and_install(|_, _| {}, || {}).await?;
    Ok(())
}

#[cfg(not(windows))]
pub async fn install(_: Found) -> anyhow::Result<()> {
    anyhow::bail!("install it with your system's updates")
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::newer;

    #[test]
    fn only_a_newer_release_is_an_update() {
        let running = semver::Version::new(0, 2, 0);
        assert_eq!(newer("0.3.0", &running).unwrap().as_deref(), Some("0.3.0"));
        assert_eq!(
            newer("v0.10.0", &running).unwrap().as_deref(),
            Some("0.10.0")
        );
        assert_eq!(newer("0.2.0", &running).unwrap(), None);
        assert_eq!(newer("0.1.9", &running).unwrap(), None);
        assert!(newer("latest", &running).is_err());
    }
}
