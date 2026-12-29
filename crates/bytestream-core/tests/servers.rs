//! Tests against real FTP and SSH servers.
//!
//! They are ignored by default, because they need the servers started by
//! `scripts/start-test-servers.sh`.

use std::{
    path::Path,
    sync::{Arc, atomic::AtomicU64},
    time::Duration,
};

use bytestream_core::{
    ErrorCode,
    events::EventSink,
    policy::ConflictPolicy,
    rate::RateLimiter,
    remote::{ConnectParams, EntryKind, Protocol, RemoteClient, TransferControl},
    settings::{Settings, SharedSettings},
    transfer::{Connection, Direction, Source, TransferManager, TransferState},
    trust::TrustStore,
};
use tokio_util::sync::CancellationToken;

const TIMEOUT: Duration = Duration::from_secs(10);

fn params(protocol: Protocol, port: u16) -> ConnectParams {
    ConnectParams {
        protocol,
        host: "127.0.0.1".into(),
        port,
        username: "bstest".into(),
        password: "bytestream-test".into(),
        ..Default::default()
    }
}

/// vsftpd with enforced TLS, pyftpdlib without TLS and OpenSSH.
fn servers() -> [ConnectParams; 3] {
    [
        params(Protocol::FtpsExplicit, 2121),
        params(Protocol::Ftp, 2122),
        params(Protocol::Sftp, 2222),
    ]
}

/// Connects like a user who accepts the presented certificate or host key.
async fn connect(params: &ConnectParams, trust: &TrustStore) -> RemoteClient {
    bytestream_core::init_crypto();
    match RemoteClient::connect(params, trust, TIMEOUT).await {
        Ok(client) => client,
        Err(error) => {
            let prompt = error.trust.unwrap_or_else(|| panic!("{params:?}: {}", error.detail));
            trust.trust(&prompt.endpoint, &prompt.fingerprint).unwrap();
            RemoteClient::connect(params, trust, TIMEOUT).await.unwrap()
        }
    }
}

/// Creates an empty folder for one test on the server.
async fn test_folder(client: &mut RemoteClient, name: &str) -> String {
    let folder = format!("{}/{name}", client.home().await.unwrap());
    let _ = client.remove_dir_all(&folder, &CancellationToken::new()).await;
    client.create_dir_all(&folder).await.unwrap();
    folder
}

#[tokio::test]
#[ignore = "needs scripts/start-test-servers.sh"]
async fn identities_must_be_confirmed() {
    bytestream_core::init_crypto();
    let trust = TrustStore::in_memory();
    let [ftps, _, sftp] = servers();

    let error = RemoteClient::connect(&ftps, &trust, TIMEOUT).await.err().unwrap();
    assert_eq!(error.code, ErrorCode::UntrustedCertificate);
    let prompt = error.trust.unwrap();
    assert_eq!(prompt.subject, "CN=Bytestream Test");
    assert!(prompt.valid_until > prompt.valid_from);

    let error = RemoteClient::connect(&sftp, &trust, TIMEOUT).await.err().unwrap();
    assert_eq!(error.code, ErrorCode::UnknownHostKey);
    let prompt = error.trust.unwrap();
    // Simulates a server that suddenly presents a different key.
    trust.trust(&prompt.endpoint, "SHA256:other").unwrap();
    let error = RemoteClient::connect(&sftp, &trust, TIMEOUT).await.err().unwrap();
    assert_eq!(error.code, ErrorCode::HostKeyChanged);
    assert_eq!(error.trust.unwrap().previous.unwrap(), "SHA256:other");
}

#[tokio::test]
#[ignore = "needs scripts/start-test-servers.sh"]
async fn wrong_password_and_key_login() {
    let trust = TrustStore::in_memory();
    for mut params in servers() {
        connect(&params, &trust).await.disconnect().await;
        params.password = "wrong".into();
        let error = RemoteClient::connect(&params, &trust, TIMEOUT).await.err().unwrap();
        assert_eq!(error.code, ErrorCode::Auth, "{params:?}: {error}");
    }

    let mut params = params(Protocol::Sftp, 2222);
    params.key_file = "/tmp/bytestream-test-servers/user_key".into();
    params.password = "key-passphrase".into();
    connect(&params, &trust).await.disconnect().await;
    params.password = String::new();
    let error = RemoteClient::connect(&params, &trust, TIMEOUT).await.err().unwrap();
    assert_eq!(error.code, ErrorCode::Auth);
}

#[tokio::test]
#[ignore = "needs scripts/start-test-servers.sh"]
async fn file_operations() {
    let trust = TrustStore::in_memory();
    for params in servers() {
        // Only shown if the test fails; tells which server was involved.
        println!("testing {:?} on port {}", params.protocol, params.port);
        let mut client = connect(&params, &trust).await;
        let folder = test_folder(&mut client, "operations").await;
        let limiter = RateLimiter::new(0);
        let control = TransferControl {
            cancel: CancellationToken::new(),
            limiter: &limiter,
            progress: Arc::new(AtomicU64::new(0)),
            idle_timeout: TIMEOUT,
        };

        // Names with spaces, umlauts and a leading dash are typical pitfalls.
        let sub = format!("{folder}/-a b ü");
        client.create_dir_all(&format!("{sub}/x/y")).await.unwrap();
        let file = format!("{sub}/täst file.txt");
        client.upload(&file, 0, &mut &b"hello "[..], &control).await.unwrap();
        client.upload(&file, 6, &mut &b"world"[..], &control).await.unwrap();
        assert_eq!(client.stat_file(&file).await.unwrap().unwrap().size, Some(11));
        assert!(client.stat_file(&format!("{sub}/none")).await.unwrap().is_none());
        let mut data = Vec::new();
        client.download(&file, 4, &mut data, &control).await.unwrap();
        assert_eq!(data, b"o world");

        client.chmod(&file, 0o640).await.unwrap();
        client.set_modified(&file, 1_600_000_000).await;
        client.rename(&file, &format!("{sub}/renamed")).await.unwrap();
        let mut entries = client.list(&sub).await.unwrap();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(entries.len(), 2, "{params:?}: {entries:?}");
        assert_eq!((entries[0].name.as_str(), entries[0].size), ("renamed", Some(11)));
        assert_eq!(entries[0].permissions, Some(0o640), "{params:?}");
        assert_eq!((entries[1].name.as_str(), entries[1].kind), ("x", EntryKind::Directory));

        let error = client.list(&format!("{folder}/none")).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound, "{params:?}");
        assert!(client.is_usable());
        client.remove_dir_all(&folder, &CancellationToken::new()).await.unwrap();
        assert!(client.list(&folder).await.is_err());
        client.disconnect().await;
    }
}

/// Waits until the queue has `count` items and all of them have ended.
async fn wait(manager: &TransferManager, count: usize) {
    for _ in 0..400 {
        let items = manager.list();
        let active = |state| matches!(state, TransferState::Pending | TransferState::Running);
        if items.len() >= count && !items.iter().any(|item| active(item.state)) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the queue did not finish: {:?}", manager.list());
}

fn folder_source(path: String) -> Vec<Source> {
    let name = Path::new(&path).file_name().unwrap().to_str().unwrap().to_owned();
    vec![Source { path, name, kind: EntryKind::Directory, size: None, modified: None }]
}

#[tokio::test]
#[ignore = "needs scripts/start-test-servers.sh"]
async fn transfer_queue() {
    let trust = Arc::new(TrustStore::in_memory());
    for params in servers() {
        let mut client = connect(&params, &trust).await;
        let remote = test_folder(&mut client, "queue").await;
        let connection = Connection {
            key: "test".into(),
            label: "test".into(),
            params: Arc::new(params),
            site_id: None,
        };
        let settings = Arc::new(SharedSettings::new(Settings::default()));
        let state = tempfile::tempdir().unwrap();
        let manager = TransferManager::new(
            state.path().join("queue.json"),
            settings.clone(),
            trust.clone(),
            EventSink::null(),
        );

        // Upload a folder tree with a large, an empty and several small files.
        let local = tempfile::tempdir().unwrap();
        let source = local.path().join("tree");
        std::fs::create_dir_all(source.join("sub/empty")).unwrap();
        let big: Vec<u8> = (0..3_000_000u32).map(|n| (n * 7 % 251) as u8).collect();
        std::fs::write(source.join("big.bin"), &big).unwrap();
        std::fs::write(source.join("sub/zero"), "").unwrap();
        for n in 0..10 {
            std::fs::write(source.join(format!("sub/{n}.txt")), format!("file {n}")).unwrap();
        }
        let upload = |policy| {
            let sources = folder_source(source.to_str().unwrap().into());
            manager.enqueue(connection.clone(), Direction::Upload, sources, remote.clone(), policy);
        };
        upload(ConflictPolicy::Overwrite);
        wait(&manager, 12).await;
        let states: Vec<_> = manager.list().iter().map(|item| item.state).collect();
        assert!(states.iter().all(|s| *s == TransferState::Completed), "{:?}", manager.list());

        // A second time everything is complete already.
        upload(ConflictPolicy::Resume);
        wait(&manager, 24).await;
        let skipped = manager.list().iter().filter(|i| i.state == TransferState::Skipped).count();
        // The empty file is "resumed" by writing it again or skipped.
        assert!(skipped >= 11, "{:?}", manager.list());
        manager.remove(&manager.list().iter().map(|item| item.id).collect::<Vec<_>>());

        // Download with a pause in the middle.
        settings.set(Settings { download_limit_kib: 1500, ..Default::default() });
        let target = local.path().join("back");
        manager.enqueue(
            connection.clone(),
            Direction::Download,
            folder_source(format!("{remote}/tree")),
            target.to_str().unwrap().into(),
            ConflictPolicy::Overwrite,
        );
        tokio::time::sleep(Duration::from_millis(1300)).await;
        let ids: Vec<_> = manager.list().iter().map(|item| item.id).collect();
        manager.pause(&ids);
        tokio::time::sleep(Duration::from_millis(500)).await;
        let paused = manager.list();
        let paused = paused.iter().find(|item| item.remote_path.ends_with("big.bin")).unwrap();
        assert_eq!(paused.state, TransferState::Paused);
        let partial = std::fs::metadata(&paused.local_path).unwrap().len();
        assert!(partial > 0 && partial < big.len() as u64, "{partial}");
        settings.set(Settings::default());

        // Restart the program: everything is still there except the password.
        manager.save();
        drop(manager);
        let queue_file = state.path().join("queue.json");
        let saved = std::fs::read_to_string(&queue_file).unwrap();
        assert!(!saved.contains("bytestream-test"), "the password must not be saved");
        let manager = TransferManager::new(queue_file, settings, trust.clone(), EventSink::null());
        assert_eq!(manager.locked(&ids).len(), 1);
        manager.resume(&ids);
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(manager.list().iter().all(|i| i.state != TransferState::Running));
        manager.unlock(&connection.params);
        assert!(manager.locked(&ids).is_empty());
        manager.resume(&ids);
        // Items completed before the restart are not kept.
        let count = manager.list().len();
        assert!((1..=12).contains(&count), "{count}");
        wait(&manager, count).await;
        assert!(manager.list().iter().all(|i| i.state == TransferState::Completed));
        assert_eq!(std::fs::read(target.join("tree/big.bin")).unwrap(), big);
        assert_eq!(std::fs::read_to_string(target.join("tree/sub/7.txt")).unwrap(), "file 7");
        assert!(target.join("tree/sub/empty").is_dir());
        client.disconnect().await;
    }
}
