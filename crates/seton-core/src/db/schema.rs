use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

use crate::error::CoreResult;
use crate::paths::AppPaths;

pub async fn connect(paths: &AppPaths) -> CoreResult<SqlitePool> {
    let options = SqliteConnectOptions::new()
        .filename(&paths.db_path)
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(Duration::from_secs(5));

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;

    sqlx::migrate!("./migrations").run(&pool).await?;

    Ok(pool)
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha384};

    #[test]
    fn migration_files_match_original_tauri_checksums() {
        let expected: &[(&str, &str)] = &[
            (
                include_str!("../../migrations/0001_initial.sql"),
                "25dfc4a2151154ca311f52d4de9bc4b956d17423e05826334ca98a83dc2511653b9a74dfebfa2a9e38b41b574132b3fb",
            ),
            (
                include_str!("../../migrations/0002_note_search_fts.sql"),
                "e42e12b348fdc82bda81d7b8c05c0b1d6d2ebbc81f0758ffa60075e9b6f5ecfd640a7767789496e0535217c21f641a0c",
            ),
            (
                include_str!("../../migrations/0003_shared_text_contexts.sql"),
                "b71e7d7fb4674cd8d7f0bda8d1ce265e87330f601eb08d9bd078299f0bb03bec588b8ba894ff2c7594962deb2f6cd3d0",
            ),
            (
                include_str!("../../migrations/0004_url_title_metadata.sql"),
                "c60d6a921df88dc007ac9215449d265daed4b152c1d9d2fc94c952c070058674b0168d2b820f999cf26fb511dfd7053b",
            ),
            (
                include_str!("../../migrations/0005_url_title_jobs.sql"),
                "3b01efb09431920b524814fb57c1635e4b7937e59c6dfe2c40342c4bf934b5c5a99fad907ae7162cd59909dad1ce863d",
            ),
        ];

        for (index, (contents, expected_hex)) in expected.iter().enumerate() {
            let digest = Sha384::digest(contents.as_bytes());
            let actual_hex = format!("{digest:x}");
            assert_eq!(
                &actual_hex,
                expected_hex,
                "migration 000{} checksum drifted from Tauri vault",
                index + 1
            );
        }
    }
}
