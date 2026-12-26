pub mod attachments;
pub mod blob_upload;
pub mod commands;
pub mod downloads;
pub mod errors;
pub mod events;
pub mod iroh;
pub mod line_decoder;
pub mod managed_files;
pub mod metadata;
pub mod prompt;
pub mod protocol;
pub mod sessions;
pub mod state;
pub mod storage;
pub mod targets;
pub mod updater;

#[cfg(test)]
mod test_support;

#[cfg(desktop)]
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};

#[cfg(desktop)]
use tauri::webview::PageLoadEvent;
use tauri::webview::{NewWindowResponse, WebviewWindowBuilder};
use tauri::{AppHandle, Manager, RunEvent, WebviewUrl};
#[cfg(desktop)]
use tauri_plugin_dialog::DialogExt;

use crate::downloads::{DownloadManager, DownloadStatus, IrohBlobFetcher};
use crate::errors::AppError;
use crate::events::{EventSink, TauriEventSink};
use crate::iroh::client::{ConfigProvider, IrohClient, StatusCallback};
use crate::iroh::retry::RetryPolicy;
use crate::iroh::supervisor::ConnectionSupervisor;
use crate::managed_files::UploadRegistry;
use crate::prompt::PromptCoordinator;
use crate::protocol::AppNotice;
#[cfg(desktop)]
use crate::protocol::ConnectionState;
use crate::protocol::ConnectionStatus;
use crate::sessions::{SessionStore, SessionStoreOptions};
use crate::state::AppState;
use crate::storage::config::ConfigStore;
#[cfg(desktop)]
use crate::storage::data_dir::data_dir;
#[cfg(mobile)]
use crate::storage::data_dir::resolve_android_data_dir;
use crate::storage::data_dir::{
    blob_store_dir, blob_uploads_dir, config_path, downloads_dir, downloads_state_path, history_dir,
};
use crate::storage::history::HistoryStore;
use crate::storage::keys::{load_identity, ClientIdentity};
use crate::targets::validate_server_target;
use crate::updater::UpdaterController;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init());
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    let app = builder
        .invoke_handler(tauri::generate_handler![
            commands::identity_get,
            commands::config_get,
            commands::config_save,
            commands::connection_status,
            commands::connection_connect,
            commands::connection_disconnect,
            commands::sessions_list,
            commands::sessions_create,
            commands::sessions_activate,
            commands::sessions_get,
            commands::sessions_get_active,
            commands::prompt_history,
            commands::sessions_rename,
            commands::sessions_delete,
            commands::prompt_send,
            commands::prompt_cancel,
            commands::prompt_respond,
            commands::clipboard_write,
            commands::attachment_supported,
            commands::commands_catalog,
            commands::models_catalog,
            commands::model_select,
            commands::attachment_read,
            commands::files_list,
            commands::files_create_directory,
            commands::files_delete,
            commands::files_download,
            commands::files_upload_begin,
            commands::files_upload_chunk,
            commands::files_upload_finish,
            commands::files_upload_cancel,
            commands::downloads_list,
            commands::download_start,
            commands::download_pause,
            commands::download_resume,
            commands::download_cancel,
            commands::download_delete,
            commands::download_open,
            commands::download_save_as,
            commands::download_preview,
            commands::clipboard_read_image,
            commands::notices_get,
            commands::updater_check,
            commands::updater_install,
            commands::updater_restart,
            commands::updater_open_release_page,
        ])
        .setup(|app| {
            if let Err(error) = setup_app(app) {
                handle_startup_failure(app, &error);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building the application");

    app.run(handle_run_event);
}

fn setup_app(app: &mut tauri::App) -> Result<(), AppError> {
    #[cfg(desktop)]
    let directory = data_dir()?;
    #[cfg(mobile)]
    let directory = resolve_android_data_dir(app.path().app_data_dir().map_err(|error| {
        AppError::configuration(format!(
            "The Android application data directory could not be resolved. ({error})"
        ))
    })?);
    let mut notices = Vec::new();
    let instance_lock = crate::storage::instance_lock::acquire(&directory)?;
    if let Err(error) = crate::storage::atomic_file::prepare_private_dir(&directory) {
        notices.push(format!(
            "The application data directory {} could not be made private. ({error})",
            directory.display()
        ));
    }
    crate::blob_upload::cleanup_stale_uploads(&blob_uploads_dir(&directory));
    let identity = load_identity_for_startup(&directory, &mut notices)?;

    let mut config_store = ConfigStore::with_validator(
        config_path(&directory),
        Some(Arc::new(validate_server_target)),
    );
    let config_result = config_store.load();
    if let Some(warning) = config_result.warning.clone() {
        notices.push(warning);
    }
    let has_target = config_result.config.server_ticket.is_some()
        || config_result.config.server_node_id.is_some();

    let events: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let updater = Arc::new(UpdaterController::new(
        app.handle().clone(),
        Arc::clone(&events),
        app.package_info().version.to_string(),
    ));

    let sessions = SessionStore::new(
        HistoryStore::new(history_dir(&directory)),
        SessionStoreOptions::default(),
    );
    {
        let history_events = Arc::clone(&events);
        tauri::async_runtime::block_on(
            sessions.set_change_listener(Arc::new(move || history_events.history_changed())),
        );
    }
    {
        let notice_events = Arc::clone(&events);
        tauri::async_runtime::block_on(sessions.set_notice_listener(Arc::new(move |message| {
            notice_events.notice(AppNotice::warning(message));
        })));
    }
    match tauri::async_runtime::block_on(sessions.initialize()) {
        Ok(()) => {}
        Err(error) => {
            #[cfg(desktop)]
            {
                return Err(AppError::internal(format!(
                    "Chat history could not be initialized. ({})",
                    error.message
                )));
            }
            #[cfg(mobile)]
            {
                notices.push(format!(
                    "Chat history could not be initialized. The interface stays open, but sessions and messages may be unavailable for this session. ({})",
                    error.message
                ));
            }
        }
    }
    notices.extend(tauri::async_runtime::block_on(sessions.get_warnings()));

    let config_store = Arc::new(RwLock::new(config_store));
    let get_config: ConfigProvider = {
        let store = Arc::clone(&config_store);
        Arc::new(move || {
            store
                .read()
                .expect("the configuration lock is not poisoned")
                .get_cached()
        })
    };

    let on_status: StatusCallback = {
        let events = Arc::clone(&events);
        #[cfg(desktop)]
        let app_handle = app.handle().clone();
        #[cfg(desktop)]
        let app_version = app.package_info().version.to_string();
        Arc::new(move |status: ConnectionStatus| {
            #[cfg(desktop)]
            {
                let label = match status.state {
                    ConnectionState::Disconnected => "Disconnected",
                    ConnectionState::Connecting => "Connecting…",
                    ConnectionState::Connected => "Connected",
                    ConnectionState::Error => "Error",
                };
                if let Some(window) = app_handle.get_webview_window("main") {
                    let _ = window.set_title(&format!("Hermes Iroh: {app_version} - {label}"));
                }
            }
            events.connection_status(status);
        })
    };

    let uploads = Arc::new(UploadRegistry::new());
    let client = Arc::new(
        IrohClient::new(
            identity.secret_key.clone(),
            Arc::clone(&get_config),
            Some(on_status),
            None,
        )
        .with_blob_upload_dir(blob_uploads_dir(&directory))
        .with_connection_reset_hook({
            let uploads = Arc::clone(&uploads);
            Arc::new(move || uploads.clear())
        }),
    );
    let supervisor = Arc::new(ConnectionSupervisor::new(
        Arc::clone(&client),
        get_config,
        RetryPolicy::production(),
    ));
    let downloads = Arc::new(DownloadManager::load(
        downloads_dir(&directory),
        downloads_state_path(&directory),
        Arc::new(IrohBlobFetcher::new(
            Arc::clone(&client),
            blob_store_dir(&directory),
        )),
        {
            let events = Arc::clone(&events);
            Arc::new(move |state| {
                if state.status == DownloadStatus::Complete {
                    events.notice(
                        AppNotice::info(format!("Downloaded {}", state.name))
                            .with_auto_dismiss(7_000),
                    );
                }
                events.download_state(state)
            })
        },
        Arc::new(|path| {
            fs4::available_space(path)
                .map_err(|_| AppError::internal("Free disk space could not be checked."))
        }),
    ));
    let transport: crate::prompt::PromptTransportRef = client.clone();
    let coordinator = Arc::new(
        PromptCoordinator::new(transport, sessions.clone(), Arc::clone(&events), None)
            .with_downloads(Arc::clone(&downloads)),
    );

    let state = AppState {
        node_id: identity.node_id,
        config_store,
        client: Arc::clone(&client),
        supervisor: Arc::clone(&supervisor),
        sessions,
        coordinator,
        downloads,
        uploads,
        events: Arc::clone(&events),
        updater: Arc::clone(&updater),
        notices,
        app: app.handle().clone(),
        shutdown_started: std::sync::atomic::AtomicBool::new(false),
        lifecycle: Arc::new(tokio::sync::Mutex::new(())),
        _instance_lock: instance_lock,
    };
    app.manage(state);
    updater.spawn_scheduler();

    create_main_window(app)?;
    #[cfg(desktop)]
    configure_menu(app)?;

    events.connection_status(ConnectionStatus::disconnected());

    if has_target {
        tauri::async_runtime::spawn(async move {
            supervisor.connect().await;
        });
    }

    Ok(())
}

fn load_identity_for_startup(
    directory: &std::path::Path,
    _notices: &mut Vec<String>,
) -> Result<ClientIdentity, AppError> {
    let error = match load_identity(directory) {
        Ok(identity) => return Ok(identity),
        Err(error) => error,
    };

    #[cfg(desktop)]
    {
        Err(error)
    }
    #[cfg(mobile)]
    {
        _notices.push(format!(
            "The client identity could not be loaded, so this session uses a temporary identity. client.key was left unchanged, and the NodeId will change after a restart. Restore the key from backup, or deliberately remove it to generate a new identity. ({})",
            error.message
        ));
        Ok(ClientIdentity::ephemeral())
    }
}

#[cfg(desktop)]
const DESKTOP_INITIAL_WIDTH: f64 = 1180.0;
#[cfg(desktop)]
const DESKTOP_INITIAL_HEIGHT: f64 = 780.0;
#[cfg(desktop)]
const DESKTOP_MIN_WIDTH: f64 = 360.0;
#[cfg(desktop)]
const DESKTOP_MIN_HEIGHT: f64 = 600.0;

#[cfg(desktop)]
fn window_background_color(theme: Option<tauri::Theme>) -> tauri::window::Color {
    match theme {
        Some(tauri::Theme::Light) => tauri::window::Color(0xf7, 0xf8, 0xfa, 0xff),
        _ => tauri::window::Color(0x10, 0x14, 0x18, 0xff),
    }
}

#[cfg(desktop)]
fn create_main_window(app: &tauri::App) -> Result<(), AppError> {
    let version = app.package_info().version.to_string();
    let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title(format!("Hermes Iroh: {version} - Disconnected"))
        .inner_size(DESKTOP_INITIAL_WIDTH, DESKTOP_INITIAL_HEIGHT)
        .min_inner_size(DESKTOP_MIN_WIDTH, DESKTOP_MIN_HEIGHT)
        .disable_drag_drop_handler()
        .visible(false)
        .theme(None)
        .background_color(window_background_color(None))
        .on_navigation(navigation_allowed)
        .on_new_window(|_url, _features| NewWindowResponse::Deny)
        .on_page_load(|window, payload| {
            if payload.event() == PageLoadEvent::Finished {
                let _ = window.show();
            }
        })
        .build()
        .map_err(|error| {
            AppError::internal(format!("The main window could not be created. ({error})"))
        })?;

    let _ = window.set_background_color(Some(window_background_color(window.theme().ok())));
    Ok(())
}

#[cfg(mobile)]
fn create_main_window(app: &tauri::App) -> Result<(), AppError> {
    WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .disable_drag_drop_handler()
        .on_navigation(navigation_allowed)
        .on_new_window(|_url, _features| NewWindowResponse::Deny)
        .build()
        .map(|_| ())
        .map_err(|error| {
            AppError::internal(format!("The main window could not be created. ({error})"))
        })
}

fn navigation_allowed(url: &tauri::Url) -> bool {
    match url.scheme() {
        "tauri" => true,
        "http" | "https" => {
            let host = url.host_str().unwrap_or_default();
            if host == "tauri.localhost" {
                return true;
            }
            cfg!(debug_assertions) && host == "localhost" && url.port() == Some(1420)
        }
        _ => false,
    }
}

#[cfg(all(desktop, target_os = "macos"))]
fn configure_menu(app: &tauri::App) -> Result<(), AppError> {
    use tauri::menu::{MenuBuilder, PredefinedMenuItem, SubmenuBuilder};

    let app_menu = SubmenuBuilder::new(app, "Hermes Iroh App")
        .item(
            &PredefinedMenuItem::about(app, None, None)
                .map_err(|error| AppError::internal(error.to_string()))?,
        )
        .separator()
        .item(
            &PredefinedMenuItem::quit(app, None)
                .map_err(|error| AppError::internal(error.to_string()))?,
        )
        .build()
        .map_err(|error| AppError::internal(error.to_string()))?;

    let edit_menu = SubmenuBuilder::new(app, "Edit")
        .items(&[
            &PredefinedMenuItem::undo(app, None)
                .map_err(|error| AppError::internal(error.to_string()))?,
            &PredefinedMenuItem::redo(app, None)
                .map_err(|error| AppError::internal(error.to_string()))?,
            &PredefinedMenuItem::separator(app)
                .map_err(|error| AppError::internal(error.to_string()))?,
            &PredefinedMenuItem::cut(app, None)
                .map_err(|error| AppError::internal(error.to_string()))?,
            &PredefinedMenuItem::copy(app, None)
                .map_err(|error| AppError::internal(error.to_string()))?,
            &PredefinedMenuItem::paste(app, None)
                .map_err(|error| AppError::internal(error.to_string()))?,
            &PredefinedMenuItem::select_all(app, None)
                .map_err(|error| AppError::internal(error.to_string()))?,
        ])
        .build()
        .map_err(|error| AppError::internal(error.to_string()))?;

    let menu = MenuBuilder::new(app)
        .items(&[&app_menu, &edit_menu])
        .build()
        .map_err(|error| AppError::internal(error.to_string()))?;

    app.set_menu(menu)
        .map_err(|error| AppError::internal(error.to_string()))?;
    Ok(())
}

#[cfg(all(desktop, not(target_os = "macos")))]
fn configure_menu(_app: &tauri::App) -> Result<(), AppError> {
    Ok(())
}

#[cfg(desktop)]
fn handle_startup_failure(app: &mut tauri::App, error: &AppError) {
    show_fatal(app.handle(), "Startup failed", &error.message);
}

#[cfg(mobile)]
fn handle_startup_failure(_app: &mut tauri::App, error: &AppError) {
    eprintln!("Startup failed: {}", error.message);
}

#[cfg(desktop)]
fn show_fatal(app: &AppHandle, title: &str, message: &str) -> ! {
    app.dialog().message(message).title(title).blocking_show();
    std::process::exit(1);
}

#[cfg(desktop)]
fn handle_run_event(app_handle: &AppHandle, event: RunEvent) {
    if let RunEvent::ExitRequested { api, .. } = event {
        let (coordinator, supervisor) = {
            let Some(state) = app_handle.try_state::<AppState>() else {
                return;
            };
            if state.shutdown_started.swap(true, Ordering::SeqCst) {
                return;
            }
            state.uploads.clear();
            (
                Arc::clone(&state.coordinator),
                Arc::clone(&state.supervisor),
            )
        };

        api.prevent_exit();
        let handle = app_handle.clone();
        tauri::async_runtime::spawn(async move {
            let _ = coordinator.shutdown().await;
            supervisor.close().await;
            handle.exit(0);
        });
    }
}

#[cfg(mobile)]
fn handle_run_event(app_handle: &AppHandle, event: RunEvent) {
    enum Lifecycle {
        Suspend,
        Resume,
    }

    let lifecycle = match event {
        RunEvent::WindowEvent {
            event: tauri::WindowEvent::Suspended,
            ..
        } => Lifecycle::Suspend,
        RunEvent::WindowEvent {
            event: tauri::WindowEvent::Resumed,
            ..
        } => Lifecycle::Resume,
        _ => return,
    };

    let Some(state) = app_handle.try_state::<AppState>() else {
        return;
    };
    if matches!(lifecycle, Lifecycle::Suspend) {
        state.uploads.clear();
    }
    let coordinator = Arc::clone(&state.coordinator);
    let supervisor = Arc::clone(&state.supervisor);
    let has_target = state.has_server_target();
    let lock = Arc::clone(&state.lifecycle);

    tauri::async_runtime::spawn(async move {
        let _guard = lock.lock().await;
        match lifecycle {
            Lifecycle::Suspend => {
                // Cancel every session, join every run task, then flush.
                let _ = coordinator.shutdown().await;
                supervisor.close().await;
            }
            Lifecycle::Resume => {
                if has_target {
                    supervisor.restart().await;
                }
            }
        }
    });
}

#[cfg(all(test, desktop))]
mod window_size_tests {
    use super::*;

    #[test]
    fn desktop_initial_window_is_1180_by_780() {
        assert_eq!(DESKTOP_INITIAL_WIDTH, 1180.0);
        assert_eq!(DESKTOP_INITIAL_HEIGHT, 780.0);
    }

    #[test]
    fn desktop_minimum_window_is_360_by_600() {
        assert_eq!(DESKTOP_MIN_WIDTH, 360.0);
        assert_eq!(DESKTOP_MIN_HEIGHT, 600.0);
    }

    #[test]
    fn desktop_minimum_width_is_below_the_compact_breakpoint() {
        assert!(DESKTOP_MIN_WIDTH < 720.0);
    }

    #[test]
    fn desktop_background_follows_the_system_theme() {
        assert_eq!(
            window_background_color(Some(tauri::Theme::Light)),
            tauri::window::Color(0xf7, 0xf8, 0xfa, 0xff)
        );
        assert_eq!(
            window_background_color(Some(tauri::Theme::Dark)),
            tauri::window::Color(0x10, 0x14, 0x18, 0xff)
        );
        assert_eq!(
            window_background_color(None),
            tauri::window::Color(0x10, 0x14, 0x18, 0xff)
        );
    }
}
