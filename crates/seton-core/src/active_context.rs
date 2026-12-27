use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

#[cfg(target_os = "linux")]
use crate::live_source::{LiveSource, query_browser, query_zotero};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActiveContextKind {
    Video,
    Webpage,
    Document,
    Zotero,
    Window,
}

/// Snapshot of whatever the user was focusing (YouTube video with timestamp,
/// website tab, PDF document, Zotero paper, or desktop window) at the moment
/// they summoned QuickCapture.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveContext {
    pub kind: ActiveContextKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Passage highlighted in the source; `url` reopens exactly there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    #[serde(default)]
    pub source_app: String,
}

#[derive(Debug, Deserialize)]
struct HyprActiveWindow {
    #[serde(default)]
    class: String,
    #[serde(default, rename = "initialClass")]
    initial_class: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    pid: i64,
}

/// Captures a best-effort snapshot of the currently focused desktop window
/// before QuickCapture steals focus. Returns `None` if unsupported, if Seton
/// itself is focused, or if no meaningful context is found.
pub fn detect_active_context() -> Option<ActiveContext> {
    #[cfg(target_os = "linux")]
    {
        detect_linux_hyprland()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn detect_linux_hyprland() -> Option<ActiveContext> {
    let win = query_hyprland_active_window()?;
    let class = if !win.class.is_empty() {
        win.class.as_str()
    } else {
        win.initial_class.as_str()
    };
    let class_lower = class.to_ascii_lowercase();
    let raw_title = win.title.trim();

    if raw_title.is_empty() || class_lower.contains("seton") {
        return None;
    }

    // 1. Zotero
    if class_lower.contains("zotero") {
        return query_zotero()
            .map(|live| from_live_source(ActiveContextKind::Zotero, "Zotero", raw_title, live))
            .or_else(|| detect_zotero_context(raw_title));
    }

    // 2. PDF / document viewers
    if is_document_viewer(&class_lower, raw_title)
        && let Some(doc) = detect_document_context(&class_lower, raw_title, win.pid)
    {
        return Some(doc);
    }

    // 3. Browsers & media players (YouTube/MPRIS first, then browser history URL)
    if is_browser(&class_lower) || is_media_player(&class_lower) {
        let clean_title = strip_browser_suffix(raw_title);
        let live = is_browser(&class_lower)
            .then(|| query_browser(win.pid))
            .flatten()
            .map(|live| {
                let app = browser_label(&class_lower);
                from_live_source(ActiveContextKind::Webpage, app, &clean_title, live)
            });
        // A highlighted passage is more deliberate than a playing video.
        if live.as_ref().is_some_and(|l| l.quote.is_some()) {
            return live;
        }
        if let Some(video) = detect_mpris_media(&clean_title, is_media_player(&class_lower)) {
            return Some(video);
        }
        if is_browser(&class_lower) {
            return live.or_else(|| detect_browser_webpage(&class_lower, &clean_title));
        }
    }

    // 4. General desktop window (editor, terminal, reader, etc.)
    let app_name = pretty_app_name(class);
    if clean_window_title(raw_title, &app_name).is_empty() {
        return None;
    }
    Some(ActiveContext {
        kind: ActiveContextKind::Window,
        title: clean_window_title(raw_title, &app_name),
        subtitle: Some(app_name.clone()),
        url: None,
        quote: None,
        source_app: app_name,
    })
}

#[cfg(target_os = "linux")]
fn from_live_source(
    kind: ActiveContextKind,
    app: &str,
    window_title: &str,
    live: LiveSource,
) -> ActiveContext {
    let host = live
        .url
        .as_deref()
        .map(crate::logic::contexts::url_display_host);
    ActiveContext {
        kind,
        title: if live.title.is_empty() {
            window_title.to_string()
        } else {
            live.title
        },
        subtitle: live.detail.or(host),
        url: live.url,
        quote: live.quote,
        source_app: app.to_string(),
    }
}

fn browser_label(class_lower: &str) -> &'static str {
    if class_lower.contains("zen") {
        "Zen Browser"
    } else if class_lower.contains("firefox") {
        "Firefox"
    } else if class_lower.contains("chrome") {
        "Chrome"
    } else if class_lower.contains("brave") {
        "Brave"
    } else {
        "Browser"
    }
}

#[cfg(target_os = "linux")]
const SUBPROCESS_TIMEOUT: Duration = Duration::from_millis(300);

#[cfg(target_os = "linux")]
fn run_command_with_timeout(program: &str, args: &[&str], timeout: Duration) -> Option<Vec<u8>> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = reader.join().ok()?;
                return status.success().then_some(bytes);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return None;
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn query_hyprland_active_window() -> Option<HyprActiveWindow> {
    let stdout = run_command_with_timeout("hyprctl", &["activewindow", "-j"], SUBPROCESS_TIMEOUT)?;
    serde_json::from_slice(&stdout).ok()
}

fn is_browser(class_lower: &str) -> bool {
    [
        "zen",
        "firefox",
        "chrome",
        "chromium",
        "brave",
        "vivaldi",
        "librewolf",
        "floorp",
        "qutebrowser",
        "opera",
        "edge",
    ]
    .iter()
    .any(|b| class_lower.contains(b))
}

fn is_media_player(class_lower: &str) -> bool {
    ["mpv", "vlc", "spotify", "celluloid", "haruna"]
        .iter()
        .any(|m| class_lower.contains(m))
}

fn is_document_viewer(class_lower: &str, title: &str) -> bool {
    [
        "sioyek",
        "zathura",
        "mupdf",
        "okular",
        "evince",
        "papers",
        "foliate",
        "xreader",
        "atril",
        "koreader",
    ]
    .iter()
    .any(|v| class_lower.contains(v))
        || title.to_ascii_lowercase().ends_with(".pdf")
}

fn pretty_app_name(class: &str) -> String {
    let trimmed = class.trim();
    if trimmed.is_empty() {
        return "Window".into();
    }
    let last = trimmed.rsplit('.').next().unwrap_or(trimmed);
    let mut chars = last.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "Window".into(),
    }
}

fn clean_window_title(raw_title: &str, app_name: &str) -> String {
    let stripped = strip_suffix_case_insensitive(raw_title, &format!(" - {app_name}"))
        .or_else(|| strip_suffix_case_insensitive(raw_title, &format!(" — {app_name}")))
        .unwrap_or(raw_title);
    stripped.trim().to_string()
}

pub fn strip_browser_suffix(raw_title: &str) -> String {
    const SUFFIXES: &[&str] = &[
        " — Zen Browser",
        " - Zen Browser",
        " — Mozilla Firefox",
        " - Mozilla Firefox",
        " — Firefox",
        " - Firefox",
        " - Google Chrome",
        " — Google Chrome",
        " - Chromium",
        " - Brave",
        " - Vivaldi",
        " — LibreWolf",
        " - qutebrowser",
    ];
    let mut s = raw_title.trim();
    for suffix in SUFFIXES {
        if let Some(head) = s.strip_suffix(suffix) {
            s = head.trim();
            break;
        }
    }
    // Strip YouTube's leading notification count like "(3) Video Title - YouTube"
    if s.starts_with('(')
        && let Some(close) = s.find(") ")
        && s[1..close].bytes().all(|b| b.is_ascii_digit())
    {
        s = s[close + 2..].trim();
    }
    s.to_string()
}

fn strip_suffix_case_insensitive<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    if s.len() < suffix.len() {
        return None;
    }
    let split = s.len() - suffix.len();
    if s.is_char_boundary(split) && s[split..].eq_ignore_ascii_case(suffix) {
        Some(&s[..split])
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn detect_mpris_media(clean_window_title: &str, force_media: bool) -> Option<ActiveContext> {
    let raw_stdout = run_command_with_timeout(
        "playerctl",
        &[
            "-a",
            "metadata",
            "--format",
            "{{status}}\t{{playerName}}\t{{xesam:url}}\t{{xesam:title}}\t{{position}}",
        ],
        SUBPROCESS_TIMEOUT,
    )?;

    let stdout = String::from_utf8_lossy(&raw_stdout);
    let win_lower = clean_window_title.to_lowercase();
    let win_no_yt = win_lower
        .strip_suffix(" - youtube")
        .unwrap_or(&win_lower)
        .trim()
        .to_string();

    let mut best: Option<(u8, ActiveContext)> = None;

    for line in stdout.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 4 {
            continue;
        }
        let status = parts[0].trim();
        let player = parts[1].trim();
        let raw_url = parts[2].trim();
        let media_title = parts[3].trim();
        let pos_micros = parts
            .get(4)
            .and_then(|p| p.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let pos_secs = pos_micros / 1_000_000;

        if media_title.is_empty() && raw_url.is_empty() {
            continue;
        }

        let title_lower = media_title.to_lowercase();
        let title_matches = !title_lower.is_empty()
            && !win_no_yt.is_empty()
            && (win_no_yt.contains(&title_lower) || title_lower.contains(&win_no_yt));

        if !title_matches && !force_media {
            continue;
        }

        let score = if title_matches && status == "Playing" {
            3
        } else if title_matches {
            2
        } else if status == "Playing" {
            1
        } else {
            0
        };

        let final_url = if !raw_url.is_empty() {
            Some(append_media_timestamp(raw_url, pos_secs))
        } else {
            None
        };

        let host_label = final_url
            .as_deref()
            .map(friendly_media_host)
            .unwrap_or_else(|| pretty_app_name(player));

        let subtitle = if pos_secs > 0 {
            Some(format!("{} · {host_label}", format_timestamp(pos_secs)))
        } else {
            Some(host_label.clone())
        };

        let ctx = ActiveContext {
            kind: ActiveContextKind::Video,
            title: if !media_title.is_empty() {
                media_title.to_string()
            } else {
                clean_window_title.to_string()
            },
            subtitle,
            url: final_url,
            quote: None,
            source_app: host_label,
        };

        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((score, ctx));
        }
    }

    best.map(|(_, ctx)| ctx)
}

pub fn append_media_timestamp(url: &str, secs: u64) -> String {
    if secs == 0 {
        return url.to_string();
    }
    let lower = url.to_ascii_lowercase();
    let is_youtube = lower.contains("youtube.com/watch") || lower.contains("youtu.be/");
    if !is_youtube {
        return url.to_string();
    }
    // Strip any existing `t=` query param before appending current playback time.
    let base = strip_query_param(url, "t");
    let sep = if base.contains('?') { '&' } else { '?' };
    format!("{base}{sep}t={secs}")
}

fn strip_query_param(url: &str, key: &str) -> String {
    let Some((path, query)) = url.split_once('?') else {
        return url.to_string();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            let k = pair.split('=').next().unwrap_or("");
            !k.eq_ignore_ascii_case(key)
        })
        .collect();
    if kept.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{}", kept.join("&"))
    }
}

pub fn format_timestamp(secs: u64) -> String {
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    let rem = secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{rem:02}")
    } else {
        format!("{mins:02}:{rem:02}")
    }
}

fn friendly_media_host(url: &str) -> String {
    let host = crate::logic::contexts::url_display_host(url);
    if host.contains("youtube.com") || host.contains("youtu.be") {
        "YouTube".into()
    } else if host.contains("vimeo.com") {
        "Vimeo".into()
    } else if host.contains("spotify.com") {
        "Spotify".into()
    } else {
        host
    }
}

#[cfg(target_os = "linux")]
fn detect_document_context(
    class_lower: &str,
    raw_title: &str,
    pid: i64,
) -> Option<ActiveContext> {
    let app = pretty_app_name(class_lower);
    let path = find_open_document_for_pid(pid);
    let title = path
        .as_ref()
        .and_then(|p| p.file_name().and_then(|n| n.to_str()))
        .map(str::to_string)
        .unwrap_or_else(|| clean_window_title(raw_title, &app));

    let url = path.as_deref().map(path_to_file_url);
    Some(ActiveContext {
        kind: ActiveContextKind::Document,
        title,
        subtitle: Some(app.clone()),
        url,
        quote: None,
        source_app: app,
    })
}

#[cfg(target_os = "linux")]
fn find_open_document_for_pid(pid: i64) -> Option<PathBuf> {
    if pid <= 0 {
        return None;
    }
    const EXTS: &[&str] = &["pdf", "epub", "djvu", "ps"];

    // 1. Check `/proc/<pid>/cmdline` arguments.
    if let Ok(raw) = std::fs::read(format!("/proc/{pid}/cmdline")) {
        let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).ok();
        for arg in raw.split(|&b| b == 0).skip(1) {
            let s = String::from_utf8_lossy(arg);
            if s.is_empty() || s.starts_with('-') {
                continue;
            }
            let candidate = Path::new(s.as_ref());
            let resolved = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else if let Some(ref base) = cwd {
                base.join(candidate)
            } else {
                continue;
            };
            if has_ext(&resolved, EXTS) && resolved.exists() {
                return Some(resolved);
            }
        }
    }

    // 2. Fallback: scan `/proc/<pid>/fd` symlinks for open document files.
    if let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) {
        for entry in entries.flatten() {
            if let Ok(target) = std::fs::read_link(entry.path())
                && has_ext(&target, EXTS)
                && target.exists()
            {
                return Some(target);
            }
        }
    }

    None
}

fn has_ext(path: &Path, exts: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

pub fn path_to_file_url(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut encoded = String::with_capacity(raw.len() + 8);
    encoded.push_str("file://");
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char);
            }
            other => {
                encoded.push_str(&format!("%{other:02X}"));
            }
        }
    }
    encoded
}

#[cfg(target_os = "linux")]
fn detect_zotero_context(raw_title: &str) -> Option<ActiveContext> {
    let clean = strip_suffix_case_insensitive(raw_title, " - Zotero")
        .or_else(|| strip_suffix_case_insensitive(raw_title, " — Zotero"))
        .unwrap_or(raw_title)
        .trim()
        .to_string();

    if clean.is_empty() || clean.eq_ignore_ascii_case("zotero") {
        return None;
    }

    let zotero_db = dirs::home_dir().map(|h| h.join("Zotero").join("zotero.sqlite"));
    let deep_link = zotero_db
        .filter(|p| p.exists())
        .and_then(|db_path| query_zotero_item_link(&db_path, &clean));

    Some(ActiveContext {
        kind: ActiveContextKind::Zotero,
        title: clean,
        subtitle: Some("Zotero".into()),
        url: deep_link,
        quote: None,
        source_app: "Zotero".into(),
    })
}

#[cfg(target_os = "linux")]
fn detect_browser_webpage(class_lower: &str, clean_title: &str) -> Option<ActiveContext> {
    if clean_title.is_empty() {
        return None;
    }

    let app_label = browser_label(class_lower);

    let url = if class_lower.contains("zen") {
        find_latest_file_in_subdirs(dirs::home_dir()?.join(".zen"), "places.sqlite")
            .and_then(|db| query_firefox_places_url(&db, clean_title))
    } else if class_lower.contains("firefox") || class_lower.contains("librewolf") {
        find_latest_file_in_subdirs(
            dirs::home_dir()?.join(".mozilla").join("firefox"),
            "places.sqlite",
        )
        .and_then(|db| query_firefox_places_url(&db, clean_title))
    } else if class_lower.contains("chrome")
        || class_lower.contains("chromium")
        || class_lower.contains("brave")
    {
        find_chromium_history_db(class_lower)
            .and_then(|db| query_chromium_history_url(&db, clean_title))
    } else {
        None
    };

    let subtitle = url
        .as_deref()
        .map(crate::logic::contexts::url_display_host)
        .or_else(|| Some(app_label.to_string()));

    Some(ActiveContext {
        kind: ActiveContextKind::Webpage,
        title: clean_title.to_string(),
        subtitle,
        url,
        quote: None,
        source_app: app_label.to_string(),
    })
}

#[cfg(target_os = "linux")]
fn find_latest_file_in_subdirs(root: PathBuf, file_name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(root).ok()?;
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let candidate = entry.path().join(file_name);
        if let Ok(meta) = std::fs::metadata(&candidate)
            && let Ok(mtime) = meta.modified()
            && best.as_ref().is_none_or(|(t, _)| mtime > *t)
        {
            best = Some((mtime, candidate));
        }
    }
    best.map(|(_, path)| path)
}

#[cfg(target_os = "linux")]
fn find_chromium_history_db(class_lower: &str) -> Option<PathBuf> {
    let cfg = dirs::config_dir()?;
    let base = if class_lower.contains("brave") {
        cfg.join("BraveSoftware").join("Brave-Browser")
    } else if class_lower.contains("chromium") {
        cfg.join("chromium")
    } else {
        cfg.join("google-chrome")
    };
    let default_db = base.join("Default").join("History");
    if default_db.exists() {
        return Some(default_db);
    }
    find_latest_file_in_subdirs(base, "History")
}

#[cfg(target_os = "linux")]
fn run_readonly_sqlite<F, T>(db_path: &Path, query_fn: F) -> Option<T>
where
    F: Fn(sqlx::SqlitePool) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<T>>>>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;

    // Try direct read-only open first (fast in WAL mode); fall back to a quick
    // temp copy if the owning browser/Zotero holds an exclusive lock.
    let direct_opts = SqliteConnectOptions::new()
        .filename(db_path)
        .read_only(true)
        .busy_timeout(Duration::from_millis(80));

    let pool_res = rt.block_on(async {
        SqlitePoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_millis(120))
            .connect_with(direct_opts)
            .await
    });

    if let Ok(pool) = pool_res {
        let out = rt.block_on(query_fn(pool));
        if out.is_some() {
            return out;
        }
    }

    // Fallback: copy DB (and WAL if present) to a temp file and query immutable.
    let tmp_path = std::env::temp_dir().join(format!(
        "seton-ctx-probe-{}.sqlite",
        std::process::id()
    ));
    std::fs::copy(db_path, &tmp_path).ok()?;
    let opts = SqliteConnectOptions::new()
        .filename(&tmp_path)
        .read_only(true)
        .immutable(true);

    let out = rt.block_on(async {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .ok()?;
        query_fn(pool).await
    });
    let _ = std::fs::remove_file(&tmp_path);
    out
}

#[cfg(target_os = "linux")]
fn query_firefox_places_url(db_path: &Path, clean_title: &str) -> Option<String> {
    let title = clean_title.to_string();
    let like_pattern = format!("%{}%", title.chars().take(64).collect::<String>());
    run_readonly_sqlite(db_path, move |pool| {
        let title = title.clone();
        let like_pattern = like_pattern.clone();
        Box::pin(async move {
            let exact: Option<(String,)> = sqlx::query_as(
                "SELECT url FROM moz_places
                 WHERE title = ? AND url LIKE 'http%'
                 ORDER BY last_visit_date DESC
                 LIMIT 1",
            )
            .bind(&title)
            .fetch_optional(&pool)
            .await
            .ok()
            .flatten();
            if let Some((url,)) = exact {
                return Some(url);
            }

            let fuzzy: Option<(String,)> = sqlx::query_as(
                "SELECT url FROM moz_places
                 WHERE title LIKE ? AND url LIKE 'http%'
                 ORDER BY last_visit_date DESC
                 LIMIT 1",
            )
            .bind(&like_pattern)
            .fetch_optional(&pool)
            .await
            .ok()
            .flatten();
            fuzzy.map(|(url,)| url)
        })
    })
}

#[cfg(target_os = "linux")]
fn query_chromium_history_url(db_path: &Path, clean_title: &str) -> Option<String> {
    let title = clean_title.to_string();
    let like_pattern = format!("%{}%", title.chars().take(64).collect::<String>());
    run_readonly_sqlite(db_path, move |pool| {
        let title = title.clone();
        let like_pattern = like_pattern.clone();
        Box::pin(async move {
            let exact: Option<(String,)> = sqlx::query_as(
                "SELECT url FROM urls
                 WHERE title = ? AND url LIKE 'http%'
                 ORDER BY last_visit_time DESC
                 LIMIT 1",
            )
            .bind(&title)
            .fetch_optional(&pool)
            .await
            .ok()
            .flatten();
            if let Some((url,)) = exact {
                return Some(url);
            }

            let fuzzy: Option<(String,)> = sqlx::query_as(
                "SELECT url FROM urls
                 WHERE title LIKE ? AND url LIKE 'http%'
                 ORDER BY last_visit_time DESC
                 LIMIT 1",
            )
            .bind(&like_pattern)
            .fetch_optional(&pool)
            .await
            .ok()
            .flatten();
            fuzzy.map(|(url,)| url)
        })
    })
}

#[cfg(target_os = "linux")]
fn query_zotero_item_link(db_path: &Path, clean_title: &str) -> Option<String> {
    let title = clean_title.to_string();
    let like_pattern = format!("%{}%", title.chars().take(64).collect::<String>());
    run_readonly_sqlite(db_path, move |pool| {
        let like_pattern = like_pattern.clone();
        Box::pin(async move {
            // Check PDF attachment filename match first -> zotero://open-pdf/...
            let pdf: Option<(String,)> = sqlx::query_as(
                "SELECT items.key
                 FROM itemAttachments
                 JOIN items ON items.itemID = itemAttachments.itemID
                 WHERE itemAttachments.path LIKE ?
                 ORDER BY items.dateModified DESC
                 LIMIT 1",
            )
            .bind(&like_pattern)
            .fetch_optional(&pool)
            .await
            .ok()
            .flatten();
            if let Some((key,)) = pdf {
                return Some(format!("zotero://open-pdf/library/items/{key}"));
            }

            // Otherwise match item title -> zotero://select/library/items/<key>
            let item: Option<(String,)> = sqlx::query_as(
                "SELECT items.key
                 FROM items
                 JOIN itemData ON itemData.itemID = items.itemID
                 JOIN itemDataValues ON itemDataValues.valueID = itemData.valueID
                 WHERE itemDataValues.value LIKE ?
                 ORDER BY items.dateModified DESC
                 LIMIT 1",
            )
            .bind(&like_pattern)
            .fetch_optional(&pool)
            .await
            .ok()
            .flatten();
            item.map(|(key,)| format!("zotero://select/library/items/{key}"))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_browser_suffixes_and_youtube_counts() {
        assert_eq!(
            strip_browser_suffix("(3) Attention Is All You Need - YouTube — Zen Browser"),
            "Attention Is All You Need - YouTube"
        );
        assert_eq!(
            strip_browser_suffix("gpui - Rust — Mozilla Firefox"),
            "gpui - Rust"
        );
        assert_eq!(
            strip_browser_suffix("GitHub - Google Chrome"),
            "GitHub"
        );
    }

    #[test]
    fn appends_and_replaces_youtube_timestamp() {
        assert_eq!(
            append_media_timestamp("https://www.youtube.com/watch?v=abc123", 312),
            "https://www.youtube.com/watch?v=abc123&t=312"
        );
        assert_eq!(
            append_media_timestamp("https://www.youtube.com/watch?v=abc123&t=10", 312),
            "https://www.youtube.com/watch?v=abc123&t=312"
        );
        assert_eq!(
            append_media_timestamp("https://youtu.be/abc123", 65),
            "https://youtu.be/abc123?t=65"
        );
        assert_eq!(
            append_media_timestamp("https://example.com/video", 65),
            "https://example.com/video"
        );
    }

    #[test]
    fn formats_timestamps_and_file_urls() {
        assert_eq!(format_timestamp(65), "01:05");
        assert_eq!(format_timestamp(3665), "1:01:05");
        assert_eq!(
            path_to_file_url(Path::new("/home/user/my paper.pdf")),
            "file:///home/user/my%20paper.pdf"
        );
    }
}
