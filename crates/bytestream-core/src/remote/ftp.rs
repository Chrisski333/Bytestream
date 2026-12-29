//! FTP and FTPS client based on `suppaftp`.

use std::time::Duration;

use jiff::{Timestamp, civil::DateTime, tz::TimeZone};
use suppaftp::{
    FtpError, Mode, Status,
    list::{File as ListedFile, ListParser, PosixPexQuery},
    tokio::{AsyncRustlsConnector, AsyncRustlsFtpStream},
    types::FileType,
};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio_rustls::TlsConnector;

use super::{
    ConnectParams, EntryKind, FileEntry, NameEncoding, Protocol, TransferControl, connect_tcp,
    pump, tls, with_timeout,
};
use crate::{Error, ErrorCode, Result, names, policy::FileFacts, trust, trust::TrustStore};

/// Time an active mode server has to open the data connection.
const ACTIVE_MODE_TIMEOUT: Duration = Duration::from_secs(30);

/// One logged in FTP control connection.
pub struct FtpClient {
    stream: AsyncRustlsFtpStream,
    timeout: Duration,
    /// Set when control and data connection may be out of step, for example
    /// after a cancelled transfer. Such a connection is closed, not reused.
    broken: bool,
    /// Server features from the reply to `FEAT`.
    has_mlsd: bool,
    has_mfmt: bool,
    has_size: bool,
    list_hidden: bool,
}

/// Windows-1252 names for servers without UTF-8 support.
#[derive(Debug)]
struct Windows1252;

impl suppaftp::Encoding for Windows1252 {
    fn decode(&self, bytes: &[u8]) -> String {
        encoding_rs::WINDOWS_1252.decode_without_bom_handling(bytes).0.into_owned()
    }

    fn encode(&self, text: &str) -> std::io::Result<Vec<u8>> {
        // The third value tells whether characters were lost. Sending a
        // replacement character could address a different file.
        match encoding_rs::WINDOWS_1252.encode(text) {
            (bytes, _, false) => Ok(bytes.into_owned()),
            _ => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "name contains characters that Windows-1252 cannot represent",
            )),
        }
    }
}

impl From<FtpError> for Error {
    fn from(error: FtpError) -> Self {
        match error {
            FtpError::ConnectionError(error) => error.into(),
            FtpError::SecureError(detail) => Self::new(ErrorCode::Tls, detail),
            FtpError::UnexpectedResponse(response) => {
                let code = match response.status {
                    Status::NotLoggedIn
                    | Status::InvalidCredentials
                    | Status::NeedPassword
                    | Status::LoginNeedAccount => ErrorCode::Auth,
                    // 421 usually means "too many connections"; 425/426 are
                    // broken data connections. All of them may work later.
                    Status::NotAvailable
                    | Status::CannotOpenDataConnection
                    | Status::TransferAborted => ErrorCode::Connection,
                    Status::FileUnavailable => ErrorCode::NotFound,
                    Status::BadFilename | Status::StoringNeedAccount => ErrorCode::PermissionDenied,
                    _ => ErrorCode::Protocol,
                };
                let text = String::from_utf8_lossy(&response.body).trim().to_owned();
                // FTP uses 550 for "not found" as well as for "not allowed";
                // only the text tells them apart.
                let lower = text.to_ascii_lowercase();
                let denied = ["permission", "denied", "not allowed"];
                let code =
                    if code == ErrorCode::NotFound && denied.iter().any(|d| lower.contains(d)) {
                        ErrorCode::PermissionDenied
                    } else {
                        code
                    };
                Self::new(code, text)
            }
            other => Self::new(ErrorCode::Protocol, other),
        }
    }
}

impl FtpClient {
    pub async fn connect(
        params: &ConnectParams,
        trust: &TrustStore,
        timeout: Duration,
    ) -> Result<Self> {
        let tcp = connect_tcp(params, timeout).await?;
        // With IPv6 the classic PASV command cannot express the address.
        let ipv6 = tcp.peer_addr()?.is_ipv6();

        let mut stream = match params.protocol {
            Protocol::Ftp => {
                with_timeout(timeout, AsyncRustlsFtpStream::connect_with_stream(tcp)).await?
            }
            protocol => {
                let endpoint = trust::endpoint("tls", &params.host, params.port);
                let approved = trust.get(&endpoint);
                let (config, rejected) = tls::client_config(endpoint, approved)?;
                let connector = AsyncRustlsConnector::from(TlsConnector::from(config));
                let result = if protocol == Protocol::FtpsImplicit {
                    with_timeout(
                        timeout,
                        AsyncRustlsFtpStream::connect_secure_implicit_with_stream(
                            tcp,
                            connector,
                            &params.host,
                        ),
                    )
                    .await
                } else {
                    let plain =
                        with_timeout(timeout, AsyncRustlsFtpStream::connect_with_stream(tcp))
                            .await?;
                    // A refused AUTH TLS is an error. There is deliberately no
                    // silent fallback to an unencrypted connection.
                    with_timeout(timeout, plain.into_secure(connector, &params.host)).await
                };
                match result {
                    Ok(stream) => stream,
                    Err(error) => {
                        let rejected = rejected.lock().unwrap().take();
                        return Err(match rejected {
                            Some(prompt) => Error::trust(ErrorCode::UntrustedCertificate, prompt),
                            None if error.code == ErrorCode::Timeout => error,
                            None => Error::new(ErrorCode::Tls, error.detail),
                        });
                    }
                }
            }
        };

        if params.active_mode {
            stream = stream.active_mode(ACTIVE_MODE_TIMEOUT);
        } else if ipv6 {
            stream.set_mode(Mode::ExtendedPassive);
        }
        // Ignore the address in the reply to PASV and always connect to the
        // host of the control connection. This helps with servers behind NAT
        // and stops malicious servers from directing us to third parties.
        stream.set_passive_nat_workaround(true);
        if params.encoding == NameEncoding::Windows1252 {
            stream.set_encoding(Windows1252).await;
        }

        with_timeout(timeout, stream.login(params.username.as_str(), params.password.as_str()))
            .await?;

        // FEAT is optional, very old servers answer with an error.
        let features = with_timeout(timeout, stream.feat()).await.unwrap_or_default();
        let has = |name: &str| features.keys().any(|key| key.eq_ignore_ascii_case(name));
        if params.encoding == NameEncoding::Utf8 && has("UTF8") {
            // Some servers only use UTF-8 after being asked to do so.
            let _ = with_timeout(timeout, stream.opts("UTF8", Some("ON"))).await;
        }
        // Permissions are often available, but only sent on request.
        let facts = features
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("MLST"))
            .and_then(|(_, facts)| wanted_facts(facts.as_deref()?));
        if let Some(facts) = facts {
            let _ = with_timeout(timeout, stream.opts("MLST", Some(facts))).await;
        }
        // Without binary mode the server would convert line endings and
        // thereby destroy everything except text files.
        with_timeout(timeout, stream.transfer_type(FileType::Binary)).await?;

        Ok(Self {
            stream,
            timeout,
            broken: false,
            has_mlsd: has("MLST") || has("MLSD"),
            has_mfmt: has("MFMT"),
            has_size: has("SIZE"),
            list_hidden: params.list_hidden,
        })
    }

    /// Marks the connection as broken if an error suggests that the command
    /// sequence was interrupted.
    fn check<T>(&mut self, result: Result<T>) -> Result<T> {
        if let Err(error) = &result
            && matches!(
                error.code,
                ErrorCode::Connection
                    | ErrorCode::Timeout
                    | ErrorCode::Cancelled
                    | ErrorCode::Tls
                    | ErrorCode::Io
            )
        {
            self.broken = true;
        }
        result
    }

    pub async fn home(&mut self) -> Result<String> {
        let result = with_timeout(self.timeout, self.stream.pwd()).await;
        self.check(result)
    }

    pub async fn list(&mut self, path: &str) -> Result<Vec<FileEntry>> {
        // Changing into the directory first is more compatible than passing the
        // path to LIST: many servers treat spaces or a leading "-" as options.
        let result = with_timeout(self.timeout, self.stream.cwd(path)).await;
        self.check(result)?;

        if self.has_mlsd {
            let result = with_timeout(self.timeout, self.stream.mlsd(None)).await;
            let lines = self.check(result)?;
            return Ok(lines.iter().filter_map(|line| parse_mlsd(line)).collect());
        }
        let options = self.list_hidden.then_some("-a");
        let result = with_timeout(self.timeout, self.stream.list(options)).await;
        let lines = self.check(result)?;
        Ok(lines.iter().filter_map(|line| parse_list(line)).collect())
    }

    pub async fn stat_file(&mut self, path: &str) -> Result<Option<FileFacts>> {
        let size = with_timeout(self.timeout, self.stream.size(path)).await;
        match self.check(size) {
            Ok(size) => {
                let time = with_timeout(self.timeout, self.stream.mdtm(path)).await;
                let modified = self.check(time).ok().and_then(|time| {
                    // MDTM is defined to be in UTC (RFC 3659).
                    Some(TimeZone::UTC.to_timestamp(time).ok()?.as_second())
                });
                Ok(Some(FileFacts { size: Some(size as u64), modified }))
            }
            Err(error) if self.broken => Err(error),
            Err(error) if self.has_size && error.code == ErrorCode::NotFound => Ok(None),
            // SIZE is optional, too. Look into the parent directory instead.
            Err(_) => {
                let name = path.rsplit('/').next().unwrap_or(path);
                let entries = match self.list(&names::remote_parent(path)).await {
                    Ok(entries) => entries,
                    Err(error) if self.broken => return Err(error),
                    Err(_) => return Ok(None),
                };
                Ok(entries
                    .into_iter()
                    .find(|entry| entry.name == name)
                    .map(|entry| FileFacts { size: entry.size, modified: entry.modified }))
            }
        }
    }

    pub async fn create_dir(&mut self, path: &str) -> Result<()> {
        let result = with_timeout(self.timeout, self.stream.mkdir(path)).await;
        self.check(result)
    }

    pub async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let result = with_timeout(self.timeout, self.stream.rename(from, to)).await;
        self.check(result)
    }

    pub async fn remove_file(&mut self, path: &str) -> Result<()> {
        let result = with_timeout(self.timeout, self.stream.rm(path)).await;
        self.check(result)
    }

    pub async fn remove_dir(&mut self, path: &str) -> Result<()> {
        let result = with_timeout(self.timeout, self.stream.rmdir(path)).await;
        self.check(result)
    }

    pub async fn chmod(&mut self, path: &str, mode: u32) -> Result<()> {
        let command = format!("CHMOD {mode:03o} {path}");
        let result = with_timeout(self.timeout, self.stream.site(command)).await;
        self.check(result).map(drop)
    }

    pub async fn set_modified(&mut self, path: &str, modified: i64) {
        if !self.has_mfmt {
            return;
        }
        let Some(time) = format_mfmt(modified) else { return };
        let command = format!("MFMT {time} {path}");
        let result =
            with_timeout(self.timeout, self.stream.custom_command(command, &[Status::File])).await;
        let _ = self.check(result);
    }

    pub async fn download<W: AsyncWrite + Unpin>(
        &mut self,
        path: &str,
        offset: u64,
        writer: &mut W,
        control: &TransferControl<'_>,
    ) -> Result<u64> {
        let result = async {
            if offset > 0 {
                let offset = usize::try_from(offset).map_err(Error::invalid)?;
                self.stream.resume_transfer(offset).await?;
            }
            let mut data = with_timeout(self.timeout, self.stream.retr_as_stream(path)).await?;
            let copied = pump(&mut data, writer, control).await?;
            // The final reply of the server is the only proof that the file is
            // complete rather than cut off by a lost connection.
            with_timeout(self.timeout, data.finish()).await?;
            Ok(copied)
        }
        .await;
        self.check(result)
    }

    pub async fn upload<R: AsyncRead + Unpin>(
        &mut self,
        path: &str,
        offset: u64,
        reader: &mut R,
        control: &TransferControl<'_>,
    ) -> Result<u64> {
        let result = async {
            let mut data = if offset > 0 {
                with_timeout(self.timeout, self.stream.append_with_stream(path)).await?
            } else {
                with_timeout(self.timeout, self.stream.put_with_stream(path)).await?
            };
            let copied = pump(reader, &mut data, control).await?;
            with_timeout(self.timeout, data.flush()).await?;
            with_timeout(self.timeout, data.finish()).await?;
            Ok(copied)
        }
        .await;
        self.check(result)
    }

    pub async fn keep_alive(&mut self) -> Result<()> {
        let result = with_timeout(self.timeout, self.stream.noop()).await;
        self.check(result)
    }

    pub fn is_usable(&self) -> bool {
        !self.broken
    }

    pub async fn disconnect(mut self) {
        if !self.broken {
            let _ = tokio::time::timeout(Duration::from_secs(2), self.stream.quit()).await;
        }
    }
}

/// Selects the useful facts from the list a server offers for `MLSD`, e.g.
/// `type*;size*;modify*;perm*;unix.mode;`. An asterisk marks active facts.
fn wanted_facts(offered: &str) -> Option<String> {
    let wanted = ["type", "size", "modify", "unix.mode"];
    let facts: String = offered
        .split(';')
        .map(|fact| fact.trim().trim_end_matches('*'))
        .filter(|fact| wanted.contains(&fact.to_ascii_lowercase().as_str()))
        .map(|fact| format!("{fact};"))
        .collect();
    (!facts.is_empty()).then_some(facts)
}

/// Converts Unix time into the format of `MFMT`: `YYYYMMDDHHMMSS` in UTC.
fn format_mfmt(modified: i64) -> Option<String> {
    Some(Timestamp::from_second(modified).ok()?.strftime("%Y%m%d%H%M%S").to_string())
}

/// Parses one line of an `MLSD` listing, e.g.
/// `type=file;size=42;modify=20240102030405; name`.
///
/// Only the name is indispensable. Facts that cannot be understood are left
/// out, because a file without date is better than a file that is missing.
fn parse_mlsd(line: &str) -> Option<FileEntry> {
    // The first space ends the facts; the name itself may contain more.
    let (facts, name) = line.split_once(' ')?;
    if !names::is_valid_remote_name(name) {
        return None;
    }
    let mut entry = FileEntry {
        name: name.to_owned(),
        kind: EntryKind::File,
        size: None,
        modified: None,
        permissions: None,
    };
    for fact in facts.split(';') {
        let Some((key, value)) = fact.split_once('=') else { continue };
        let value = value.to_ascii_lowercase();
        match key.to_ascii_lowercase().as_str() {
            "type" => {
                entry.kind = match value.as_str() {
                    "file" => EntryKind::File,
                    "dir" => EntryKind::Directory,
                    // The directory itself and its parent.
                    "cdir" | "pdir" => return None,
                    // Links have no standard notation: "OS.unix=slink:/target",
                    // "OS.unix=symlink" and "link" are all in use.
                    link if link.contains("link") => EntryKind::FileLink,
                    _ => EntryKind::Other,
                }
            }
            "size" => entry.size = value.parse().ok(),
            "modify" => {
                // Fractions of a second may follow after a dot.
                let time = value.get(..14).unwrap_or_default();
                entry.modified = DateTime::strptime("%Y%m%d%H%M%S", time)
                    .and_then(|time| TimeZone::UTC.to_timestamp(time))
                    .map(|time| time.as_second())
                    .ok();
            }
            "unix.mode" => {
                // Some servers write "0o644" instead of "0644".
                let digits = value.trim_start_matches("0o");
                entry.permissions = u32::from_str_radix(digits, 8).ok().map(|mode| mode & 0o7777);
            }
            _ => {}
        }
    }
    if entry.kind != EntryKind::File {
        entry.size = None;
    }
    Some(entry)
}

/// Parses one line of a `LIST` listing in Unix or DOS format.
fn parse_list(line: &str) -> Option<FileEntry> {
    if let Ok(file) = ListParser::parse_posix(line) {
        return to_entry(&file, true);
    }
    ListParser::parse_dos(line).ok().and_then(|file| to_entry(&file, false))
}

/// Converts a parsed line; returns `None` for names that are not acceptable.
fn to_entry(file: &ListedFile, has_permissions: bool) -> Option<FileEntry> {
    if !names::is_valid_remote_name(file.name()) {
        return None;
    }
    let kind = if file.is_directory() {
        EntryKind::Directory
    } else if file.is_symlink() {
        EntryKind::FileLink
    } else {
        EntryKind::File
    };
    let permissions = has_permissions.then(|| {
        [PosixPexQuery::Owner, PosixPexQuery::Group, PosixPexQuery::Others].into_iter().fold(
            0,
            |mode, who| {
                let bits = u32::from(file.can_read(who)) << 2
                    | u32::from(file.can_write(who)) << 1
                    | u32::from(file.can_execute(who));
                mode << 3 | bits
            },
        )
    });
    let modified = file
        .modified()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|time| time.as_secs() as i64)
        // The parser uses the epoch for "unknown".
        .filter(|&seconds| seconds > 0);
    Some(FileEntry {
        name: file.name().to_owned(),
        kind,
        size: file.is_file().then_some(file.size() as u64),
        modified,
        permissions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mlsd_lines() {
        let entry =
            parse_mlsd("type=file;size=42;modify=20240102030405;UNIX.mode=0644; a; b.txt").unwrap();
        assert_eq!(entry.name, "a; b.txt");
        assert_eq!(entry.size, Some(42));
        assert_eq!(entry.permissions, Some(0o644));
        assert_eq!(entry.modified, Some(1_704_164_645));
        assert!(parse_mlsd("type=cdir;modify=20240102030405; /srv/ftp").is_none());
        assert!(parse_mlsd("type=pdir;modify=20240102030405; ..").is_none());
        // Path traversal attempts of a malicious server are dropped.
        assert!(parse_mlsd("type=file;size=1; ../../evil").is_none());
        let link = parse_mlsd("type=OS.unix=slink:/etc;size=4; link").unwrap();
        assert_eq!((link.kind, link.name.as_str()), (EntryKind::FileLink, "link"));
        assert_eq!(parse_mlsd("type=dir; plain").unwrap().permissions, None);
        // Unusual or broken facts do not hide the file.
        let odd = parse_mlsd("type=file;size=x;modify=0;unix.mode=0o600; odd").unwrap();
        assert_eq!((odd.size, odd.modified, odd.permissions), (None, None, Some(0o600)));
    }

    #[test]
    fn list_lines() {
        let entry =
            parse_list("-rw-r--r--    1 0        0            1234 Jan 02  2023 read me.txt")
                .unwrap();
        assert_eq!((entry.name.as_str(), entry.size), ("read me.txt", Some(1234)));
        let entry = parse_list("10-19-20  03:19PM <DIR> pub").unwrap();
        assert_eq!((entry.name.as_str(), entry.kind), ("pub", EntryKind::Directory));
        assert!(parse_list("total 12").is_none());
    }

    #[test]
    fn mlst_facts() {
        let offered = " Type*;Size*;Modify*;Perm*;Unique*;UNIX.mode;";
        assert_eq!(wanted_facts(offered).unwrap(), "Type;Size;Modify;UNIX.mode;");
        assert_eq!(wanted_facts(""), None);
    }

    #[test]
    fn mfmt_format() {
        assert_eq!(format_mfmt(1_704_164_645).unwrap(), "20240102030405");
    }
}
