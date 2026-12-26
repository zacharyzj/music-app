use super::*;
use std::collections::BTreeMap;

fn populated(root: &Path) -> Result<Library> {
    let lib = Library::open(root)?;
    // Three disjoint runs, including a partial final block. The rare aliases
    // deliberately contain a NUL and three grams that never form one word.
    lib.db.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<4112)
         INSERT INTO tracks SELECT i,printf('%04d',i),'root','',
             json_object('title',printf('Title %04d',i),'artist',printf('Singer %d',i/2),
                         'album','Record','cover',printf('%04d.jpg',i),
                         'search_aliases',json(CASE WHEN i BETWEEN 64 AND 197
                               OR i BETWEEN 2048 AND 2207 OR i>=3968
                             THEN json_array('ÄBc 夜曲'||char(0)||'Nul','abc','bcd','cde')
                             ELSE json_array('Other') END))
         FROM n;",
    )?;
    lib.prepare_search()?;
    Ok(lib)
}

fn compare(lib: &mut Library, kind: &str, query: &str, offset: u64) -> Result<()> {
    let args = json!({"kind":kind,"query":query,"offset":offset});
    // A caller-owned transaction takes the original full JSON decoder.
    lib.db.execute_batch("BEGIN")?;
    let expected = lib.catalog_page("search", &args)?;
    lib.db.execute_batch("ROLLBACK")?;
    let actual = lib.catalog_page("search", &args)?;
    assert_eq!(actual.offset, offset);
    assert_eq!(actual.items, expected.items);
    assert_eq!(actual.more, expected.more);
    Ok(())
}

#[test]
fn persisted_sparse_ranges_are_ordered_clipped_and_exact() -> Result<()> {
    let dir = tempfile::tempdir()?;
    drop(populated(dir.path())?);
    let mut lib = Library::open(dir.path())?;
    let (revision, _) = index::state(&lib.db)?;
    assert!(ranges(&lib.db, revision, "ti", "").is_none());
    assert!(ranges(&lib.db, revision, "title", "").is_none());
    let intervals = ranges(&lib.db, revision, "夜", "0137").unwrap();
    assert_eq!(intervals[0].0, "0137");
    assert!(intervals.last().unwrap().1.is_none());
    assert!(intervals.len() >= 3);
    for pair in intervals.windows(2) {
        assert!(pair[0].1.as_ref().unwrap() < &pair[1].0);
    }
    for offset in [120, 220, 332, 432, 0, 100, u64::MAX] {
        compare(&mut lib, "track", "äBC 夜曲", offset)?;
    }
    for query in ["夜", "曲\0nUL", "Nulabc", "ti", "Title", "never-present"] {
        compare(&mut lib, "track", query, 180)?;
    }
    // Individual grams in different aliases cannot satisfy the exact query.
    assert!(!ranges(&lib.db, revision, "abcde", "").unwrap().is_empty());
    compare(&mut lib, "track", "abcde", 0)?;
    for kind in ["album", "artist"] {
        for offset in [3, 103, 203] {
            compare(&mut lib, kind, "夜曲", offset)?;
        }
    }
    Ok(())
}

#[test]
fn downloads_retire_the_index_and_a_failed_scan_retries_without_hiding_rows() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = populated(dir.path())?;
    let old = index::state(&lib.db)?.0;
    let before = lib.db.total_changes();
    lib.prepare_search()?;
    assert_eq!(lib.db.total_changes(), before);
    let downloads = dir.path().join("downloads");
    std::fs::create_dir(&downloads)?;
    let path = downloads.join("track.mp3");
    std::fs::write(&path, b"fixture")?;
    lib.index_download(
        &path,
        Item {
            title: "Incoming".into(),
            ..Default::default()
        },
    )?;
    let next = index::state(&lib.db)?.0;
    assert_ne!(next, old);
    assert!(current(&lib.db, next)?);
    assert!(ranges(&lib.db, next, "incoming", "").is_none());
    compare(&mut lib, "track", "Incoming", 0)?;

    lib.db.execute_batch(
        "CREATE TEMP TRIGGER fail_optional BEFORE INSERT ON catalog_trigrams BEGIN
             SELECT RAISE(ABORT,'simulated optional index failure');
         END;",
    )?;
    lib.prepare_search()?;
    assert!(ranges(&lib.db, next, "incoming", "").is_none());
    assert!(ranges(&lib.db, old, "夜", "").is_some());
    compare(&mut lib, "track", "Incoming", 0)?;
    lib.db.execute_batch("DROP TRIGGER fail_optional;")?;
    lib.prepare_search()?;
    assert!(ranges(&lib.db, next, "incoming", "").is_some());
    compare(&mut lib, "track", "Incoming", 0)?;

    lib.db.execute(
        "UPDATE tracks SET data=json_object('title','External') WHERE path='0001'",
        [],
    )?;
    compare(&mut lib, "track", "External", 0)?;
    lib.prepare_search()?;
    compare(&mut lib, "track", "External", 0)?;
    Ok(())
}

#[test]
fn missing_postings_fall_back_and_shrinking_releases_obsolete_paths() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = populated(dir.path())?;
    let revision = index::state(&lib.db)?.0;
    lib.db.execute(
        "DELETE FROM catalog_trigrams WHERE gram=?1",
        [bucket("夜".as_bytes()) as i64],
    )?;
    assert!(ranges(&lib.db, revision, "夜", "").is_none());
    compare(&mut lib, "track", "夜", 20)?;
    lib.db.execute("DELETE FROM catalog_trigrams", [])?;
    assert!(ranges(&lib.db, revision, "夜", "").is_none());
    compare(&mut lib, "track", "夜", 0)?;
    lib.db
        .execute("DELETE FROM tracks WHERE path>='0100'", [])?;
    lib.prepare_search()?;
    let empty: bool = lib.db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM catalog_blocks)
             AND NOT EXISTS(SELECT 1 FROM catalog_trigram_state)
             AND NOT EXISTS(SELECT 1 FROM catalog_trigrams)",
        [],
        |row| row.get(0),
    )?;
    assert!(empty);
    Ok(())
}

// Compare every bit with an independent scan using the retained block
// boundaries. Page equality alone could miss redundant postings after deletes.
fn check_bits(db: &Connection) -> Result<()> {
    let (revision, verified) = index::state(db)?;
    let built: i64 = db.query_row("SELECT revision FROM catalog_trigram_state", [], |r| {
        r.get(0)
    })?;
    assert!(verified && revision == built);
    let paths = db
        .prepare("SELECT path FROM catalog_blocks ORDER BY id")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut expected = BTreeMap::new();
    let mut directory = vec![0u8; BUCKETS / 8];
    let mut stmt = db.prepare("SELECT path,terms FROM catalog_search ORDER BY path")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let path = row.get_ref(0)?.as_str()?;
        let block = paths.partition_point(|bound| bound.as_str() <= path) - 1;
        for gram in row.get_ref(1)?.as_blob()?.windows(3) {
            let id = bucket(gram);
            directory[id / 8] |= 1 << (id % 8);
            let bits = expected
                .entry(id as i64)
                .or_insert_with(|| vec![0u8; paths.len().div_ceil(8)]);
            bits[block / 8] |= 1 << (block % 8);
        }
    }
    expected.insert(DIRECTORY, directory);
    let actual = db
        .prepare("SELECT gram,bits FROM catalog_trigrams")?
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))?
        .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
    assert_eq!(actual, expected);
    Ok(())
}

fn edit(lib: &mut Library, entries: &[(&str, Option<&str>)]) -> Result<()> {
    write_tracks(&mut lib.db, entries.len(), |tx, groups, changes| {
        for &(path, title) in entries {
            changes.before(tx, path);
            if let Some(title) = title {
                let item = Item {
                    title: title.into(),
                    ..Default::default()
                };
                tx.execute(
                    "INSERT INTO tracks VALUES('edit-'||?1,?1,'root','',?2)
                     ON CONFLICT(path) DO UPDATE SET data=excluded.data",
                    params![path, serde_json::to_string(&item)?],
                )?;
                tx.execute(UPSERT, params![path, terms(&item), item.artist, item.album])?;
                groups.record(tx, path, &item, true)?;
            } else {
                tx.execute("DELETE FROM tracks WHERE path=?1", [path])?;
                tx.execute("DELETE FROM catalog_search WHERE path=?1", [path])?;
                groups.remove(tx, path)?;
            }
        }
        Ok(())
    })
}

const FORBID_REBUILD: &str = "CREATE TEMP TRIGGER no_full BEFORE DELETE ON catalog_blocks BEGIN
         SELECT RAISE(ABORT,'unexpected full rebuild');
     END;";

#[test]
fn repeated_edits_retain_edges_and_only_touch_changed_postings() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = populated(dir.path())?;
    // Simulate the previous index format and stale rows left by an older writer.
    lib.db.execute_batch(
        "UPDATE catalog_blocks SET path='0000' WHERE id=0;
         INSERT INTO catalog_trigram_changes SELECT revision,999,x'' FROM catalog_trigram_state;",
    )?;
    edit(
        &mut lib,
        &[
            ("!first", Some("Edge tune")),
            ("0064", None),
            ("0112", Some("Transient")),
            ("zz", Some("Edge tune")),
        ],
    )?;
    edit(
        &mut lib,
        &[
            ("0112", Some("新标题")),
            ("2048", Some("Edge tune")),
            ("zz", None),
        ],
    )?;
    edit(&mut lib, &[("zz", Some("Last title")), ("2048", None)])?;
    drop(lib);
    let mut lib = Library::open(dir.path())?;
    lib.db.execute_batch(FORBID_REBUILD)?;
    let before = lib.db.total_changes();
    lib.prepare_search()?;
    assert!(lib.db.total_changes() - before < 100);
    check_bits(&lib.db)?;
    for query in ["Edge tune", "新标题", "Last title", "Transient", "夜"] {
        compare(&mut lib, "track", query, 0)?;
    }
    edit(
        &mut lib,
        &[("!first", None), ("zz", None), ("0064", Some("新曲"))],
    )?;
    lib.prepare_search()?;
    check_bits(&lib.db)?;
    Ok(())
}

#[test]
fn real_scan_handles_renames_and_retagging_without_rebuilding() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = populated(dir.path())?;
    let music = dir.path().join("music");
    std::fs::create_dir(&music)?;
    lib.add_folder(&music)?;
    lib.db.execute_batch(FORBID_REBUILD)?;
    std::fs::write(music.join("before.mp3"), b"fixture")?;
    std::fs::write(music.join("stable.mp3"), b"fixture")?;
    let cancel = std::sync::atomic::AtomicBool::new(false);
    lib.scan(&cancel)?;
    check_bits(&lib.db)?;
    std::fs::rename(music.join("before.mp3"), music.join("after.mp3"))?;
    std::fs::write(music.join("stable.mp3"), b"updated fixture")?;
    lib.scan(&cancel)?;
    check_bits(&lib.db)?;
    compare(&mut lib, "track", "after", 0)?;
    compare(&mut lib, "track", "before", 0)?;
    Ok(())
}

#[test]
fn failed_journal_external_writes_and_damage_force_safe_rebuilds() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = populated(dir.path())?;
    lib.db.execute_batch(
        "CREATE TEMP TRIGGER reject_delta BEFORE INSERT ON catalog_trigram_changes BEGIN
             SELECT RAISE(ABORT,'journal unavailable');
         END;",
    )?;
    edit(&mut lib, &[("1111", Some("Accepted"))])?;
    compare(&mut lib, "track", "Accepted", 0)?;
    lib.db.execute_batch("DROP TRIGGER reject_delta")?;
    edit(&mut lib, &[("1112", Some("Later"))])?;
    lib.prepare_search()?;
    check_bits(&lib.db)?;
    edit(&mut lib, &[("0070", Some("Queued"))])?;
    lib.db.execute(
        "UPDATE tracks SET data=json_object('title','Legacy') WHERE path='4096'",
        [],
    )?;
    lib.prepare_search()?;
    check_bits(&lib.db)?;
    compare(&mut lib, "track", "Legacy", 0)?;
    edit(&mut lib, &[("1111", None)])?;
    lib.db
        .execute("UPDATE catalog_trigram_changes SET previous=x'ff'", [])?;
    lib.prepare_search()?;
    check_bits(&lib.db)?;
    edit(&mut lib, &[("last", Some("Repaired"))])?;
    lib.db
        .execute("DELETE FROM catalog_trigrams WHERE gram=-1", [])?;
    lib.prepare_search()?;
    check_bits(&lib.db)?;
    Ok(())
}

#[test]
fn large_batches_log_only_blocks_and_a_crowded_tail_rebalances() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = populated(dir.path())?;
    let names: Vec<_> = (0..delta::MAX_BLOCK_ROWS)
        .map(|i| format!("tail-{i:05}"))
        .collect();
    let rows: Vec<_> = names
        .iter()
        .map(|path| (path.as_str(), Some("Tail")))
        .collect();
    let logged = |db: &Connection| {
        db.query_row("SELECT count(*) FROM catalog_trigram_changes", [], |r| {
            r.get::<_, i64>(0)
        })
    };
    let blocks = |db: &Connection| {
        db.query_row("SELECT blocks FROM catalog_trigram_state", [], |r| {
            r.get::<_, i64>(0)
        })
    };
    let original = blocks(&lib.db)?;
    edit(&mut lib, &rows[..257])?;
    let compact: bool = lib.db.query_row(
        "SELECT entries=0 AND length(previous)<128 FROM catalog_trigram_changes",
        [],
        |row| row.get(0),
    )?;
    assert!(compact);
    lib.prepare_search()?;
    for batch in rows[257..].chunks(256) {
        assert_eq!(blocks(&lib.db)?, original);
        edit(&mut lib, batch)?;
        assert_eq!(logged(&lib.db)?, 1);
        lib.prepare_search()?;
    }
    assert!(blocks(&lib.db)? > original);
    assert_eq!(logged(&lib.db)?, 0);
    check_bits(&lib.db)?;
    Ok(())
}

#[test]
fn overlapping_bulk_and_small_transactions_rebuild_only_their_intervals() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = populated(dir.path())?;
    // Older indexes start at their first actual track. Insert a new minimum,
    // replace five blocks, empty two of them, and rename into the last block.
    lib.db
        .execute("UPDATE catalog_blocks SET path='0000' WHERE id=0", [])?;
    edit(
        &mut lib,
        &[("!first", Some("First")), ("0064", Some("Transient"))],
    )?;
    let names: Vec<_> = (64..384).map(|id| format!("{id:04}")).collect();
    let changed: Vec<_> = names
        .iter()
        .map(|p| (p.as_str(), Some("Grouped")))
        .collect();
    edit(&mut lib, &changed)?;
    let moved: Vec<_> = (0..130).map(|id| format!("zz{id:04}")).collect();
    let renames: Vec<_> = names[64..194]
        .iter()
        .map(|p| (p.as_str(), None))
        .chain(moved.iter().rev().map(|p| (p.as_str(), Some("Moved"))))
        .collect();
    edit(&mut lib, &renames)?;
    edit(&mut lib, &[("0064", None), ("zz0000", Some("Final"))])?;
    drop(lib);

    let mut lib = Library::open(dir.path())?;
    lib.db.execute_batch(FORBID_REBUILD)?;
    lib.db.execute_batch(
        "CREATE TEMP TRIGGER reject_publish BEFORE INSERT ON catalog_trigrams BEGIN
             SELECT RAISE(ABORT,'retry later');
         END;",
    )?;
    lib.prepare_search()?;
    assert!(pending(&lib.db)?.is_some());
    compare(&mut lib, "track", "Moved", 100)?;
    lib.db.execute_batch("DROP TRIGGER reject_publish")?;
    lib.prepare_search()?;
    check_bits(&lib.db)?;
    for query in ["First", "Transient", "Grouped", "Moved", "Final", "夜"] {
        compare(&mut lib, "track", query, 0)?;
    }
    compare(&mut lib, "track", "Grouped", 100)?;
    Ok(())
}

#[test]
fn accumulated_small_batches_switch_to_block_updates() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = populated(dir.path())?;
    lib.db.execute_batch(FORBID_REBUILD)?;
    for part in 0..3 {
        let names: Vec<_> = (0..100)
            .map(|i| format!("local-{:04}", i + 100 * part))
            .collect();
        let rows: Vec<_> = names
            .iter()
            .map(|p| (p.as_str(), Some("Accumulated")))
            .collect();
        edit(&mut lib, &rows)?;
    }
    lib.prepare_search()?;
    check_bits(&lib.db)?;
    compare(&mut lib, "track", "Accumulated", 200)?;
    Ok(())
}

#[test]
fn scattered_batches_incompatible_logs_and_missing_postings_request_a_full_scan() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut lib = populated(dir.path())?;
    let scattered: Vec<_> = (0..257).map(|i| format!("{:04}", i * 16)).collect();
    let changes: Vec<_> = scattered
        .iter()
        .map(|p| (p.as_str(), Some("Spread")))
        .collect();
    edit(&mut lib, &changes)?;
    let logged: bool = lib.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM catalog_trigram_changes)",
        [],
        |row| row.get(0),
    )?;
    assert!(!logged);
    lib.prepare_search()?;
    check_bits(&lib.db)?;

    let local: Vec<_> = (0..257).map(|i| format!("local-{i:04}")).collect();
    for (title, damage) in [
        (
            "Legacy",
            "UPDATE catalog_trigram_changes SET previous=cast(json_set(cast(previous AS TEXT),'$.version',99) AS BLOB)",
        ),
        ("Gap", "DELETE FROM catalog_trigram_changes"),
        (
            "Missing",
            "DELETE FROM catalog_trigrams WHERE gram=(SELECT max(gram) FROM catalog_trigrams)",
        ),
    ] {
        let changes: Vec<_> = local.iter().map(|p| (p.as_str(), Some(title))).collect();
        edit(&mut lib, &changes)?;
        let revision = pending(&lib.db)?.unwrap();
        assert!(delta::prepare(&lib.db, revision)?.is_some());
        lib.db.execute(damage, [])?;
        assert!(delta::prepare(&lib.db, revision).ok().flatten().is_none());
        lib.prepare_search()?;
        check_bits(&lib.db)?;
        compare(&mut lib, "track", title, 200)?;
    }
    Ok(())
}
