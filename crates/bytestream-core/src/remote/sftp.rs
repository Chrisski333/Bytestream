//! SFTP client based on `russh`.

use std::{
    io::SeekFrom,
    sync::{Arc, Mutex},
    time::Duration,
};

use russh::{
    Disconnect, MethodKind,
    client::{self, AuthResult, KeyboardInteractiveAuthResponse},
    keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate, load_secret_key},
};
use russh_sftp::{
    client::{Config as SftpConfig, SftpSession, error::Error as SftpError},
    protocol::{FileAttributes, FileType, OpenFlags, StatusCode},
};
use tokio::io::{AsyncRead, AsyncSeekExt, AsyncWrite, AsyncWriteExt};

use super::{
    ConnectParams, EntryKind, FileEntry, TransferControl, connect_tcp, pump, with_timeout,
};
use crate::{
    Error, ErrorCode, Result, names,
    policy::FileFacts,
    trust::{self, TrustKind, TrustPrompt, TrustStore},
};

/// Permission bits without the file type.
const PERMISSION_MASK: u32 = 0o7777;

/// Checks the host key while the connection is being established.
struct HostKeyCheck {
    endpoint: String,
    trusted: Option<String>,
    /// Receives the key if it is not trusted, see [`SftpClient::connect`].
    rejected: Arc<Mutex<Option<TrustPrompt>>>,
}

impl client::Handler for HostKeyCheck {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        presented: &PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        let key = presented.public_key();
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        if self.trusted.as_ref() == Some(&fingerprint) {
            return Ok(true);
        }
        *self.rejected.lock().unwrap() = Some(TrustPrompt {
            kind: TrustKind::HostKey,
            endpoint: self.endpoint.clone(),
            fingerprint,
            previous: self.trusted.clone(),
            subject: key.algorithm().to_string(),
            issuer: String::new(),
            valid_from: None,
            valid_until: None,
            reason: String::new(),
        });
        // `false` aborts the handshake before any credentials are sent.
        Ok(false)
    }
}

impl From<russh::Error> for Error {
    fn from(error: russh::Error) -> Self {
        match error {
            russh::Error::IO(error) => error.into(),
            russh::Error::Disconnect
            | russh::Error::HUP
            | russh::Error::SendError
            | russh::Error::RecvError => Self::new(ErrorCode::Connection, error),
            russh::Error::ConnectionTimeout
            | russh::Error::KeepaliveTimeout
            | russh::Error::InactivityTimeout => Self::new(ErrorCode::Timeout, error),
            other => Self::new(ErrorCode::Protocol, other),
        }
    }
}

impl From<SftpError> for Error {
    fn from(error: SftpError) -> Self {
        let code = match &error {
            SftpError::Status(status) => match status.status_code {
                StatusCode::NoSuchFile => ErrorCode::NotFound,
                StatusCode::PermissionDenied => ErrorCode::PermissionDenied,
                StatusCode::NoConnection | StatusCode::ConnectionLost => ErrorCode::Connection,
                _ => ErrorCode::Protocol,
            },
            SftpError::Timeout => ErrorCode::Timeout,
            SftpError::IO(_) => ErrorCode::Connection,
            _ => ErrorCode::Protocol,
        };
        let detail = match &error {
            SftpError::Status(status) if !status.error_message.is_empty() => {
                status.error_message.clone()
            }
            other => other.to_string(),
        };
        Self::new(code, detail)
    }
}

/// One SSH connection with an open SFTP channel.
pub struct SftpClient {
    ssh: client::Handle<HostKeyCheck>,
    sftp: SftpSession,
    timeout: Duration,
}

impl SftpClient {
    pub async fn connect(
        params: &ConnectParams,
        trust: &TrustStore,
        timeout: Duration,
    ) -> Result<Self> {
        let endpoint = trust::endpoint("ssh", &params.host, params.port);
        let trusted = trust.get(&endpoint);
        let rejected = Arc::new(Mutex::new(None));
        let handler = HostKeyCheck { endpoint, trusted, rejected: rejected.clone() };
        let mut config = client::Config::default();
        // Detects dead connections, also behind NAT routers.
        config.keepalive_interval = Some(Duration::from_secs(20));
        config.nodelay = true;

        let tcp = connect_tcp(params, timeout).await?;
        let result =
            with_timeout(timeout, client::connect_stream(Arc::new(config), tcp, handler)).await;
        let mut ssh = match result {
            Ok(ssh) => ssh,
            Err(error) => {
                let rejected = rejected.lock().unwrap().take();
                return Err(match rejected {
                    Some(prompt) if prompt.previous.is_some() => {
                        Error::trust(ErrorCode::HostKeyChanged, prompt)
                    }
                    Some(prompt) => Error::trust(ErrorCode::UnknownHostKey, prompt),
                    None => error,
                });
            }
        };

        with_timeout(timeout, authenticate(&mut ssh, params)).await?;

        let open = async {
            let channel = ssh.channel_open_session().await?;
            channel.request_subsystem(true, "sftp").await?;
            let config =
                SftpConfig { request_timeout_secs: timeout.as_secs(), ..Default::default() };
            let sftp = SftpSession::new_with_config(channel.into_stream(), config).await?;
            Ok::<_, Error>(sftp)
        };
        let sftp = with_timeout(timeout, open).await?;
        Ok(Self { ssh, sftp, timeout })
    }

    pub async fn home(&mut self) -> Result<String> {
        Ok(self.sftp.canonicalize(".").await?.to_string())
    }

    pub async fn list(&mut self, path: &str) -> Result<Vec<FileEntry>> {
        let mut entries = Vec::new();
        for item in self.sftp.read_dir(path).await? {
            let name = item.file_name().to_string();
            if !names::is_valid_remote_name(&name) {
                continue;
            }
            let mut attributes = item.metadata();
            let mut kind = match attributes.file_type() {
                FileType::Dir => EntryKind::Directory,
                FileType::File => EntryKind::File,
                FileType::Symlink => EntryKind::FileLink,
                FileType::Other => EntryKind::Other,
            };
            if kind == EntryKind::FileLink {
                // Follow the link once so that links to folders can be opened
                // and links to files show the real size.
                if let Ok(target) = self.sftp.metadata(names::remote_join(path, &name)).await {
                    if target.is_dir() {
                        kind = EntryKind::DirectoryLink;
                    }
                    attributes = target;
                }
            }
            let is_file = matches!(kind, EntryKind::File | EntryKind::FileLink);
            entries.push(FileEntry {
                name,
                kind,
                size: attributes.size.filter(|_| is_file),
                modified: attributes.mtime.map(i64::from),
                permissions: attributes.permissions.map(|mode| mode & PERMISSION_MASK),
            });
        }
        Ok(entries)
    }

    pub async fn stat_file(&mut self, path: &str) -> Result<Option<FileFacts>> {
        match self.sftp.metadata(path).await {
            Ok(found) => {
                Ok(Some(FileFacts { size: found.size, modified: found.mtime.map(i64::from) }))
            }
            Err(error) => match Error::from(error) {
                error if error.code == ErrorCode::NotFound => Ok(None),
                error => Err(error),
            },
        }
    }

    pub async fn create_dir(&mut self, path: &str) -> Result<()> {
        Ok(self.sftp.create_dir(path).await?)
    }

    pub async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        Ok(self.sftp.rename(from, to).await?)
    }

    pub async fn remove_file(&mut self, path: &str) -> Result<()> {
        Ok(self.sftp.remove_file(path).await?)
    }

    pub async fn remove_dir(&mut self, path: &str) -> Result<()> {
        Ok(self.sftp.remove_dir(path).await?)
    }

    pub async fn chmod(&mut self, path: &str, mode: u32) -> Result<()> {
        // Only the permission field is sent; owner and times stay unchanged.
        let attributes =
            FileAttributes { permissions: Some(mode & PERMISSION_MASK), ..FileAttributes::empty() };
        Ok(self.sftp.set_metadata(path, attributes).await?)
    }

    pub async fn set_modified(&mut self, path: &str, modified: i64) {
        // SFTP version 3 stores times as unsigned 32 bit numbers.
        let Ok(time) = u32::try_from(modified) else { return };
        let attributes =
            FileAttributes { atime: Some(time), mtime: Some(time), ..FileAttributes::empty() };
        let _ = self.sftp.set_metadata(path, attributes).await;
    }

    pub async fn download<W: AsyncWrite + Unpin>(
        &mut self,
        path: &str,
        offset: u64,
        writer: &mut W,
        control: &TransferControl<'_>,
    ) -> Result<u64> {
        let mut file = self.sftp.open(path).await?;
        if offset > 0 {
            file.seek(SeekFrom::Start(offset)).await?;
        }
        let copied = pump(&mut file, writer, control).await?;
        with_timeout(self.timeout, file.close()).await?;
        Ok(copied)
    }

    pub async fn upload<R: AsyncRead + Unpin>(
        &mut self,
        path: &str,
        offset: u64,
        reader: &mut R,
        control: &TransferControl<'_>,
    ) -> Result<u64> {
        let mut flags = OpenFlags::CREATE | OpenFlags::WRITE;
        if offset == 0 {
            flags |= OpenFlags::TRUNCATE;
        }
        let mut file = self.sftp.open_with_flags(path, flags).await?;
        if offset > 0 {
            file.seek(SeekFrom::Start(offset)).await?;
        }
        let copied = pump(reader, &mut file, control).await?;
        // Writes are pipelined: only flushing and closing reveal whether the
        // last blocks really arrived (e.g. when the disk is full).
        with_timeout(self.timeout, file.flush()).await?;
        with_timeout(self.timeout, file.close()).await?;
        Ok(copied)
    }

    pub async fn keep_alive(&mut self) -> Result<()> {
        self.home().await.map(drop)
    }

    pub fn is_usable(&self) -> bool {
        // Requests are numbered, so a cancelled transfer does no harm here.
        !self.ssh.is_closed()
    }

    pub async fn disconnect(self) {
        let _ = self.ssh.disconnect(Disconnect::ByApplication, "", "en").await;
    }
}

/// Logs in with a key file or a password.
async fn authenticate(
    ssh: &mut client::Handle<HostKeyCheck>,
    params: &ConnectParams,
) -> Result<()> {
    let rejected = || Error::new(ErrorCode::Auth, "");

    if !params.key_file.is_empty() {
        let passphrase = (!params.password.is_empty()).then_some(params.password.as_str());
        let key = load_secret_key(&params.key_file, passphrase)
            .map_err(|error| Error::new(ErrorCode::Auth, error))?;
        // Old servers only know RSA with SHA-1, new ones refuse exactly that.
        let hash = ssh.best_supported_rsa_hash().await?.flatten();
        let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
        let result = ssh.authenticate_publickey(params.username.as_str(), key).await?;
        return if result.success() { Ok(()) } else { Err(rejected()) };
    }

    let result =
        ssh.authenticate_password(params.username.as_str(), params.password.as_str()).await?;
    let remaining = match result {
        AuthResult::Success => return Ok(()),
        AuthResult::Failure { remaining_methods, .. } => remaining_methods,
    };
    if !remaining.contains(&MethodKind::KeyboardInteractive) {
        return Err(rejected());
    }

    // Many servers ask for the password interactively instead. Every hidden
    // prompt is answered with the password; visible prompts (which would show
    // the input on screen) are left empty.
    let mut response =
        ssh.authenticate_keyboard_interactive_start(params.username.as_str(), None).await?;
    for _ in 0..5 {
        match response {
            KeyboardInteractiveAuthResponse::Success => return Ok(()),
            KeyboardInteractiveAuthResponse::Failure { .. } => break,
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                let answers = prompts
                    .iter()
                    .map(|prompt| if prompt.echo { String::new() } else { params.password.clone() })
                    .collect();
                response = ssh.authenticate_keyboard_interactive_respond(answers).await?;
            }
        }
    }
    Err(rejected())
}
