use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result};
use rusqlite::{OptionalExtension as _, params};

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS snapshots (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL,
        saved_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS local_files (
        path TEXT PRIMARY KEY,
        parent TEXT NOT NULL,
        mtime INTEGER NOT NULL,
        size INTEGER NOT NULL,
        track TEXT NOT NULL
    );
    DROP TABLE IF EXISTS local_folders;
    CREATE TABLE IF NOT EXISTS local_dirs (
        path TEXT PRIMARY KEY,
        parent TEXT NOT NULL,
        mtime INTEGER NOT NULL,
        cover TEXT,
        portrait TEXT,
        banner TEXT
    );
    CREATE TABLE IF NOT EXISTS lyrics (
        key TEXT PRIMARY KEY,
        version INTEGER NOT NULL,
        stored INTEGER NOT NULL,
        value TEXT NOT NULL
    );";

/// A key to text store for data the app can always fetch again. It lives in the cache directory
/// rather than in [`crate::Database`], so deleting it costs a reload and never a favorite, a play
/// or a playlist. Every call opens its own connection, which is what makes it safe to use from a
/// blocking thread.
#[derive(Clone)]
pub struct Cache {
    path: PathBuf,
    ready: Arc<Mutex<bool>>,
}

impl Cache {
    /// `$XDG_CACHE_HOME/wisp/cache.sqlite` and equivalent on Windows.
    pub fn standard() -> Self {
        let dir = paths::cache_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("wisp");
        Self::at(dir.join("cache.sqlite"))
    }

    pub fn at(path: PathBuf) -> Self {
        Self {
            path,
            ready: Arc::new(Mutex::new(false)),
        }
    }

    /// The value under `key` as `read` makes of it. `read` sees the text where sqlite holds it,
    /// so a snapshot of many megabytes is never copied before it is parsed.
    pub fn read<T>(&self, key: &str, read: impl FnOnce(&str) -> T) -> Result<Option<T>> {
        let connection = self.open()?;
        connection
            .query_row(
                "SELECT value FROM snapshots WHERE key = ?",
                params![key],
                |row| Ok(read(row.get_ref(0)?.as_str()?)),
            )
            .optional()
            .context("cannot read a cached value")
    }

    pub fn write(&self, key: &str, value: &str, saved_at: i64) -> Result<()> {
        let connection = self.open()?;
        connection
            .execute(
                "INSERT INTO snapshots (key, value, saved_at) VALUES (?, ?, ?)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, saved_at = excluded.saved_at",
                params![key, value, saved_at],
            )
            .context("cannot write a cached value")?;
        Ok(())
    }

    /// Writes `value` under `key` only when it is at least as new as the value already kept,
    /// so a read that started before a newer one never replaces what that one wrote.
    pub fn write_newer(&self, key: &str, value: &str, saved_at: i64) -> Result<()> {
        let connection = self.open()?;
        connection
            .execute(
                "INSERT INTO snapshots (key, value, saved_at) VALUES (?, ?, ?)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, saved_at = excluded.saved_at
                 WHERE excluded.saved_at >= snapshots.saved_at",
                params![key, value, saved_at],
            )
            .context("cannot write a cached value")?;
        Ok(())
    }

    /// The value under each of `keys`, in order, `None` where none is stored, as `read` makes
    /// of it.
    pub fn read_all<T>(
        &self,
        keys: &[String],
        read: impl Fn(&str) -> T,
    ) -> Result<Vec<Option<T>>> {
        let connection = self.open()?;
        let mut statement = connection
            .prepare("SELECT value FROM snapshots WHERE key = ?")
            .context("cannot read cached values")?;
        let mut values = Vec::with_capacity(keys.len());
        for key in keys {
            let value: Option<String> = statement
                .query_row(params![key], |row| row.get(0))
                .optional()
                .context("cannot read a cached value")?;
            values.push(value.map(|value| read(&value)));
        }
        Ok(values)
    }

    /// Drops every key under `prefix`, which is how a whole provider is forgotten at once.
    pub fn forget(&self, prefix: &str) -> Result<()> {
        let connection = self.open()?;
        connection
            .execute(
                "DELETE FROM snapshots WHERE key LIKE ? || '%'",
                params![prefix],
            )
            .context("cannot drop cached values")?;
        Ok(())
    }

    /// The lyrics stored under `key` by format `version`, as the json they were written in.
    pub fn lyrics(&self, key: &str, version: u32) -> Result<Option<String>> {
        let connection = self.open()?;
        connection
            .query_row(
                "SELECT value FROM lyrics WHERE key = ? AND version = ?",
                params![key, version],
                |row| row.get(0),
            )
            .optional()
            .context("cannot read cached lyrics")
    }

    /// Stores `entries` as `(key, stored_at, json)` in one transaction, then drops all but the
    /// `keep` most recently stored. An entry never replaces one stored after it, so an old
    /// answer moved in late cannot overwrite a newer one.
    pub fn keep_lyrics(
        &self,
        version: u32,
        entries: impl IntoIterator<Item = (String, i64, String)>,
        keep: usize,
    ) -> Result<()> {
        let mut connection = self.open()?;
        let transaction = connection
            .transaction()
            .context("cannot start writing lyrics")?;
        {
            let mut insert = transaction
                .prepare(
                    "INSERT INTO lyrics (key, version, stored, value) VALUES (?, ?, ?, ?)
                     ON CONFLICT(key) DO UPDATE SET version = excluded.version,
                         stored = excluded.stored, value = excluded.value
                     WHERE excluded.stored >= lyrics.stored",
                )
                .context("cannot prepare a lyrics write")?;
            for (key, stored, value) in entries {
                insert
                    .execute(params![key, version, stored, value])
                    .context("cannot write cached lyrics")?;
            }
        }
        transaction
            .execute(
                "DELETE FROM lyrics WHERE key NOT IN
                     (SELECT key FROM lyrics ORDER BY stored DESC LIMIT ?)",
                params![keep as i64],
            )
            .context("cannot trim cached lyrics")?;
        transaction.commit().context("cannot save cached lyrics")
    }
    /// A connection with every cache table in place. The local scan index reaches for this
    /// directly, the way local playlists do with [`crate::Database`].
    pub fn open(&self) -> Result<rusqlite::Connection> {
        crate::connect(&self.path, SCHEMA, Some(migrate), &self.ready, "the cache")
    }
}

/// Adds the banner column to an older folder index and drops its rows so the next scan lists
/// every folder once to pick up existing artist banners.
fn migrate(connection: &rusqlite::Connection) -> Result<()> {
    let has_banner: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('local_dirs') WHERE name = 'banner')",
        [],
        |row| row.get(0),
    )?;
    if !has_banner {
        connection.execute_batch(
            "BEGIN;
             ALTER TABLE local_dirs ADD COLUMN banner TEXT;
             DELETE FROM local_dirs;
             COMMIT;",
        )?;
    }
    Ok(())
}
