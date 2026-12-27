use std::fs::OpenOptions;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreResult;
use crate::paths::AppPaths;

const CAPTURE_STATE_FILE_NAME: &str = "capture-state.json";

/// Lightweight persistent quick-capture state so sticky tags and an unsaved
/// draft survive cold-mode process exits.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureState {
    #[serde(default)]
    pub sticky: bool,
    #[serde(default)]
    pub sticky_labels: Vec<String>,
    #[serde(default)]
    pub pending_body: String,
    /// Links attached to the unsaved draft, with the passages they reopen.
    #[serde(default)]
    pub pending_links: Vec<PendingLink>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingLink {
    pub url: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub quote: Option<String>,
}

impl CaptureState {
    pub fn file_path(paths: &AppPaths) -> PathBuf {
        paths.data_dir.join(CAPTURE_STATE_FILE_NAME)
    }

    /// Loads quick-capture state from disk. Missing or corrupt files silently
    /// fall back to defaults so capture startup is never blocked.
    pub fn load(paths: &AppPaths) -> Self {
        Self::load_from_path(&Self::file_path(paths))
    }

    pub fn load_from_path(path: &Path) -> Self {
        let Ok(bytes) = std::fs::read(path) else {
            return Self::default();
        };
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    /// Atomically writes quick-capture state via a sibling temp file and rename.
    pub fn save(&self, paths: &AppPaths) -> CoreResult<()> {
        paths.ensure_dirs()?;
        self.save_to_path(&Self::file_path(paths))
    }

    pub fn save_to_path(&self, path: &Path) -> CoreResult<()> {
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)?;

        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|err| crate::error::CoreError::Runtime(format!("serialize capture state: {err}")))?;

        let tmp_name = format!(".{CAPTURE_STATE_FILE_NAME}.{}.tmp", Uuid::new_v4());
        let tmp_path = parent.join(tmp_name);
        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let mut file = opts.open(&tmp_path)?;
        if let Err(err) = file.write_all(&bytes).and_then(|_| file.sync_all()) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        drop(file);

        if let Err(err) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err.into());
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn round_trips_and_overwrites_atomically() {
        let temp = TempDir::new().unwrap();
        let paths = AppPaths::from_root(temp.path());

        assert_eq!(CaptureState::load(&paths), CaptureState::default());

        let state = CaptureState {
            sticky: true,
            sticky_labels: vec!["reading".into(), "rust".into()],
            pending_body: "Draft thought".into(),
            pending_links: vec![PendingLink {
                url: "https://e.com/#:~:text=a".into(),
                label: Some("Page".into()),
                quote: Some("a".into()),
            }],
        };
        state.save(&paths).unwrap();
        assert_eq!(CaptureState::load(&paths), state);

        let updated = CaptureState {
            sticky: true,
            sticky_labels: vec!["reading".into()],
            pending_body: String::new(),
            pending_links: vec![],
        };
        updated.save(&paths).unwrap();
        assert_eq!(CaptureState::load(&paths), updated);
    }

    #[test]
    fn corrupt_json_falls_back_to_default() {
        let temp = TempDir::new().unwrap();
        let paths = AppPaths::from_root(temp.path());
        std::fs::write(CaptureState::file_path(&paths), b"{not-json").unwrap();

        assert_eq!(CaptureState::load(&paths), CaptureState::default());
    }
}
