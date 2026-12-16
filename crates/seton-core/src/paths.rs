use std::path::{Path, PathBuf};

use crate::error::{CoreError, CoreResult};

pub const APP_IDENTIFIER: &str = "com.seton.thoughtinbox";
pub const DATA_DIR_ENV_VAR: &str = "SETON_DATA_DIR";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub images_dir: PathBuf,
}

impl AppPaths {
    pub fn from_root(root: &Path) -> Self {
        Self {
            data_dir: root.to_path_buf(),
            db_path: root.join("seton.sqlite"),
            images_dir: root.join("capture-contexts").join("images"),
        }
    }

    /// Resolves the platform app data directory matching Tauri's `app_data_dir()`
    /// for `com.seton.thoughtinbox`, with an optional `SETON_DATA_DIR` override.
    pub fn resolve_default() -> CoreResult<Self> {
        if let Ok(override_dir) = std::env::var(DATA_DIR_ENV_VAR) {
            let trimmed = override_dir.trim();
            if !trimmed.is_empty() {
                return Ok(Self::from_root(Path::new(trimmed)));
            }
        }

        let base = dirs::data_dir().ok_or_else(|| {
            CoreError::Runtime("could not resolve platform application data directory".into())
        })?;
        Ok(Self::from_root(&base.join(APP_IDENTIFIER)))
    }

    pub fn ensure_dirs(&self) -> CoreResult<()> {
        if let Some(parent) = self.db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::create_dir_all(&self.images_dir)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_db_and_images_paths_under_root() {
        let root = PathBuf::from("/tmp/seton-test");
        let paths = AppPaths::from_root(&root);

        assert_eq!(paths.data_dir, root);
        assert!(paths.db_path.ends_with("seton.sqlite"));
        assert!(paths.images_dir.ends_with("capture-contexts/images"));
    }
}
