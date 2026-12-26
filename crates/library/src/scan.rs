use super::*;
use lofty::{file::TaggedFileExt, tag::Accessor};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, Ordering},
};

struct IndexedTrack {
    id: String,
    stamp: String,
}

struct Update {
    id: String,
    path: String,
    stamp: String,
    old_stamp: Option<String>,
    data: String,
    terms: Vec<u8>,
    artist: String,
    album: String,
}

fn indexed_track(row: &rusqlite::Row<'_>) -> rusqlite::Result<IndexedTrack> {
    Ok(IndexedTrack {
        id: row.get(0)?,
        stamp: row.get(1)?,
    })
}

impl Library {
    pub fn scan(&mut self, cancel: &AtomicBool) -> Result<Vec<String>> {
        let mut warnings = Vec::new();
        let mut folders = self.folders();
        if let Ok(downloads) = self.root.join("downloads").canonicalize() {
            let downloads = downloads.to_string_lossy().into_owned();
            if !folders.contains(&downloads) {
                folders.push(downloads);
            }
        }
        for folder in folders {
            if cancel.load(Ordering::Relaxed) {
                return Ok(vec!["扫描已取消".into()]);
            }
            // Read one snapshot before walking. Never remove a track added by another
            // connection after this scan began, even if it wasn't seen during the walk.
            let mut missing = self
                .db
                .prepare_cached("SELECT id,stamp,path FROM tracks WHERE root=?1")?
                .query_map([&folder], |row| {
                    Ok((row.get::<_, String>(2)?, indexed_track(row)?))
                })?
                .collect::<rusqlite::Result<HashMap<_, _>>>()?;
            let mut lookup = self
                .db
                .prepare_cached("SELECT id,stamp FROM tracks WHERE path=?1")?;
            let mut complete = true;
            let mut updates = Vec::new();
            for entry in walkdir::WalkDir::new(&folder).follow_links(false) {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(vec!["扫描已取消".into()]);
                }
                let entry = match entry {
                    Ok(x) => x,
                    Err(e) => {
                        complete = false;
                        warnings.push(e.to_string());
                        continue;
                    }
                };
                if !entry.file_type().is_file() {
                    continue;
                }
                let p = entry.path();
                let ext = p
                    .extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_ascii_lowercase();
                if ![
                    "mp3", "flac", "m4a", "wav", "ogg", "opus", "ape", "aif", "aiff", "aac",
                ]
                .contains(&ext.as_str())
                {
                    continue;
                }
                let path = p.to_string_lossy().to_string();
                let meta = match p.metadata() {
                    Ok(v) => v,
                    Err(e) => {
                        complete = false;
                        warnings.push(e.to_string());
                        continue;
                    }
                };
                let stamp = format!("{}:{:?}", meta.len(), meta.modified());
                // Overlapping music folders may have indexed this path under another root.
                let old = match missing.remove(&path) {
                    Some(record) => Some(record),
                    None => lookup.query_row([&path], indexed_track).optional()?,
                };
                let (id, old_stamp) = match old {
                    Some(record) if record.stamp == stamp => continue,
                    Some(record) => (record.id, Some(record.stamp)),
                    None => (uuid::Uuid::new_v4().to_string(), None),
                };
                let item = self.read_item(p, &id, &mut warnings)?;
                updates.push(Update {
                    id,
                    path,
                    stamp,
                    old_stamp,
                    data: serde_json::to_string(&item)?,
                    terms: catalog::search::terms(&item),
                    artist: item.artist,
                    album: item.album,
                });
            }
            drop(lookup);
            if cancel.load(Ordering::Relaxed) {
                return Ok(vec!["扫描已取消".into()]);
            }
            if !complete {
                missing.clear();
            }
            if !updates.is_empty() || !missing.is_empty() {
                save_changes(&mut self.db, &folder, updates, missing)?;
            }
        }
        if cancel.load(Ordering::Relaxed) {
            return Ok(vec!["扫描已取消".into()]);
        }
        catalog::search::rebuild(&self.db)?;
        Ok(warnings)
    }

    fn read_item(&self, p: &Path, id: &str, warnings: &mut Vec<String>) -> Result<Item> {
        let mut item = Item {
            key: ResourceKey {
                source: "local".into(),
                id: id.into(),
            },
            kind: "track".into(),
            title: p
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string(),
            ..Default::default()
        };
        match lofty::read_from_path(p) {
            Ok(tagged) => {
                item.duration_ms = tagged.properties().duration().as_millis() as u64;
                if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
                    item.title = tag.title().map(|s| s.to_string()).unwrap_or(item.title);
                    item.artist = tag.artist().map(|s| s.to_string()).unwrap_or_default();
                    item.album = tag.album().map(|s| s.to_string()).unwrap_or_default();
                    if let Some(pic) = tag.pictures().first() {
                        let covers = self.root.join("covers");
                        std::fs::create_dir_all(&covers)?;
                        let cover = covers.join(format!("{id}.img"));
                        std::fs::write(&cover, pic.data())?;
                        item.cover = cover.to_string_lossy().to_string();
                    }
                }
            }
            Err(e) => warnings.push(format!("{}：标签不可读 ({e})", p.display())),
        }
        if item.cover.is_empty() {
            for name in ["cover.jpg", "folder.jpg", "cover.png", "folder.png"] {
                let cover = p.parent().unwrap().join(name);
                if cover.exists() {
                    item.cover = cover.to_string_lossy().to_string();
                    break;
                }
            }
        }
        item.subtitle = format!("{} · {}", item.artist, item.album);
        Ok(item)
    }
}

fn save_changes(
    db: &mut Connection,
    folder: &str,
    mut updates: Vec<Update>,
    missing: HashMap<String, IndexedTrack>,
) -> Result<()> {
    // Keep adjacent paths close in the index and the table on later scans.
    // Do the sort before taking the SQLite write lock.
    updates.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    // The UUID index is updated in random order even for path-sorted scans.
    // Give large batches room for its hot pages on this connection only.
    let batch = updates.len() + missing.len();
    let cache: i64 = db.pragma_query_value(None, "cache_size", |r| r.get(0))?;
    const SCAN_CACHE_KIB: i64 = 16 * 1024;
    let grow = batch >= 8192 && (-SCAN_CACHE_KIB..0).contains(&cache);
    if grow {
        db.pragma_update(None, "cache_size", -SCAN_CACHE_KIB)?;
    }
    let result = catalog::write_tracks(db, batch, |tx, groups, changes| {
        let mut insert = tx.prepare(
            "INSERT INTO tracks(id,path,root,stamp,data) VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(path) DO NOTHING",
        )?;
        let mut update =
            tx.prepare("UPDATE tracks SET stamp=?1,data=?2 WHERE id=?3 AND path=?4 AND stamp=?5")?;
        let mut index = tx.prepare(catalog::search::UPSERT)?;
        // A rescan often changes titles, artwork or timestamps while group
        // membership stays identical. Check that during the projection write
        // and avoid a second lookup in the representative table for every row.
        let mut same_groups = tx.prepare(
            "UPDATE catalog_search SET terms=?2 WHERE path=?1 AND artist=?3 AND album=?4",
        )?;
        let mut previous_group = None;
        for track in updates {
            let existing = track.old_stamp.is_some();
            let changed = if let Some(previous) = track.old_stamp {
                update.execute(params![
                    track.stamp,
                    track.data,
                    track.id,
                    track.path,
                    previous
                ])?
            } else {
                insert.execute(params![
                    track.id,
                    track.path,
                    folder,
                    track.stamp,
                    track.data
                ])?
            };
            // A concurrent download may already own this path. Only index rows
            // whose insert or compare-and-update actually succeeded.
            if changed != 0 {
                changes.before(tx, &track.path);
                let fields = params![track.path, track.terms, track.artist, track.album];
                if existing && same_groups.execute(fields)? != 0 {
                    continue;
                }
                index.execute(fields)?;
                // A later addition in the same group cannot beat the first
                // path. Retags must always retire their old representatives.
                let names = (track.artist, track.album);
                if existing || previous_group.as_ref() != Some(&names) {
                    groups.record_names(tx, &track.path, &names.0, &names.1, existing)?;
                    previous_group = Some(names);
                }
            }
        }
        let mut remove = tx.prepare("DELETE FROM tracks WHERE id=?1 AND path=?2 AND stamp=?3")?;
        let mut unindex = tx.prepare("DELETE FROM catalog_search WHERE path=?1")?;
        for (path, record) in missing {
            if remove.execute(params![record.id, path, record.stamp])? != 0 {
                changes.before(tx, &path);
                groups.remove(tx, &path)?;
                unindex.execute([path])?;
            }
        }
        Ok(())
    });
    if grow {
        db.pragma_update(None, "cache_size", cache)?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_large_batch_restores_cache_and_rolls_back_both_tables() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let db = &mut lib.db;
        db.pragma_update(None, "cache_size", -1024)?;
        db.execute_batch(
            "CREATE TEMP TRIGGER reject_terms BEFORE INSERT ON catalog_search
             WHEN NEW.path='1' BEGIN SELECT RAISE(ABORT,'index unavailable'); END;",
        )?;
        let updates = (0..8192)
            .map(|i| Update {
                id: i.to_string(),
                path: i.to_string(),
                stamp: "1".into(),
                old_stamp: None,
                data: "{}".into(),
                terms: vec![],
                artist: String::new(),
                album: String::new(),
            })
            .collect();
        let err = save_changes(db, "/music", updates, HashMap::new()).unwrap_err();
        assert!(err.to_string().contains("index unavailable"));
        let cache: i64 = db.pragma_query_value(None, "cache_size", |row| row.get(0))?;
        assert_eq!(cache, -1024);
        let empty: bool = db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM tracks) AND NOT EXISTS(SELECT 1 FROM catalog_search)",
            [],
            |row| row.get(0),
        )?;
        assert!(empty);
        Ok(())
    }

    #[test]
    #[ignore = "writes 100k synthetic tracks to a temporary library"]
    fn benchmark_scan_writes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let tracks: Vec<_> = (0..100_000_u64)
            .map(|i| {
                // Deterministic out-of-order paths and IDs make runs comparable.
                let n = (i * 42_733) % 100_000;
                let high = i.wrapping_mul(0x9E37_79B9_7F4A_7C15);
                let id = uuid::Uuid::from_u128((u128::from(high) << 64) | u128::from(i));
                (id.to_string(), n)
            })
            .collect();
        for (phase, stamp, previous) in [("insert", "v1", None), ("update", "v2", Some("v1"))] {
            let prepared = std::time::Instant::now();
            let changes: Vec<_> = tracks
                .iter()
                .map(|(id, n)| {
                    let item = Item {
                        key: ResourceKey {
                            source: "local".into(),
                            id: id.clone(),
                        },
                        kind: "track".into(),
                        title: format!("Song {n:06} {stamp}"),
                        artist: format!("Artist {:04}", n / 100),
                        album: format!("Album {:05}", n / 10),
                        subtitle: format!("Artist {:04} / Album {:05}", n / 100, n / 10),
                        duration_ms: 190_000,
                        ..Default::default()
                    };
                    Update {
                        id: id.clone(),
                        path: format!("/music/{:04}/{n:06}.flac", n / 100),
                        stamp: stamp.into(),
                        old_stamp: previous.map(str::to_owned),
                        // Preserve the original benchmark's JSON payload.
                        data: json!({
                            "key": item.key, "kind": item.kind, "title": item.title,
                            "artist": item.artist, "album": item.album, "subtitle": item.subtitle,
                            "duration_ms": item.duration_ms
                        })
                        .to_string(),
                        terms: catalog::search::terms(&item),
                        artist: item.artist,
                        album: item.album,
                    }
                })
                .collect();
            println!(
                "scan {phase} 100k preparation including search terms {:.3} ms",
                prepared.elapsed().as_secs_f64() * 1000.
            );
            let start = std::time::Instant::now();
            save_changes(&mut lib.db, "/music", changes, HashMap::new())?;
            println!(
                "scan {phase} 100k {:.3} ms",
                start.elapsed().as_secs_f64() * 1000.
            );
            let count: i64 = lib.db.query_row(
                "SELECT count(*) FROM tracks WHERE stamp=?1",
                [stamp],
                |row| row.get(0),
            )?;
            assert_eq!(count, tracks.len() as i64);
            let indexed: i64 =
                lib.db
                    .query_row("SELECT count(*) FROM catalog_search", [], |row| row.get(0))?;
            assert_eq!(indexed, count);
        }
        // Move the first track of an artist and an album into a new group,
        // then delete the successor. Both old groups still have later members.
        let first = "/music/0000/000000.flac";
        let data: String =
            lib.db
                .query_row("SELECT data FROM tracks WHERE path=?1", [first], |r| {
                    r.get(0)
                })?;
        let mut item: Item = serde_json::from_str(&data)?;
        item.artist = "Retagged".into();
        let retag = Update {
            id: item.key.id.clone(),
            path: first.into(),
            stamp: "v3".into(),
            old_stamp: Some("v2".into()),
            data: serde_json::to_string(&item)?,
            terms: catalog::search::terms(&item),
            artist: item.artist,
            album: item.album,
        };
        let second = "/music/0000/000001.flac";
        let record = lib.db.query_row(
            "SELECT id,stamp FROM tracks WHERE path=?1",
            [second],
            indexed_track,
        )?;
        for (op, updates, missing, successor) in [
            ("retag", vec![retag], HashMap::new(), second),
            (
                "delete",
                Vec::new(),
                HashMap::from([(second.to_owned(), record)]),
                "/music/0000/000002.flac",
            ),
        ] {
            let start = std::time::Instant::now();
            save_changes(&mut lib.db, "/music", updates, missing)?;
            println!(
                "scan {op} representative in 100k {:.3} ms",
                start.elapsed().as_secs_f64() * 1000.
            );
            let successors: i64 = lib.db.query_row(
                "SELECT count(*) FROM catalog_groups WHERE path=?1 AND
                 ((kind='artist' AND name='Artist 0000') OR
                  (kind='album' AND name='Artist 0000'||char(31)||'Album 00000'))",
                [successor],
                |row| row.get(0),
            )?;
            assert_eq!(successors, 2);
        }
        Ok(())
    }

    #[test]
    fn overlapping_folders_preserve_the_track_id_even_when_tags_change() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let music = dir.path().join("music");
        let album = music.join("album");
        let path = album.join("track.mp3");
        std::fs::create_dir_all(&album)?;
        std::fs::write(&path, b"first scan")?;
        let mut lib = Library::open(&dir.path().join("data"))?;
        lib.add_folder(&album)?;
        lib.add_folder(&music)?;
        let cancel = AtomicBool::new(false);
        lib.scan(&cancel)?;
        let original = lib.tracks()?.remove(0);
        std::fs::write(&path, b"changed track")?;
        lib.scan(&cancel)?;
        let current = lib.tracks()?;
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].key, original.key);
        assert_eq!(lib.path(&original.key.id)?, path.canonicalize()?);
        assert!(lib.scan(&cancel)?.is_empty());
        Ok(())
    }

    #[test]
    fn track_and_search_changes_commit_or_rollback_together() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let update = |title: &str, old_stamp: Option<&str>| {
            let item = Item {
                title: title.into(),
                ..Default::default()
            };
            Update {
                id: "id".into(),
                path: "path".into(),
                stamp: title.into(),
                old_stamp: old_stamp.map(str::to_owned),
                data: json!(item).to_string(),
                terms: catalog::search::terms(&item),
                artist: item.artist,
                album: item.album,
            }
        };
        let assert_indexed = |lib: &Library, title: &str| -> Result<()> {
            let tracks = lib.tracks()?;
            assert_eq!(tracks[0].title, title);
            let terms: Vec<u8> = lib.db.query_row(
                "SELECT terms FROM catalog_search WHERE path='path'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(terms, catalog::search::terms(&tracks[0]));
            Ok(())
        };
        save_changes(
            &mut lib.db,
            "root",
            vec![update("First", None)],
            HashMap::new(),
        )?;
        lib.db.execute_batch(
            "CREATE TRIGGER reject_terms BEFORE UPDATE ON catalog_search
             BEGIN SELECT RAISE(ABORT,'fixture'); END;",
        )?;
        let changes = || vec![update("Second", Some("First"))];
        assert!(save_changes(&mut lib.db, "root", changes(), HashMap::new()).is_err());
        assert_indexed(&lib, "First")?;
        lib.db.execute_batch("DROP TRIGGER reject_terms")?;
        save_changes(&mut lib.db, "root", changes(), HashMap::new())?;
        assert_indexed(&lib, "Second")?;
        let missing = HashMap::from([(
            "path".into(),
            IndexedTrack {
                id: "id".into(),
                stamp: "Second".into(),
            },
        )]);
        save_changes(&mut lib.db, "root", Vec::new(), missing)?;
        assert!(lib.tracks()?.is_empty());
        assert!(
            !lib.db
                .query_row("SELECT EXISTS(SELECT 1 FROM catalog_search)", [], |r| r
                    .get::<_, bool>(0))?
        );
        Ok(())
    }

    #[test]
    fn retagging_a_track_only_moves_representatives_when_membership_changes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let change = |artist: &str, stamp: &str, old: Option<&str>| {
            let item = Item {
                title: stamp.into(),
                artist: artist.into(),
                album: "Album".into(),
                ..Default::default()
            };
            Update {
                id: "1".into(),
                path: "song".into(),
                stamp: stamp.into(),
                old_stamp: old.map(str::to_owned),
                data: json!(item).to_string(),
                terms: catalog::search::terms(&item),
                artist: item.artist,
                album: item.album,
            }
        };
        save_changes(
            &mut lib.db,
            "root",
            vec![change("A", "1", None)],
            HashMap::new(),
        )?;
        lib.db.execute_batch(
            "CREATE TEMP TRIGGER unexpected_group BEFORE INSERT ON catalog_groups
             BEGIN SELECT RAISE(ABORT,'unnecessary group write'); END;",
        )?;
        save_changes(
            &mut lib.db,
            "root",
            vec![change("A", "2", Some("1"))],
            HashMap::new(),
        )?;
        lib.db.execute_batch("DROP TRIGGER unexpected_group")?;
        save_changes(
            &mut lib.db,
            "root",
            vec![change("B", "3", Some("2"))],
            HashMap::new(),
        )?;
        let artists = lib.catalog_page("library", &json!({"kind":"artist"}))?;
        assert_eq!(artists.items.len(), 1);
        assert_eq!(artists.items[0].title, "B");
        Ok(())
    }

    #[test]
    fn retagging_and_removal_elect_only_surviving_earliest_members() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let change = |path: &str, artist: &str, album: &str, existing: bool| {
            let item = Item {
                artist: artist.into(),
                album: album.into(),
                subtitle: path.into(),
                ..Default::default()
            };
            Update {
                id: path.into(),
                path: path.into(),
                stamp: if existing { "2" } else { "1" }.into(),
                old_stamp: existing.then(|| "1".into()),
                data: serde_json::to_string(&item).unwrap(),
                terms: catalog::search::terms(&item),
                artist: item.artist,
                album: item.album,
            }
        };
        let initial = vec![
            change("00", "A\u{1f}B", "C", false),
            change("01", "D", "E", false),
            change("02", "A\u{1f}B", "C", false),
            change("03", "A\u{1f}B", "C", false),
            change("04", "D", "E", false),
            // This has the same album key as 00, but a different artist.
            change("05", "A", "B\u{1f}C", false),
            change("06", "F", "G", false),
            change("07", "Stable", "H", false),
        ];
        save_changes(&mut lib.db, "root", initial, HashMap::new())?;
        let apply = |db: &mut Connection| {
            let updates = vec![
                change("00", "D", "E", true),
                change("01", "F", "G", true),
                change("06", "A\u{1f}B", "C", true),
            ];
            let missing = HashMap::from([(
                "02".into(),
                IndexedTrack {
                    id: "02".into(),
                    stamp: "1".into(),
                },
            )]);
            save_changes(db, "root", updates, missing)
        };
        let leaders = |db: &Connection, kind: &str| -> rusqlite::Result<Vec<String>> {
            db.prepare("SELECT path FROM catalog_groups WHERE kind=?1 ORDER BY path")?
                .query_map([kind], |r| r.get(0))?
                .collect()
        };
        lib.db.execute_batch(
            "CREATE TEMP TRIGGER stable BEFORE DELETE ON catalog_groups WHEN OLD.path='07'
                 BEGIN SELECT RAISE(ABORT,'unrelated group'); END;
             CREATE TEMP TRIGGER reject_replacement BEFORE INSERT ON catalog_groups
                 WHEN NEW.path='03' BEGIN SELECT RAISE(ABORT,'reject replacement'); END;",
        )?;
        assert!(
            apply(&mut lib.db)
                .unwrap_err()
                .to_string()
                .contains("reject replacement")
        );
        assert_eq!(leaders(&lib.db, "album")?, ["00", "01", "06", "07"]);
        assert_eq!(lib.tracks()?.len(), 8);
        lib.db.execute_batch("DROP TRIGGER reject_replacement")?;
        apply(&mut lib.db)?;
        // 02 disappeared. The untouched 03 beats the newly nominated 06.
        assert_eq!(leaders(&lib.db, "artist")?, ["00", "01", "03", "05", "07"]);
        assert_eq!(leaders(&lib.db, "album")?, ["00", "01", "03", "07"]);
        Ok(())
    }

    #[test]
    fn bulk_projection_skips_occupied_paths_and_repairs_stale_rows() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let new_track = |i: usize, artist: &str| {
            let item = Item {
                artist: artist.into(),
                album: format!("Album {}", i / 10),
                ..Default::default()
            };
            Update {
                id: format!("{artist}-{i}"),
                path: format!("{i:03}"),
                stamp: "1".into(),
                old_stamp: None,
                data: json!(item).to_string(),
                terms: catalog::search::terms(&item),
                artist: item.artist,
                album: item.album,
            }
        };
        // Another writer has already claimed the first path of two albums.
        let occupied = vec![new_track(0, "Other"), new_track(70, "Other")];
        save_changes(&mut lib.db, "root", occupied, HashMap::new())?;
        for artist in ["Initial", "Replacement"] {
            if artist == "Replacement" {
                // External deletion leaves old catalog_search entries in place.
                lib.db
                    .execute("DELETE FROM tracks WHERE id LIKE 'Initial-%'", [])?;
            }
            let additions = (0..133).rev().map(|i| new_track(i, artist)).collect();
            save_changes(&mut lib.db, "root", additions, HashMap::new())?;
            let counts: (i64, i64) = lib.db.query_row(
                "SELECT count(*),sum(artist=?1) FROM catalog_search",
                [artist],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            assert_eq!(counts, (133, 131));
            lib.prepare_search()?;
            let paths: Vec<String> = lib
                .db
                .prepare(
                    "SELECT path FROM catalog_groups WHERE kind='album'
                 AND (path<'002' OR path BETWEEN '070' AND '071') ORDER BY path",
                )?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            assert_eq!(paths, ["000", "001", "070", "071"]);
        }
        Ok(())
    }

    #[test]
    fn stale_scan_does_not_change_rows_indexed_while_walking() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        for id in ["inserted", "updated", "restored"] {
            lib.db.execute(
                "INSERT INTO tracks VALUES(?1,?1,'root','new',?2)",
                params![id, json!({"title":id}).to_string()],
            )?;
        }
        catalog::search::rebuild(&lib.db)?;
        let indexed = |db: &Connection| -> rusqlite::Result<Vec<(String, Vec<u8>)>> {
            db.prepare("SELECT path,terms FROM catalog_search ORDER BY path")?
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect()
        };
        let before = indexed(&lib.db)?;
        assert_eq!(before.len(), 3);
        let updates = vec![
            Update {
                id: "stale-id".into(),
                path: "inserted".into(),
                stamp: "old".into(),
                old_stamp: None,
                data: "{}".into(),
                terms: vec![],
                artist: String::new(),
                album: String::new(),
            },
            Update {
                id: "updated".into(),
                path: "updated".into(),
                stamp: "old".into(),
                old_stamp: Some("previous".into()),
                data: "{}".into(),
                terms: vec![],
                artist: String::new(),
                album: String::new(),
            },
        ];
        let missing = HashMap::from([(
            "restored".into(),
            IndexedTrack {
                id: "restored".into(),
                stamp: "previous".into(),
            },
        )]);
        save_changes(&mut lib.db, "root", updates, missing)?;
        assert_eq!(indexed(&lib.db)?, before);
        let titles: Vec<_> = lib.tracks()?.into_iter().map(|item| item.title).collect();
        assert_eq!(titles, ["inserted", "restored", "updated"]);
        Ok(())
    }

    #[test]
    #[ignore = "measures incremental search maintenance in a temporary 200k-track catalog"]
    fn benchmark_incremental_search() -> Result<()> {
        use std::time::Instant;

        fn measure(
            lib: &mut Library,
            phase: &str,
            updates: Vec<Update>,
            missing: HashMap<String, IndexedTrack>,
        ) -> Result<()> {
            let count = updates.len() + missing.len();
            let before = lib.db.total_changes();
            let start = Instant::now();
            save_changes(&mut lib.db, "/music", updates, missing)?;
            let write = start.elapsed();
            let saved = lib.db.total_changes();
            let start = Instant::now();
            lib.prepare_search()?;
            let prepare = start.elapsed();
            println!(
                "incremental {phase} n={count} write_ms={:.3} prepare_ms={:.3} total_ms={:.3} write_changes={} prepare_changes={}",
                write.as_secs_f64() * 1000.,
                prepare.as_secs_f64() * 1000.,
                (write + prepare).as_secs_f64() * 1000.,
                saved - before,
                lib.db.total_changes() - saved,
            );
            Ok(())
        }

        fn check(lib: &mut Library, query: &str, expected: &[String]) -> Result<()> {
            let mut offset = 0;
            loop {
                let args = json!({"kind":"track", "query":query, "offset":offset});
                let page = lib.catalog_page("search", &args)?;
                let end = (offset + PAGE_SIZE).min(expected.len());
                assert_eq!(page.offset, offset as u64);
                assert_eq!(page.more, end < expected.len());
                let titles: Vec<_> = page.items.into_iter().map(|item| item.title).collect();
                assert_eq!(titles, expected[offset..end], "{query} offset={offset}");
                if !page.more {
                    break;
                }
                offset = end;
            }
            Ok(())
        }

        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        // Leave gaps for inserts between existing paths, not just at the end.
        lib.db.execute_batch(
            "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+2 FROM n WHERE i+2<400000)
             INSERT INTO tracks SELECT i,printf('/music/%06d.flac',i),'/music','v1',
                 json_object('kind','track','title',
                     printf('%s %06d',CASE WHEN i%3200=74 THEN '旧索引' ELSE 'Song' END,i),
                     'artist',printf('Artist %04d',i/200),'album',printf('Album %05d',i/20))
             FROM n;",
        )?;
        lib.prepare_search()?;
        let update = |i: i32, title: &str, existing: bool| {
            let item = Item {
                kind: "track".into(),
                title: format!("{title} {i:06}"),
                artist: format!("Artist {:04}", i / 200),
                album: format!("Album {:05}", i / 20),
                ..Default::default()
            };
            Update {
                id: i.to_string(),
                path: format!("/music/{i:06}.flac"),
                stamp: "v2".into(),
                old_stamp: existing.then(|| "v1".into()),
                data: json!(item).to_string(),
                terms: catalog::search::terms(&item),
                artist: item.artist,
                album: item.album,
            }
        };
        let titles = |label: &str, ids: &[i32]| -> Vec<String> {
            ids.iter().map(|i| format!("{label} {i:06}")).collect()
        };

        check(&mut lib, "song 123456", &["Song 123456".into()])?;
        measure(
            &mut lib,
            "rename",
            vec![update(123_456, "新标题", true)],
            HashMap::new(),
        )?;
        check(&mut lib, "song 123456", &[])?;
        check(&mut lib, "新标题", &["新标题 123456".into()])?;

        let additions: Vec<_> = (0..8).map(|n| n * 40_000 + 123).collect();
        let inserted = additions
            .iter()
            .rev()
            .map(|&i| update(i, "新增曲目", false))
            .collect();
        measure(&mut lib, "insert", inserted, HashMap::new())?;
        check(&mut lib, "新增曲目", &titles("新增曲目", &additions))?;

        let missing = additions
            .iter()
            .step_by(2)
            .map(|i| {
                (
                    format!("/music/{i:06}.flac"),
                    IndexedTrack {
                        id: i.to_string(),
                        stamp: "v2".into(),
                    },
                )
            })
            .collect();
        measure(&mut lib, "delete", Vec::new(), missing)?;
        let kept: Vec<_> = additions.into_iter().skip(1).step_by(2).collect();
        check(&mut lib, "新增曲目", &titles("新增曲目", &kept))?;

        let scattered: Vec<_> = (0..125).map(|n| n * 3200 + 74).collect();
        check(&mut lib, "旧索引", &titles("旧索引", &scattered))?;
        let changed = scattered
            .iter()
            .rev()
            .map(|&i| update(i, "新索引", true))
            .collect();
        measure(&mut lib, "scatter", changed, HashMap::new())?;
        check(&mut lib, "旧索引", &[])?;
        check(&mut lib, "新索引", &titles("新索引", &scattered))?;
        check(&mut lib, "新增曲目", &titles("新增曲目", &kept))?;
        check(&mut lib, "新标题", &["新标题 123456".into()])?;
        Ok(())
    }

    #[test]
    #[ignore = "compares localized and scattered search updates in a temporary 200k-track catalog"]
    fn benchmark_local_rebuild() -> Result<()> {
        use std::time::Instant;

        fn measure(
            lib: &mut Library,
            phase: &str,
            updates: Vec<Update>,
            missing: HashMap<String, IndexedTrack>,
        ) -> Result<()> {
            let count = updates.len() + missing.len();
            let before = lib.db.total_changes();
            let start = Instant::now();
            save_changes(&mut lib.db, "/music", updates, missing)?;
            let write = start.elapsed();
            let saved = lib.db.total_changes();
            let start = Instant::now();
            lib.prepare_search()?;
            let prepare = start.elapsed();
            println!(
                "local_rebuild {phase} n={count} write_ms={:.3} prepare_ms={:.3} total_ms={:.3} write_changes={} prepare_changes={}",
                write.as_secs_f64() * 1000.,
                prepare.as_secs_f64() * 1000.,
                (write + prepare).as_secs_f64() * 1000.,
                saved - before,
                lib.db.total_changes() - saved,
            );
            Ok(())
        }

        fn check(lib: &mut Library, query: &str, expected: &[String]) -> Result<()> {
            let mut offset = 0;
            loop {
                let args = json!({"kind":"track", "query":query, "offset":offset});
                let page = lib.catalog_page("search", &args)?;
                let end = (offset + PAGE_SIZE).min(expected.len());
                assert_eq!(page.offset, offset as u64);
                assert_eq!(page.more, end < expected.len());
                let titles: Vec<_> = page.items.into_iter().map(|item| item.title).collect();
                assert_eq!(titles, expected[offset..end], "{query} offset={offset}");
                if !page.more {
                    break;
                }
                offset = end;
            }
            Ok(())
        }

        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        // Leave gaps for inserts between existing paths, not just at the end.
        lib.db.execute_batch(
            "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+2 FROM n WHERE i+2<400000)
             INSERT INTO tracks SELECT i,printf('/music/%06d.flac',i),'/music','v1',
                 json_object('kind','track','title',
                     printf('%s %06d',CASE WHEN i>=65536 AND i<73728 THEN 'LocalOld'
                                          WHEN i%200=74 THEN 'SpreadOld' ELSE 'Song' END,i),
                     'artist',printf('Artist %04d',i/200),'album',printf('Album %05d',i/20))
             FROM n;",
        )?;
        lib.prepare_search()?;
        let update = |i: i32, title: &str, existing: bool| {
            let item = Item {
                kind: "track".into(),
                title: format!("{title} {i:06}"),
                artist: format!("Artist {:04}", i / 200),
                album: format!("Album {:05}", i / 20),
                ..Default::default()
            };
            Update {
                id: i.to_string(),
                path: format!("/music/{i:06}.flac"),
                stamp: "v2".into(),
                old_stamp: existing.then(|| "v1".into()),
                data: json!(item).to_string(),
                terms: catalog::search::terms(&item),
                artist: item.artist,
                album: item.album,
            }
        };
        let titles = |label: &str, ids: &[i32]| -> Vec<String> {
            ids.iter().map(|i| format!("{label} {i:06}")).collect()
        };

        // 4096 consecutive tracks, with unchanged artist and album membership.
        let local: Vec<_> = (65_536..73_728).step_by(2).collect();
        check(&mut lib, "localold", &titles("LocalOld", &local))?;
        let renamed = local
            .iter()
            .rev()
            .map(|&i| update(i, "LocalNew", true))
            .collect();
        measure(&mut lib, "rename", renamed, HashMap::new())?;
        check(&mut lib, "localold", &[])?;
        check(&mut lib, "localnew", &titles("LocalNew", &local))?;

        // Insert one odd path per gap, then delete the middle 3072. Both
        // surviving ends must stay reachable across page and block boundaries.
        let additions: Vec<_> = (196_609..204_801).step_by(2).collect();
        let inserted = additions
            .iter()
            .rev()
            .map(|&i| update(i, "Inserted", false))
            .collect();
        measure(&mut lib, "insert", inserted, HashMap::new())?;
        check(&mut lib, "inserted", &titles("Inserted", &additions))?;
        let missing = additions[512..3584]
            .iter()
            .map(|i| {
                (
                    format!("/music/{i:06}.flac"),
                    IndexedTrack {
                        id: i.to_string(),
                        stamp: "v2".into(),
                    },
                )
            })
            .collect();
        measure(&mut lib, "delete", Vec::new(), missing)?;
        let kept = [&additions[..512], &additions[3584..]].concat();
        check(&mut lib, "inserted", &titles("Inserted", &kept))?;

        // One in every 100 original paths outside the first edited region.
        let scattered: Vec<_> = (0..2000)
            .map(|i| i * 200 + 74)
            .filter(|i| !(65_536..73_728).contains(i))
            .collect();
        check(&mut lib, "spreadold", &titles("SpreadOld", &scattered))?;
        let changed = scattered
            .iter()
            .rev()
            .map(|&i| update(i, "SpreadNew", true))
            .collect();
        measure(&mut lib, "scatter", changed, HashMap::new())?;
        check(&mut lib, "spreadold", &[])?;
        check(&mut lib, "spreadnew", &titles("SpreadNew", &scattered))?;
        check(&mut lib, "inserted", &titles("Inserted", &kept))?;
        check(&mut lib, "localnew", &titles("LocalNew", &local))?;
        Ok(())
    }
}
