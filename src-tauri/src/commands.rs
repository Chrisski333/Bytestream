//! Commands callable from the user interface.
//!
//! Every function has a counterpart in `src/lib/api.ts`. The functions only
//! check input and delegate; errors are passed on as structured values that
//! the user interface translates.

use std::{path::PathBuf, sync::Arc};

use bytestream_core::{
    Result,
    download::{DownloadItem, NewDownload},
    events::LogLevel,
    mirror::MirrorProject,
    names,
    policy::ConflictPolicy,
    remote::{ConnectParams, EntryKind, FileEntry, RemoteClient},
    settings::Settings,
    store,
    transfer::{Connection, Direction, LockedConnection, Source, TransferItem},
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_opener::OpenerExt;
use tokio_util::sync::CancellationToken;

use crate::{
    Engine, internal,
    local::{self, Listing},
    secrets,
    sites::Site,
};

// --- General -------------------------------------------------------------------

#[tauri::command]
pub fn app_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

#[tauri::command]
pub fn settings_get(engine: State<'_, Engine>) -> Settings {
    engine.settings.get()
}

/// Applies and saves the settings; returns them after range checks.
#[tauri::command]
pub fn settings_set(engine: State<'_, Engine>, settings: Settings) -> Result<Settings> {
    let settings = engine.settings.set(settings);
    store::save_json(&engine.settings_path, &settings)?;
    Ok(settings)
}

/// Remembers a certificate or host key the user has confirmed.
#[tauri::command]
pub fn trust_identity(
    engine: State<'_, Engine>,
    endpoint: String,
    fingerprint: String,
) -> Result<()> {
    engine.trust.trust(&endpoint, &fingerprint)
}

// --- Site manager ----------------------------------------------------------------

#[tauri::command]
pub fn sites_list(engine: State<'_, Engine>) -> Vec<Site> {
    engine.sites.list()
}

/// Saves a site. A new password is only expected if the user entered one;
/// otherwise the stored password stays valid.
#[tauri::command]
pub async fn site_save(engine: State<'_, Engine>, site: Site) -> Result<Site> {
    let password = site.params.password.clone();
    let site = site.prepared()?;
    if !site.save_password {
        // The credential store may be missing altogether. In this case there is
        // nothing to delete either.
        if let Err(error) = secrets::delete(&site.id).await {
            log::info!("no stored password to delete: {error}");
        }
    } else if !password.is_empty() {
        secrets::save(&site.id, password).await?;
    }
    engine.sites.save(site.clone())?;
    Ok(site)
}

#[tauri::command]
pub async fn site_delete(engine: State<'_, Engine>, id: String) -> Result<()> {
    if let Err(error) = secrets::delete(&id).await {
        log::info!("no stored password to delete: {error}");
    }
    engine.sites.delete(&id)
}

// --- Connections -----------------------------------------------------------------

/// Result of a successful connection.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    id: String,
    label: String,
    /// Folder selected by the server after login.
    home: String,
}

/// Connects to a server. For saved sites the password is added here, so that it
/// never has to be sent to the user interface.
#[tauri::command]
pub async fn session_connect(
    engine: State<'_, Engine>,
    params: ConnectParams,
    label: String,
    site_id: Option<String>,
) -> Result<SessionInfo> {
    let mut params = params;
    if let Some(site_id) = &site_id
        && params.password.is_empty()
    {
        params.password = secrets::load(site_id).await?.unwrap_or_default();
    }
    let params = params.normalized()?;
    let label = match label.trim() {
        "" => params.host.clone(),
        label => label.to_owned(),
    };

    let address = format!("{}:{}", params.host, params.port);
    engine.events.log(LogLevel::Info, &label, "connecting", &[&address]);
    let timeout = engine.settings.get().timeout();
    let result = async {
        let mut client = RemoteClient::connect(&params, &engine.trust, timeout).await?;
        let home = client.home().await?;
        Ok((client, home))
    }
    .await;
    let (client, home) = match result {
        Ok(result) => result,
        Err(error) => {
            let error: bytestream_core::Error = error;
            // Questions about the identity are answered in a dialog instead.
            if error.trust.is_none() {
                let args = [error.detail.as_str()];
                engine.events.log(LogLevel::Error, &label, "connectFailed", &args);
            }
            return Err(error);
        }
    };
    engine.events.log(LogLevel::Success, &label, "connected", &[&address]);
    let id = uuid::Uuid::new_v4().to_string();
    // Items from the last start may have been waiting for this password.
    engine.transfers.unlock(&params);
    let connection =
        Connection { key: id.clone(), label: label.clone(), params: Arc::new(params), site_id };
    engine.sessions.add(connection, client);
    Ok(SessionInfo { id, label, home })
}

/// Closes the connection used for browsing. Queued transfers continue.
#[tauri::command]
pub fn session_disconnect(engine: State<'_, Engine>, session: String) {
    if let Some(session) = engine.sessions.remove(&session) {
        engine.events.log(LogLevel::Info, &session.connection.label, "disconnected", &[]);
    }
}

// --- Remote files ------------------------------------------------------------------

#[tauri::command]
pub async fn remote_list(
    engine: State<'_, Engine>,
    session: String,
    path: String,
) -> Result<Vec<FileEntry>> {
    let session = engine.sessions.get(&session)?;
    // The lock is released at the end of the block, so that the second attempt
    // below can take it again.
    let result = {
        let mut client = session.client(&engine).await?;
        client.remote.list(&path).await
    };
    match result {
        // Servers and firewalls occasionally cut a connection. Reading a folder
        // changes nothing and can be repeated safely, which is not true for the
        // other commands. `client` connects again if the connection is broken.
        Err(error) if error.is_transient() => {
            let mut client = session.client(&engine).await?;
            client.remote.list(&path).await
        }
        result => result,
    }
}

#[tauri::command]
pub async fn remote_create_dir(
    engine: State<'_, Engine>,
    session: String,
    path: String,
) -> Result<()> {
    let session = engine.sessions.get(&session)?;
    let mut client = session.client(&engine).await?;
    client.remote.create_dir(&path).await
}

#[tauri::command]
pub async fn remote_rename(
    engine: State<'_, Engine>,
    session: String,
    from: String,
    to: String,
) -> Result<()> {
    let session = engine.sessions.get(&session)?;
    let mut client = session.client(&engine).await?;
    client.remote.rename(&from, &to).await
}

/// An entry to be deleted.
#[derive(Deserialize)]
pub struct RemoteTarget {
    path: String,
    kind: EntryKind,
}

/// Deletes files and folders permanently.
#[tauri::command]
pub async fn remote_delete(
    engine: State<'_, Engine>,
    session: String,
    targets: Vec<RemoteTarget>,
) -> Result<()> {
    let session = engine.sessions.get(&session)?;
    let mut client = session.client(&engine).await?;
    for RemoteTarget { path, kind } in targets {
        if kind == EntryKind::Directory {
            client.remote.remove_dir_all(&path, &CancellationToken::new()).await?;
        } else {
            // Includes links to folders: only the link is removed.
            client.remote.remove_file(&path).await?;
        }
        engine.events.log(LogLevel::Info, &session.connection.label, "deleted", &[&path]);
    }
    Ok(())
}

#[tauri::command]
pub async fn remote_chmod(
    engine: State<'_, Engine>,
    session: String,
    paths: Vec<String>,
    mode: u32,
) -> Result<()> {
    let session = engine.sessions.get(&session)?;
    let mut client = session.client(&engine).await?;
    for path in paths {
        client.remote.chmod(&path, mode & 0o7777).await?;
    }
    Ok(())
}

// --- Local files -------------------------------------------------------------------

/// Lists a local folder; without a path the home folder.
#[tauri::command]
pub async fn local_list(
    app: AppHandle,
    engine: State<'_, Engine>,
    path: Option<PathBuf>,
) -> Result<Listing> {
    let path = match path.filter(|path| !path.as_os_str().is_empty()) {
        Some(path) => path,
        None => app.path().home_dir().map_err(internal)?,
    };
    let show_hidden = engine.settings.get().show_hidden_files;
    local::blocking(move || local::list(&path, show_hidden)).await
}

/// Folders offered for quick access.
#[tauri::command]
pub async fn local_places(app: AppHandle) -> Result<Vec<PathBuf>> {
    let paths = app.path();
    let personal =
        [paths.home_dir(), paths.desktop_dir(), paths.document_dir(), paths.download_dir()];
    local::blocking(move || {
        let mut places: Vec<_> =
            personal.into_iter().flatten().filter(|folder| folder.is_dir()).collect();
        places.extend(local::roots());
        Ok(places)
    })
    .await
}

#[tauri::command]
pub async fn local_create_dir(folder: PathBuf, name: String) -> Result<()> {
    local::blocking(move || local::create_dir(&folder, &name)).await
}

#[tauri::command]
pub async fn local_rename(folder: PathBuf, from: String, to: String) -> Result<()> {
    local::blocking(move || local::rename(&folder, &from, &to)).await
}

/// Moves files to the recycle bin.
#[tauri::command]
pub async fn local_delete(paths: Vec<PathBuf>) -> Result<()> {
    local::blocking(move || local::delete(paths)).await
}

/// Opens a file with its default program.
#[tauri::command]
pub fn local_open(app: AppHandle, path: PathBuf) -> Result<()> {
    app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(internal)
}

// --- Transfer queue ------------------------------------------------------------------

#[tauri::command]
pub fn transfer_list(engine: State<'_, Engine>) -> Vec<TransferItem> {
    engine.transfers.list()
}

#[tauri::command]
pub async fn transfer_enqueue(
    engine: State<'_, Engine>,
    session: String,
    direction: Direction,
    sources: Vec<Source>,
    target_folder: String,
    policy: ConflictPolicy,
) -> Result<()> {
    let connection = engine.sessions.get(&session)?.connection.clone();
    let mut sources = sources;
    if direction == Direction::Upload {
        // The name becomes part of a path on the server.
        sources.retain(|source| names::is_valid_remote_name(&source.name));
    }
    engine.transfers.enqueue(connection, direction, sources, target_folder, policy);
    Ok(())
}

#[tauri::command]
pub fn transfer_pause(engine: State<'_, Engine>, ids: Vec<u64>) {
    engine.transfers.pause(&ids);
}

#[tauri::command]
pub fn transfer_resume(engine: State<'_, Engine>, ids: Vec<u64>) {
    engine.transfers.resume(&ids);
}

/// Connections whose password is missing since the last start of the program.
#[tauri::command]
pub fn transfer_locked(engine: State<'_, Engine>, ids: Vec<u64>) -> Vec<LockedConnection> {
    engine.transfers.locked(&ids)
}

/// Makes queued items of a former connection usable again.
///
/// Without a `password` the credential store is asked. Returns `false` if the
/// user has to enter the password. It is tested before it is accepted.
#[tauri::command]
pub async fn transfer_unlock(
    engine: State<'_, Engine>,
    key: String,
    password: Option<String>,
) -> Result<bool> {
    let Some(connection) = engine.transfers.locked_connection(&key) else { return Ok(true) };
    let password = match (password, &connection.site_id) {
        (Some(password), _) => Some(password),
        // The user can still enter the password if the store does not work.
        (None, Some(site_id)) => secrets::load(site_id).await.unwrap_or_else(|error| {
            log::info!("no stored password: {error}");
            None
        }),
        (None, None) => None,
    };
    let Some(password) = password else { return Ok(false) };
    let mut params = ConnectParams::clone(&connection.params);
    params.password = password;
    let timeout = engine.settings.get().timeout();
    let client = RemoteClient::connect(&params, &engine.trust, timeout).await?;
    client.disconnect().await;
    engine.transfers.unlock(&params);
    Ok(true)
}

#[tauri::command]
pub fn transfer_remove(engine: State<'_, Engine>, ids: Vec<u64>) {
    engine.transfers.remove(&ids);
}

// --- HTTP downloads ------------------------------------------------------------------

#[tauri::command]
pub fn download_list(engine: State<'_, Engine>) -> Vec<DownloadItem> {
    engine.downloads.list()
}

#[tauri::command]
pub fn download_add(engine: State<'_, Engine>, download: NewDownload) -> Result<String> {
    engine.downloads.add(download)
}

#[tauri::command]
pub fn download_pause(engine: State<'_, Engine>, ids: Vec<String>) {
    engine.downloads.pause(&ids);
}

#[tauri::command]
pub fn download_resume(engine: State<'_, Engine>, ids: Vec<String>) {
    engine.downloads.resume(&ids);
}

#[tauri::command]
pub fn download_remove(engine: State<'_, Engine>, ids: Vec<String>) {
    engine.downloads.remove(&ids);
}

/// Opens a completed download or shows it in the file manager.
#[tauri::command]
pub fn download_open(
    app: AppHandle,
    engine: State<'_, Engine>,
    id: String,
    reveal: bool,
) -> Result<()> {
    let Some(item) = engine.downloads.get(&id) else { return Ok(()) };
    let path = item.folder.join(&item.file_name);
    if reveal {
        app.opener().reveal_item_in_dir(path).map_err(internal)
    } else {
        app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(internal)
    }
}

// --- Website copies ------------------------------------------------------------------

#[tauri::command]
pub fn mirror_list(engine: State<'_, Engine>) -> Vec<MirrorProject> {
    engine.mirrors.list()
}

#[tauri::command]
pub fn mirror_save(engine: State<'_, Engine>, project: MirrorProject) -> Result<MirrorProject> {
    engine.mirrors.save(project)
}

#[tauri::command]
pub fn mirror_delete(engine: State<'_, Engine>, id: String) -> Result<()> {
    engine.mirrors.delete(&id)
}

// Declared `async`, because starting a copy requires the async runtime.
#[tauri::command]
pub async fn mirror_start(engine: State<'_, Engine>, id: String) -> Result<()> {
    engine.mirrors.start(&id)
}

#[tauri::command]
pub fn mirror_stop(engine: State<'_, Engine>, id: String) {
    engine.mirrors.stop(&id);
}

/// Opens the entry page of a copy in the browser or its folder.
#[tauri::command]
pub fn mirror_open(
    app: AppHandle,
    engine: State<'_, Engine>,
    id: String,
    folder: bool,
) -> Result<()> {
    let projects = engine.mirrors.list();
    let Some(project) = projects.iter().find(|project| project.id == id) else { return Ok(()) };
    let path = if folder { project.folder.clone() } else { project.folder.join("index.html") };
    app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(internal)
}
