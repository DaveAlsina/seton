use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::active_context::ActiveContext;

pub const IPC_PROTOCOL_VERSION: u32 = 1;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturePrefill {
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub urls: Vec<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub sticky: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_context: Option<ActiveContext>,
}

impl CapturePrefill {
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
            && self.urls.is_empty()
            && self.text.as_deref().is_none_or(|t| t.is_empty())
            && self.sticky.is_none()
            && self.active_context.is_none()
    }

    /// True when the caller did not pass any explicit CLI prefill flags
    /// (`--tag`, `--url`, `--text`, `--sticky`). Passive `active_context`
    /// snapshots do not suppress toggle-to-close behavior.
    pub fn has_explicit_prefill(&self) -> bool {
        !self.tags.is_empty()
            || !self.urls.is_empty()
            || self.text.as_deref().is_some_and(|t| !t.is_empty())
            || self.sticky.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcCommand {
    ShowMain,
    Capture {
        #[serde(default = "default_true")]
        toggle: bool,
        #[serde(default)]
        prefill: CapturePrefill,
    },
    CloseCapture,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcRequest {
    pub v: u32,
    #[serde(flatten)]
    pub cmd: IpcCommand,
}

impl IpcRequest {
    pub fn show_main() -> Self {
        Self {
            v: IPC_PROTOCOL_VERSION,
            cmd: IpcCommand::ShowMain,
        }
    }

    pub fn capture(toggle: bool, prefill: CapturePrefill) -> Self {
        Self {
            v: IPC_PROTOCOL_VERSION,
            cmd: IpcCommand::Capture { toggle, prefill },
        }
    }

    pub fn close_capture() -> Self {
        Self {
            v: IPC_PROTOCOL_VERSION,
            cmd: IpcCommand::CloseCapture,
        }
    }
}

/// An incoming IPC request delivered to the UI thread, paired with an optional
/// completion acknowledgment channel (used by `CloseCapture` so the IPC thread
/// only replies `ok` once the UI thread has actually processed the close).
pub struct IncomingIpcRequest {
    pub request: IpcRequest,
    ack: Option<std::sync::mpsc::Sender<()>>,
}

impl IncomingIpcRequest {
    pub fn new(request: IpcRequest, ack: Option<std::sync::mpsc::Sender<()>>) -> Self {
        Self { request, ack }
    }

    pub fn into_parts(self) -> (IpcRequest, Option<std::sync::mpsc::Sender<()>>) {
        (self.request, self.ack)
    }

    pub fn acknowledge(self) {
        if let Some(ack) = self.ack {
            let _ = ack.send(());
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl IpcResponse {
    pub fn ok() -> Self {
        Self {
            ok: true,
            error: None,
        }
    }

    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(message.into()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendOutcome {
    /// Request was accepted by the running primary instance.
    Delivered,
    /// The primary instance exited and released the vault lock while we were
    /// connecting; the caller should retry `acquire` to become the new primary.
    PrimaryGone,
}

pub enum Acquired {
    Primary(PrimaryInstance),
    Client(InstanceClient),
}

pub struct PrimaryInstance {
    guard: PrimaryGuard,
    requests: mpsc::UnboundedReceiver<IncomingIpcRequest>,
}

impl PrimaryInstance {
    pub fn into_parts(self) -> (PrimaryGuard, mpsc::UnboundedReceiver<IncomingIpcRequest>) {
        (self.guard, self.requests)
    }
}

#[cfg(unix)]
mod platform {
    use std::fs::{File, OpenOptions, TryLockError};
    use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    use serde::{Deserialize, Serialize};
    use sha2::{Digest, Sha256};
    use tokio::sync::mpsc;

    use super::{
        Acquired, IPC_PROTOCOL_VERSION, IncomingIpcRequest, IpcCommand, IpcRequest, IpcResponse,
        PrimaryInstance, SendOutcome,
    };
    use crate::error::{CoreError, CoreResult};
    use crate::paths::AppPaths;

    const LOCK_FILE_NAME: &str = "seton.instance";
    const MAX_REQUEST_BYTES: u64 = 64 * 1024;
    const IO_TIMEOUT: Duration = Duration::from_millis(500);
    const CLOSE_ACK_TIMEOUT: Duration = Duration::from_millis(400);
    const CONNECT_RETRIES: usize = 40;
    const CONNECT_RETRY_DELAY: Duration = Duration::from_millis(50);
    /// Conservative cap below the 104-byte (macOS) / 108-byte (Linux) `sun_path` limit.
    const MAX_SOCKET_PATH_LEN: usize = 96;

    #[derive(Debug, Serialize, Deserialize)]
    struct Rendezvous {
        pid: u32,
        socket: PathBuf,
    }

    #[derive(Clone)]
    pub struct PrimaryStopHandle {
        socket_path: PathBuf,
        stop: Arc<AtomicBool>,
    }

    impl PrimaryStopHandle {
        /// Stops accepting new IPC connections and removes the socket file.
        /// Safe to call multiple times (e.g., early in `on_app_quit` and again on drop).
        pub fn stop_accepting(&self) {
            if self.stop.swap(true, Ordering::SeqCst) {
                return;
            }
            // Wake the blocking accept loop so the thread exits promptly.
            let _ = UnixStream::connect(&self.socket_path);
            let _ = std::fs::remove_file(&self.socket_path);
        }
    }

    pub struct PrimaryGuard {
        _lock_file: File,
        stop_handle: PrimaryStopHandle,
    }

    impl PrimaryGuard {
        pub fn socket_path(&self) -> &Path {
            &self.stop_handle.socket_path
        }

        pub fn stop_handle(&self) -> PrimaryStopHandle {
            self.stop_handle.clone()
        }

        pub fn stop_accepting(&self) {
            self.stop_handle.stop_accepting();
        }
    }

    impl Drop for PrimaryGuard {
        fn drop(&mut self) {
            self.stop_handle.stop_accepting();
        }
    }

    pub struct InstanceClient {
        lock_path: PathBuf,
    }

    impl InstanceClient {
        /// Sends a single IPC request to the running primary instance.
        /// Retries briefly while a cold-starting primary finishes binding.
        /// If the primary exits and releases the vault lock during retries,
        /// returns `Ok(SendOutcome::PrimaryGone)` so the caller can re-acquire.
        pub fn send(&self, request: &IpcRequest) -> CoreResult<SendOutcome> {
            let mut last_pid: Option<u32> = None;
            let mut last_err: Option<String> = None;

            for attempt in 0..CONNECT_RETRIES {
                if let Some(rendezvous) = read_rendezvous(&self.lock_path) {
                    last_pid = Some(rendezvous.pid);
                    match send_once(&rendezvous.socket, request) {
                        Ok(()) => return Ok(SendOutcome::Delivered),
                        Err(SendError::Connect(err)) => {
                            last_err = Some(err.to_string());
                            if lock_is_available(&self.lock_path) {
                                return Ok(SendOutcome::PrimaryGone);
                            }
                        }
                        Err(SendError::Protocol(msg)) => {
                            return Err(CoreError::Runtime(msg));
                        }
                        Err(SendError::Io(err)) => {
                            return Err(CoreError::Runtime(format!(
                                "Seton is running (pid {}) but IPC failed: {err}",
                                rendezvous.pid
                            )));
                        }
                    }
                } else if lock_is_available(&self.lock_path) {
                    return Ok(SendOutcome::PrimaryGone);
                }

                if attempt + 1 < CONNECT_RETRIES {
                    thread::sleep(CONNECT_RETRY_DELAY);
                }
            }

            let detail = match (last_pid, last_err) {
                (Some(pid), Some(err)) => {
                    format!("Seton is running but not responding (pid {pid}): {err}")
                }
                (Some(pid), None) => format!("Seton is running but not responding (pid {pid})"),
                (None, Some(err)) => format!("Seton is running but socket is unavailable: {err}"),
                (None, None) => {
                    "Seton is running but did not publish its IPC socket in time".into()
                }
            };
            Err(CoreError::Runtime(detail))
        }

        /// Attempts to close the running primary's quick-capture window via IPC.
        /// If the primary's UI thread is hung and does not acknowledge within the
        /// timeout, terminates the primary process (only while it still holds the
        /// vault lock) so any exclusive keyboard grab is released immediately.
        pub fn close_or_kill(&self) -> CoreResult<()> {
            let req = IpcRequest::close_capture();
            if let Some(rendezvous) = read_rendezvous(&self.lock_path) {
                match send_once(&rendezvous.socket, &req) {
                    Ok(()) => return Ok(()),
                    Err(_) if lock_is_available(&self.lock_path) => return Ok(()),
                    Err(_) => {
                        if !lock_is_available(&self.lock_path) {
                            terminate_pid(rendezvous.pid, &self.lock_path);
                        }
                        return Ok(());
                    }
                }
            }
            Ok(())
        }
    }

    fn terminate_pid(pid: u32, lock_path: &Path) {
        if pid == 0 || pid == std::process::id() {
            return;
        }
        let pid_str = pid.to_string();
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &pid_str])
            .status();
        for _ in 0..15 {
            if lock_is_available(lock_path) {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        if !lock_is_available(lock_path) {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &pid_str])
                .status();
            for _ in 0..10 {
                if lock_is_available(lock_path) {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
    }

    fn lock_is_available(lock_path: &Path) -> bool {
        let Ok(file) = OpenOptions::new().read(true).write(true).open(lock_path) else {
            return false;
        };
        file.try_lock().is_ok()
    }

    enum SendError {
        Connect(std::io::Error),
        Io(std::io::Error),
        Protocol(String),
    }

    fn send_once(socket_path: &Path, request: &IpcRequest) -> Result<(), SendError> {
        let mut stream = UnixStream::connect(socket_path).map_err(SendError::Connect)?;
        stream
            .set_read_timeout(Some(IO_TIMEOUT))
            .map_err(SendError::Io)?;
        stream
            .set_write_timeout(Some(IO_TIMEOUT))
            .map_err(SendError::Io)?;

        let mut payload = serde_json::to_vec(request)
            .map_err(|err| SendError::Protocol(format!("failed to encode IPC request: {err}")))?;
        payload.push(b'\n');
        stream.write_all(&payload).map_err(SendError::Io)?;
        stream.flush().map_err(SendError::Io)?;

        let mut reader = BufReader::new(stream.take(MAX_REQUEST_BYTES));
        let mut line = String::new();
        let bytes = reader.read_line(&mut line).map_err(SendError::Io)?;
        if bytes == 0 {
            return Err(SendError::Protocol(
                "Seton closed the IPC connection without replying".into(),
            ));
        }

        let response: IpcResponse = serde_json::from_str(line.trim()).map_err(|err| {
            SendError::Protocol(format!("invalid IPC response from Seton: {err}"))
        })?;

        if response.ok {
            Ok(())
        } else {
            Err(SendError::Protocol(
                response
                    .error
                    .unwrap_or_else(|| "Seton rejected the IPC request".into()),
            ))
        }
    }

    pub fn acquire(paths: &AppPaths) -> CoreResult<Acquired> {
        paths.ensure_dirs()?;
        let canonical_dir = std::fs::canonicalize(&paths.data_dir)?;
        let owner_uid = std::fs::metadata(&canonical_dir)?.uid();
        let lock_path = canonical_dir.join(LOCK_FILE_NAME);

        let mut lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;

        match lock_file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Ok(Acquired::Client(InstanceClient { lock_path }));
            }
            Err(TryLockError::Error(err)) => {
                return Err(CoreError::Runtime(format!(
                    "failed to lock Seton vault at {}: {err}",
                    lock_path.display()
                )));
            }
        }

        let socket_path = derive_socket_path(&canonical_dir, owner_uid)?;
        if let Some(parent) = socket_path.parent() {
            ensure_private_dir(parent, owner_uid)?;
        }

        // Safe: we hold the exclusive vault lock, so any leftover socket file is stale.
        if socket_path.exists() {
            std::fs::remove_file(&socket_path).map_err(|err| {
                CoreError::Runtime(format!(
                    "failed to remove stale IPC socket {}: {err}",
                    socket_path.display()
                ))
            })?;
        }

        let listener = UnixListener::bind(&socket_path).map_err(|err| {
            CoreError::Runtime(format!(
                "failed to bind IPC socket {}: {err}",
                socket_path.display()
            ))
        })?;
        std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600)).map_err(
            |err| {
                let _ = std::fs::remove_file(&socket_path);
                CoreError::Runtime(format!(
                    "failed to restrict IPC socket permissions on {}: {err}",
                    socket_path.display()
                ))
            },
        )?;

        write_rendezvous(
            &mut lock_file,
            &Rendezvous {
                pid: std::process::id(),
                socket: socket_path.clone(),
            },
        )?;

        let (tx, rx) = mpsc::unbounded_channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);

        thread::Builder::new()
            .name("seton-ipc".into())
            .spawn(move || accept_loop(listener, tx, thread_stop))
            .map_err(|err| CoreError::Runtime(format!("failed to start IPC thread: {err}")))?;

        Ok(Acquired::Primary(PrimaryInstance {
            guard: PrimaryGuard {
                _lock_file: lock_file,
                stop_handle: PrimaryStopHandle { socket_path, stop },
            },
            requests: rx,
        }))
    }

    fn accept_loop(
        listener: UnixListener,
        tx: mpsc::UnboundedSender<IncomingIpcRequest>,
        stop: Arc<AtomicBool>,
    ) {
        for incoming in listener.incoming() {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let Ok(stream) = incoming else {
                continue;
            };
            if stop.load(Ordering::SeqCst) {
                break;
            }
            handle_connection(stream, &tx);
        }
    }

    fn handle_connection(mut stream: UnixStream, tx: &mpsc::UnboundedSender<IncomingIpcRequest>) {
        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

        let response = match read_request(&mut stream) {
            Ok(req) => {
                if req.v != IPC_PROTOCOL_VERSION {
                    IpcResponse::err(format!(
                        "IPC protocol version mismatch (got {}, expected {}); restart Seton",
                        req.v, IPC_PROTOCOL_VERSION
                    ))
                } else if matches!(req.cmd, IpcCommand::CloseCapture) {
                    let (ack_tx, ack_rx) = std::sync::mpsc::channel();
                    if tx.send(IncomingIpcRequest::new(req, Some(ack_tx))).is_ok() {
                        match ack_rx.recv_timeout(CLOSE_ACK_TIMEOUT) {
                            Ok(()) => IpcResponse::ok(),
                            Err(_) => IpcResponse::err(
                                "Seton UI thread did not respond to close request in time",
                            ),
                        }
                    } else {
                        IpcResponse::err("Seton is shutting down")
                    }
                } else if tx.send(IncomingIpcRequest::new(req, None)).is_ok() {
                    IpcResponse::ok()
                } else {
                    IpcResponse::err("Seton is shutting down")
                }
            }
            Err(msg) => IpcResponse::err(msg),
        };

        if let Ok(mut bytes) = serde_json::to_vec(&response) {
            bytes.push(b'\n');
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    }

    fn read_request(stream: &mut UnixStream) -> Result<IpcRequest, String> {
        let mut buf = Vec::new();
        let mut reader = BufReader::new(stream.take(MAX_REQUEST_BYTES + 1));
        let n = reader
            .read_until(b'\n', &mut buf)
            .map_err(|err| format!("failed to read IPC request: {err}"))?;
        if n == 0 {
            return Err("empty IPC request".into());
        }
        if buf.len() as u64 > MAX_REQUEST_BYTES {
            return Err("IPC request exceeds maximum size".into());
        }
        serde_json::from_slice(&buf).map_err(|err| format!("invalid IPC request JSON: {err}"))
    }

    fn write_rendezvous(lock_file: &mut File, info: &Rendezvous) -> CoreResult<()> {
        let bytes = serde_json::to_vec(info)
            .map_err(|err| CoreError::Runtime(format!("serialize rendezvous: {err}")))?;
        lock_file.set_len(0)?;
        lock_file.seek(SeekFrom::Start(0))?;
        lock_file.write_all(&bytes)?;
        lock_file.flush()?;
        Ok(())
    }

    fn read_rendezvous(lock_path: &Path) -> Option<Rendezvous> {
        let bytes = std::fs::read(lock_path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub(super) fn derive_socket_path_with_base(
        canonical_data_dir: &Path,
        preferred_base: Option<&Path>,
        owner_uid: u32,
    ) -> PathBuf {
        let hash = vault_hash_hex16(canonical_data_dir);
        let file_name = format!("{hash}.sock");

        if let Some(base) = preferred_base {
            let candidate = base.join("seton").join(&file_name);
            if candidate.as_os_str().len() <= MAX_SOCKET_PATH_LEN {
                return candidate;
            }
        }

        PathBuf::from(format!("/tmp/seton-uid-{owner_uid}")).join(file_name)
    }

    fn derive_socket_path(canonical_data_dir: &Path, owner_uid: u32) -> CoreResult<PathBuf> {
        let preferred_base = preferred_runtime_dir();
        Ok(derive_socket_path_with_base(
            canonical_data_dir,
            preferred_base.as_deref(),
            owner_uid,
        ))
    }

    fn preferred_runtime_dir() -> Option<PathBuf> {
        #[cfg(target_os = "macos")]
        {
            std::env::var_os("TMPDIR")
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
        }
        #[cfg(not(target_os = "macos"))]
        {
            std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
        }
    }

    /// Creates or validates a private `0700` directory owned by `expected_uid`,
    /// rejecting symlinks and untrusted ownership so `/tmp` fallback paths
    /// cannot be hijacked by another local user.
    pub(super) fn ensure_private_dir(dir: &Path, expected_uid: u32) -> CoreResult<()> {
        match std::fs::symlink_metadata(dir) {
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(dir)?;
            }
            Err(err) => return Err(err.into()),
        }

        let meta = std::fs::symlink_metadata(dir)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(CoreError::Runtime(format!(
                "refusing to use non-directory or symlink IPC runtime path: {}",
                dir.display()
            )));
        }
        if meta.uid() != expected_uid {
            return Err(CoreError::Runtime(format!(
                "IPC runtime directory {} is owned by uid {}, expected {}",
                dir.display(),
                meta.uid(),
                expected_uid
            )));
        }

        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|err| {
            CoreError::Runtime(format!(
                "failed to set private permissions (0700) on {}: {err}",
                dir.display()
            ))
        })?;

        let verified = std::fs::symlink_metadata(dir)?;
        if verified.mode() & 0o077 != 0 {
            return Err(CoreError::Runtime(format!(
                "IPC runtime directory {} has unsafe permissions {:o}",
                dir.display(),
                verified.mode() & 0o777
            )));
        }

        Ok(())
    }

    fn vault_hash_hex16(canonical_data_dir: &Path) -> String {
        let digest = Sha256::digest(canonical_data_dir.as_os_str().as_encoded_bytes());
        let full = format!("{digest:x}");
        full[..16].to_string()
    }
}

#[cfg(not(unix))]
mod platform {
    use tokio::sync::mpsc;

    use super::{Acquired, IpcRequest, PrimaryInstance, SendOutcome};
    use crate::error::CoreResult;
    use crate::paths::AppPaths;

    /// Non-Unix fallback: single-instance IPC is Unix-only for now, so every
    /// launch becomes primary (matching pre-IPC behavior).
    #[derive(Clone)]
    pub struct PrimaryStopHandle;

    impl PrimaryStopHandle {
        pub fn stop_accepting(&self) {}
    }

    pub struct PrimaryGuard;

    impl PrimaryGuard {
        pub fn stop_handle(&self) -> PrimaryStopHandle {
            PrimaryStopHandle
        }

        pub fn stop_accepting(&self) {}
    }

    pub struct InstanceClient;

    impl InstanceClient {
        pub fn send(&self, _request: &IpcRequest) -> CoreResult<SendOutcome> {
            Ok(SendOutcome::Delivered)
        }

        pub fn close_or_kill(&self) -> CoreResult<()> {
            Ok(())
        }
    }

    pub fn acquire(paths: &AppPaths) -> CoreResult<Acquired> {
        paths.ensure_dirs()?;
        let (_tx, rx) = mpsc::unbounded_channel();
        Ok(Acquired::Primary(PrimaryInstance {
            guard: PrimaryGuard,
            requests: rx,
        }))
    }
}

pub use platform::{InstanceClient, PrimaryGuard, PrimaryStopHandle, acquire};

#[cfg(all(test, unix))]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::sync::{Arc, Barrier};
    use std::thread;

    use tempfile::TempDir;

    use super::platform::{derive_socket_path_with_base, ensure_private_dir};
    use super::*;
    use crate::paths::AppPaths;

    #[test]
    fn different_vaults_get_different_sockets_and_long_paths_fall_back() {
        let a = derive_socket_path_with_base(
            Path::new("/vault/a"),
            Some(Path::new("/run/user/1000")),
            1000,
        );
        let b = derive_socket_path_with_base(
            Path::new("/vault/b"),
            Some(Path::new("/run/user/1000")),
            1000,
        );
        assert_ne!(a, b);
        assert!(a.starts_with("/run/user/1000/seton"));

        let huge_base = format!("/tmp/{}", "a".repeat(120));
        let fallback =
            derive_socket_path_with_base(Path::new("/vault/a"), Some(Path::new(&huge_base)), 1000);
        assert!(fallback.starts_with("/tmp/seton-uid-1000"));
        assert!(fallback.as_os_str().len() <= 96);
    }

    #[test]
    fn ensure_private_dir_rejects_symlinks() {
        let temp = TempDir::new().unwrap();
        let target = temp.path().join("real");
        std::fs::create_dir_all(&target).unwrap();
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let uid = std::fs::metadata(&target).unwrap().uid();
        assert!(ensure_private_dir(&link, uid).is_err());
        assert!(ensure_private_dir(&target, uid).is_ok());
    }

    #[test]
    fn primary_and_client_round_trip_and_symlink_shares_owner() {
        let temp = TempDir::new().unwrap();
        let vault_dir = temp.path().join("vault");
        std::fs::create_dir_all(&vault_dir).unwrap();
        let alias_dir = temp.path().join("vault-link");
        std::os::unix::fs::symlink(&vault_dir, &alias_dir).unwrap();

        let paths = AppPaths::from_root(&vault_dir);
        let Acquired::Primary(primary) = acquire(&paths).unwrap() else {
            panic!("expected primary");
        };
        let (guard, mut rx) = primary.into_parts();

        let alias_paths = AppPaths::from_root(&alias_dir);
        let Acquired::Client(client) = acquire(&alias_paths).unwrap() else {
            panic!("expected client via symlink alias");
        };

        let req = IpcRequest::capture(
            true,
            CapturePrefill {
                tags: vec!["rust".into()],
                urls: vec!["https://example.com".into()],
                text: Some("hello".into()),
                sticky: Some(true),
                active_context: None,
            },
        );
        assert_eq!(client.send(&req).unwrap(), SendOutcome::Delivered);

        let received = rx.try_recv().expect("primary should receive IPC request");
        assert_eq!(received.request.cmd, req.cmd);
        assert_eq!(received.request.v, IPC_PROTOCOL_VERSION);

        drop(guard);
        // Once primary exits and releases lock, client sees PrimaryGone.
        assert_eq!(client.send(&req).unwrap(), SendOutcome::PrimaryGone);
    }

    #[test]
    fn recovers_stale_socket_and_rejects_bad_clients_without_dying() {
        let temp = TempDir::new().unwrap();
        let paths = AppPaths::from_root(temp.path());

        let Acquired::Primary(first) = acquire(&paths).unwrap() else {
            panic!("expected primary");
        };
        let (guard, _rx) = first.into_parts();
        let sock_path = guard.socket_path().to_path_buf();
        drop(guard);

        // Leave a stale file where the socket lives.
        if let Some(parent) = sock_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&sock_path, b"stale").unwrap();

        let Acquired::Primary(second) = acquire(&paths).unwrap() else {
            panic!("expected primary after stale socket");
        };
        let (guard2, mut rx2) = second.into_parts();

        // 1) Garbage JSON gets an error reply.
        {
            let mut s = UnixStream::connect(guard2.socket_path()).unwrap();
            s.write_all(b"not json\n").unwrap();
            let mut line = String::new();
            BufReader::new(s).read_line(&mut line).unwrap();
            let resp: IpcResponse = serde_json::from_str(line.trim()).unwrap();
            assert!(!resp.ok);
        }

        // 2) Version mismatch gets an error reply.
        {
            let mut s = UnixStream::connect(guard2.socket_path()).unwrap();
            s.write_all(b"{\"v\":99,\"cmd\":\"show_main\"}\n").unwrap();
            let mut line = String::new();
            BufReader::new(s).read_line(&mut line).unwrap();
            let resp: IpcResponse = serde_json::from_str(line.trim()).unwrap();
            assert!(!resp.ok);
            assert!(resp.error.unwrap_or_default().contains("mismatch"));
        }

        // 3) Silent disconnect does not kill the listener.
        {
            let s = UnixStream::connect(guard2.socket_path()).unwrap();
            drop(s);
        }

        // 4) Valid request still succeeds afterwards.
        let Acquired::Client(client) = acquire(&paths).unwrap() else {
            panic!("expected client");
        };
        assert_eq!(
            client.send(&IpcRequest::show_main()).unwrap(),
            SendOutcome::Delivered
        );
        let received = rx2.try_recv().expect("listener should still be healthy");
        assert_eq!(received.request.cmd, IpcCommand::ShowMain);

        // 5) CloseCapture waits for UI acknowledgment and errors if unacknowledged.
        let client_for_ack = acquire(&paths).unwrap();
        let Acquired::Client(client_ack) = client_for_ack else {
            panic!("expected client");
        };
        let ack_thread = thread::spawn(move || client_ack.send(&IpcRequest::close_capture()));
        let close_msg = rx2
            .blocking_recv()
            .expect("primary should receive CloseCapture");
        assert_eq!(close_msg.request.cmd, IpcCommand::CloseCapture);
        close_msg.acknowledge();
        assert_eq!(ack_thread.join().unwrap().unwrap(), SendOutcome::Delivered);

        // Unacknowledged CloseCapture times out and returns an error.
        let Acquired::Client(client_timeout) = acquire(&paths).unwrap() else {
            panic!("expected client");
        };
        let timeout_res = client_timeout.send(&IpcRequest::close_capture());
        assert!(timeout_res.is_err());

        drop(guard2);
    }

    #[test]
    fn concurrent_acquire_produces_exactly_one_primary() {
        let temp = TempDir::new().unwrap();
        let paths = AppPaths::from_root(temp.path());
        let n = 6;
        let barrier = Arc::new(Barrier::new(n));
        let done = Arc::new(Barrier::new(n));

        let mut handles = Vec::new();
        for _ in 0..n {
            let p = paths.clone();
            let b = Arc::clone(&barrier);
            let d = Arc::clone(&done);
            handles.push(thread::spawn(move || {
                b.wait();
                let res = acquire(&p).unwrap();
                let is_primary = matches!(res, Acquired::Primary(_));
                // Keep primary guard alive until all threads have attempted acquire.
                d.wait();
                is_primary
            }));
        }

        let primaries = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|&is_primary| is_primary)
            .count();
        assert_eq!(primaries, 1);
    }
}
