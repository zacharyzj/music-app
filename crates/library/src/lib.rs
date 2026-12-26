mod catalog;
mod playlists;
mod queue_store;
mod scan;
use anyhow::Result;
pub use catalog::PAGE_SIZE;
use lofty::file::AudioFile;
use music_core::*;
pub use queue_store::QueueSnapshot;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub fn downloaded_audio(path: &Path) -> Result<(&'static str, u64)> {
    use lofty::{
        file::{FileType, TaggedFileExt},
        probe::Probe,
    };
    let tagged = Probe::open(path)?.guess_file_type()?.read()?;
    let extension = match tagged.file_type() {
        FileType::Mpeg => "mp3",
        FileType::Mp4 => "m4a",
        FileType::Flac => "flac",
        FileType::Opus => "opus",
        FileType::Vorbis => "ogg",
        FileType::Wav => "wav",
        FileType::Aac => "aac",
        FileType::Aiff => "aiff",
        FileType::Ape => "ape",
        _ => anyhow::bail!("不支持的下载音频格式"),
    };
    let duration = tagged.properties().duration().as_millis() as u64;
    anyhow::ensure!(duration > 0, "下载文件没有可播放的音频");
    Ok((extension, duration))
}

pub struct Library {
    pub db: Connection,
    root: PathBuf,
    catalog: catalog::Paging,
    pages: queue_store::PageStore,
}
impl Library {
    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        let db = Connection::open(root.join("library.sqlite"))?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS kv(key TEXT PRIMARY KEY,value TEXT NOT NULL); CREATE TABLE IF NOT EXISTS tracks(id TEXT PRIMARY KEY,path TEXT UNIQUE NOT NULL,root TEXT NOT NULL,stamp TEXT NOT NULL,data TEXT NOT NULL); CREATE TABLE IF NOT EXISTS liked(id TEXT PRIMARY KEY); CREATE TABLE IF NOT EXISTS playlists(id TEXT PRIMARY KEY,name TEXT NOT NULL,tracks TEXT NOT NULL);")?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS liked_plugin_tracks(source TEXT NOT NULL,id TEXT NOT NULL,data TEXT NOT NULL,PRIMARY KEY(source,id))")?;
        catalog::install(&db)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS queue_pages(id INTEGER PRIMARY KEY,data TEXT NOT NULL)",
        )?;
        Ok(Self {
            db,
            root: root.into(),
            catalog: catalog::Paging::default(),
            pages: queue_store::PageStore::default(),
        })
    }
    /// Upgrade old catalogs on the scan worker, without blocking the UI thread.
    pub fn prepare_search(&self) -> Result<()> {
        catalog::search::rebuild(&self.db)
    }

    pub fn get(&self, key: &str) -> Value {
        self.get_serialized(key).unwrap_or_default()
    }

    /// Decode directly from SQLite while the row is alive. Large queues do not
    /// need a second copy of the JSON text or an intermediate Value tree.
    pub fn get_serialized<T: serde::de::DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.try_get_serialized(key).ok().flatten()
    }

    fn try_get_serialized<T: serde::de::DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let mut stmt = self
            .db
            .prepare_cached("SELECT value FROM kv WHERE key=?1")?;
        let mut rows = stmt.query([key])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(row.get_ref(0)?.as_str()?)?))
    }

    pub fn set(&self, key: &str, v: Value) -> Result<()> {
        self.set_serialized(key, &v)
    }
    pub fn set_serialized(&self, key: &str, v: &impl serde::Serialize) -> Result<()> {
        self.db.execute(
            "INSERT INTO kv VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, serde_json::to_string(v)?],
        )?;
        Ok(())
    }
    /// Read related session keys in a single snapshot.
    pub fn transaction<T>(&self, f: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        self.transact(rusqlite::TransactionBehavior::Deferred, f)
    }

    /// Take the writer lock before checking revisions. This avoids upgrading a
    /// stale WAL snapshot if a concurrent scan commits between reads and writes.
    pub fn write_transaction<T>(&self, f: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        self.transact(rusqlite::TransactionBehavior::Immediate, f)
    }

    fn transact<T>(
        &self,
        behavior: rusqlite::TransactionBehavior,
        f: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, behavior)?;
        // Never publish new lazy page IDs on a rollback or failed COMMIT.
        // Clear any abandoned session (e.g. an unwound transaction) first.
        self.pages.take();
        let result = f(self);
        let pending = self.pages.take();
        let result = result?;
        tx.commit()?;
        if let Some(pending) = pending {
            pending.committed(self);
        }
        Ok(result)
    }
    pub fn has_playlist(&self, id: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM playlists WHERE id=?1)",
            [id],
            |row| row.get(0),
        )?)
    }
    pub fn folders(&self) -> Vec<String> {
        serde_json::from_value(self.get("folders")).unwrap_or_default()
    }
    pub fn add_folder(&self, path: &Path) -> Result<()> {
        let path = std::fs::canonicalize(path)?.to_string_lossy().to_string();
        let mut folders = self.folders();
        if !folders.contains(&path) {
            folders.push(path);
        }
        self.set("folders", json!(folders))
    }
    pub fn downloaded_path(&self, key: &ResourceKey) -> Option<PathBuf> {
        self.downloaded_path_with_quality(key, None)
    }

    pub fn downloaded_path_with_quality(
        &self,
        key: &ResourceKey,
        quality: Option<DownloadQuality>,
    ) -> Option<PathBuf> {
        let id = self.get(&download_key(key, quality));
        self.path(id.as_str()?).ok().filter(|p| p.is_file())
    }

    pub fn index_download(&mut self, path: &Path, item: Item) -> Result<()> {
        self.index_download_with_quality(path, item, None)
    }

    pub fn index_download_with_quality(
        &mut self,
        path: &Path,
        mut item: Item,
        quality: Option<DownloadQuality>,
    ) -> Result<()> {
        let directory = self.root.join("downloads").canonicalize()?;
        let path = path.canonicalize()?;
        anyhow::ensure!(
            path.parent() == Some(&directory),
            "下载文件位于音乐目录之外"
        );
        let meta = path.metadata()?;
        let stamp = format!("{}:{:?}", meta.len(), meta.modified());
        let path = path.to_string_lossy();
        catalog::write_tracks(&mut self.db, 1, |tx, groups, changes| {
            let local_id: Option<String> = tx
                .query_row(
                    "SELECT id FROM tracks WHERE path=?1",
                    [path.as_ref()],
                    |r| r.get(0),
                )
                .optional()?;
            let was_present = local_id.is_some();
            let remote = download_key(&item.key, None);
            let variant = quality.map(|quality| download_key(&item.key, Some(quality)));
            item.key = ResourceKey {
                source: "local".into(),
                id: local_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            };
            item.unavailable = false;
            item.cover.clear();
            tx.execute(
                "INSERT INTO tracks VALUES(?1,?2,?3,?4,?5)
                 ON CONFLICT(path) DO UPDATE SET stamp=excluded.stamp,data=excluded.data",
                params![
                    item.key.id,
                    path,
                    directory.to_string_lossy(),
                    stamp,
                    serde_json::to_string(&item)?
                ],
            )?;
            changes.before(tx, path.as_ref());
            tx.execute(
                catalog::search::UPSERT,
                params![path, catalog::search::terms(&item), item.artist, item.album],
            )?;
            groups.record(tx, path.as_ref(), &item, was_present)?;
            let id = json!(item.key.id).to_string();
            for key in std::iter::once(remote).chain(variant) {
                tx.execute(
                    "INSERT OR REPLACE INTO kv(key,value) VALUES(?1,?2)",
                    params![key, id],
                )?;
            }
            Ok(())
        })
    }

    pub fn path(&self, id: &str) -> Result<PathBuf> {
        Ok(PathBuf::from(self.db.query_row(
            "SELECT path FROM tracks WHERE id=?1",
            [id],
            |r| r.get::<_, String>(0),
        )?))
    }
    fn run(&mut self, r: Request) -> Result<Value> {
        let a = r.args;
        let id = a["id"].as_str().unwrap_or("");
        match r.op.as_str() {
            "stream" => Ok(
                json!({"url":url::Url::from_file_path(self.path(id)?).map_err(|_|anyhow::anyhow!("无效本地路径"))?.as_str()}),
            ),
            "lyrics" => {
                let p = self.path(id)?.with_extension("lrc");
                Ok(json!({"lrc":std::fs::read_to_string(p).unwrap_or_default()}))
            }
            "isLiked" => {
                let mut lookup = self
                    .db
                    .prepare_cached("SELECT CASE WHEN ?2='local' THEN EXISTS(SELECT 1 FROM liked WHERE id=?1) ELSE EXISTS(SELECT 1 FROM liked_plugin_tracks WHERE source=?2 AND id=?1) END")?;
                let source = a["trackSource"].as_str().unwrap_or("local");
                let mut result = serde_json::Map::new();
                for track in a["ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    let liked: bool = lookup.query_row([track, source], |r| r.get(0))?;
                    result.insert(track.to_owned(), Value::Bool(liked));
                }
                Ok(Value::Object(result))
            }
            "like" => {
                self.edit_like(id, &a)?;
                Ok(Value::Null)
            }
            "createPlaylist" if a.get("track").is_none() => {
                let id = uuid::Uuid::new_v4().to_string();
                self.db.execute(
                    "INSERT INTO playlists VALUES(?1,?2,'[]')",
                    params![id, a["name"].as_str().unwrap_or("我的歌单")],
                )?;
                Ok(json!(id))
            }
            "createPlaylist" | "addToPlaylist" | "removeFromPlaylist" => {
                let create = r.op == "createPlaylist";
                let track = a["track"].as_str().unwrap_or("").to_owned();
                let key = ResourceKey {
                    source: a["source"].as_str().unwrap_or("local").into(),
                    id: track,
                };
                let (id, changed) = self.edit_playlist(
                    (!create).then_some(id),
                    a["name"].as_str().unwrap_or_default(),
                    key,
                    r.op != "removeFromPlaylist",
                    a.get("item")
                        .cloned()
                        .map(serde_json::from_value)
                        .transpose()?,
                )?;
                Ok(if create { json!(id) } else { json!(changed) })
            }
            "deletePlaylist" => {
                self.db.execute("DELETE FROM playlists WHERE id=?1", [id])?;
                Ok(Value::Null)
            }
            "renamePlaylist" => {
                self.db.execute(
                    "UPDATE playlists SET name=?1 WHERE id=?2",
                    params![a["name"].as_str().unwrap_or("我的歌单"), id],
                )?;
                Ok(Value::Null)
            }
            op => Ok(json!(self.catalog_page(op, &a)?)),
        }
    }
}

fn download_key(key: &ResourceKey, quality: Option<DownloadQuality>) -> String {
    let bucket = quality.map_or_else(|| "download".into(), |q| format!("download-{}", q.as_str()));
    format!("{bucket}/{}/{}", key.source, key.id)
}
impl MusicSource for Library {
    fn call(&mut self, r: Request) -> SourceResult {
        self.run(r)
            .map_err(|e| SourceError::new("local", e.to_string()))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn download_reuses_id_from_a_pending_scan_commit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let downloads = dir.path().join("downloads");
        std::fs::create_dir(&downloads)?;
        let path = downloads.join("track.mp3");
        std::fs::write(&path, b"fixture")?;
        let mut lib = Library::open(dir.path())?;
        let scanner = Library::open(dir.path())?;
        scanner.db.execute_batch("BEGIN IMMEDIATE")?;
        scanner.db.execute(
            "INSERT INTO tracks VALUES('scanned',?1,?2,'','{}')",
            params![
                path.canonicalize()?.to_string_lossy(),
                downloads.canonicalize()?.to_string_lossy()
            ],
        )?;
        // Release the competing writer exactly when indexing encounters it.
        lib.db.busy_handler(Some(move |attempt| {
            attempt == 0 && scanner.db.execute_batch("COMMIT").is_ok()
        }))?;
        let remote = ResourceKey {
            source: "test".into(),
            id: "1".into(),
        };
        lib.index_download(
            &path,
            Item {
                key: remote.clone(),
                kind: "track".into(),
                ..Default::default()
            },
        )?;
        assert_eq!(lib.downloaded_path(&remote), Some(path.canonicalize()?));
        assert_eq!(lib.tracks()?[0].key.id, "scanned");
        Ok(())
    }

    #[test]
    fn persist_and_playlist() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = Library::open(dir.path()).unwrap();
        lib.set("x", json!(42)).unwrap();
        assert_eq!(lib.get("x"), 42);
        let id = lib
            .call(Request::new("createPlaylist", json!({"name":"测试"})))
            .unwrap();
        assert!(id.is_string());
        let p = lib.call(Request::new("playlists", json!({}))).unwrap();
        assert_eq!(p["items"][0]["title"], "测试");
        let p = lib
            .call(Request::new(
                "search",
                json!({"kind":"playlist","query":"测试"}),
            ))
            .unwrap();
        assert_eq!(p["items"][0]["key"]["id"], id);
        let p = lib
            .call(Request::new(
                "search",
                json!({"kind":"playlist","query":"不匹配"}),
            ))
            .unwrap();
        assert!(p["items"].as_array().unwrap().is_empty());
        let track = "local-track";
        let membership = json!({"id":id, "track":track});
        for (op, changed) in [
            ("addToPlaylist", true),
            ("addToPlaylist", false),
            ("removeFromPlaylist", true),
        ] {
            assert_eq!(
                lib.call(Request::new(op, membership.clone())).unwrap(),
                changed
            );
        }
        for on in [true, false] {
            lib.call(Request::new("like", json!({"id":track,"on":on})))
                .unwrap();
            let result = lib
                .call(Request::new("isLiked", json!({"ids":[track,"another"]})))
                .unwrap();
            assert_eq!(result, json!({track:on,"another":false}));
        }
    }
    #[test]
    fn a_full_album_queue_includes_tracks_beyond_the_library_page() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = Library::open(dir.path()).unwrap();
        for n in 0..103 {
            let id = format!("{n:03}");
            let track = Item {
                key: ResourceKey {
                    source: "local".into(),
                    id: id.clone(),
                },
                kind: "track".into(),
                artist: "Artist".into(),
                album: "Box".into(),
                ..Default::default()
            };
            lib.db
                .execute(
                    "INSERT INTO tracks VALUES (?1,?1,'root','',?2)",
                    params![id, serde_json::to_string(&track).unwrap()],
                )
                .unwrap();
        }
        let page = lib.call(Request::new("library", json!({}))).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 100);
        let album = lib
            .call(Request::new("album", json!({"id":"Artist\u{1f}Box"})))
            .unwrap();
        assert_eq!(album["items"].as_array().unwrap().len(), 103);
        assert_eq!(album["more"], false);
    }
    #[test]
    fn scan_incremental_cancel_and_offline_root() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        std::fs::create_dir(&music).unwrap();
        std::fs::write(music.join("测试.mp3"), b"invalid tag but usable filename").unwrap();
        let mut lib = Library::open(&dir.path().join("data")).unwrap();
        lib.add_folder(&music).unwrap();
        lib.scan(&AtomicBool::new(false)).unwrap();
        let original = lib.tracks().unwrap();
        assert_eq!(original.len(), 1);
        lib.scan(&AtomicBool::new(false)).unwrap();
        assert_eq!(lib.tracks().unwrap()[0].key, original[0].key);
        std::fs::remove_file(music.join("测试.mp3")).unwrap();
        lib.scan(&AtomicBool::new(true)).unwrap();
        assert_eq!(lib.tracks().unwrap().len(), 1);
        std::fs::rename(&music, dir.path().join("offline")).unwrap();
        assert!(!lib.scan(&AtomicBool::new(false)).unwrap().is_empty());
        assert_eq!(lib.tracks().unwrap().len(), 1);
        std::fs::create_dir(&music).unwrap();
        lib.scan(&AtomicBool::new(false)).unwrap();
        assert!(lib.tracks().unwrap().is_empty());
    }
}
