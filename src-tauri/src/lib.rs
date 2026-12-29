//! Tauri shell of AUTEVICO Bytestream.
//!
//! This crate contains no transfer logic. It creates the engine from
//! `bytestream-core`, exposes it to the user interface through commands and
//! forwards the events of the engine to the web view.

mod commands;
mod local;
pub mod renderer;
mod secrets;
mod sessions;
mod sites;

use std::sync::Arc;

use bytestream_core::{
    Error,
    download::DownloadManager,
    events::EventSink,
    mirror::MirrorManager,
    settings::{Settings, SharedSettings},
    store,
    transfer::TransferManager,
    trust::TrustStore,
};
use tauri::{App, AppHandle, Emitter, Manager, RunEvent, WindowEvent, ipc::Invoke};

/// Name of the single event channel to the user interface.
const EVENT_CHANNEL: &str = "core-event";

/// Label of the window with the user interface, see `tauri.conf.json`.
const MAIN_WINDOW: &str = "main";

/// The complete engine, available to all commands as Tauri state.
pub struct Engine {
    pub settings: Arc<SharedSettings>,
    pub trust: Arc<TrustStore>,
    pub events: EventSink,
    pub sessions: sessions::Sessions,
    pub sites: sites::SiteStore,
    pub transfers: TransferManager,
    pub downloads: DownloadManager,
    pub mirrors: MirrorManager,
    pub settings_path: std::path::PathBuf,
}

/// Creates the engine and loads all saved data.
async fn create_engine(app: AppHandle) -> Result<Engine, Box<dyn std::error::Error>> {
    // User data lives in the usual configuration folder of the operating
    // system, never next to the program or in the source folder.
    let config = app.path().app_config_dir()?;
    let settings_path = config.join("settings.json");
    let mut settings: Settings = store::load_json(&settings_path);
    if settings.download_folder.as_os_str().is_empty() {
        settings.download_folder = app.path().download_dir().or_else(|_| app.path().home_dir())?;
    }
    let settings = Arc::new(SharedSettings::new(settings));
    let trust = Arc::new(TrustStore::load(config.join("trust.json")));

    let renderer = renderer::WebviewRenderer::new(app.clone());
    let events = EventSink::new(move |event| {
        if let Err(error) = app.emit(EVENT_CHANNEL, event) {
            log::warn!("cannot reach the user interface: {error}");
        }
    });
    Ok(Engine {
        sessions: sessions::Sessions::default(),
        sites: sites::SiteStore::load(config.join("sites.json")),
        transfers: TransferManager::new(
            config.join("transfers.json"),
            settings.clone(),
            trust.clone(),
            events.clone(),
        ),
        downloads: DownloadManager::new(
            config.join("downloads.json"),
            settings.clone(),
            events.clone(),
        )?,
        mirrors: MirrorManager::new(
            config.join("mirrors.json"),
            settings.clone(),
            events.clone(),
            Some(Arc::new(renderer)),
        ),
        settings,
        trust,
        events,
        settings_path,
    })
}

fn setup(app: &mut App) -> Result<(), Box<dyn std::error::Error>> {
    bytestream_core::init_crypto();
    // The managers start background tasks and therefore need the runtime.
    let engine = tauri::async_runtime::block_on(create_engine(app.handle().clone()))?;
    app.manage(engine);
    Ok(())
}

/// Collects all commands and refuses them to every window but the main one.
///
/// Website copies open untrusted pages in invisible windows. Tauri rejects their
/// calls already; this second barrier does not depend on any configuration.
pub fn commands_for_main_window() -> impl Fn(Invoke) -> bool + Send + Sync + 'static {
    let handler: fn(Invoke) -> bool = tauri::generate_handler![
        commands::app_version,
        commands::settings_get,
        commands::settings_set,
        commands::trust_identity,
        commands::sites_list,
        commands::site_save,
        commands::site_delete,
        commands::session_connect,
        commands::session_disconnect,
        commands::remote_list,
        commands::remote_create_dir,
        commands::remote_rename,
        commands::remote_delete,
        commands::remote_chmod,
        commands::local_list,
        commands::local_places,
        commands::local_create_dir,
        commands::local_rename,
        commands::local_delete,
        commands::local_open,
        commands::transfer_list,
        commands::transfer_enqueue,
        commands::transfer_pause,
        commands::transfer_resume,
        commands::transfer_locked,
        commands::transfer_unlock,
        commands::transfer_remove,
        commands::download_list,
        commands::download_add,
        commands::download_pause,
        commands::download_resume,
        commands::download_remove,
        commands::download_open,
        commands::mirror_list,
        commands::mirror_save,
        commands::mirror_delete,
        commands::mirror_start,
        commands::mirror_stop,
        commands::mirror_open,
    ];
    move |invoke| {
        if invoke.message.webview_ref().label() == MAIN_WINDOW {
            return handler(invoke);
        }
        invoke.resolver.reject("not allowed");
        true
    }
}

/// Starts the program and blocks until it ends.
pub fn run() {
    // Third party crates only report problems. Some of them would otherwise log
    // every protocol message, including passwords.
    let log_plugin = tauri_plugin_log::Builder::new()
        .level(log::LevelFilter::Warn)
        .level_for("bytestream_core", log::LevelFilter::Info)
        .level_for("bytestream_lib", log::LevelFilter::Info)
        .build();

    tauri::Builder::default()
        // Must be the first plugin. Two instances would overwrite each other's
        // files; the existing window is shown instead.
        .plugin(tauri_plugin_single_instance::init(|app, _arguments, _folder| {
            if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(log_plugin)
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_filter(|label| label == MAIN_WINDOW)
                .build(),
        )
        .on_window_event(|window, event| {
            // Otherwise the program would continue until the last invisible
            // window of a website copy is closed.
            if window.label() == MAIN_WINDOW && matches!(event, WindowEvent::Destroyed) {
                window.app_handle().exit(0);
            }
        })
        .setup(setup)
        .invoke_handler(commands_for_main_window())
        .build(tauri::generate_context!())
        .expect("the Tauri configuration is valid")
        .run(|app, event| {
            if let RunEvent::Exit = event
                && let Some(engine) = app.try_state::<Engine>()
            {
                // Remember the latest progress of running downloads.
                engine.downloads.save();
                engine.transfers.save();
            }
        });
}

/// Converts errors of Tauri and its plugins for the user interface.
fn internal(error: impl std::fmt::Display) -> Error {
    Error::new(bytestream_core::ErrorCode::Internal, error)
}
