//! One interface for all file transfer protocols.
//!
//! [`RemoteClient`] hides the differences between FTP(S) and SFTP from the
//! transfer queue and the user interface. A client represents exactly one
//! connection and performs one operation at a time; parallel transfers use
//! several clients.

mod ftp;
mod sftp;
mod tls;

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};
use tokio_util::sync::CancellationToken;

use crate::{Error, ErrorCode, Result, rate::RateLimiter, trust::TrustStore};

/// Supported protocols.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Protocol {
    /// Unencrypted FTP. Only used if the user selects it deliberately.
    Ftp,
    /// FTP that switches to TLS before the password is sent (port 21).
    #[default]
    FtpsExplicit,
    /// FTP that uses TLS from the first byte on (port 990).
    FtpsImplicit,
    /// File transfer over SSH (port 22).
    Sftp,
}

/// Character set of file names on FTP servers without UTF-8 support.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NameEncoding {
    #[default]
    Utf8,
    /// Western European legacy servers.
    Windows1252,
}

/// Everything needed to open a connection.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConnectParams {
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub username: String,
    /// Password or passphrase of the key file. Accepted from the user
    /// interface, but never serialised back or written to disk.
    #[serde(skip_serializing)]
    pub password: String,
    /// Private key file for SFTP; empty = log in with the password.
    pub key_file: String,
    /// Let the server connect back to the client (rarely needed).
    pub active_mode: bool,
    pub encoding: NameEncoding,
    /// Request hidden files with `LIST -a` from servers without `MLSD`.
    pub list_hidden: bool,
}

// Implemented by hand so that a password can never end up in a log file.
impl std::fmt::Debug for ConnectParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}://{}:{}", self.protocol, self.host, self.port)
    }
}

impl ConnectParams {
    /// Validates user input and fills in protocol dependent defaults.
    pub fn normalized(mut self) -> Result<Self> {
        // IPv6 addresses are commonly written in brackets.
        self.host = self.host.trim().trim_matches(['[', ']']).to_owned();
        if self.host.is_empty() || self.host.contains(|c: char| c.is_whitespace() || c == '/') {
            return Err(Error::invalid("host"));
        }
        if self.port == 0 {
            self.port = match self.protocol {
                Protocol::Ftp | Protocol::FtpsExplicit => 21,
                Protocol::FtpsImplicit => 990,
                Protocol::Sftp => 22,
            };
        }
        self.username = self.username.trim().to_owned();
        if self.username.is_empty() {
            if self.protocol == Protocol::Sftp {
                return Err(Error::invalid("username"));
            }
            // Conventional anonymous FTP login. The password is a fixed
            // placeholder; no real mail address is disclosed.
            self.username = "anonymous".to_owned();
            self.password = "anonymous@".to_owned();
        }
        // A line break would allow smuggling additional FTP commands.
        if [&self.username, &self.password].iter().any(|s| s.contains(['\r', '\n', '\0'])) {
            return Err(Error::invalid("username"));
        }
        Ok(self)
    }
}

/// Kind of a directory entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EntryKind {
    File,
    Directory,
    /// Symbolic link whose target is a directory.
    DirectoryLink,
    /// Symbolic link to a file or to an unknown target.
    FileLink,
    /// Device, socket and the like; cannot be transferred.
    Other,
}

/// One row of a directory listing, used for local and remote files.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub name: String,
    pub kind: EntryKind,
    pub size: Option<u64>,
    /// Seconds since the Unix epoch.
    pub modified: Option<i64>,
    /// Unix permission bits (lowest nine or twelve bits).
    pub permissions: Option<u32>,
}

/// Connects the byte loop of a transfer with the outside world.
pub struct TransferControl<'a> {
    pub cancel: CancellationToken,
    pub limiter: &'a RateLimiter,
    /// Increased by every block; read by the progress display.
    pub progress: Arc<AtomicU64>,
    /// Give up if no byte moves for this long.
    pub idle_timeout: Duration,
}

/// Block size of all copy loops. Large enough for fast networks and small
/// enough to keep bandwidth limits smooth.
pub(crate) const BLOCK_SIZE: usize = 64 * 1024;

/// Copies from `reader` to `writer` until the end, honouring cancellation,
/// bandwidth limit and idle timeout. Returns the number of copied bytes.
pub(crate) async fn pump<R, W>(
    reader: &mut R,
    writer: &mut W,
    control: &TransferControl<'_>,
) -> Result<u64>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = vec![0u8; BLOCK_SIZE];
    let mut copied = 0;
    loop {
        let step = async {
            let count = with_timeout(control.idle_timeout, reader.read(&mut buffer)).await?;
            if count > 0 {
                // The limiter waits outside of the timeout, because a low limit
                // must not be mistaken for a dead connection.
                control.limiter.acquire(count).await;
                with_timeout(control.idle_timeout, writer.write_all(&buffer[..count])).await?;
            }
            Ok::<_, Error>(count)
        };
        let count = tokio::select! {
            biased;
            () = control.cancel.cancelled() => return Err(Error::cancelled()),
            result = step => result?,
        };
        if count == 0 {
            return Ok(copied);
        }
        copied += count as u64;
        control.progress.fetch_add(count as u64, Ordering::Relaxed);
    }
}

/// Runs a future with a time limit and converts both kinds of failure.
pub(crate) async fn with_timeout<T, E: Into<Error>>(
    limit: Duration,
    future: impl Future<Output = std::result::Result<T, E>>,
) -> Result<T> {
    match tokio::time::timeout(limit, future).await {
        Ok(result) => result.map_err(Into::into),
        Err(_) => Err(Error::new(ErrorCode::Timeout, format!("{} s", limit.as_secs()))),
    }
}

/// Opens a TCP connection. All addresses of the host are tried in turn.
async fn connect_tcp(params: &ConnectParams, timeout: Duration) -> Result<TcpStream> {
    let stream = with_timeout(timeout, TcpStream::connect((params.host.as_str(), params.port)))
        .await
        .map_err(
            // Whatever went wrong here is a connection problem for the user,
            // including failed name lookups that are reported as generic errors.
            |error| match error.code {
                ErrorCode::Timeout => error,
                _ => Error::new(ErrorCode::Connection, error.detail),
            },
        )?;
    // Commands are tiny; waiting for more data would only add latency.
    stream.set_nodelay(true)?;
    Ok(stream)
}

/// A connection to a file server.
pub enum RemoteClient {
    Ftp(Box<ftp::FtpClient>),
    Sftp(Box<sftp::SftpClient>),
}

/// Calls the same method on whichever client is active.
macro_rules! delegate {
    ($self:ident, $client:ident => $call:expr) => {
        match $self {
            RemoteClient::Ftp($client) => $call,
            RemoteClient::Sftp($client) => $call,
        }
    };
}

impl RemoteClient {
    /// Connects and logs in.
    ///
    /// If the identity of the server is unknown, the returned error carries a
    /// [`crate::trust::TrustPrompt`]. After the user agreed, the fingerprint is
    /// added to `trust` and `connect` is simply called again.
    pub async fn connect(
        params: &ConnectParams,
        trust: &TrustStore,
        timeout: Duration,
    ) -> Result<Self> {
        Ok(match params.protocol {
            Protocol::Sftp => {
                Self::Sftp(Box::new(sftp::SftpClient::connect(params, trust, timeout).await?))
            }
            _ => Self::Ftp(Box::new(ftp::FtpClient::connect(params, trust, timeout).await?)),
        })
    }

    /// Absolute path of the folder the server selects after login.
    pub async fn home(&mut self) -> Result<String> {
        delegate!(self, c => c.home().await)
    }

    /// Lists a directory without the entries `.` and `..`.
    pub async fn list(&mut self, path: &str) -> Result<Vec<FileEntry>> {
        delegate!(self, c => c.list(path).await)
    }

    /// Size and time of a file; `None` if it does not exist.
    pub async fn stat_file(&mut self, path: &str) -> Result<Option<crate::policy::FileFacts>> {
        delegate!(self, c => c.stat_file(path).await)
    }

    pub async fn create_dir(&mut self, path: &str) -> Result<()> {
        delegate!(self, c => c.create_dir(path).await)
    }

    pub async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        delegate!(self, c => c.rename(from, to).await)
    }

    pub async fn remove_file(&mut self, path: &str) -> Result<()> {
        delegate!(self, c => c.remove_file(path).await)
    }

    /// Removes an empty directory.
    pub async fn remove_dir(&mut self, path: &str) -> Result<()> {
        delegate!(self, c => c.remove_dir(path).await)
    }

    /// Changes Unix permissions.
    pub async fn chmod(&mut self, path: &str, mode: u32) -> Result<()> {
        delegate!(self, c => c.chmod(path, mode).await)
    }

    /// Sets the modification time. Servers that do not support this are
    /// ignored, since the time is only a convenience.
    pub async fn set_modified(&mut self, path: &str, modified: i64) {
        delegate!(self, c => c.set_modified(path, modified).await)
    }

    /// Copies a remote file into `writer`, starting at `offset`.
    pub async fn download<W: AsyncWrite + Unpin>(
        &mut self,
        path: &str,
        offset: u64,
        writer: &mut W,
        control: &TransferControl<'_>,
    ) -> Result<u64> {
        delegate!(self, c => c.download(path, offset, writer, control).await)
    }

    /// Copies `reader` into a remote file. With an `offset` greater than zero
    /// the data is appended to the existing file, which has exactly that size.
    pub async fn upload<R: AsyncRead + Unpin>(
        &mut self,
        path: &str,
        offset: u64,
        reader: &mut R,
        control: &TransferControl<'_>,
    ) -> Result<u64> {
        delegate!(self, c => c.upload(path, offset, reader, control).await)
    }

    /// Checks whether the connection is still alive and keeps it open.
    pub async fn keep_alive(&mut self) -> Result<()> {
        delegate!(self, c => c.keep_alive().await)
    }

    /// Whether the connection can be used for another operation.
    pub fn is_usable(&self) -> bool {
        delegate!(self, c => c.is_usable())
    }

    /// Closes the connection politely; errors are irrelevant at this point.
    pub async fn disconnect(self) {
        delegate!(self, c => c.disconnect().await)
    }

    /// Creates a directory including all missing parents.
    pub async fn create_dir_all(&mut self, path: &str) -> Result<()> {
        // Try the common case first: only the last level is missing.
        let Err(first_error) = self.create_dir(path).await else { return Ok(()) };
        // Servers do not report "exists already" uniformly. Being able to list
        // the directory is the only reliable proof of its existence.
        if self.list(path).await.is_ok() {
            return Ok(());
        }
        let parent = crate::names::remote_parent(path);
        if parent == path || parent == "/" || !self.is_usable() {
            return Err(first_error);
        }
        Box::pin(self.create_dir_all(&parent)).await?;
        self.create_dir(path).await
    }

    /// Deletes a directory with everything in it.
    ///
    /// Symbolic links are removed themselves; their targets stay untouched.
    pub async fn remove_dir_all(&mut self, path: &str, cancel: &CancellationToken) -> Result<()> {
        // Depth-first traversal without recursion: a directory is visited twice,
        // first to delete its files, then – when it is empty – itself.
        let mut stack = vec![(path.to_owned(), false)];
        while let Some((folder, emptied)) = stack.pop() {
            if cancel.is_cancelled() {
                return Err(Error::cancelled());
            }
            if emptied {
                self.remove_dir(&folder).await?;
                continue;
            }
            stack.push((folder.clone(), true));
            for entry in self.list(&folder).await? {
                let child = crate::names::remote_join(&folder, &entry.name);
                if entry.kind == EntryKind::Directory {
                    stack.push((child, false));
                } else {
                    self.remove_file(&child).await?;
                }
            }
        }
        Ok(())
    }
}
