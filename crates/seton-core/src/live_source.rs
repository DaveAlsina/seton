//! Asks the focused app what the user is looking at *right now*, down to the
//! highlighted passage and a link that reopens it in place.
//!
//! - Browsers: the Seton extension talks to `seton native-host` (spawned by the
//!   browser), which relays requests arriving on a per-browser unix socket.
//! - Zotero: the Seton plugin adds `/seton/context` to Zotero's local server.
//!
//! Everything is pulled on demand; nothing is recorded while Seton is closed.

use serde::Deserialize;

/// Longest passage kept with a note; also keeps IPC requests well under their cap.
pub const MAX_QUOTE_CHARS: usize = 4_000;
/// Titles come from pages, so keep them from crowding out the IPC request.
const MAX_LABEL_CHARS: usize = 300;
const MAX_URL_BYTES: usize = 8 * 1024;
const MAX_REPLY_BYTES: u64 = 256 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct LiveSource {
    #[serde(default)]
    pub title: String,
    /// Short locator such as `Vaswani et al. 2017, p. 14`.
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub quote: Option<String>,
    /// Browsers only: whether the replying profile owns the focused window.
    #[serde(default)]
    pub focused: bool,
}

impl LiveSource {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let raw: Self = serde_json::from_slice(bytes).ok()?;
        let url = raw
            .url
            .filter(|u| u.len() <= MAX_URL_BYTES)
            .and_then(|u| crate::logic::contexts::normalize_url(&u))?;
        Some(Self {
            title: clean_text(&raw.title, MAX_LABEL_CHARS).unwrap_or_default(),
            detail: raw
                .detail
                .and_then(|d| clean_text(&d, MAX_LABEL_CHARS)),
            url: Some(url),
            quote: raw
                .quote
                .and_then(|q| clean_text(&q, MAX_QUOTE_CHARS)),
            focused: raw.focused,
        })
    }
}

/// Collapses layout whitespace and hard line breaks, then caps the length.
fn clean_text(raw: &str, max_chars: usize) -> Option<String> {
    let joined = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.is_empty() {
        return None;
    }
    match joined.char_indices().nth(max_chars) {
        Some((cut, _)) => Some(format!("{}…", joined[..cut].trim_end())),
        None => Some(joined),
    }
}

#[cfg(unix)]
pub use platform::{query_browser, query_zotero, run_native_host};

#[cfg(not(unix))]
pub fn run_native_host() -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(unix)]
mod platform {
    use std::collections::HashMap;
    use std::io::{self, BufRead, BufReader, Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    use super::{LiveSource, MAX_REPLY_BYTES};

    const ZOTERO_ADDR: (Ipv4Addr, u16) = (Ipv4Addr::LOCALHOST, 23119);
    const CONNECT_TIMEOUT: Duration = Duration::from_millis(100);
    /// How long the hotkey may wait for an app before opening without it.
    const QUERY_TIMEOUT: Duration = Duration::from_millis(450);
    /// Shorter than `QUERY_TIMEOUT` so a silent extension ends in a clean EOF.
    const EXTENSION_TIMEOUT: Duration = Duration::from_millis(400);
    const MAX_NATIVE_MESSAGE: usize = MAX_REPLY_BYTES as usize;

    fn socket_dir() -> Option<PathBuf> {
        Some(dirs::runtime_dir()?.join("seton"))
    }

    fn socket_prefix(browser_pid: u32) -> String {
        format!("browser-{browser_pid}-")
    }

    /// Asks the extension inside the browser process that owns the focused
    /// window. Several profiles can share one process; the focused one wins.
    pub fn query_browser(browser_pid: i64) -> Option<LiveSource> {
        query_browser_in(&socket_dir()?, u32::try_from(browser_pid).ok()?)
    }

    fn query_browser_in(dir: &Path, browser_pid: u32) -> Option<LiveSource> {
        let prefix = socket_prefix(browser_pid);
        let deadline = Instant::now() + QUERY_TIMEOUT;
        std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .filter_map(|e| query_socket(&e.path(), deadline))
            .find(|source| source.focused)
    }

    fn query_socket(path: &Path, deadline: Instant) -> Option<LiveSource> {
        let mut stream = match UnixStream::connect(path) {
            Ok(stream) => stream,
            Err(err) => {
                // The browser killed its host without letting it clean up.
                if err.kind() == io::ErrorKind::ConnectionRefused {
                    let _ = std::fs::remove_file(path);
                }
                return None;
            }
        };
        stream.set_write_timeout(Some(CONNECT_TIMEOUT)).ok()?;
        stream.write_all(b"get\n").ok()?;
        let reply = read_until(&mut stream, deadline, UnixStream::set_read_timeout, |_| false)?;
        LiveSource::parse(&reply)
    }

    pub fn query_zotero() -> Option<LiveSource> {
        query_zotero_at(SocketAddr::from(ZOTERO_ADDR))
    }

    fn query_zotero_at(addr: SocketAddr) -> Option<LiveSource> {
        let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).ok()?;
        stream.set_write_timeout(Some(CONNECT_TIMEOUT)).ok()?;
        let request = format!(
            "GET /seton/context HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            addr.port()
        );
        stream.write_all(request.as_bytes()).ok()?;
        let reply = read_until(
            &mut stream,
            Instant::now() + QUERY_TIMEOUT,
            TcpStream::set_read_timeout,
            |bytes| {
                http_body(bytes).is_some_and(|(len, body)| {
                    !is_ok(bytes) || len.is_some_and(|len| body.len() >= len)
                })
            },
        )?;
        if !is_ok(&reply) {
            return None;
        }
        let (len, body) = http_body(&reply)?;
        LiveSource::parse(&body[..len.unwrap_or(body.len()).min(body.len())])
    }

    fn is_ok(response: &[u8]) -> bool {
        response.starts_with(b"HTTP/1.") && response.get(9..12) == Some(b"200")
    }

    /// Splits an HTTP response into its declared length and the body so far.
    fn http_body(response: &[u8]) -> Option<(Option<usize>, &[u8])> {
        let split = response.windows(4).position(|w| w == b"\r\n\r\n")?;
        let head = String::from_utf8_lossy(&response[..split]);
        let len = head.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())?
        });
        Some((len, &response[split + 4..]))
    }

    /// Reads until EOF, `done`, or `deadline`; `None` on timeout or overflow.
    fn read_until<S: Read>(
        stream: &mut S,
        deadline: Instant,
        set_timeout: impl Fn(&S, Option<Duration>) -> io::Result<()>,
        done: impl Fn(&[u8]) -> bool,
    ) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let mut chunk = [0u8; 8 * 1024];
        loop {
            let left = deadline.checked_duration_since(Instant::now())?;
            if left.is_zero() {
                return None;
            }
            set_timeout(stream, Some(left)).ok()?;
            match stream.read(&mut chunk) {
                Ok(0) => return Some(out),
                Ok(n) => out.extend_from_slice(&chunk[..n]),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
            if out.len() as u64 > MAX_REPLY_BYTES {
                return None;
            }
            if done(&out) {
                return Some(out);
            }
        }
    }

    type Pending = Arc<Mutex<HashMap<u64, mpsc::Sender<Vec<u8>>>>>;

    /// `seton native-host`: relays requests from the socket to the extension
    /// over the browser's native-messaging pipes until the browser hangs up.
    pub fn run_native_host() -> io::Result<()> {
        let dir = socket_dir()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "XDG_RUNTIME_DIR is not set"))?;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let path = dir.join(format!(
            "{}{}.sock",
            socket_prefix(std::os::unix::process::parent_id()),
            std::process::id()
        ));
        let result = relay(&path, io::stdin().lock(), io::stdout());
        let _ = std::fs::remove_file(&path);
        result
    }

    fn relay(
        path: &Path,
        mut from_browser: impl Read,
        to_browser: impl Write + Send + 'static,
    ) -> io::Result<()> {
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path)?;
        let pending: Pending = Pending::default();
        let to_browser = Arc::new(Mutex::new(to_browser));
        let next_id = Arc::new(AtomicU64::new(1));

        let accept_pending = Arc::clone(&pending);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (pending, out) = (Arc::clone(&accept_pending), Arc::clone(&to_browser));
                let id = next_id.fetch_add(1, Ordering::Relaxed);
                thread::spawn(move || {
                    let _ = answer(stream, id, &pending, &out);
                    pending.lock().unwrap().remove(&id);
                });
            }
        });

        while let Some(message) = read_native_message(&mut from_browser)? {
            #[derive(serde::Deserialize)]
            struct Id {
                id: u64,
            }
            if let Ok(Id { id }) = serde_json::from_slice(&message)
                && let Some(waiting) = pending.lock().unwrap().remove(&id)
            {
                let _ = waiting.send(message);
            }
        }
        Ok(())
    }

    fn answer(
        mut stream: UnixStream,
        id: u64,
        pending: &Pending,
        to_browser: &Mutex<impl Write>,
    ) -> io::Result<()> {
        stream.set_read_timeout(Some(EXTENSION_TIMEOUT))?;
        stream.set_write_timeout(Some(EXTENSION_TIMEOUT))?;
        let mut line = String::new();
        BufReader::new((&stream).take(16)).read_line(&mut line)?;
        if line.trim() != "get" {
            return Ok(());
        }
        let (tx, rx) = mpsc::channel();
        pending.lock().unwrap().insert(id, tx);
        write_native_message(
            &mut *to_browser.lock().unwrap(),
            format!("{{\"id\":{id}}}").as_bytes(),
        )?;
        if let Ok(reply) = rx.recv_timeout(EXTENSION_TIMEOUT) {
            stream.write_all(&reply)?;
        }
        Ok(())
    }

    /// Native messaging frames are a native-endian `u32` length, then JSON.
    /// Oversized ones are skipped (as empty) to keep the relay alive.
    fn read_native_message(from: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
        let mut len = [0u8; 4];
        match from.read_exact(&mut len) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(err) => return Err(err),
        }
        let len = u32::from_ne_bytes(len) as usize;
        if len > MAX_NATIVE_MESSAGE {
            io::copy(&mut from.take(len as u64), &mut io::sink())?;
            return Ok(Some(Vec::new()));
        }
        let mut message = vec![0u8; len];
        from.read_exact(&mut message)?;
        Ok(Some(message))
    }

    fn write_native_message(to: &mut impl Write, message: &[u8]) -> io::Result<()> {
        to.write_all(&(message.len() as u32).to_ne_bytes())?;
        to.write_all(message)?;
        to.flush()
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::net::TcpListener;

        /// Runs a relay whose fake extension answers with `reply(id)`.
        fn with_extension(
            reply: impl Fn(u64) -> Option<String> + Send + 'static,
            check: impl FnOnce(&Path, u32),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("browser-77-1.sock");
            let (host_in, mut ext_out) = UnixStream::pair().unwrap();
            let (host_out, mut ext_in) = UnixStream::pair().unwrap();
            let relay_path = path.clone();
            let host = thread::spawn(move || relay(&relay_path, host_in, host_out));
            let ext_stop = ext_out.try_clone().unwrap();
            thread::spawn(move || {
                while let Ok(Some(msg)) = read_native_message(&mut ext_in) {
                    let id = serde_json::from_slice::<serde_json::Value>(&msg).unwrap()["id"]
                        .as_u64()
                        .unwrap();
                    if let Some(body) = reply(id) {
                        write_native_message(&mut ext_out, body.as_bytes()).unwrap();
                    }
                }
            });
            while !path.exists() {
                thread::sleep(Duration::from_millis(2));
            }
            check(dir.path(), 77);
            ext_stop.shutdown(std::net::Shutdown::Both).unwrap();
            host.join().unwrap().unwrap();
        }

        #[test]
        fn relays_the_focused_selection_from_the_extension() {
            with_extension(
                |id| {
                    Some(format!(
                        r##"{{"id":{id},"focused":true,"title":" Page ","url":"https://e.com/#:~:text=a%20b","quote":"a\n  b"}}"##
                    ))
                },
                |dir, pid| {
                    let source = query_browser_in(dir, pid).unwrap();
                    assert_eq!(source.title, "Page");
                    assert_eq!(source.url.as_deref(), Some("https://e.com/#:~:text=a%20b"));
                    assert_eq!(source.quote.as_deref(), Some("a b"));
                    assert_eq!(query_browser_in(dir, 7), None, "other browser's socket");
                },
            );
        }

        #[test]
        fn ignores_unfocused_profiles_and_silent_extensions() {
            with_extension(
                |id| Some(format!(r#"{{"id":{id},"title":"x","url":"https://e.com"}}"#)),
                |dir, pid| assert_eq!(query_browser_in(dir, pid), None),
            );
            with_extension(
                |_| None,
                |dir, pid| {
                    let start = Instant::now();
                    assert_eq!(query_browser_in(dir, pid), None);
                    assert!(start.elapsed() < Duration::from_millis(900));
                },
            );
        }

        #[test]
        fn removes_sockets_left_by_killed_hosts() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("browser-77-1.sock");
            drop(UnixListener::bind(&path).unwrap());
            assert_eq!(query_browser_in(dir.path(), 77), None);
            assert!(!path.exists());
        }

        #[test]
        fn survives_oversized_extension_replies() {
            with_extension(
                |id| {
                    let filler = if id == 1 { "x".repeat(MAX_NATIVE_MESSAGE) } else { "ok".into() };
                    Some(format!(
                        r#"{{"id":{id},"focused":true,"title":"{filler}","url":"https://e.com"}}"#
                    ))
                },
                |dir, pid| {
                    assert_eq!(query_browser_in(dir, pid), None);
                    assert_eq!(query_browser_in(dir, pid).unwrap().title, "ok");
                },
            );
        }

        fn zotero_replying(response: &'static str) -> Option<LiveSource> {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let addr = listener.local_addr().unwrap();
            thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0u8; 1024];
                let _ = stream.read(&mut request);
                stream.write_all(response.as_bytes()).unwrap();
                // Keep-alive: the client must stop at Content-Length.
                thread::sleep(Duration::from_millis(800));
            });
            query_zotero_at(addr)
        }

        #[test]
        fn reads_zotero_reply_without_waiting_for_eof() {
            let body = r#"{"title":"T","detail":"A 2017, p. 14","url":"zotero://open-pdf/library/items/ABCD2345?annotation=WXYZ2345","quote":"q"}"#;
            let response = format!(
                "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let source = zotero_replying(Box::leak(response.into_boxed_str())).unwrap();
            assert_eq!(source.detail.as_deref(), Some("A 2017, p. 14"));
            assert_eq!(source.quote.as_deref(), Some("q"));
        }

        #[test]
        fn treats_missing_zotero_plugin_as_no_source() {
            let start = Instant::now();
            assert_eq!(zotero_replying("HTTP/1.0 204 No Content\r\n\r\n"), None);
            assert!(start.elapsed() < Duration::from_millis(300));
            assert_eq!(
                zotero_replying("HTTP/1.0 404 Not Found\r\nContent-Length: 2\r\n\r\nno"),
                None
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_and_caps_quotes() {
        assert_eq!(clean_text(" a\n\tb  c ", 9).as_deref(), Some("a b c"));
        assert_eq!(clean_text(" \n ", 9), None);
        let long = clean_text(&"é".repeat(14), 9).unwrap();
        assert_eq!(long.chars().count(), 10);
    }

    #[test]
    fn rejects_sources_without_a_reopenable_url() {
        assert_eq!(LiveSource::parse(br#"{"title":"x","quote":"q"}"#), None);
        assert_eq!(
            LiveSource::parse(br#"{"title":"x","url":"javascript://alert(1)"}"#),
            None
        );
    }
}
