//! Open connections used for browsing servers.
//!
//! Transfers use connections of their own, see `bytestream_core::transfer`.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bytestream_core::{Error, ErrorCode, Result, remote::RemoteClient, transfer::Connection};
use tokio::sync::OwnedMutexGuard;

use crate::Engine;

/// Connections idle for longer are tested before use. Servers usually close
/// them after a few minutes without telling the client.
const TEST_AFTER: Duration = Duration::from_secs(15);

/// The connection of a session together with the time of its last use.
pub struct Client {
    pub remote: RemoteClient,
    last_used: Instant,
}

/// One tab in the user interface.
pub struct Session {
    pub connection: Connection,
    client: Arc<tokio::sync::Mutex<Client>>,
}

/// All open sessions by identifier.
#[derive(Default)]
pub struct Sessions(Mutex<HashMap<String, Arc<Session>>>);

impl Sessions {
    /// Registers a new connection. Its key becomes the session identifier.
    pub fn add(&self, connection: Connection, remote: RemoteClient) {
        let client = Client { remote, last_used: Instant::now() };
        let id = connection.key.clone();
        let session = Session { connection, client: Arc::new(tokio::sync::Mutex::new(client)) };
        self.0.lock().unwrap().insert(id, Arc::new(session));
    }

    pub fn get(&self, id: &str) -> Result<Arc<Session>> {
        let sessions = self.0.lock().unwrap();
        sessions.get(id).cloned().ok_or_else(|| Error::new(ErrorCode::NotConnected, ""))
    }

    /// Removes a session. The connection closes when its last user is done.
    pub fn remove(&self, id: &str) -> Option<Arc<Session>> {
        self.0.lock().unwrap().remove(id)
    }
}

impl Session {
    /// Waits for exclusive access to the connection and makes sure that it is
    /// alive; a lost connection is re-established transparently.
    pub async fn client(&self, engine: &Engine) -> Result<OwnedMutexGuard<Client>> {
        let mut client = self.client.clone().lock_owned().await;
        let idle = client.last_used.elapsed() > TEST_AFTER;
        if !client.remote.is_usable() || (idle && client.remote.keep_alive().await.is_err()) {
            let timeout = engine.settings.get().timeout();
            client.remote =
                RemoteClient::connect(&self.connection.params, &engine.trust, timeout).await?;
        }
        client.last_used = Instant::now();
        Ok(client)
    }
}
