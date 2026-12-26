use std::sync::atomic::AtomicBool;
use std::sync::{Arc, RwLock};

use tauri::AppHandle;

use crate::downloads::DownloadManager;
use crate::events::EventSink;
use crate::iroh::client::IrohClient;
use crate::iroh::supervisor::ConnectionSupervisor;
use crate::managed_files::UploadRegistry;
use crate::prompt::PromptCoordinator;
use crate::protocol::ClientConfig;
use crate::sessions::SessionStore;
use crate::storage::config::ConfigStore;
use crate::storage::instance_lock::InstanceLock;
use crate::updater::UpdaterController;

pub struct AppState {
    pub node_id: String,
    pub config_store: Arc<RwLock<ConfigStore>>,
    pub client: Arc<IrohClient>,
    pub supervisor: Arc<ConnectionSupervisor>,
    pub sessions: SessionStore,
    pub coordinator: Arc<PromptCoordinator>,
    pub downloads: Arc<DownloadManager>,
    pub uploads: Arc<UploadRegistry>,
    pub events: Arc<dyn EventSink>,
    pub updater: Arc<UpdaterController>,
    pub notices: Vec<String>,
    pub app: AppHandle,
    pub shutdown_started: AtomicBool,
    pub lifecycle: Arc<tokio::sync::Mutex<()>>,
    pub _instance_lock: InstanceLock,
}

impl AppState {
    pub fn config(&self) -> ClientConfig {
        self.config_store
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_cached()
    }

    pub fn has_server_target(&self) -> bool {
        let config = self.config();
        config.server_ticket.is_some() || config.server_node_id.is_some()
    }

    /// Borrows the configuration store for a write, recovering a poisoned lock so a panic
    /// elsewhere cannot make the settings unusable for the rest of the session.
    pub fn write_config_store(&self) -> std::sync::RwLockWriteGuard<'_, ConfigStore> {
        self.config_store
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
