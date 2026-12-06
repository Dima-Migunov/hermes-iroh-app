#[cfg(desktop)]
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;
#[cfg(desktop)]
use tauri_plugin_updater::UpdaterExt;

use crate::events::EventSink;

#[cfg(mobile)]
pub const UPDATE_MANIFEST_URL: &str =
    "https://github.com/Dima-Migunov/hermes-iroh-app/releases/latest/download/latest.json";
pub const RELEASE_PAGE_URL: &str =
    "https://github.com/Dima-Migunov/hermes-iroh-app/releases/latest";

const STARTUP_CHECK_DELAY: Duration = Duration::from_secs(5);
const CHECK_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdaterPhase {
    Idle,
    Available,
    Downloading,
    Ready,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdaterState {
    pub phase: UpdaterPhase,
    pub current_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub release_url: String,
}

impl UpdaterState {
    fn idle(current_version: &str) -> Self {
        Self {
            phase: UpdaterPhase::Idle,
            current_version: current_version.to_owned(),
            version: None,
            progress: None,
            error: None,
            release_url: RELEASE_PAGE_URL.to_owned(),
        }
    }

    fn available(current_version: &str, version: &str) -> Self {
        Self {
            phase: UpdaterPhase::Available,
            current_version: current_version.to_owned(),
            version: Some(version.to_owned()),
            progress: None,
            error: None,
            release_url: RELEASE_PAGE_URL.to_owned(),
        }
    }

    #[cfg(desktop)]
    fn downloading(current_version: &str, version: &str, progress: Option<u8>) -> Self {
        Self {
            phase: UpdaterPhase::Downloading,
            current_version: current_version.to_owned(),
            version: Some(version.to_owned()),
            progress,
            error: None,
            release_url: RELEASE_PAGE_URL.to_owned(),
        }
    }

    #[cfg(desktop)]
    fn ready(current_version: &str, version: &str) -> Self {
        Self {
            phase: UpdaterPhase::Ready,
            current_version: current_version.to_owned(),
            version: Some(version.to_owned()),
            progress: Some(100),
            error: None,
            release_url: RELEASE_PAGE_URL.to_owned(),
        }
    }

    fn failed(current_version: &str, version: Option<&str>, error: &str) -> Self {
        Self {
            phase: UpdaterPhase::Failed,
            current_version: current_version.to_owned(),
            version: version.map(str::to_owned),
            progress: None,
            error: Some(error.to_owned()),
            release_url: RELEASE_PAGE_URL.to_owned(),
        }
    }
}

pub struct UpdaterController {
    app: AppHandle,
    events: Arc<dyn EventSink>,
    current_version: String,
    state: RwLock<UpdaterState>,
    check_lock: tokio::sync::Mutex<()>,
    #[cfg(desktop)]
    pending: tokio::sync::Mutex<Option<tauri_plugin_updater::Update>>,
}

impl UpdaterController {
    pub fn new(app: AppHandle, events: Arc<dyn EventSink>, current_version: String) -> Self {
        Self {
            app,
            events,
            state: RwLock::new(UpdaterState::idle(&current_version)),
            current_version,
            check_lock: tokio::sync::Mutex::new(()),
            #[cfg(desktop)]
            pending: tokio::sync::Mutex::new(None),
        }
    }

    pub fn state(&self) -> UpdaterState {
        self.state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn publish(&self, state: UpdaterState) -> UpdaterState {
        {
            let mut current = self
                .state
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *current = state.clone();
        }
        self.events.updater_state(state.clone());
        state
    }

    /// Checks for a newer version. A check never surfaces a notice unless one is available,
    /// and a failed check leaves the last good state in place so the app keeps working.
    pub async fn check(&self) -> UpdaterState {
        let _guard = self.check_lock.lock().await;
        let current = self.state();
        if matches!(
            current.phase,
            UpdaterPhase::Available | UpdaterPhase::Downloading | UpdaterPhase::Ready
        ) {
            return current;
        }

        #[cfg(desktop)]
        {
            let Ok(updater) = self.app.updater() else {
                return current;
            };
            match updater.check().await {
                Ok(Some(update)) => {
                    let version = update.version.clone();
                    *self.pending.lock().await = Some(update);
                    self.publish(UpdaterState::available(&self.current_version, &version))
                }
                Ok(None) => self.publish(UpdaterState::idle(&self.current_version)),
                Err(error) => {
                    eprintln!("Update check failed: {error}");
                    current
                }
            }
        }

        #[cfg(mobile)]
        {
            match fetch_android_version().await {
                Ok(Some(version)) if is_newer(&self.current_version, &version) => {
                    self.publish(UpdaterState::available(&self.current_version, &version))
                }
                Ok(_) => self.publish(UpdaterState::idle(&self.current_version)),
                Err(error) => {
                    eprintln!("Update check failed: {error}");
                    current
                }
            }
        }
    }

    /// Downloads and installs the pending update. Failures are reported through the state so
    /// the notice can show them in place without interrupting the session.
    pub async fn install(self: &Arc<Self>) -> UpdaterState {
        #[cfg(desktop)]
        {
            let update = self.pending.lock().await.take();
            let Some(update) = update else {
                return self.state();
            };
            let version = update.version.clone();
            // The renderer gates the restart, so the Windows installer must not restart on its own.
            let update = update.restart_after_install(false);
            self.publish(UpdaterState::downloading(
                &self.current_version,
                &version,
                Some(0),
            ));

            let last_progress = Arc::new(AtomicU8::new(0));
            let controller = Arc::clone(self);
            let progress_version = version.clone();
            let on_chunk = move |downloaded: usize, total: Option<u64>| {
                let Some(total) = total.filter(|total| *total > 0) else {
                    return;
                };
                let percent = ((downloaded as u64).saturating_mul(100) / total).min(100) as u8;
                if last_progress.swap(percent, Ordering::Relaxed) != percent {
                    controller.publish(UpdaterState::downloading(
                        &controller.current_version,
                        &progress_version,
                        Some(percent),
                    ));
                }
            };

            match update.download_and_install(on_chunk, || {}).await {
                Ok(()) => self.publish(UpdaterState::ready(&self.current_version, &version)),
                Err(error) => {
                    let message = format!("The update could not be installed. ({error})");
                    eprintln!("{message}");
                    self.publish(UpdaterState::failed(
                        &self.current_version,
                        Some(&version),
                        &message,
                    ))
                }
            }
        }

        #[cfg(mobile)]
        {
            let message = "Installing updates inside the app is not supported on Android.";
            self.publish(UpdaterState::failed(
                &self.current_version,
                self.state().version.as_deref(),
                message,
            ))
        }
    }

    /// Restarts into the installed version. The caller must confirm with the user first.
    pub fn restart(&self) -> Result<(), String> {
        #[cfg(desktop)]
        {
            if self.state().phase != UpdaterPhase::Ready {
                return Err("No installed update is waiting for a restart.".to_owned());
            }
            self.app.request_restart();
            Ok(())
        }
        #[cfg(mobile)]
        {
            Err("Restarting into an update is not supported on Android.".to_owned())
        }
    }

    /// Opens the release page for Android's manual APK flow.
    pub fn open_release_page(&self) -> Result<(), String> {
        self.app
            .opener()
            .open_url(RELEASE_PAGE_URL, None::<String>)
            .map_err(|error| error.to_string())
    }

    /// Runs the delayed startup check and then repeats every 12 hours while the app runs.
    pub fn spawn_scheduler(self: Arc<Self>) {
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(STARTUP_CHECK_DELAY).await;
            loop {
                self.check().await;
                tokio::time::sleep(CHECK_INTERVAL).await;
            }
        });
    }
}

#[cfg(any(mobile, test))]
fn is_newer(current: &str, candidate: &str) -> bool {
    match (
        semver::Version::parse(current),
        semver::Version::parse(candidate),
    ) {
        (Ok(current), Ok(candidate)) => candidate > current,
        _ => false,
    }
}

#[cfg(any(mobile, test))]
fn bundled_root_store() -> rustls::RootCertStore {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    roots
}

/// Android's system verifier requires a Kotlin component and JNI initialization. The update
/// check uses bundled Mozilla roots instead so it never depends on that setup.
#[cfg(any(mobile, test))]
fn update_tls_config() -> Result<rustls::ClientConfig, String> {
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|error| error.to_string())?
    .with_root_certificates(bundled_root_store())
    .with_no_client_auth();
    Ok(config)
}

#[cfg(mobile)]
#[derive(Debug, serde::Deserialize)]
struct UpdateManifest {
    version: String,
}

#[cfg(mobile)]
async fn fetch_android_version() -> Result<Option<String>, String> {
    let client = reqwest::Client::builder()
        .use_preconfigured_tls(update_tls_config()?)
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|error| error.to_string())?;
    let response = client
        .get(UPDATE_MANIFEST_URL)
        .send()
        .await
        .map_err(|error| error.to_string())?;

    if !response.status().is_success() {
        return Err(format!("the manifest returned HTTP {}", response.status()));
    }

    let manifest = response
        .json::<UpdateManifest>()
        .await
        .map_err(|error| error.to_string())?;
    Ok(Some(manifest.version))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compares_semantic_versions() {
        assert!(is_newer("0.14.0", "0.15.0"));
        assert!(is_newer("0.14.0", "0.14.1"));
        assert!(!is_newer("0.14.0", "0.14.0"));
        assert!(!is_newer("0.15.0", "0.14.0"));
        assert!(!is_newer("0.14.0", "not-a-version"));
        assert!(!is_newer("not-a-version", "0.15.0"));
    }

    #[test]
    fn android_update_tls_config_uses_bundled_roots() {
        assert!(!bundled_root_store().is_empty());
        assert!(update_tls_config().is_ok());
    }

    #[test]
    fn serializes_the_notice_state_with_renderer_field_names() {
        assert_eq!(
            serde_json::to_value(UpdaterState::available("0.14.0", "0.15.0")).expect("state"),
            json!({
                "phase": "available",
                "currentVersion": "0.14.0",
                "version": "0.15.0",
                "releaseUrl": RELEASE_PAGE_URL
            })
        );
        assert_eq!(
            serde_json::to_value(UpdaterState::downloading("0.14.0", "0.15.0", Some(42)))
                .expect("state"),
            json!({
                "phase": "downloading",
                "currentVersion": "0.14.0",
                "version": "0.15.0",
                "progress": 42,
                "releaseUrl": RELEASE_PAGE_URL
            })
        );
        assert_eq!(
            serde_json::to_value(UpdaterState::failed("0.14.0", Some("0.15.0"), "broken"))
                .expect("state"),
            json!({
                "phase": "failed",
                "currentVersion": "0.14.0",
                "version": "0.15.0",
                "error": "broken",
                "releaseUrl": RELEASE_PAGE_URL
            })
        );
    }

    #[test]
    fn uses_a_delayed_startup_check_and_twelve_hour_interval() {
        assert!(STARTUP_CHECK_DELAY < CHECK_INTERVAL);
        assert_eq!(CHECK_INTERVAL, Duration::from_secs(43_200));
    }
}
