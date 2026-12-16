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
    pub fn from_raw_input(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if is_url(trimmed) {
            Some(Self::Url {
                url: trimmed.to_string(),
                display_label: None,
                status: Some("pending".into()),
            })
        } else {
            Some(Self::Text {
                label: trimmed.to_string(),
            })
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
            Self::Url { url, .. } => CaptureContextInput::Url {
                url: url.trim().to_string(),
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

pub fn is_url(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.contains(char::is_whitespace) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    (lower.starts_with("http://") && trimmed.len() > "http://".len())
        || (lower.starts_with("https://") && trimmed.len() > "https://".len())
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
        DraftCaptureContext::Url { url, .. } => format!("url:{}", url.trim().to_lowercase()),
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
                status: None
            }
        ));
        assert!(!append_unique_context(
            &mut contexts,
            DraftCaptureContext::Url {
                url: "https://example.com".into(),
                display_label: None,
                status: None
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
}
