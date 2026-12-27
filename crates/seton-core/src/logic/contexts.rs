use std::path::Path;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::domain::capture_context::{CaptureContext, CaptureContextInput, CaptureContextKind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DraftImage {
    /// Already stored inside the vault's managed images directory.
    Managed {
        managed_path: String,
        source_path: Option<String>,
    },
    /// Newly picked file on disk, not yet copied to managed storage.
    File { source_path: String },
    /// Pasted from clipboard as raw bytes (no JSON round-trip).
    Pasted {
        bytes: Arc<[u8]>,
        mime_type: String,
        file_name: Option<String>,
    },
}

impl DraftImage {
    pub fn display_name(&self) -> String {
        match self {
            Self::Managed {
                managed_path,
                source_path,
            } => source_path
                .as_deref()
                .or(Some(managed_path.as_str()))
                .and_then(|p| Path::new(p).file_name().and_then(|n| n.to_str()))
                .unwrap_or("image")
                .to_string(),
            Self::File { source_path } => Path::new(source_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("image")
                .to_string(),
            Self::Pasted { file_name, .. } => file_name
                .clone()
                .unwrap_or_else(|| "pasted-image.png".into()),
        }
    }

    pub fn preview_path(&self) -> Option<&str> {
        match self {
            Self::Managed { managed_path, .. } => Some(managed_path.as_str()),
            Self::File { source_path } => Some(source_path.as_str()),
            Self::Pasted { .. } => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DraftCaptureContext {
    Text {
        label: String,
    },
    Url {
        url: String,
        display_label: Option<String>,
        status: Option<String>,
        /// The highlighted passage this link reopens.
        quote: Option<String>,
    },
    Image(DraftImage),
}

impl DraftCaptureContext {
    pub fn is_image(&self) -> bool {
        matches!(self, Self::Image(_))
    }

    pub fn text_label(&self) -> Option<&str> {
        match self {
            Self::Text { label } => Some(label.as_str()),
            _ => None,
        }
    }

    pub fn url(&self) -> Option<&str> {
        match self {
            Self::Url { url, .. } => Some(url.as_str()),
            _ => None,
        }
    }

    /// Parses raw user input into either a URL or Text context.
    /// Accepts explicit `http://`/`https://` URLs as well as schemeless web
    /// URLs (e.g. `github.com/foo`, `www.example.com`, `localhost:3000`).
    pub fn from_raw_input(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(url) = normalize_url(trimmed) {
            Some(Self::Url {
                url,
                display_label: None,
                status: Some("pending".into()),
                quote: None,
            })
        } else {
            Some(Self::Text {
                label: trimmed.to_string(),
            })
        }
    }

    /// Short human-readable label for status / undo messages.
    pub fn summary_label(&self) -> String {
        match self {
            Self::Text { label } => format!("#{label}"),
            Self::Url {
                url,
                display_label,
                ..
            } => display_label
                .as_deref()
                .filter(|l| !l.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| url_display_host(url)),
            Self::Image(image) => image.display_name(),
        }
    }

    pub fn from_domain(ctx: &CaptureContext) -> Option<Self> {
        match ctx.kind {
            CaptureContextKind::Text => {
                let label = ctx.text_value.as_deref()?.trim();
                if label.is_empty() {
                    return None;
                }
                Some(Self::Text {
                    label: label.to_string(),
                })
            }
            CaptureContextKind::Url => {
                let url = ctx.url_value.as_deref()?.trim();
                if url.is_empty() {
                    return None;
                }
                Some(Self::Url {
                    url: url.to_string(),
                    display_label: ctx.display_label.clone(),
                    status: ctx.url_title_status.clone(),
                    quote: ctx.quote.clone(),
                })
            }
            CaptureContextKind::Image => {
                if let Some(managed_path) = ctx.managed_path.as_ref() {
                    Some(Self::Image(DraftImage::Managed {
                        managed_path: managed_path.clone(),
                        source_path: ctx.source_path.clone(),
                    }))
                } else {
                    ctx.source_path
                        .as_ref()
                        .map(|source_path| Self::Image(DraftImage::File { source_path: source_path.clone() }))
                }
            }
        }
    }

    /// Converts to a persistence input, always preferring `ImageManaged` over
    /// `ImageFile` when a managed copy already exists (fixes re-copy bug #2).
    pub fn to_save_input(&self) -> CaptureContextInput {
        match self {
            Self::Text { label } => CaptureContextInput::Text {
                text: label.trim().to_string(),
            },
            Self::Url {
                url,
                display_label,
                quote,
                ..
            } => CaptureContextInput::Url {
                quote: quote.clone(),
                url: url.trim().to_string(),
                display_label: display_label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
            },
            Self::Image(DraftImage::Managed { managed_path, .. }) => {
                CaptureContextInput::ImageManaged {
                    managed_path: managed_path.clone(),
                }
            }
            Self::Image(DraftImage::File { source_path }) => CaptureContextInput::ImageFile {
                source_path: source_path.clone(),
            },
            Self::Image(DraftImage::Pasted {
                bytes,
                mime_type,
                file_name,
            }) => CaptureContextInput::ImagePasted {
                bytes: Arc::clone(bytes),
                mime_type: mime_type.clone(),
                file_name: file_name.clone(),
            },
        }
    }
}

/// Common top-level domains accepted without a scheme or path (e.g. `github.com`).
/// Keeps source filenames like `main.rs` or `notes.md` as plain text tags unless
/// they include a scheme (`https://gpui.rs`) or a path (`docs.rs/gpui`).
const COMMON_WEB_TLDS: &[&str] = &[
    "ai", "app", "au", "blog", "br", "ca", "ch", "cloud", "cn", "co", "com", "de", "dev", "edu",
    "es", "fi", "fr", "gg", "gov", "in", "info", "io", "it", "jp", "kr", "me", "net", "news",
    "nl", "no", "org", "page", "se", "site", "tech", "tv", "uk", "wiki", "xyz",
];

fn is_valid_host_label(label: &str) -> bool {
    !label.is_empty()
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn split_host_and_port(authority: &str) -> Option<(&str, Option<u16>)> {
    if authority.is_empty() {
        return None;
    }
    if let Some((host, port_str)) = authority.rsplit_once(':') {
        if host.is_empty() || port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let port = port_str.parse::<u16>().ok()?;
        Some((host, Some(port)))
    } else {
        Some((authority, None))
    }
}

/// Normalizes an explicit (`http://` / `https://`) or schemeless web URL into
/// a canonical `http://` or `https://` string.
///
/// Returns `None` for non-URLs, unsupported schemes (`ftp://`), whitespace, or
/// ambiguous bare filenames (`main.rs`, `notes.md`, `v1.2`).
pub fn normalize_url(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let rest = if lower.starts_with("https://") {
            &trimmed["https://".len()..]
        } else {
            &trimmed["http://".len()..]
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        return (!authority.is_empty()).then(|| trimmed.to_string());
    }

    // Allow Zotero deep links and local document `file://` URLs.
    if (lower.starts_with("zotero://") && trimmed.len() > "zotero://".len())
        || (lower.starts_with("file:///") && trimmed.len() > "file:///".len())
    {
        return Some(trimmed.to_string());
    }

    // Reject other explicit schemes like `ftp://`, `mailto:`, `file://`.
    if trimmed.contains("://") {
        return None;
    }

    let (authority, has_suffix) = match trimmed.find(['/', '?', '#']) {
        Some(ix) => (&trimmed[..ix], true),
        None => (trimmed, false),
    };

    let (host, port) = split_host_and_port(authority)?;
    let host_lower = host.to_ascii_lowercase();

    if host_lower == "localhost" {
        if port.is_some() || has_suffix {
            return Some(format!("http://{trimmed}"));
        }
        return None;
    }

    if !host_lower.contains('.') || host_lower.starts_with('.') || host_lower.ends_with('.') {
        return None;
    }

    let labels: Vec<&str> = host_lower.split('.').collect();
    if labels.len() < 2 || !labels.iter().all(|l| is_valid_host_label(l)) {
        return None;
    }

    let tld = *labels.last()?;
    if tld.len() < 2 || !tld.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }

    let starts_with_www = labels.first() == Some(&"www") && labels.len() >= 3;
    let is_common_tld = COMMON_WEB_TLDS.binary_search(&tld).is_ok();

    if starts_with_www || has_suffix || port.is_some() || is_common_tld {
        Some(format!("https://{trimmed}"))
    } else {
        None
    }
}

pub fn is_url(value: &str) -> bool {
    normalize_url(value).is_some()
}

/// Extracts a concise display host from a URL (stripping scheme, `www.`, and path).
/// Handles `zotero://` and `file://` deep links cleanly as well.
pub fn url_display_host(url: &str) -> String {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("zotero://") {
        return "Zotero".into();
    }
    if let Some(path) = trimmed.strip_prefix("file://") {
        return Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Local file")
            .replace("%20", " ");
    }
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let authority = without_scheme.split(['/', '?', '#']).next().unwrap_or(trimmed);
    authority.strip_prefix("www.").unwrap_or(authority).to_string()
}

/// Whether `text` starts with `http://` or `https://`, ignoring ASCII case.
///
/// Uses `str::get` rather than slicing: a fixed byte offset can land inside a
/// multi-byte character (`ó`, `ñ`, emoji), where `&text[..n]` would panic.
pub(crate) fn starts_with_http_scheme(text: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| {
        text.get(..scheme.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
    })
}

/// One-way extraction of explicit `http://` / `https://` URLs from note prose
/// (including Markdown link targets `[label](https://...)`).
///
/// Deduplicates case-insensitively while preserving first-seen order.
pub fn extract_urls_from_prose(body: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let bytes = body.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let rest = &body[i..];
        if !starts_with_http_scheme(rest) {
            let ch_len = rest.chars().next().map_or(1, char::len_utf8);
            i += ch_len;
            continue;
        }

        let start = i;
        let mut end = start;
        while end < bytes.len() {
            let ch = body[end..].chars().next().unwrap();
            if ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'' | '`') {
                break;
            }
            end += ch.len_utf8();
        }

        let raw = trim_url_trailing_punctuation(&body[start..end]);
        if let Some(normalized) = normalize_url(raw) {
            let key = normalized.to_lowercase();
            if seen.insert(key) {
                urls.push(normalized);
            }
        }
        i = end.max(start + 1);
    }

    urls
}

fn trim_url_trailing_punctuation(mut s: &str) -> &str {
    loop {
        if let Some(stripped) = s.strip_suffix(['.', ',', ';', ':', '!', '?']) {
            s = stripped;
            continue;
        }
        if let Some(stripped) = s.strip_suffix(')') {
            let opens = stripped.chars().filter(|&c| c == '(').count();
            let closes = stripped.chars().filter(|&c| c == ')').count();
            if closes >= opens {
                s = stripped;
                continue;
            }
        }
        if let Some(stripped) = s.strip_suffix(']') {
            let opens = stripped.chars().filter(|&c| c == '[').count();
            let closes = stripped.chars().filter(|&c| c == ']').count();
            if closes >= opens {
                s = stripped;
                continue;
            }
        }
        break;
    }
    s
}

/// Returns URLs found in `body` that are not already attached in `contexts`.
pub fn unattached_prose_urls(body: &str, contexts: &[DraftCaptureContext]) -> Vec<String> {
    let attached: std::collections::HashSet<String> = contexts
        .iter()
        .filter_map(|c| c.url().map(|u| u.trim().to_lowercase()))
        .collect();
    extract_urls_from_prose(body)
        .into_iter()
        .filter(|url| !attached.contains(&url.to_lowercase()))
        .collect()
}

pub fn normalize_text_label(value: &str) -> Option<(String, String)> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some((trimmed.to_string(), trimmed.to_lowercase()))
}

pub fn context_key(context: &DraftCaptureContext) -> String {
    match context {
        DraftCaptureContext::Text { label } => format!("text:{}", label.trim().to_lowercase()),
        DraftCaptureContext::Url { url, quote, .. } => {
            let url = url.trim().to_lowercase();
            match quote {
                Some(quote) => format!("url:{url}\n{quote}"),
                None => format!("url:{url}"),
            }
        }
        DraftCaptureContext::Image(DraftImage::Managed { managed_path, .. }) => {
            format!("image-managed:{managed_path}")
        }
        DraftCaptureContext::Image(DraftImage::File { source_path }) => {
            format!("image-file:{source_path}")
        }
        DraftCaptureContext::Image(DraftImage::Pasted {
            bytes,
            mime_type,
            file_name,
        }) => {
            let mut hasher = Sha256::new();
            hasher.update(mime_type.as_bytes());
            hasher.update(file_name.as_deref().unwrap_or("").as_bytes());
            hasher.update(bytes.as_ref());
            format!("image-pasted:{:x}", hasher.finalize())
        }
    }
}

/// Appends `next` to `contexts` only if no context with the same key already exists.
/// Returns `true` if inserted.
pub fn append_unique_context(
    contexts: &mut Vec<DraftCaptureContext>,
    next: DraftCaptureContext,
) -> bool {
    let key = context_key(&next);
    if contexts.iter().any(|existing| context_key(existing) == key) {
        return false;
    }
    contexts.push(next);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_http_and_https_urls() {
        assert!(is_url("https://gpui.rs/"));
        assert!(is_url("HTTP://EXAMPLE.COM/path?q=1"));
        assert!(!is_url("https://example.com with space"));
        assert!(!is_url("ftp://example.com"));
        assert!(!is_url("cryptography"));
    }

    #[test]
    fn normalizes_schemeless_urls_without_false_positives() {
        assert_eq!(
            normalize_url("github.com/cbr4l0k/seton").as_deref(),
            Some("https://github.com/cbr4l0k/seton")
        );
        assert_eq!(
            normalize_url("www.example.com").as_deref(),
            Some("https://www.example.com")
        );
        assert_eq!(
            normalize_url("docs.rs/gpui/latest").as_deref(),
            Some("https://docs.rs/gpui/latest")
        );
        assert_eq!(
            normalize_url("consensus.app").as_deref(),
            Some("https://consensus.app")
        );
        assert_eq!(
            normalize_url("localhost:3000/api").as_deref(),
            Some("http://localhost:3000/api")
        );

        // Source filenames, version numbers, and plain words remain tags
        assert_eq!(normalize_url("main.rs"), None);
        assert_eq!(normalize_url("notes.md"), None);
        assert_eq!(normalize_url("v1.2"), None);
        assert_eq!(normalize_url("localhost"), None);
        assert_eq!(normalize_url("ftp://example.com"), None);

        assert_eq!(
            DraftCaptureContext::from_raw_input("github.com/foo"),
            Some(DraftCaptureContext::Url {
                url: "https://github.com/foo".into(),
                display_label: None,
                status: Some("pending".into()),
                quote: None,
            })
        );
    }

    #[test]
    fn extracts_unattached_urls_from_prose() {
        let body = "Read [Rust](https://en.wikipedia.org/wiki/Rust_(programming_language)) and https://gpui.rs/. Duplicate: HTTPS://GPUI.RS/";
        let extracted = extract_urls_from_prose(body);
        assert_eq!(
            extracted,
            vec![
                "https://en.wikipedia.org/wiki/Rust_(programming_language)",
                "https://gpui.rs/",
            ]
        );

        let attached = vec![DraftCaptureContext::Url {
            url: "https://gpui.rs/".into(),
            display_label: None,
            status: None,
            quote: None,
        }];
        assert_eq!(
            unattached_prose_urls(body, &attached),
            vec!["https://en.wikipedia.org/wiki/Rust_(programming_language)"]
        );
    }

    #[test]
    fn extracts_urls_from_prose_with_multibyte_characters() {
        // Regression: byte offsets 7/8 used to land inside `ó` and panic.
        assert!(extract_urls_from_prose("Sobre có").is_empty());
        assert!(extract_urls_from_prose("Sobre cómo").is_empty());
        assert!(extract_urls_from_prose("mañana será otro día 🚀 日本語").is_empty());

        assert_eq!(
            extract_urls_from_prose("Sobre cómo: https://gpui.rs/ y también HTTP://example.com/año"),
            vec!["https://gpui.rs/", "HTTP://example.com/año"]
        );
    }

    #[test]
    fn deduplicates_text_and_url_case_insensitively() {
        let mut contexts = Vec::new();
        assert!(append_unique_context(
            &mut contexts,
            DraftCaptureContext::Text {
                label: "Cryptography".into()
            }
        ));
        assert!(!append_unique_context(
            &mut contexts,
            DraftCaptureContext::Text {
                label: " cryptography ".into()
            }
        ));
        assert!(append_unique_context(
            &mut contexts,
            DraftCaptureContext::Url {
                url: "https://Example.com".into(),
                display_label: None,
                status: None,
                quote: None,
            }
        ));
        assert!(!append_unique_context(
            &mut contexts,
            DraftCaptureContext::Url {
                url: "https://example.com".into(),
                display_label: None,
                status: None,
                quote: None,
            }
        ));
        assert_eq!(contexts.len(), 2);
    }

    #[test]
    fn managed_image_maps_to_image_managed_even_when_source_path_present() {
        let draft = DraftCaptureContext::Image(DraftImage::Managed {
            managed_path: "/vault/capture-contexts/images/abc.png".into(),
            source_path: Some("/home/user/pic.png".into()),
        });
        assert_eq!(
            draft.to_save_input(),
            CaptureContextInput::ImageManaged {
                managed_path: "/vault/capture-contexts/images/abc.png".into(),
            }
        );
    }

    #[test]
    fn highlights_of_one_page_are_distinct_and_survive_saving() {
        let highlight = |quote: &str| DraftCaptureContext::Url {
            url: "https://e.com/post".into(),
            display_label: Some("Post".into()),
            status: Some("resolved".into()),
            quote: Some(quote.into()),
        };
        let mut contexts = vec![];
        assert!(append_unique_context(&mut contexts, highlight("one")));
        assert!(append_unique_context(&mut contexts, highlight("two")));
        assert!(!append_unique_context(&mut contexts, highlight("two")));
        assert_eq!(
            contexts[0].to_save_input(),
            CaptureContextInput::Url {
                url: "https://e.com/post".into(),
                display_label: Some("Post".into()),
                quote: Some("one".into()),
            }
        );
    }
}
